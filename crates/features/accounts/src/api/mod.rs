//! HTTP layer of the slice: REST under `/api/v1/accounts` ([`routes`],
//! [`openapi`]) and the browser routes ([`browser_routes`]). Handlers are
//! thin: they call [`AccountsAuthenticator`] or [`Accounts`] and map results.

mod admin;
mod browser;
mod keys;
mod me;
mod passkeys;
mod session;
mod themes;
mod two_factor;

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequestParts};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum_extra::extract::cookie::{Cookie, SameSite};
use chrono::{DateTime, Utc};
use mydia_config::ServerConfig;
use mydia_core::auth::{Principal, Role};
use mydia_http::auth::{AuthFailure, Authenticator, Credentials, SESSION_COOKIE};
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

pub(crate) use browser::routes as browser_routes;

use crate::authn::{AccountsAuthenticator, LoginError};
use crate::passkeys::{RelyingParty, challenge_claims, challenge_from_claims};
use crate::webauthn::Challenge;
use crate::{Accounts, AccountsError, AuthType, UserSummary};

/// The short-lived cookie carrying a password-verified sign-in to its second
/// factor (an HS512 `pending_totp` token).
pub(crate) const PENDING_COOKIE: &str = "mydia_pending_2fa";
/// The `WebAuthn` challenge cookie (`PasskeySession`'s session key).
pub(crate) const WEBAUTHN_COOKIE: &str = "mydia_webauthn";
/// The OIDC state cookie.
pub(crate) const OIDC_STATE_COOKIE: &str = "mydia_oidc_state";
/// The OIDC link-intent cookie.
pub(crate) const OIDC_LINK_COOKIE: &str = "mydia_oidc_link";
/// The signed cookie carrying an error detail across a redirect for the next
/// page to show (`AuthController`'s `put_flash(:error, ...)`).
pub(crate) const FLASH_COOKIE: &str = "mydia_flash";
/// `typ` of the signed flash token.
pub(crate) const FLASH_TYP: &str = "flash";
/// `typ` of the signed `WebAuthn` challenge token.
pub(crate) const PASSKEY_CHALLENGE_TYP: &str = "passkey_challenge";
/// `Max-Age` of the session cookie: the access token's 30 days.
const SESSION_MAX_AGE: time::Duration = time::Duration::days(30);
/// `Max-Age` of the pending cookie: the pending token's 300 s.
const PENDING_MAX_AGE: time::Duration = time::Duration::seconds(300);
/// `Max-Age` of the `WebAuthn` challenge cookie: the challenge timeout.
pub(crate) const WEBAUTHN_MAX_AGE: time::Duration = time::Duration::seconds(300);
/// `Max-Age` of the OIDC state and link-intent cookies: 600 s.
pub(crate) const OIDC_MAX_AGE: time::Duration = time::Duration::seconds(600);
/// `Max-Age` of the flash cookie.
const FLASH_MAX_AGE: time::Duration = time::Duration::seconds(300);
/// Lifetime of the signed flash token.
const FLASH_TTL: chrono::TimeDelta = chrono::TimeDelta::seconds(300);

