//! REST routes for deciding by hand what a download is: the torrents Mydia
//! does not manage, correcting a match before the import, matching the files
//! of a failed import and waiting longer for a stalled download.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::collections::HashSet;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use mydia_core::auth::Principal;
use mydia_core::error_report::ErrorReporter;
use mydia_http::auth::{AtLeast, CurrentUser, EditorUser};
use mydia_http::{ApiError, AppState};
use mydia_library::{Library, LibraryError};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::api::{DownloadResponse, load_row};
use crate::error::DownloadsError;
use crate::external_torrents::{ExternalScan, ExternalTorrent};
use crate::match_files::{MatchFileChoice, MatchFiles};
use crate::service::Downloads;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/external", get(list_external))
        .route("/external/rescan", post(rescan_external))
        .route("/external/{id}/adopt", post(adopt_external))
        .route("/external/{id}/remove", post(remove_external))
        .route("/{id}/match", post(match_download))
        .route(
            "/{id}/match-files",
            get(list_match_files).post(import_match_files),
        )
        .route("/{id}/keep-waiting", post(keep_waiting))
}

#[derive(OpenApi)]
#[openapi(paths(
    list_external,
    rescan_external,
    adopt_external,
    remove_external,
    match_download,
    list_match_files,
    import_match_files,
    keep_waiting,
))]
pub(crate) struct Doc;

/// A library title a torrent may belong to.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ExternalSuggestion {
    pub media_item_id: Uuid,
    pub title: String,
    /// From 0 to 1.
    pub confidence: f64,
}

