//! The signed-in user (`/me`, `/me/password`, `/me/preferences`,
//! `/me/calendar-feed`).

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use mydia_config::ServerConfig;
use mydia_http::auth::CurrentUser;
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;

use super::{Auth, ErrorBody, UserBody};
use crate::ProfileUpdate;

/// The signed-in user.
#[utoipa::path(
    get,
    path = "/me",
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
    tag = "accounts",
    request_body = PasswordRequest,
    responses(
        (status = 204, description = "Password changed"),
        (status = 422, description = "Wrong current password or invalid new one", body = ErrorBody),
    )
)]
pub(crate) async fn change_password(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Json(body): Json<PasswordRequest>,
) -> Result<StatusCode, ApiError> {
    auth.accounts()
        .change_own_password(
            p.user_id,
            &body.current_password,
            &body.password,
            &body.password_confirmation,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Merges a delta into the signed-in user's preferences; returns the merged
/// map over the defaults.
#[utoipa::path(
    patch,
    path = "/me/preferences",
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

/// `{url_scheme}://{url_host}[:port]`: the port is left out for `https`
/// (Elixir's production endpoint URL is port 443) and for `http` on 80.
fn public_origin(server: &ServerConfig) -> String {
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

/// Issues a new calendar feed URL, revoking any previous one.
#[utoipa::path(
    post,
    path = "/me/calendar-feed",
    tag = "accounts",
    responses((status = 200, description = "The new feed URL", body = FeedUrl))
)]
pub(crate) async fn feed_rotate(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
) -> Result<Json<FeedUrl>, ApiError> {
    let token = auth.accounts().rotate_calendar_feed(p.user_id).await?;
    let server = state
        .config
        .current()
        .section::<ServerConfig>()
        .unwrap_or_default();
    Ok(Json(FeedUrl {
        url: format!("{}/calendar/feed/{token}.ics", public_origin(&server)),
    }))
}

/// Revokes the signed-in user's calendar feed URL.
#[utoipa::path(
    delete,
    path = "/me/calendar-feed",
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

    use super::public_origin;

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
