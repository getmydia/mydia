//! The signed-in user (`/me`, `/me/password`, `/me/preferences`,
//! `/me/calendar-feed`).

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse as _, Response};
use mydia_config::ServerConfig;
use mydia_http::auth::CurrentUser;
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;

use super::{Auth, ErrorBody, UserBody, public_origin};
use crate::authn::LoginError;
use crate::{AccountsError, ProfileUpdate};

/// The signed-in user.
#[utoipa::path(
    get,
    path = "/me",
    operation_id = "accounts_get_me",
    tag = "accounts",
    responses(
        (status = 200, description = "The signed-in user", body = UserBody),
        (status = 401, description = "Not signed in"),
    )
)]
pub(crate) async fn show(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
) -> Result<Json<UserBody>, ApiError> {
    Ok(Json(UserBody::load(auth.accounts(), p.user_id).await?))
}

/// Profile fields; an absent field is left unchanged, a blank one cleared.
#[derive(Deserialize, ToSchema)]
pub(crate) struct ProfileRequest {
    display_name: Option<String>,
    avatar_url: Option<String>,
}

/// Updates the signed-in user's display name and avatar URL.
#[utoipa::path(
    patch,
    path = "/me",
    operation_id = "accounts_update_me",
    tag = "accounts",
    request_body = ProfileRequest,
    responses(
        (status = 200, description = "The updated user", body = UserBody),
        (status = 422, description = "Invalid input", body = ErrorBody),
    )
)]
pub(crate) async fn update(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Json(body): Json<ProfileRequest>,
) -> Result<Json<UserBody>, ApiError> {
    let accounts = auth.accounts();
    accounts
        .update_profile(
            p.user_id,
            ProfileUpdate {
                display_name: body.display_name,
                avatar_url: body.avatar_url,
            },
        )
        .await?;
    Ok(Json(UserBody::load(accounts, p.user_id).await?))
}

/// The raw bytes of an image file.
#[derive(ToSchema)]
#[schema(value_type = String, format = Binary)]
#[expect(dead_code, reason = "documents the request body")]
pub(crate) struct ImageFile(Vec<u8>);

/// Stores an uploaded image (JPG, PNG, WebP or GIF, at most 5 MB) as the
/// signed-in user's avatar.
#[utoipa::path(
    put,
    path = "/me/avatar",
    operation_id = "accounts_upload_avatar",
    tag = "accounts",
    request_body(content = ImageFile, content_type = "application/octet-stream", description = "The image file"),
    responses(
        (status = 200, description = "The updated user", body = UserBody),
        (status = 422, description = "Too large, or not an accepted image", body = ErrorBody),
    )
)]
pub(crate) async fn upload_avatar(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<UserBody>, ApiError> {
    let accounts = auth.accounts();
    let bytes = body.map_err(|_| AccountsError::invalid("", crate::avatar::TOO_LARGE))?;
    accounts.store_avatar(p.user_id, &bytes).await?;
    Ok(Json(UserBody::load(accounts, p.user_id).await?))
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct PasswordRequest {
    current_password: String,
    password: String,
    password_confirmation: String,
}

/// Changes the signed-in user's password.
#[utoipa::path(
    post,
    path = "/me/password",
    operation_id = "accounts_change_password",
    tag = "accounts",
    request_body = PasswordRequest,
    responses(
        (status = 204, description = "Password changed"),
        (status = 422, description = "Wrong current password or invalid new one", body = ErrorBody),
        (status = 429, description = "Too many attempts", body = ErrorBody),
    )
)]
pub(crate) async fn change_password(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Json(body): Json<PasswordRequest>,
) -> Response {
    let accounts = auth.accounts();
    let user = match accounts.get_user(p.user_id).await {
        Ok(Some(user)) => user,
        Ok(None) => return ApiError::from(AccountsError::NotFound).into_response(),
        Err(error) => return ApiError::from(error).into_response(),
    };
    // Counted like a sign-in, so a borrowed session cannot be used to guess
    // the current password (Elixir has no limit here).
    if !auth.reserve_profile_attempt(p.user_id, user.username.as_deref()) {
        return LoginError::RateLimited.into_response();
    }
    match accounts
        .change_own_password(
            p.user_id,
            &body.current_password,
            &body.password,
            &body.password_confirmation,
        )
        .await
    {
        Ok(()) => {
            auth.reset_profile_attempt(p.user_id, user.username.as_deref());
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => ApiError::from(error).into_response(),
    }
}

/// Merges a delta into the signed-in user's preferences; returns the merged
/// map over the defaults.
#[utoipa::path(
    patch,
    path = "/me/preferences",
    operation_id = "accounts_update_preferences",
    tag = "accounts",
    request_body(content = HashMap<String, serde_json::Value>, description = "Keys to change"),
    responses(
        (status = 200, description = "The merged preferences", body = HashMap<String, serde_json::Value>),
        (status = 422, description = "Invalid value", body = ErrorBody),
    )
)]
pub(crate) async fn update_preferences(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Json(delta): Json<Map<String, Value>>,
) -> Result<Json<Map<String, Value>>, ApiError> {
    Ok(Json(
        auth.accounts().update_preferences(p.user_id, delta).await?,
    ))
}

