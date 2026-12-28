//! The player subtitle routes (`Api.Player.V1.SubtitleController`), under
//! `/api/player/v1/subtitles`. Thin: files come from `Library::playable_file`
//! (a hidden file is the same 404 as a missing one), bodies from
//! [`Subtitles::deliver`].
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use mydia_core::auth::Principal;
use mydia_http::media_auth::{MediaUser, StreamUser};
use mydia_http::{ApiError, AppState};
use mydia_library::{FileRef, Library, LibraryError, PlayableFile};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::Subtitles;
use crate::error::SubtitlesError;
use crate::format::Fmt;
use crate::tracks::{Track, TrackId};

pub(crate) fn legacy_routes() -> Router<AppState> {
    Router::new()
        .route("/api/player/v1/subtitles/{type}/{id}", get(list_tracks))
        .route(
            "/api/player/v1/subtitles/{type}/{id}/{track}",
            get(get_track),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(list_tracks, get_track),
    components(schemas(TrackList)),
    tags((name = "player-subtitles", description = "Player subtitle delivery"))
)]
pub(crate) struct LegacyDoc;

/// `{"data": [...]}`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TrackList {
    pub(crate) data: Vec<Track>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub(crate) struct FormatParams {
    /// `srt` (default), `ass` or `vtt`.
    format: Option<String>,
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// Resolves what the URL names, with Elixir's error bodies.
async fn resolve(
    state: &AppState,
    p: &Principal,
    kind: &str,
    id: &str,
) -> Result<PlayableFile, Response> {
    let make: fn(Uuid) -> FileRef = match kind {
        "movie" => FileRef::Movie,
        "episode" => FileRef::Episode,
        // An extra is not a subtitle source: Elixir reads `MediaFile.versions/0`.
        "file" => FileRef::Version,
        _ => {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "Invalid type. Use 'movie', 'episode', or 'file'",
            ));
        }
    };
    let Ok(id) = Uuid::parse_str(id) else {
        return Err(error(StatusCode::NOT_FOUND, "Media not found"));
    };
    match Library::from_state(state).playable_file(p, make(id)).await {
        Ok(file) => Ok(file),
        Err(LibraryError::NotFound) => Err(error(StatusCode::NOT_FOUND, "Media not found")),
        Err(LibraryError::NoFiles) => Err(error(StatusCode::NOT_FOUND, "No media files available")),
        Err(err) => Err(ApiError::from(err).into_response()),
    }
}

/// Lists the tracks of a movie's, an episode's or a file's best file.
#[utoipa::path(
    get,
    path = "/api/player/v1/subtitles/{type}/{id}",
    operation_id = "subtitles_player_list_tracks",
    tag = "player-subtitles",
    params(
        ("type" = String, Path, description = "`movie`, `episode` or `file`"),
        ("id" = String, Path, description = "Media item, episode or media file id")
    ),
    responses(
        (status = 200, description = "Embedded tracks, then sidecars", body = TrackList),
        (status = 400, description = "`{\"error\": ...}`: unknown type"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 404, description = "`{\"error\": ...}`: no such media, hidden, or no files")
    )
)]
pub(crate) async fn list_tracks(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path((kind, id)): Path<(String, String)>,
) -> Response {
    let file = match resolve(&state, &p, &kind, &id).await {
        Ok(file) => file,
        Err(response) => return response,
    };
    match Subtitles::from_state(&state).try_tracks(&file).await {
        Ok(data) => Json(TrackList { data }).into_response(),
        Err(err) => {
            tracing::error!(%err, file_id = %file.id, "failed to list subtitle tracks");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to list subtitle tracks",
            )
        }
    }
}

/// A track's body in the requested format, shifted by its stored offset.
#[utoipa::path(
    get,
    path = "/api/player/v1/subtitles/{type}/{id}/{track}",
    operation_id = "subtitles_player_get_track",
    tag = "player-subtitles",
    params(
        ("type" = String, Path, description = "`movie`, `episode` or `file`"),
        ("id" = String, Path, description = "Media item, episode or media file id"),
        ("track" = String, Path, description = "Stream index (embedded) or subtitle id (sidecar)"),
        FormatParams
    ),
    responses(
        (status = 200, description = "The subtitle text", content_type = "text/plain"),
        (status = 400, description = "`{\"error\", \"requested\", \"supported\"}`: unsupported format"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 403, description = "The sidecar belongs to another file"),
        (status = 404, description = "`{\"error\": ...}`: no such media, track or file"),
        (status = 415, description = "An image track cannot become text"),
        (status = 500, description = "Extraction failed")
    )
)]
pub(crate) async fn get_track(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path((kind, id, track)): Path<(String, String, String)>,
    Query(params): Query<FormatParams>,
) -> Response {
    let file = match resolve(&state, &p, &kind, &id).await {
        Ok(file) => file,
        Err(response) => return response,
    };
    let requested = params.format.as_deref().unwrap_or("srt");
    let Ok(format) = Fmt::parse(requested) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "Unsupported subtitle format",
                "requested": requested,
                "supported": Fmt::SUPPORTED,
            })),
        )
            .into_response();
    };
    match Subtitles::from_state(&state)
        .deliver(&file, &track, format)
        .await
    {
        Ok(body) => body_response(body, &track, format),
        Err(err) => failure(&err, &file, &track),
    }
}

fn body_response(body: String, track: &str, format: Fmt) -> Response {
    let content_type = if format == Fmt::Vtt {
        "text/vtt; charset=utf-8"
    } else {
        "text/plain; charset=utf-8"
    };
    // The track parsed, or `deliver` would have failed.
    let name = TrackId::parse(track).map_or_else(String::new, |t| t.to_string());
    let disposition = format!("inline; filename=\"subtitle-{name}.{}\"", format.as_str());
    let mut response = body.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

fn failure(err: &SubtitlesError, file: &PlayableFile, track: &str) -> Response {
    let (status, message) = match err {
        SubtitlesError::ImageSubtitle => (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Image-based subtitles cannot be converted to text",
        ),
        SubtitlesError::SubtitleNotFound => (StatusCode::NOT_FOUND, "Subtitle track not found"),
        SubtitlesError::FileNotFound => (StatusCode::NOT_FOUND, "Subtitle file not found on disk"),
        SubtitlesError::Unauthorized => (StatusCode::FORBIDDEN, "Unauthorized access to subtitle"),
        SubtitlesError::MediaFileNotFound => {
            (StatusCode::NOT_FOUND, "Media file not found on disk")
        }
        SubtitlesError::UnsupportedFormat(_)
        | SubtitlesError::Invalid(_)
        | SubtitlesError::NotFound(_)
        | SubtitlesError::Internal(_)
        | SubtitlesError::Extraction(_)
        | SubtitlesError::Db(_)
        | SubtitlesError::Io(_) => {
            tracing::error!(%err, file_id = %file.id, track, "failed to deliver subtitle");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to extract subtitle track",
            )
        }
    };
    error(status, message)
}