/// A torrent in a download client that Mydia does not manage.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ExternalTorrentView {
    /// Stable across scans.
    pub id: String,
    pub client: String,
    pub title: String,
    /// The title read from the release name.
    pub parsed_title: Option<String>,
    pub status: String,
    pub progress: f64,
    pub size: i64,
    pub download_speed: i64,
    pub eta: Option<i64>,
    pub ratio: f64,
    /// The client's "External torrents" setting keeps Mydia from adopting it.
    pub excluded_by_policy: bool,
    pub suggestions: Vec<ExternalSuggestion>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ExternalTorrentsResponse {
    /// Movie and TV releases Mydia could not match to a library title.
    pub needs_matching: Vec<ExternalTorrentView>,
    /// Everything else.
    pub external: Vec<ExternalTorrentView>,
    /// Clients that could not be read, so the lists may be incomplete.
    pub failed_clients: Vec<String>,
    /// Absent until the first scan.
    pub scanned_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct MatchRequest {
    pub media_item_id: Uuid,
    pub episode_id: Option<Uuid>,
}

#[derive(Debug, Default, Deserialize, ToSchema)]
pub(crate) struct RemoveExternalRequest {
    #[serde(default)]
    pub delete_files: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct ImportMatchFilesRequest {
    pub files: Vec<MatchFileChoice>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ImportMatchFilesResponse {
    /// Files the import was queued for.
    pub queued: usize,
}

fn library_error(error: &LibraryError) -> DownloadsError {
    match error {
        LibraryError::NotFound => DownloadsError::not_found("Library item"),
        error => DownloadsError::internal(error.to_string()),
    }
}

fn external_view(torrent: ExternalTorrent, visible: &HashSet<Uuid>) -> ExternalTorrentView {
    ExternalTorrentView {
        id: torrent.id,
        client: torrent.client_name,
        parsed_title: torrent.parsed.and_then(|parsed| parsed.title),
        title: torrent.title,
        status: torrent.status.status_str().to_owned(),
        progress: torrent.progress,
        size: torrent.size,
        download_speed: torrent.download_speed,
        eta: torrent.eta,
        ratio: torrent.ratio,
        excluded_by_policy: torrent.excluded_by_policy,
        suggestions: torrent
            .suggestions
            .into_iter()
            .filter(|suggestion| visible.contains(&suggestion.media_item_id))
            .map(|suggestion| ExternalSuggestion {
                media_item_id: suggestion.media_item_id,
                title: suggestion.title,
                confidence: suggestion.confidence,
            })
            .collect(),
    }
}

/// The scan as `principal` may see it: no suggestion names a title hidden
/// from them.
async fn scan_response(
    state: &AppState,
    principal: &Principal,
    scan: ExternalScan,
) -> Result<Json<ExternalTorrentsResponse>, ApiError> {
    let suggested: Vec<Uuid> = scan
        .needs_matching
        .iter()
        .chain(&scan.external)
        .flat_map(|torrent| &torrent.suggestions)
        .map(|suggestion| suggestion.media_item_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let visible: HashSet<Uuid> = Library::from_state(state)
        .visible_items(principal, &suggested)
        .await
        .map_err(|error| library_error(&error))?
        .into_iter()
        .map(|item| item.id.0)
        .collect();
    let views = |torrents: Vec<ExternalTorrent>| {
        torrents
            .into_iter()
            .map(|torrent| external_view(torrent, &visible))
            .collect()
    };
    Ok(Json(ExternalTorrentsResponse {
        needs_matching: views(scan.needs_matching),
        external: views(scan.external),
        failed_clients: scan.failed_clients,
        scanned_at: scan.scanned_at,
    }))
}

/// Refuses a title the caller may not see.
pub(crate) async fn check_visible(
    state: &AppState,
    principal: &Principal,
    media_item_id: Uuid,
) -> Result<(), DownloadsError> {
    Library::from_state(state)
        .item_for(principal, media_item_id)
        .await
        .map(|_| ())
        .map_err(|error| library_error(&error))
}

/// Refuses an episode of a show the caller may not see. One that does not
/// exist is left to the caller's own validation.
pub(crate) async fn check_episode_visible(
    state: &AppState,
    principal: &Principal,
    episode_id: Uuid,
) -> Result<(), DownloadsError> {
    let show = Library::from_state(state)
        .episode_show(episode_id)
        .await
        .map_err(|error| library_error(&error))?;
    match show {
        Some(show) => check_visible(state, principal, show).await,
        None => Ok(()),
    }
}

/// Refuses a title the caller may not see, and an episode of another show.
async fn check_target(
    state: &AppState,
    principal: &Principal,
    target: &MatchRequest,
) -> Result<(), DownloadsError> {
    check_visible(state, principal, target.media_item_id).await?;
    let library = Library::from_state(state);
    let Some(episode) = target.episode_id else {
        return Ok(());
    };
    let show = library
        .episode_show(episode)
        .await
        .map_err(|error| library_error(&error))?;
    if show == Some(target.media_item_id) {
        Ok(())
    } else {
        Err(DownloadsError::invalid("episode_mismatch"))
    }
}

fn find_torrent(downloads: &Downloads, id: &str) -> Result<ExternalTorrent, DownloadsError> {
    downloads
        .find_external_torrent(id)
        .ok_or_else(|| DownloadsError::not_found("Torrent"))
}

/// Lists the torrents in the download clients that Mydia does not manage, as
/// of the last scan.
#[utoipa::path(
    get,
    path = "/external",
    operation_id = "downloads_list_external",
    tag = "downloads",
    responses(
        (status = 200, description = "Unmanaged torrents", body = ExternalTorrentsResponse),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn list_external(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
) -> Result<Json<ExternalTorrentsResponse>, ApiError> {
    let scan = Downloads::from_state(&state).external_scan();
    scan_response(&state, &principal, scan).await
}

/// Reads every torrent client again.
#[utoipa::path(
    post,
    path = "/external/rescan",
    operation_id = "downloads_rescan_external",
    tag = "downloads",
    responses(
        (status = 200, description = "Unmanaged torrents", body = ExternalTorrentsResponse),
        (status = 403, description = "Guest or readonly user")
    )
)]
pub(crate) async fn rescan_external(
    State(state): State<AppState>,
    AtLeast(principal): EditorUser,
) -> Result<Json<ExternalTorrentsResponse>, ApiError> {
    let reporter = state.services.get::<dyn ErrorReporter>();
    let scan = Downloads::from_state(&state)
        .refresh_external_torrents(reporter.as_ref())
        .await;
    scan_response(&state, &principal, scan).await
}

/// Matches an unmanaged torrent to a library title and queues its import.
#[utoipa::path(
    post,
    path = "/external/{id}/adopt",
    operation_id = "downloads_adopt_external",
    tag = "downloads",
    params(("id" = String, Path, description = "Torrent id from the scan")),
    request_body = MatchRequest,
    responses(
        (status = 201, description = "Tracked, import queued", body = DownloadResponse),
        (status = 404, description = "The torrent is no longer in the client, or no such title"),
        (status = 409, description = "Already tracked"),
        (status = 422, description = "The episode belongs to another show")
    )
)]
pub(crate) async fn adopt_external(
    State(state): State<AppState>,
    AtLeast(principal): EditorUser,
    Path(id): Path<String>,
    Json(target): Json<MatchRequest>,
) -> Result<(StatusCode, Json<DownloadResponse>), ApiError> {
    let downloads = Downloads::from_state(&state);
    let torrent = find_torrent(&downloads, &id)?;
    check_target(&state, &principal, &target).await?;
    let row = downloads
        .adopt_external_torrent(&torrent, target.media_item_id, target.episode_id)
        .await?;
    let data = downloads.download_view(row.id.0).await?;
    Ok((StatusCode::CREATED, Json(DownloadResponse { data })))
}

/// Removes an unmanaged torrent from its client.
#[utoipa::path(
    post,
    path = "/external/{id}/remove",
    operation_id = "downloads_remove_external",
    tag = "downloads",
    params(("id" = String, Path, description = "Torrent id from the scan")),
    request_body = RemoveExternalRequest,
    responses(
        (status = 204, description = "Removed"),
        (status = 404, description = "The torrent is no longer in the client"),
        (status = 503, description = "The client could not remove it")
    )
)]
pub(crate) async fn remove_external(
    State(state): State<AppState>,
    AtLeast(_): EditorUser,
    Path(id): Path<String>,
    body: Option<Json<RemoveExternalRequest>>,
) -> Result<StatusCode, ApiError> {
    let request = body.map(|Json(body)| body).unwrap_or_default();
    let downloads = Downloads::from_state(&state);
    let torrent = find_torrent(&downloads, &id)?;
    downloads
        .remove_external_torrent(&torrent, request.delete_files)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Changes the title a download is matched to before it is imported, and
/// queues its import.
#[utoipa::path(
    post,
    path = "/{id}/match",
    operation_id = "downloads_match_download",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    request_body = MatchRequest,
    responses(
        (status = 200, description = "Matched, import queued", body = DownloadResponse),
        (status = 404, description = "No such download or title"),
        (status = 409, description = "`import_running`: an import of this download is running"),
        (status = 422, description = "The episode belongs to another show")
    )
)]
pub(crate) async fn match_download(
    State(state): State<AppState>,
    AtLeast(principal): EditorUser,
    Path(id): Path<Uuid>,
    Json(target): Json<MatchRequest>,
) -> Result<Json<DownloadResponse>, ApiError> {
    let downloads = Downloads::from_state(&state);
    let row = load_row(&state, id).await?;
    check_target(&state, &principal, &target).await?;
    downloads
        .match_download(row, target.media_item_id, target.episode_id)
        .await?;
    let data = downloads.download_view(id).await?;
    Ok(Json(DownloadResponse { data }))
}

