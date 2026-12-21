//! Authentication plumbing: credential parsing, the [`Authenticator`] trait
//! (implemented by the `accounts` slice) and the request extractors.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Once;

use async_trait::async_trait;
use axum::Json;
use axum::extract::{ConnectInfo, FromRef, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use mydia_core::auth::{MediaPermission, Principal, Role};
use serde_json::json;

use crate::AppState;
use crate::media_auth::MediaAuthFailure;

/// Name of the SPA session cookie.
pub const SESSION_COOKIE: &str = "mydia_session";

/// Everything a request may authenticate with. Precedence between them is
/// bearer, then session, then API key (a bearer request is never a cookie
/// request, so it is CSRF-exempt even when the browser also sends the
/// cookie, as the `/player` web player does). `Debug`
/// shows which credential is present, never its value.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub session: Option<String>,
    pub bearer: Option<String>,
    pub api_key: Option<String>,
    pub ip: IpAddr,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redact = |v: &Option<String>| v.as_ref().map(|_| "<redacted>");
        f.debug_struct("Credentials")
            .field("session", &redact(&self.session))
            .field("bearer", &redact(&self.bearer))
            .field("api_key", &redact(&self.api_key))
            .field("ip", &self.ip)
            .finish()
    }
}

impl Credentials {
    /// Parses the cookie `mydia_session`, the `Authorization` header
    /// (`^Bearer:?\s+(.*)$`, case-insensitive), then `x-api-key` and the
    /// `?api_key=` query parameter. The IP comes from `ConnectInfo`, or
    /// `0.0.0.0` when the server was not started with connect info.
    pub fn from_parts(parts: &Parts) -> Self {
        let session = parts
            .headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|kv| kv.trim().split_once('='))
            .find(|(k, _)| *k == SESSION_COOKIE)
            .map(|(_, v)| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        let bearer = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_bearer);
        let api_key = parts
            .headers
            .get("x-api-key")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
            .filter(|v| !v.is_empty())
            // API keys are `mydia_ak_` plus alphanumerics, so the query value
            // needs no percent-decoding.
            .or_else(|| query_param(parts.uri.query(), "api_key"));
        let ip = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map_or_else(
                || {
                    static WARN: Once = Once::new();
                    WARN.call_once(|| {
                        tracing::warn!(
                            "no ConnectInfo on request: every client shares one rate-limit \
                             bucket (serve with into_make_service_with_connect_info)"
                        );
                    });
                    IpAddr::V4(Ipv4Addr::UNSPECIFIED)
                },
                |c| c.0.ip(),
            );
        // Precedence is enforced here: only the winning credential is kept
        // (bearer, then session, then API key). An explicit `Authorization`
        // header names the credential the client means to use; the cookie
        // may just be riding along (the `/player` shell hands the player the
        // session JWT, which it sends as a bearer next to the cookie).
        let (session, bearer, api_key) = if bearer.is_some() {
            (None, bearer, None)
        } else if session.is_some() {
            (session, None, None)
        } else {
            (None, None, api_key)
        };
        Self {
            session,
            bearer,
            api_key,
            ip,
        }
    }
}

pub(crate) fn parse_bearer(value: &str) -> Option<String> {
    let rest = value
        .get(..6)
        .filter(|p| p.eq_ignore_ascii_case("bearer"))?;
    let rest = &value[rest.len()..];
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    let token = rest.trim_start_matches(char::is_whitespace);
    // `\s+` needs at least one whitespace character.
    if token.len() == rest.len() || token.is_empty() {
        return None;
    }
    Some(token.to_owned())
}

pub(crate) fn query_param(query: Option<&str>, name: &str) -> Option<String> {
    query?
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_owned())
        .filter(|v| !v.is_empty())
}

/// Why credentials were rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFailure {
    InvalidToken,
    TokenExpired,
    InvalidApiKey,
    RateLimited,
    /// The credentials could not be checked (a database error): a 500 in
    /// the kernel `ApiError` shape, never mistaken for a bad credential.
    Internal,
}

pub(crate) fn auth_response(status: StatusCode, error: &str, message: &str) -> Response {
    (status, Json(json!({ "error": error, "message": message }))).into_response()
}

