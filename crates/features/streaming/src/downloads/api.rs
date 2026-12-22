//! The Elixir download routes (`DownloadController`), thin over the service
//! API in the parent module. Options, prepare, status and cancel take a
//! signed-in user ([`CurrentUser`]: session, bearer or API key, never a
//! media token). Fetching the finished file is the one route a media token
//! with `download` may also open ([`DownloadUser`]), because a native OS
//! download manager fetches that URL directly.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use mydia_http::AppState;
use mydia_http::auth::CurrentUser;
use mydia_http::media_auth::DownloadUser;
use mydia_media::range::{self, RangeSpec};
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::{OpenApi, ToSchema};

use super::{DownloadError, DownloadOption, JobInfo};
use crate::direct;

/// The download routes, with full paths.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/download/{content_type}/{id}/options", get(options))
        .route(
            "/api/v1/download/{content_type}/{id}/prepare",
            post(prepare),
        )
        .route("/api/v1/download/job/{job_id}/status", get(job_status))
        .route("/api/v1/download/job/{job_id}", delete(cancel_job))
        .route("/api/v1/download/job/{job_id}/file", get(download_file))
}

#[derive(OpenApi)]
#[openapi(
    paths(options, prepare, job_status, cancel_job, download_file),
    components(schemas(
        DownloadOption,
        OptionsBody,
        PrepareRequest,
        PrepareBody,
        JobStatusBody,
        CancelBody
    )),
    tags((name = "download", description = "Elixir offline download API"))
)]
pub(crate) struct Doc;

/// `{"options": [...]}`.
#[derive(Serialize, ToSchema)]
pub(crate) struct OptionsBody {
    options: Vec<DownloadOption>,
}

/// Body (or query) of the prepare route.
#[derive(Serialize, ToSchema)]
pub(crate) struct PrepareRequest {
    /// `original`, `1080p`, `720p` (default) or `480p`.
    resolution: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct PrepareBody {
    job_id: String,
    /// `pending`, `transcoding`, `ready` or `failed`.
    status: String,
    /// 0.0 to 1.0.
    progress: f64,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct JobStatusBody {
    job_id: String,
    status: String,
    progress: f64,
    error: Option<String>,
    file_size: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct CancelBody {
    /// Always `cancelled`.
    status: &'static str,
}

/// `handle_error/2`.
fn failure(error: &DownloadError) -> Response {
    let (status, message) = match error {
        DownloadError::NotFound
        | DownloadError::NoMediaFile
        | DownloadError::SourceFileNotFound
        | DownloadError::JobNotFound => (StatusCode::NOT_FOUND, error.to_string()),
        DownloadError::InvalidResolution => (StatusCode::BAD_REQUEST, error.to_string()),
        DownloadError::Internal(reason) => {
            tracing::error!(%reason, "failed to prepare download");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to prepare download".to_owned(),
            )
        }
    };
    direct::error(status, &message)
}

/// Lists the qualities a movie or episode can be downloaded in.
#[utoipa::path(
    get,
    path = "/api/v1/download/{content_type}/{id}/options",
    operation_id = "streaming_download_options",
    tag = "download",
    params(
        ("content_type" = String, Path, description = "`movie` or `episode`"),
        ("id" = String, Path, description = "Media item id (movie) or episode id")
    ),
    responses(
        (status = 200, description = "`Original`, then each of 1080p, 720p and 480p not above the source", body = OptionsBody),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`{\"error\": ...}`: no such media, hidden, or no file")
    )
)]
pub(crate) async fn options(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path((content_type, id)): Path<(String, String)>,
) -> Response {
    match super::download_options(&state, &p, &content_type, &id).await {
        Ok(options) => Json(json!({ "options": options })).into_response(),
        Err(error) => failure(&error),
    }
}

/// Starts (or returns) the shared transcode job for a movie or episode at a
/// resolution (default 720p). `original` is ready at once.
#[utoipa::path(
    post,
    path = "/api/v1/download/{content_type}/{id}/prepare",
    operation_id = "streaming_download_prepare",
    tag = "download",
    params(
        ("content_type" = String, Path, description = "`movie` or `episode`"),
        ("id" = String, Path, description = "Media item id (movie) or episode id"),
        ("resolution" = Option<String>, Query, description = "Default 720p; the body's value wins")
    ),
    request_body(content = Option<PrepareRequest>, description = "Optional; the resolution may also be a query parameter"),
    responses(
        (status = 200, description = "The job", body = PrepareBody),
        (status = 400, description = "`{\"error\": \"Invalid resolution. ...\"}`"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`{\"error\": ...}`: no such media, hidden, no file, or no source on disk")
    )
)]
pub(crate) async fn prepare(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path((content_type, id)): Path<(String, String)>,
    Query(query): Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> Response {
    // Phoenix merges query and body params, the body winning; a missing or
    // null resolution is the default.
    let from_body = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|value| value.get("resolution").cloned());
    let resolution = match from_body {
        Some(Value::String(s)) => s,
        Some(Value::Null) | None => query
            .get("resolution")
            .cloned()
            .unwrap_or_else(|| "720p".to_owned()),
        // Not a string: never one of the four.
        Some(other) => other.to_string(),
    };
    match super::prepare_download(&state, &p, &content_type, &id, &resolution).await {
        Ok(job) => Json(json!({
            "job_id": job.job_id,
            "status": job.status,
            "progress": job.progress,
        }))
        .into_response(),
        Err(error) => failure(&error),
    }
}