/// REST routes, relative to `/api/v1/accounts`.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/bootstrap", get(session::bootstrap))
        .route("/flash", get(session::consume_flash))
        .route("/setup", post(session::setup))
        .route(
            "/session",
            post(session::create_session).delete(session::delete_session),
        )
        .route("/session/totp", post(session::second_factor))
        .route("/session/pending", get(session::pending_sign_in))
        .route("/me", get(me::show).patch(me::update))
        .route(
            "/me/avatar",
            put(me::upload_avatar).layer(DefaultBodyLimit::max(crate::MAX_AVATAR_BYTES)),
        )
        .route("/me/password", post(me::change_password))
        .route("/me/preferences", patch(me::update_preferences))
        .route("/me/passkeys", get(passkeys::list).post(passkeys::register))
        .route("/me/passkeys/options", post(passkeys::options))
        .route(
            "/me/passkeys/{id}",
            patch(passkeys::rename).delete(passkeys::delete),
        )
        .route("/me/2fa", get(two_factor::status))
        .route("/me/2fa/setup", post(two_factor::setup))
        .route("/me/2fa/confirm", post(two_factor::confirm))
        .route("/me/2fa/disable", post(two_factor::disable))
        .route(
            "/me/recovery-codes",
            post(two_factor::regenerate_recovery_codes),
        )
        .route(
            "/me/calendar-feed",
            get(me::feed_status)
                .put(me::feed_create)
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
        .route("/themes", get(themes::list).post(themes::import))
        .route("/themes/preview", post(themes::preview))
        .route("/themes/{id}", patch(themes::rename).delete(themes::delete))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        session::bootstrap,
        session::consume_flash,
        session::setup,
        session::create_session,
        session::delete_session,
        session::second_factor,
        session::pending_sign_in,
        me::show,
        me::update,
        me::upload_avatar,
        me::change_password,
        me::update_preferences,
        passkeys::list,
        passkeys::options,
        passkeys::register,
        passkeys::rename,
        passkeys::delete,
        two_factor::status,
        two_factor::setup,
        two_factor::confirm,
        two_factor::disable,
        two_factor::regenerate_recovery_codes,
        me::feed_status,
        me::feed_create,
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
        themes::list,
        themes::preview,
        themes::import,
        themes::rename,
        themes::delete,
    ),
    components(schemas(
        UserBody,
        RoleBody,
        AuthType,
        ErrorBody,
        ErrorDetail,
        session::Bootstrap,
        session::FlashResponse,
        session::SetupRequest,
        session::PasswordMode,
        session::SetupResponse,
        session::LoginRequest,
        session::SessionResponse,
        session::CodeRequest,
        session::SecondFactorResponse,
        session::PendingSignIn,
        me::ProfileRequest,
        me::ImageFile,
        me::PasswordRequest,
        me::FeedStatus,
        me::FeedUrl,
        passkeys::PasskeyBody,
        passkeys::PasskeyOptionsResponse,
        passkeys::PasskeyPasswordRequest,
        passkeys::RegisterPasskeyRequest,
        passkeys::RenamePasskeyRequest,
        passkeys::DeletePasskeyRequest,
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
        themes::CustomThemeBody,
        themes::ImportThemeRequest,
        themes::PreviewThemeRequest,
        themes::PreviewedTheme,
        themes::ThemePreview,
        themes::ThemeChoice,
        themes::RenameThemeRequest,
        two_factor::ConfirmTotpRequest,
        two_factor::DisableTotpRequest,
        two_factor::RecoveryCodeRequest,
        two_factor::TotpSetupResponse,
        two_factor::RecoveryCodesResponse,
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

pub(crate) use mydia_http::ClientIp;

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
            | Self::InvalidPasskey => StatusCode::UNAUTHORIZED,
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

/// A short-lived cookie holding a signed flow token.
pub(crate) fn flow_cookie(
    name: &'static str,
    value: String,
    max_age: time::Duration,
    secure: bool,
) -> Cookie<'static> {
    let mut cookie = base_cookie(name, value, secure);
    cookie.set_max_age(max_age);
    cookie
}

/// The signed `mydia_flash` cookie holding `AuthController.format_errors/1`'s
/// error detail for the page a redirect lands on.
pub(crate) fn flash_cookie(
    auth: &AccountsAuthenticator,
    errors: String,
    secure: bool,
) -> Cookie<'static> {
    let mut extra = Map::new();
    extra.insert("errors".into(), Value::from(errors));
    let token = auth
        .issuer()
        .issue_typed(FLASH_TYP, Uuid::nil(), extra, FLASH_TTL, auth.now())
        .0;
    flow_cookie(FLASH_COOKIE, token, FLASH_MAX_AGE, secure)
}

/// Issues the signed `WebAuthn` challenge cookie for `purpose`.
pub(crate) fn passkey_challenge_cookie(
    auth: &AccountsAuthenticator,
    challenge: &Challenge,
    purpose: &str,
    user_id: Option<Uuid>,
    secure: bool,
) -> Cookie<'static> {
    let claims = challenge_claims(challenge, purpose, user_id);
    let token = auth
        .issuer()
        .issue_typed(
            PASSKEY_CHALLENGE_TYP,
            user_id.unwrap_or(Uuid::nil()),
            claims,
            chrono::TimeDelta::seconds(300),
            auth.now(),
        )
        .0;
    flow_cookie(WEBAUTHN_COOKIE, token, WEBAUTHN_MAX_AGE, secure)
}

/// Verifies the `WebAuthn` challenge cookie for `purpose`.
pub(crate) fn verify_passkey_challenge(
    auth: &AccountsAuthenticator,
    jar: &axum_extra::extract::cookie::CookieJar,
    purpose: &str,
) -> Option<(Challenge, Option<Uuid>)> {
    let token = jar.get(WEBAUTHN_COOKIE)?.value();
    let claims = auth
        .issuer()
        .verify_typed(token, PASSKEY_CHALLENGE_TYP, auth.now())
        .ok()?;
    challenge_from_claims(&claims, purpose)
}

/// The relying party for a request: the request's own origin (`Plug.RewriteOn`
/// semantics via `request_origin`), falling back to the configured public
/// origin.
pub(crate) fn relying_party(
    uri: &Uri,
    headers: &HeaderMap,
    state: &AppState,
) -> Option<RelyingParty> {
    let server = state
        .config
        .current()
        .section::<ServerConfig>()
        .unwrap_or_default();
    let origin = mydia_http::request_origin(uri, headers).unwrap_or_else(|| public_origin(&server));
    RelyingParty::from_url(&origin)
}

/// The caller for browser routes that authenticate but redirect on failure
/// (no `CurrentUser` 401 JSON). CSRF is checked by the route's login guard.
pub(crate) struct BrowserAuth(pub(crate) Result<Option<Principal>, AuthFailure>);

impl FromRequestParts<AppState> for BrowserAuth {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let mut credentials = Credentials::from_parts(parts);
        // The browser pipeline accepts session and bearer tokens only, not
        // API keys (`AuthPipeline`).
        credentials.api_key = None;
        let result = match state.services.get::<dyn Authenticator>() {
            Some(authenticator) => authenticator.authenticate(&credentials).await,
            None => Ok(None),
        };
        Ok(Self(result))
    }
}

pub(crate) use mydia_http::public_origin;