impl IntoResponse for AuthFailure {
    fn into_response(self) -> Response {
        match self {
            Self::InvalidToken => auth_response(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "Invalid authentication token",
            ),
            Self::TokenExpired => auth_response(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "Your session has expired. Please log in again",
            ),
            Self::InvalidApiKey => {
                auth_response(StatusCode::UNAUTHORIZED, "Unauthorized", "Invalid API key")
            }
            Self::RateLimited => auth_response(
                StatusCode::TOO_MANY_REQUESTS,
                "Too Many Requests",
                "Rate limit exceeded",
            ),
            Self::Internal => crate::ApiError::new(
                mydia_core::error::ErrorKind::Internal,
                "internal",
                "credentials could not be checked",
            )
            .into_response(),
        }
    }
}

/// What a database API key may do on the Library API
/// ([`Authenticator::library_api_key`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryKey {
    /// An `admin`-permission key of an admin user.
    Admin {
        principal: Principal,
        key_id: uuid::Uuid,
    },
    /// A valid key without the `admin` permission, or whose owner is not an
    /// admin (403 `This key cannot use the Library API`).
    NotPermitted,
}

/// Resolves credentials to a principal. Implemented by the `accounts` slice
/// and registered in `Services` as `Arc<dyn Authenticator>`.
#[async_trait]
pub trait Authenticator: Send + Sync {
    /// Checks a database API key for `/api/library/graphql`
    /// (`MydiaWeb.Plugs.LibraryApiAuth`), with its own failure bucket per
    /// IP: [`AuthFailure::InvalidApiKey`] for a key that names nothing,
    /// [`AuthFailure::RateLimited`] once the IP is over the limit. The
    /// default refuses every key.
    async fn library_api_key(&self, _key: &str, _ip: IpAddr) -> Result<LibraryKey, AuthFailure> {
        Err(AuthFailure::InvalidApiKey)
    }

    /// `Ok(None)` means no credentials were presented; presented but invalid
    /// credentials are an `Err`.
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure>;

    /// Authenticates a calendar feed token: `Ok(None)` for an unknown token,
    /// [`AuthFailure::RateLimited`] once the IP is over the limit,
    /// [`AuthFailure::Internal`] when the token could not be checked.
    async fn calendar_feed(
        &self,
        token: &str,
        ip: IpAddr,
    ) -> Result<Option<Principal>, AuthFailure>;

    /// Authenticates a paired device's media token for `permission`
    /// (`MydiaWeb.Plugs.MediaAuth`). The principal has
    /// [`mydia_core::auth::AuthMethod::MediaToken`] and the device as
    /// `device_id`. Only the media extractors
    /// ([`crate::media_auth::MediaUser`]) call this.
    async fn media_token(
        &self,
        token: &str,
        permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure>;

    /// The credential fingerprint of a user's stored password
    /// (`MydiaWeb.PluginFrameToken.credential/1`), which a plugin frame token
    /// binds to: the first 16 lower-case hex characters of the SHA-256 of the
    /// stored password hash, or of the empty string when the account has no
    /// password. `Ok(None)` when the user does not exist,
    /// [`AuthFailure::Internal`] when the row could not be read. The default
    /// has no fingerprint.
    async fn credential_fingerprint(
        &self,
        _user_id: uuid::Uuid,
    ) -> Result<Option<String>, AuthFailure> {
        Ok(None)
    }

    /// The principal of `user_id` for a stream link whose token named it
    /// ([`mydia_core::auth::AuthMethod::StreamLink`]): `Ok(None)` when the
    /// user no longer exists, [`AuthFailure::Internal`] when it could not be
    /// loaded. The stream link route calls this on every request, so a
    /// deleted user or a new restriction applies at once.
    async fn stream_link(&self, user_id: uuid::Uuid) -> Result<Option<Principal>, AuthFailure>;
}

/// What the browser-facing player page needs to know about a signed-in user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionProfile {
    /// `None` for an account without a username (an OIDC user).
    pub username: Option<String>,
    /// The interface locale resolved for this request: the user's
    /// `interface_language` preference, else the browser's `Accept-Language`,
    /// else the instance default, else `en` (`Mydia.Locale.resolve/4`).
    pub locale: String,
}