#[derive(Serialize, ToSchema)]
pub(crate) struct FeedStatus {
    enabled: bool,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct FeedUrl {
    /// The feed URL, shown once.
    url: String,
}

/// Whether the signed-in user has a calendar feed URL.
#[utoipa::path(
    get,
    path = "/me/calendar-feed",
    operation_id = "accounts_feed_status",
    tag = "accounts",
    responses((status = 200, description = "Feed status", body = FeedStatus))
)]
pub(crate) async fn feed_status(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
) -> Result<Json<FeedStatus>, ApiError> {
    Ok(Json(FeedStatus {
        enabled: auth.accounts().calendar_feed_enabled(p.user_id).await?,
    }))
}

/// Issues a calendar feed URL only if the user has none. A tab opened before
/// the feed was turned on elsewhere still offers this, and must not revoke the
/// link a calendar already uses.
#[utoipa::path(
    put,
    path = "/me/calendar-feed",
    operation_id = "accounts_feed_create",
    tag = "accounts",
    responses(
        (status = 200, description = "The new feed URL", body = FeedUrl),
        (status = 409, description = "A feed URL exists; it still works", body = ErrorBody)
    )
)]
pub(crate) async fn feed_create(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<FeedUrl>, ApiError> {
    let token = auth.accounts().create_calendar_feed(p.user_id).await?;
    Ok(Json(feed_url(&state, &headers, &uri, &token)))
}

/// Issues a new calendar feed URL, revoking any previous one.
#[utoipa::path(
    post,
    path = "/me/calendar-feed",
    operation_id = "accounts_feed_rotate",
    tag = "accounts",
    responses((status = 200, description = "The new feed URL", body = FeedUrl))
)]
pub(crate) async fn feed_rotate(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<FeedUrl>, ApiError> {
    let token = auth.accounts().rotate_calendar_feed(p.user_id).await?;
    Ok(Json(feed_url(&state, &headers, &uri, &token)))
}

fn feed_url(state: &AppState, headers: &HeaderMap, uri: &Uri, token: &str) -> FeedUrl {
    let server = state
        .config
        .current()
        .section::<ServerConfig>()
        .unwrap_or_default();
    let origin = mydia_http::request_origin(uri, headers).unwrap_or_else(|| public_origin(&server));
    FeedUrl {
        url: format!("{origin}/calendar/feed/{token}.ics"),
    }
}

/// Revokes the signed-in user's calendar feed URL.
#[utoipa::path(
    delete,
    path = "/me/calendar-feed",
    operation_id = "accounts_feed_revoke",
    tag = "accounts",
    responses((status = 204, description = "Feed disabled"))
)]
pub(crate) async fn feed_revoke(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
) -> Result<StatusCode, ApiError> {
    auth.accounts().revoke_calendar_feed(p.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use mydia_config::ServerConfig;

    use crate::api::public_origin;

    #[test]
    fn origin_omits_default_ports() {
        let mut s = ServerConfig::default();
        assert_eq!(public_origin(&s), "http://localhost:4000");
        s.port = 80;
        assert_eq!(public_origin(&s), "http://localhost");
        s.url_scheme = "https".to_owned();
        s.port = 4000;
        s.url_host = "media.example".to_owned();
        assert_eq!(public_origin(&s), "https://media.example");
    }
}
