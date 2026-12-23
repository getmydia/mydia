//! REST for "Find file on disk".

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use mydia_core::error::Classify as _;
use mydia_http::auth::{AtLeast, EditorUser};
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use super::super::api::jobs_for;
use super::{AttachError, FileScan, FileSuggestion, SuggestedEpisode, SuggestionReasons};
use crate::api::{library, parse_id};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/items/{id}/file-suggestions", get(suggest))
        .route("/items/{id}/file-suggestions/scan", post(scan))
        .route("/items/{id}/file-suggestions/attach", post(attach))
}

#[derive(OpenApi)]
#[openapi(
    paths(suggest, scan, attach),
    components(schemas(
        FileSuggestions,
        FileSuggestion,
        SuggestionReasons,
        SuggestedEpisode,
        FileScanBody,
        FileScans,
        FileScan,
        AttachFileBody,
        AttachedFile
    ))
)]
pub(crate) struct Doc;

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct SuggestParams {
    /// The episode to find a file for; without one, the movie.
    episode_id: Option<Uuid>,
    /// Lists every file whose path contains this.
    q: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryFileSuggestions)]
pub(crate) struct FileSuggestions {
    files: Vec<FileSuggestion>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryFileScanBody)]
pub(crate) struct FileScanBody {
    episode_id: Option<Uuid>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryFileScans)]
pub(crate) struct FileScans {
    scans: Vec<FileScan>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryAttachFileBody)]
pub(crate) struct AttachFileBody {
    candidate_id: Uuid,
    episode_id: Option<Uuid>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryAttachedFile)]
pub(crate) struct AttachedFile {
    media_file_id: Uuid,
    name: String,
}

fn failure(error: AttachError) -> ApiError {
    let code = match error {
        AttachError::Taken => "taken",
        AttachError::Queued => "queued",
        AttachError::WrongKind => "wrong_kind",
        AttachError::FileMissing => "file_missing",
        AttachError::LibraryMissing => "library_missing",
        AttachError::Failed(_) => "attach_failed",
        AttachError::Library(_) => return error.into(),
    };
    ApiError::new(error.kind(), code, error.to_string())
}

/// The files no item owns that may be a movie's or an episode's, the
/// likeliest first.
#[utoipa::path(
    get,
    path = "/items/{id}/file-suggestions",
    operation_id = "library_list_file_suggestions",
    tag = "library",
    params(("id" = String, Path, description = "Media item id"), SuggestParams),
    responses(
        (status = 200, description = "At most 25 files", body = FileSuggestions),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item or episode, or hidden from the caller"),
        (status = 422, description = "A show without an episode")
    )
)]
pub(crate) async fn suggest(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Query(params): Query<SuggestParams>,
) -> Result<Json<FileSuggestions>, ApiError> {
    let library = library(&state);
    let target = library
        .file_target(&p, parse_id(&id)?, params.episode_id)
        .await?;
    let files = library.suggest_files(&target, params.q.as_deref()).await?;
    Ok(Json(FileSuggestions { files }))
}

/// Looks for new files in every library that could hold the item's.
#[utoipa::path(
    post,
    path = "/items/{id}/file-suggestions/scan",
    operation_id = "library_scan_file_suggestions",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    request_body = FileScanBody,
    responses(
        (status = 200, description = "The import runs to wait for", body = FileScans),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item or episode, or hidden from the caller"),
        (status = 422, description = "A show without an episode")
    )
)]
pub(crate) async fn scan(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(body): Json<FileScanBody>,
) -> Result<Json<FileScans>, ApiError> {
    let library = library(&state);
    let target = library
        .file_target(&p, parse_id(&id)?, body.episode_id)
        .await?;
    let scans = library
        .scan_for_files(&p, &target, &jobs_for(&state))
        .await?;
    Ok(Json(FileScans { scans }))
}

/// Makes a suggested file the movie's or the episode's.
#[utoipa::path(
    post,
    path = "/items/{id}/file-suggestions/attach",
    operation_id = "library_attach_file_suggestion",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    request_body = AttachFileBody,
    responses(
        (status = 200, description = "Attached", body = AttachedFile),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item or episode, `file_missing` or `library_missing`"),
        (status = 409, description = "`taken` or `queued`"),
        (status = 422, description = "`wrong_kind`, or a show without an episode"),
        (status = 503, description = "`attach_failed`")
    )
)]
pub(crate) async fn attach(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(body): Json<AttachFileBody>,
) -> Result<Json<AttachedFile>, ApiError> {
    let library = library(&state);
    let target = library
        .file_target(&p, parse_id(&id)?, body.episode_id)
        .await?;
    let file = library
        .attach_file(&p, &target, body.candidate_id)
        .await
        .map_err(failure)?;
    let path = file.relative_path.unwrap_or_default();
    Ok(Json(AttachedFile {
        media_file_id: file.id.0,
        name: path.rsplit('/').next().unwrap_or_default().to_owned(),
    }))
}
