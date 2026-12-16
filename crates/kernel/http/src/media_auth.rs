//! Media-token authentication for the player's stream and download routes
//! (`MydiaWeb.Plugs.MediaAuth` in the `:media_api_auth` and
//! `:media_download_auth` pipelines).
//!
//! A paired device holds a media token: a Guardian JWT with
//! `typ = "media_access"`, `sub` = the device and a `permissions` list. Only
//! the extractors here accept one; [`crate::auth::MaybeUser`],
//! [`crate::auth::CurrentUser`] and [`crate::auth::AtLeast`] never do, so a
//! media token cannot reach GraphQL, playback, admin or any other route.

use axum::extract::{FromRef, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use mydia_core::auth::{MediaPermission, Principal};

use crate::AppState;
use crate::auth::{
    AuthFailure, AuthRejection, Authenticator, auth_response, parse_bearer, query_param, resolve,
};

/// Why a media token was refused. The responses are `MediaAuth`'s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAuthFailure {
    /// Malformed, badly signed or not a media token: 401 `Invalid token`.
    Invalid,
    /// No such device for the token's user (deleted, or gone with its
    /// user): 401 `Invalid device`.
    InvalidDevice,
    /// Past `exp`: 401 `Token expired`.
    Expired,
    /// Remote access is off (or no device directory is registered), checked
    /// before the token is read: 403.
    RemoteAccessDisabled,
    /// The token lacks the route's permission: 403 `Insufficient permissions`.
    InsufficientPermissions,
    /// The device is revoked: 403 `Device access revoked`.
    DeviceRevoked,
    /// The token could not be checked (a database error): a 500 in the
    /// kernel `ApiError` shape, as [`AuthFailure::Internal`].
    Internal,
}

impl IntoResponse for MediaAuthFailure {
    fn into_response(self) -> Response {
        let (status, error, message) = match self {
            Self::Invalid => (StatusCode::UNAUTHORIZED, "Unauthorized", "Invalid token"),
            Self::Expired => (StatusCode::UNAUTHORIZED, "Unauthorized", "Token expired"),
            Self::InvalidDevice => (StatusCode::UNAUTHORIZED, "Unauthorized", "Invalid device"),
            Self::RemoteAccessDisabled => (
                StatusCode::FORBIDDEN,
                "Forbidden",
                "Remote access is disabled on this server",
            ),
            Self::InsufficientPermissions => (
                StatusCode::FORBIDDEN,
                "Forbidden",
                "Insufficient permissions",
            ),
            Self::DeviceRevoked => (StatusCode::FORBIDDEN, "Forbidden", "Device access revoked"),
            Self::Internal => return AuthFailure::Internal.into_response(),
        };
        auth_response(status, error, message)
    }
}

/// Why a media extractor refused the request.
#[derive(Debug, Clone, Copy)]
pub enum MediaRejection {
    /// The regular credentials failed, or there were none.
    Auth(AuthRejection),
    /// The media token was refused.
    Media(MediaAuthFailure),
}

impl IntoResponse for MediaRejection {
    fn into_response(self) -> Response {
        match self {
            Self::Auth(rejection) => rejection.into_response(),
            Self::Media(failure) => failure.into_response(),
        }
    }
}

/// The caller of a media route: a signed-in user, or a paired device's media
/// token carrying the permission `P` (0 stream, 1 download, 2 thumbnails).
///
/// - Regular credentials (bearer access token, session, API key) win: when
///   they authenticate, no media token is looked at, and the session's CSRF
///   rule applies as in the other extractors.
/// - Otherwise the media token is the `Authorization: Bearer` value (one that
///   failed as an access token), else the `?token=` query parameter.
///   Media-token requests are CSRF-exempt.
/// - With neither, the request is the Elixir 401 (or the regular credential's
///   own failure). An invalid API key or a rate limit is returned as is,
///   without trying a media token.
#[derive(Debug, Clone)]
pub struct MediaUser<const P: u8>(pub Principal);

/// Stream, HLS and subtitle routes (permission `stream`).
pub type StreamUser = MediaUser<0>;
/// The offline-download file route (permission `download`).
pub type DownloadUser = MediaUser<1>;

const fn permission_for(level: u8) -> MediaPermission {
    match level {
        0 => MediaPermission::Stream,
        1 => MediaPermission::Download,
        _ => MediaPermission::Thumbnails,
    }
}

/// `MediaAuth.extract_token/1`: the bearer value, else a non-empty `token`
/// query parameter.
fn media_token(parts: &Parts) -> Option<String> {
    parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_bearer)
        .or_else(|| query_param(parts.uri.query(), "token"))
}

impl<S, const P: u8> FromRequestParts<S> for MediaUser<P>
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = MediaRejection;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let state = AppState::from_ref(state);
        let failure = match resolve(parts, &state).await {
            Ok(Some(principal)) => {
                if !crate::csrf::passes(parts, &principal) {
                    return Err(MediaRejection::Auth(AuthRejection::MissingCsrf));
                }
                return Ok(MediaUser(principal));
            }
            Ok(None) => None,
            // A JWT that is not a valid access token may be a media token.
            Err(f @ (AuthFailure::InvalidToken | AuthFailure::TokenExpired)) => Some(f),
            Err(f) => return Err(MediaRejection::Auth(AuthRejection::Failure(f))),
        };
        let unauthenticated = || {
            MediaRejection::Auth(
                failure.map_or(AuthRejection::Unauthorized, AuthRejection::Failure),
            )
        };
        let Some(token) = media_token(parts) else {
            return Err(unauthenticated());
        };
        let Some(auth) = state.services.get::<dyn Authenticator>() else {
            return Err(unauthenticated());
        };
        auth.media_token(&token, permission_for(P))
            .await
            .map(MediaUser)
            .map_err(MediaRejection::Media)
    }
}
