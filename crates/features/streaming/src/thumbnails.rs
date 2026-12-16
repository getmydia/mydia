//! Trickplay files (`ThumbnailController`): the `WebVTT` cue file and the
//! sprite sheet of a media file, for the player's seek preview. Thin: the
//! file's visibility and location come from [`Library::trickplay_file`], so
//! a hidden file is the same 404 as a missing one.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use mydia_core::auth::Principal;
use mydia_http::AppState;
use mydia_http::auth::CurrentUser;
use mydia_library::{Library, LibraryError, Trickplay};
use utoipa::OpenApi;
use uuid::Uuid;

use crate::direct;

/// The thumbnail routes, with full paths.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/media/{id}/thumbnails.vtt", get(show_vtt))
        .route("/api/v1/media/{id}/thumbnails.jpg", get(show_sprite))
}

#[derive(OpenApi)]
#[openapi(
    paths(show_vtt, show_sprite),
    tags((name = "thumbnails", description = "Elixir trickplay API"))
)]
pub(crate) struct Doc;

fn not_found(message: &str) -> Response {
    direct::error(StatusCode::NOT_FOUND, message)
}

async fn serve(state: &AppState, p: &Principal, id: &str, kind: Trickplay) -> Response {
    let Ok(id) = Uuid::parse_str(id) else {
        return not_found("Media file not found");
    };
    let path = match Library::from_state(state).trickplay_file(p, id, kind).await {
        Ok(Some(path)) => path,
        Ok(None) => return not_found("No thumbnails available for this file"),
        Err(LibraryError::NotFound) => return not_found("Media file not found"),
        Err(error) => return mydia_http::ApiError::from(error).into_response(),
    };
    let (missing, content_type) = match kind {
        Trickplay::Vtt => ("VTT file not found on disk", "text/vtt; charset=utf-8"),
        Trickplay::Sprite => ("Sprite file not found on disk", "image/jpeg; charset=utf-8"),
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => (
            [
                (header::CACHE_CONTROL, "public, max-age=31536000"),
                (header::CONTENT_TYPE, content_type),
            ],
            bytes,
        )
            .into_response(),
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(file = %id, %error, "could not read a trickplay file");
            }
            not_found(missing)
        }
    }
}

/// The `WebVTT` file mapping timestamps to sprite coordinates.
#[utoipa::path(
    get,
    path = "/api/v1/media/{id}/thumbnails.vtt",
    operation_id = "streaming_get_thumbnails_vtt",
    tag = "thumbnails",
    params(("id" = String, Path, description = "Media file id")),
    responses(
        (status = 200, description = "WebVTT, cached for a year", content_type = "text/vtt"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`{\"error\": ...}`: no such or hidden file, no thumbnails, or the file is gone")
    )
)]
pub(crate) async fn show_vtt(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Response {
    serve(&state, &p, &id, Trickplay::Vtt).await
}

/// The sprite sheet the VTT's cues point into.
#[utoipa::path(
    get,
    path = "/api/v1/media/{id}/thumbnails.jpg",
    operation_id = "streaming_get_thumbnails_sprite",
    tag = "thumbnails",
    params(("id" = String, Path, description = "Media file id")),
    responses(
        (status = 200, description = "JPEG, cached for a year", content_type = "image/jpeg"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`{\"error\": ...}`: no such or hidden file, no thumbnails, or the file is gone")
    )
)]
pub(crate) async fn show_sprite(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Response {
    serve(&state, &p, &id, Trickplay::Sprite).await
}
