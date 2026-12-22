//! Transcodes made ahead of time from the detail page's file menu
//! (`MediaLive.Show.FileEvents.pre_transcode/2`). They are the same shared
//! jobs the offline download routes make, for a chosen file instead of a
//! title's first one; `DELETE /api/v1/download/job/{job_id}` cancels one.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use mydia_http::auth::CurrentUser;
use mydia_http::{ApiError, AppState};
use mydia_library::{FileRef, Library};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use super::{DownloadError, jobs};
use crate::entities::transcode_jobs;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/items/{id}/transcodes", get(list_transcodes))
        .route("/files/{id}/transcodes", post(start_transcode))
}

#[derive(OpenApi)]
#[openapi(
    paths(list_transcodes, start_transcode),
    components(schemas(Transcodes, Transcode, TranscodeBody, TranscodeResolution))
)]
pub(crate) struct Doc;

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Transcodes {
    transcodes: Vec<Transcode>,
}

/// A file made ready to play at a lower resolution.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Transcode {
    job_id: Uuid,
    media_file_id: Uuid,
    /// `1080p`, `720p` or `480p`.
    resolution: String,
    /// `pending`, `transcoding`, `ready` or `failed`.
    status: String,
    /// 0 to 1.
    progress: f64,
}

impl From<transcode_jobs::Model> for Transcode {
    fn from(job: transcode_jobs::Model) -> Self {
        Self {
            job_id: job.id.0,
            media_file_id: job.media_file_id.0,
            resolution: job.resolution,
            status: job.status,
            progress: job.progress.map_or(0.0, |p| p.0),
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct TranscodeBody {
    resolution: TranscodeResolution,
}

#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
pub(crate) enum TranscodeResolution {
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "720p")]
    P720,
    #[serde(rename = "480p")]
    P480,
}

impl TranscodeResolution {
    fn as_str(self) -> &'static str {
        match self {
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::P480 => "480p",
        }
    }
}

fn parse_id(id: &str) -> Result<Uuid, DownloadError> {
    Uuid::parse_str(id).map_err(|_| DownloadError::NotFound)
}

/// The transcodes of an item's files, those of its episodes included.
#[utoipa::path(
    get,
    path = "/items/{id}/transcodes",
    operation_id = "streaming_list_item_transcodes",
    tag = "streaming",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "The transcodes", body = Transcodes),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn list_transcodes(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<Transcodes>, ApiError> {
    let library = Library::from_state(&state);
    let item = library.item_for(&p, parse_id(&id)?).await?;
    let files = library.file_ids_of(item.id.0).await?;
    let transcodes = jobs(&state)?
        .transcodes_of(&files)
        .await
        .map_err(DownloadError::from)?;
    Ok(Json(Transcodes {
        transcodes: transcodes.into_iter().map(Transcode::from).collect(),
    }))
}

/// Starts transcoding a file, unless it is already made or being made.
#[utoipa::path(
    post,
    path = "/files/{id}/transcodes",
    operation_id = "streaming_start_transcode",
    tag = "streaming",
    params(("id" = String, Path, description = "Media file id")),
    request_body = TranscodeBody,
    responses(
        (status = 200, description = "The transcode", body = Transcode),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "No such file, hidden from the caller, or not on disk")
    )
)]
pub(crate) async fn start_transcode(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<TranscodeBody>,
) -> Result<Json<Transcode>, ApiError> {
    let file = Library::from_state(&state)
        .playable_file(&p, FileRef::File(parse_id(&id)?))
        .await?;
    let job = jobs(&state)?
        .prepare(&file, body.resolution.as_str())
        .await
        .map_err(DownloadError::from)?;
    Ok(Json(job.into()))
}