/// User details and tokens for pages the server renders itself (the
/// player's `window.mydiaConfig`). Implemented by the `accounts` slice and
/// registered in `Services` as `Arc<dyn SessionProfiles>`.
#[async_trait]
pub trait SessionProfiles: Send + Sync {
    /// The user's profile, or `None` when the user no longer exists. The
    /// error is a message for the log.
    async fn profile(
        &self,
        user_id: uuid::Uuid,
        accept_language: Option<&str>,
    ) -> Result<Option<SessionProfile>, String>;

    /// A fresh session token for the user, for a request that did not come
    /// with a session cookie (`Guardian.create_token/1`).
    fn issue_session_token(&self, user_id: uuid::Uuid) -> String;
}

/// The outcome of authenticating this request, cached in its extensions.
#[derive(Clone)]
struct Resolved(Result<Option<Principal>, AuthFailure>);

/// Authenticates once per request: the first extractor runs the authenticator,
/// later extractors reuse the cached outcome.
pub(crate) async fn resolve(
    parts: &mut Parts,
    state: &AppState,
) -> Result<Option<Principal>, AuthFailure> {
    if let Some(Resolved(r)) = parts.extensions.get::<Resolved>() {
        return r.clone();
    }
    let result = match state.services.get::<dyn Authenticator>() {
        Some(auth) => auth.authenticate(&Credentials::from_parts(parts)).await,
        None => Ok(None),
    };
    parts.extensions.insert(Resolved(result.clone()));
    result
}

/// Why an extractor refused the request.
#[derive(Debug, Clone, Copy)]
pub enum AuthRejection {
    Failure(AuthFailure),
    Unauthorized,
    Forbidden,
    MissingCsrf,
}

impl IntoResponse for AuthRejection {
    fn into_response(self) -> Response {
        match self {
            Self::Failure(f) => f.into_response(),
            Self::Unauthorized => auth_response(
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
                "You must be logged in to access this resource",
            ),
            Self::MissingCsrf => {
                auth_response(StatusCode::FORBIDDEN, "Forbidden", "Missing CSRF header")
            }
            Self::Forbidden => auth_response(
                StatusCode::FORBIDDEN,
                "Forbidden",
                "You do not have permission to access this resource",
            ),
        }
    }
}

/// The caller if authenticated. Invalid credentials still reject.
#[derive(Debug, Clone)]
pub struct MaybeUser(pub Option<Principal>);

impl<S> FromRequestParts<S> for MaybeUser
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = AuthRejection;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let state = AppState::from_ref(state);
        let principal = resolve(parts, &state)
            .await
            .map_err(AuthRejection::Failure)?;
        if let Some(p) = &principal
            && !crate::csrf::passes(parts, p)
        {
            return Err(AuthRejection::MissingCsrf);
        }
        Ok(MaybeUser(principal))
    }
}

/// The authenticated caller; 401 when anonymous.
#[derive(Debug, Clone)]
pub struct CurrentUser(pub Principal);

impl<S> FromRequestParts<S> for CurrentUser
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = AuthRejection;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        MaybeUser::from_request_parts(parts, state)
            .await?
            .0
            .map(CurrentUser)
            .ok_or(AuthRejection::Unauthorized)
    }
}

/// The authenticated caller with at least a role: `R` is 0 guest, 1
/// readonly, 2 user, 3 admin. 401 when anonymous, 403 when below.
#[derive(Debug, Clone)]
pub struct AtLeast<const R: u8>(pub Principal);

pub type AdminUser = AtLeast<3>;
pub type EditorUser = AtLeast<2>;

const fn role_for(level: u8) -> Role {
    match level {
        0 => Role::Guest,
        1 => Role::Readonly,
        2 => Role::User,
        _ => Role::Admin,
    }
}

impl<S, const R: u8> FromRequestParts<S> for AtLeast<R>
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = AuthRejection;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let CurrentUser(p) = CurrentUser::from_request_parts(parts, state).await?;
        if p.at_least(role_for(R)) {
            Ok(AtLeast(p))
        } else {
            Err(AuthRejection::Forbidden)
        }
    }
}