fn status_json(job: &JobInfo) -> Value {
    json!({
        "job_id": job.job_id,
        "status": job.status,
        "progress": job.progress,
        "error": job.error,
        "file_size": job.file_size,
    })
}

/// A transcode job's status and progress.
#[utoipa::path(
    get,
    path = "/api/v1/download/job/{job_id}/status",
    operation_id = "streaming_download_job_status",
    tag = "download",
    params(("job_id" = String, Path, description = "Transcode job id")),
    responses(
        (status = 200, description = "The job", body = JobStatusBody),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`{\"error\": \"Job not found\"}`: unknown, or its file is hidden")
    )
)]
pub(crate) async fn job_status(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(job_id): Path<String>,
) -> Response {
    match super::job_status(&state, &p, &job_id).await {
        Ok(job) => Json(status_json(&job)).into_response(),
        Err(DownloadError::JobNotFound) => direct::error(StatusCode::NOT_FOUND, "Job not found"),
        Err(error) => failure(&error),
    }
}

/// Cancels a transcode job: stops its ffmpeg and deletes the job and the
/// file it made (never the library file an `original` job points at).
#[utoipa::path(
    delete,
    path = "/api/v1/download/job/{job_id}",
    operation_id = "streaming_download_cancel_job",
    tag = "download",
    params(("job_id" = String, Path, description = "Transcode job id")),
    responses(
        (status = 200, description = "Cancelled", body = CancelBody),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`{\"error\": \"Job not found\"}`")
    )
)]
pub(crate) async fn cancel_job(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(job_id): Path<String>,
) -> Response {
    match super::cancel_job(&state, &p, &job_id).await {
        Ok(()) => Json(json!({ "status": "cancelled" })).into_response(),
        Err(DownloadError::JobNotFound) => direct::error(StatusCode::NOT_FOUND, "Job not found"),
        Err(error) => failure(&error),
    }
}

/// The finished file of a job, ranged (`Range` it cannot satisfy is the
/// whole file). 202 while the job is pending or transcoding, 500 when it
/// failed. A media token with `download` is accepted.
#[utoipa::path(
    get,
    path = "/api/v1/download/job/{job_id}/file",
    operation_id = "streaming_download_job_file",
    tag = "download",
    params(("job_id" = String, Path, description = "Transcode job id")),
    responses(
        (status = 200, description = "The whole file", content_type = "video/mp4"),
        (status = 202, description = "`{\"error\": ..., \"status\": ...}`: not ready yet"),
        (status = 206, description = "The requested byte range", content_type = "video/mp4"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 404, description = "`{\"error\": \"Job not found\"}` or `File not found`"),
        (status = 500, description = "`{\"error\": \"Transcode failed: ...\"}`")
    )
)]
pub(crate) async fn download_file(
    State(state): State<AppState>,
    mydia_http::media_auth::MediaUser(p): DownloadUser,
    Path(job_id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let job = match super::accessible_job(&state, &p, &job_id).await {
        Ok(job) => job.row,
        Err(DownloadError::JobNotFound) => {
            return direct::error(StatusCode::NOT_FOUND, "Job not found");
        }
        Err(error) => return failure(&error),
    };
    let accepted = |message: &str, status: &str| {
        (
            StatusCode::ACCEPTED,
            Json(json!({ "error": message, "status": status })),
        )
            .into_response()
    };
    match (job.status.as_str(), job.output_path.as_deref()) {
        ("pending", _) => accepted("Transcode not started yet", "pending"),
        ("transcoding", Some(path)) => serve(&state, &job, path, true, &method, &headers).await,
        ("transcoding", None) => accepted(
            "Transcode in progress, file not yet available",
            "transcoding",
        ),
        ("ready", Some(path)) => serve(&state, &job, path, false, &method, &headers).await,
        ("failed", _) => direct::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!(
                "Transcode failed: {}",
                job.error.as_deref().unwrap_or("Unknown error")
            ),
        ),
        _ => direct::error(StatusCode::INTERNAL_SERVER_ERROR, "File not available"),
    }
}

/// `serve_file_with_range/4`: the file honouring a single range; one the
/// file cannot satisfy sends the whole file (unlike the stream routes'
/// 416). `last_accessed_at` is touched for the cache's LRU.
async fn serve(
    state: &AppState,
    job: &crate::entities::transcode_jobs::Model,
    path: &str,
    transcoding: bool,
    method: &Method,
    headers: &HeaderMap,
) -> Response {
    let size = match tokio::fs::metadata(path).await {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return direct::error(StatusCode::NOT_FOUND, "File not found");
        }
        Err(error) => {
            tracing::error!(%path, %error, "failed to stat download file");
            return direct::error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to access file");
        }
    };
    if let Ok(jobs) = super::jobs(state) {
        jobs.touch(job.id.0).await;
    }
    let mut headers = headers.clone();
    let wanted = headers.get(header::RANGE).map(|v| v.to_str().unwrap_or(""));
    if range::parse(wanted, size) == RangeSpec::Unsatisfiable {
        headers.remove(header::RANGE);
    }
    let mut extra = HeaderMap::new();
    // `put_resp_content_type/2` adds the charset.
    if let Ok(value) = HeaderValue::from_str(&format!(
        "{}; charset=utf-8",
        mydia_media::mime::for_path(std::path::Path::new(path))
    )) {
        extra.insert(header::CONTENT_TYPE, value);
    }
    if transcoding {
        extra.insert(
            "x-transcode-status",
            HeaderValue::from_static("in-progress"),
        );
    }
    range::respond(std::path::Path::new(path), method, &headers, extra).await
}