/// Lists what a download contains and what its files can be matched to.
#[utoipa::path(
    get,
    path = "/{id}/match-files",
    operation_id = "downloads_list_match_files",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    responses(
        (status = 200, description = "Files and episodes", body = MatchFiles),
        (status = 404, description = "Download not found"),
        (status = 409, description = "The folder cannot be read and no listing was recorded")
    )
)]
pub(crate) async fn list_match_files(
    State(state): State<AppState>,
    AtLeast(principal): EditorUser,
    Path(id): Path<Uuid>,
) -> Result<Json<MatchFiles>, ApiError> {
    let row = load_row(&state, id).await?;
    let library = Library::from_state(&state);
    Ok(Json(
        Downloads::from_state(&state)
            .match_files(&library, &principal, &row)
            .await?,
    ))
}

/// Imports the chosen files as the chosen episodes, or as the movie.
#[utoipa::path(
    post,
    path = "/{id}/match-files",
    operation_id = "downloads_import_match_files",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    request_body = ImportMatchFilesRequest,
    responses(
        (status = 202, description = "Import queued", body = ImportMatchFilesResponse),
        (status = 404, description = "Download not found"),
        (status = 409, description = "`no_listing`: the folder cannot be read and no listing was recorded; or `import_running`"),
        (status = 422, description = "`no_files`, or `invalid_target` for a target this download does not have")
    )
)]
pub(crate) async fn import_match_files(
    State(state): State<AppState>,
    AtLeast(principal): EditorUser,
    Path(id): Path<Uuid>,
    Json(request): Json<ImportMatchFilesRequest>,
) -> Result<(StatusCode, Json<ImportMatchFilesResponse>), ApiError> {
    let row = load_row(&state, id).await?;
    let library = Library::from_state(&state);
    let queued = Downloads::from_state(&state)
        .import_matched_files(&library, &principal, &row, request.files)
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(ImportMatchFilesResponse { queued }),
    ))
}

/// Starts a stalled download's waiting time over.
#[utoipa::path(
    post,
    path = "/{id}/keep-waiting",
    operation_id = "downloads_keep_waiting",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    responses(
        (status = 200, description = "Waiting", body = DownloadResponse),
        (status = 404, description = "Download not found")
    )
)]
pub(crate) async fn keep_waiting(
    State(state): State<AppState>,
    AtLeast(_): EditorUser,
    Path(id): Path<Uuid>,
) -> Result<Json<DownloadResponse>, ApiError> {
    let downloads = Downloads::from_state(&state);
    let row = load_row(&state, id).await?;
    downloads.keep_waiting(row).await?;
    let data = downloads.download_view(id).await?;
    Ok(Json(DownloadResponse { data }))
}
