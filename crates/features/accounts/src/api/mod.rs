//! HTTP layer of the slice: REST under `/api/v1/accounts` ([`routes`],
//! [`openapi`]) and the browser routes ([`browser_routes`]). Handlers are
//! thin: they call [`AccountsAuthenticator`] or [`Accounts`] and map results.

mod admin;
mod browser;
mod keys;
mod me;
mod session;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum_extra::extract::cookie::{Cookie, SameSite};
use chrono::{DateTime, Utc};
use mydia_config::ServerConfig;
use mydia_core::auth::Role;
use mydia_http::auth::SESSION_COOKIE;
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

pub(crate) use browser::routes as browser_routes;

use crate::authn::{AccountsAuthenticator, LoginError};
use crate::{Accounts, AccountsError, AuthType, UserSummary};

/// The short-lived cookie carrying a password-verified sign-in to its second
/// factor (an HS512 `pending_totp` token).
pub(crate) const PENDING_COOKIE: &str = "mydia_pending_2fa";
/// `Max-Age` of the session cookie: the access token's 30 days.
const SESSION_MAX_AGE: time::Duration = time::Duration::days(30);
/// `Max-Age` of the pending cookie: the pending token's 300 s.
const PENDING_MAX_AGE: time::Duration = time::Duration::seconds(300);

/// REST routes, relative to `/api/v1/accounts`.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/bootstrap", get(session::bootstrap))
        .route("/setup", post(session::setup))
        .route(
            "/session",
            post(session::create_session).delete(session::delete_session),
        )
        .route("/session/totp", post(session::second_factor))
        .route("/me", get(me::show).patch(me::update))
        .route("/me/password", post(me::change_password))
        .route("/me/preferences", patch(me::update_preferences))
        .route(
            "/me/calendar-feed",
            get(me::feed_status)
                .post(me::feed_rotate)
                .delete(me::feed_revoke),
        )
        .route("/users", get(admin::list).post(admin::create))
        .route("/users/{id}", delete(admin::delete))
        .route("/users/{id}/role", patch(admin::set_role))
        .route("/users/{id}/password", post(admin::reset_password))
        .route("/users/{id}/reset-2fa", post(admin::reset_second_factors))
        .route(
            "/users/{id}/restrictions",
            put(admin::set_restrictions).delete(admin::clear_restrictions),
        )
        .route("/api-keys", get(keys::list).post(keys::create))
        .route("/api-keys/{id}/revoke", post(keys::revoke))
        .route("/api-keys/{id}", delete(keys::delete))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        session::bootstrap,
        session::setup,
        session::create_session,
        session::delete_session,
        session::second_factor,
        me::show,
        me::update,
        me::change_password,
        me::update_preferences,
        me::feed_status,
        me::feed_rotate,
        me::feed_revoke,
        admin::list,
        admin::create,
        admin::set_role,
        admin::reset_password,
        admin::reset_second_factors,
        admin::set_restrictions,
        admin::clear_restrictions,
        admin::delete,
        keys::list,
        keys::create,
        keys::revoke,
        keys::delete,
    ),
    components(schemas(
        UserBody,
        RoleBody,
        AuthType,
        ErrorBody,
        ErrorDetail,
        session::Bootstrap,
        session::SetupRequest,
        session::PasswordMode,
        session::SetupResponse,
        session::LoginRequest,
        session::SessionResponse,
        session::CodeRequest,
        session::SecondFactorResponse,
        me::ProfileRequest,
        me::PasswordRequest,
        me::FeedStatus,
        me::FeedUrl,
        admin::RestrictionsBody,
        admin::AdminUserBody,
        admin::PasswordModeBody,
        admin::CreateUserRequest,
        admin::CreateUserResponse,
        admin::RoleRequest,
        admin::ResetPasswordRequest,
        admin::ResetPasswordResponse,
        keys::StateBody,
        keys::ScopeBody,
        keys::ApiKeyBody,
        keys::KeyList,
        keys::CreateKeyRequest,
        keys::CreatedKey,
    )),
    tags((name = "accounts", description = "Sign-in, setup and the signed-in user"))
)]
struct AccountsDoc;

/// `OpenAPI` paths relative to `/api/v1/accounts`.
pub(crate) fn openapi() -> utoipa::openapi::OpenApi {
    AccountsDoc::openapi()
}

/// The slice's authenticator, looked up from `Services` by handlers.
pub(crate) struct Auth(pub(crate) Arc<AccountsAuthenticator>);

impl FromRequestParts<AppState> for Auth {
    type Rejection = ApiError;

    async fn from_request_parts(_: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        state
            .services
            .get::<AccountsAuthenticator>()
            .map(Auth)
            .ok_or_else(|| {
                ApiError::new(
                    mydia_core::error::ErrorKind::Internal,
                    "internal",
                    "accounts authenticator is not provided",
                )
            })
    }
}

/// The client's socket address (Elixir does not trust `X-Forwarded-For`).
pub(crate) struct ClientIp(pub(crate) IpAddr);

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(ClientIp(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |c| c.0.ip()),
        ))
    }
}

/// The kernel error shape, `{"error": {"code", "message"}}`.
#[derive(Serialize, ToSchema)]
pub(crate) struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct ErrorDetail {
    code: String,
    message: String,
}

impl IntoResponse for LoginError {
    fn into_response(self) -> Response {
        let status = match self {
            Self::Accounts(err) => return ApiError::from(err).into_response(),
            Self::LocalDisabled => StatusCode::FORBIDDEN,
            Self::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            Self::InvalidCredentials
            | Self::SignInExpired
            | Self::InvalidCode
            | Self::PasskeyUnavailable => StatusCode::UNAUTHORIZED,
        };
        let body = json!({ "error": { "code": self.code(), "message": self.to_string() } });
        (status, Json(body)).into_response()
    }
}

/// A user's role.
#[derive(Serialize, Deserialize, ToSchema)]
#[schema(as = Role)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RoleBody {
    Guest,
    Readonly,
    User,
    Admin,
}

impl From<RoleBody> for Role {
    fn from(role: RoleBody) -> Self {
        match role {
            RoleBody::Guest => Self::Guest,
            RoleBody::Readonly => Self::Readonly,
            RoleBody::User => Self::User,
            RoleBody::Admin => Self::Admin,
        }
    }
}

impl From<Role> for RoleBody {
    fn from(role: Role) -> Self {
        match role {
            Role::Guest => Self::Guest,
            Role::Readonly => Self::Readonly,
            Role::User => Self::User,
            Role::Admin => Self::Admin,
        }
    }
}

/// A user as the SPA sees it: the admin list's summary plus preferences.
#[derive(Serialize, ToSchema)]
#[schema(as = User)]
pub(crate) struct UserBody {
    id: Uuid,
    username: Option<String>,
    email: Option<String>,
    display_name: Option<String>,
    avatar_url: Option<String>,
    role: RoleBody,
    auth_type: AuthType,
    last_login_at: Option<DateTime<Utc>>,
    has_totp: bool,
    passkey_count: u64,
    inserted_at: DateTime<Utc>,
    /// The stored preferences over their defaults.
    #[schema(value_type = HashMap<String, serde_json::Value>)]
    preferences: Map<String, Value>,
}

impl UserBody {
    fn new(summary: UserSummary, preferences: Map<String, Value>) -> Self {
        Self {
            id: summary.id,
            username: summary.username,
            email: summary.email,
            display_name: summary.display_name,
            avatar_url: summary.avatar_url,
            role: summary.role.into(),
            auth_type: summary.auth_type,
            last_login_at: summary.last_login_at,
            has_totp: summary.has_totp,
            passkey_count: summary.passkey_count,
            inserted_at: summary.inserted_at,
            preferences,
        }
    }

    /// Loads the user and their preferences.
    pub(crate) async fn load(accounts: &Accounts, id: Uuid) -> Result<Self, AccountsError> {
        let summary = accounts
            .user_summary(id)
            .await?
            .ok_or(AccountsError::NotFound)?;
        let preferences = accounts.preferences(id).await?;
        Ok(Self::new(summary, preferences))
    }
}

/// Whether cookies get `Secure`: `server.url_scheme == "https"`, read per
/// request.
pub(crate) fn secure_cookies(state: &AppState) -> bool {
    state
        .config
        .current()
        .section::<ServerConfig>()
        .is_ok_and(|s| s.url_scheme == "https")
}

fn base_cookie(name: &'static str, value: String, secure: bool) -> Cookie<'static> {
    Cookie::build((name, value))
        .http_only(true)
        .same_site(SameSite::Lax)
        .path("/")
        .secure(secure)
        .build()
}

/// The `mydia_session` cookie holding an access token.
pub(crate) fn session_cookie(token: String, secure: bool) -> Cookie<'static> {
    let mut cookie = base_cookie(SESSION_COOKIE, token, secure);
    cookie.set_max_age(SESSION_MAX_AGE);
    cookie
}

/// The `mydia_pending_2fa` cookie holding a `pending_totp` token.
pub(crate) fn pending_cookie(token: String, secure: bool) -> Cookie<'static> {
    let mut cookie = base_cookie(PENDING_COOKIE, token, secure);
    cookie.set_max_age(PENDING_MAX_AGE);
    cookie
}

/// A cookie that clears `name` (empty value, `Max-Age=0`).
pub(crate) fn expired_cookie(name: &'static str, secure: bool) -> Cookie<'static> {
    let mut cookie = base_cookie(name, String::new(), secure);
    cookie.set_max_age(time::Duration::ZERO);
    cookie
}

/// `{url_scheme}://{url_host}[:port]`: the port is left out for `https`
/// (Elixir's production endpoint URL is port 443) and for `http` on 80.
pub(crate) fn public_origin(server: &ServerConfig) -> String {
    let default_port = server.url_scheme == "https" || server.port == 80;
    if default_port {
        format!("{}://{}", server.url_scheme, server.url_host)
    } else {
        format!(
            "{}://{}:{}",
            server.url_scheme, server.url_host, server.port
        )
    }
}
