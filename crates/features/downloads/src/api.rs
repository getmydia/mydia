//! REST routes under `/api/v1/downloads`: legacy download client endpoints,
//! download queue lifecycle, path mappings and release blacklist. Thin
//! handlers; everything goes through [`Downloads`].
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use mydia_core::auth::Principal;
use mydia_http::auth::{AdminUser, AtLeast, CurrentUser, EditorUser};
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::activity_summary::ActivitySummary;
use crate::error::DownloadsError;
use crate::history::ListDownloads;
use crate::model::{
    ClientConfigInput, ClientSummary, ClientView, DownloadView, HealthResult, PathMappingInput,
    PathMappingView, ReleaseBlacklistInput, ReleaseBlacklistView, RemovalKind, RetryKind,
};
use crate::rematch::RematchOutcome;
use crate::service::Downloads;
use crate::titles::attach_titles;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list_downloads))
        .route("/history", get(list_history))
        .route("/activity", get(activity_summary))
        .route("/clear-completed", post(clear_completed))
        .route("/removed-clients/clear", post(clear_removed_client))
        .route("/{id}", get(show_download).delete(dismiss_download))
        .route("/{id}/grab", get(show_grab))
        .route("/{id}/pause", post(pause_download))
        .route("/{id}/resume", post(resume_download))
        .route("/{id}/cancel", post(cancel_download))
        .route("/{id}/reject", post(reject_download))
        .route("/{id}/retry", post(retry_download))
        .route("/{id}/remove", post(remove_download))
        .route("/{id}/retry-removal", post(retry_removal))
        .route("/{id}/rematch", post(rematch_download))
        .route("/clients", get(list_clients).post(create_client))
        .route("/clients/refresh", post(refresh_clients))
        .route("/clients/test", post(test_client_input))
        .route("/clients/test-seedbox", post(test_seedbox))
        .route(
            "/clients/{id}",
            get(show_client)
                .patch(update_client)
                .put(update_client)
                .delete(delete_client),
        )
        .route("/clients/{id}/test", post(test_client))
        .route("/built-in", get(built_in_panel).put(save_built_in))
        .route("/built-in/restart", post(restart_built_in))
        .route("/built-in/disk", get(built_in_disk))
        .route("/built-in/leftovers", get(built_in_leftovers))
        .route(
            "/built-in/leftovers/delete",
            post(delete_built_in_leftovers),
        )
        .route("/{id}/files", get(list_files).put(save_files))
        .route(
            "/path-mappings",
            get(list_path_mappings).post(create_path_mapping),
        )
        .route("/path-mappings/apply", post(apply_path_mapping))
        .route("/path-mappings/suggestions", get(path_mapping_suggestions))
        .route("/path-mappings/directories", get(path_mapping_directories))
        .route(
            "/path-mappings/{id}",
            get(show_path_mapping)
                .patch(update_path_mapping)
                .put(update_path_mapping)
                .delete(delete_path_mapping),
        )
        .route(
            "/release-blacklist",
            get(list_blacklist).post(create_blacklist),
        )
        .route("/release-blacklist/cleanup", post(cleanup_blacklist))
        .route("/release-blacklist/{id}", delete(delete_blacklist))
        .route(
            "/release-blacklist/{id}/block-forever",
            post(block_forever_blacklist),
        )
}

/// The list route with its trailing slash (`GET /api/v1/downloads/`).
pub(crate) fn legacy_routes() -> Router<AppState> {
    Router::new().route("/api/v1/downloads/", get(list_downloads))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_clients,
        built_in_panel,
        save_built_in,
        restart_built_in,
        built_in_disk,
        built_in_leftovers,
        delete_built_in_leftovers,
        list_files,
        save_files,
        create_client,
        show_client,
        update_client,
        delete_client,
        test_client,
        test_client_input,
        test_seedbox,
        refresh_clients,
        list_downloads,
        activity_summary,
        list_history,
        show_download,
        show_grab,
        pause_download,
        resume_download,
        cancel_download,
        reject_download,
        retry_download,
        remove_download,
        retry_removal,
        rematch_download,
        dismiss_download,
        clear_completed,
        clear_removed_client,
        list_path_mappings,
        path_mapping_suggestions,
        path_mapping_directories,
        create_path_mapping,
        apply_path_mapping,
        show_path_mapping,
        update_path_mapping,
        delete_path_mapping,
        list_blacklist,
        create_blacklist,
        delete_blacklist,
        block_forever_blacklist,
        cleanup_blacklist
    ),
    components(schemas(
        ClientListResponse,
        BuiltInResponse,
        crate::leftovers::Leftovers,
        crate::leftovers::LeftoverTorrent,
        crate::leftovers::LeftoverFile,
        crate::leftovers::DeleteLeftovers,
        crate::leftovers::DeletedLeftovers,
        crate::built_in::panel::BuiltInPanel,
        crate::built_in::panel::OffReason,
        crate::built_in::settings::DisruptiveChange,
        SaveBuiltInRequest,
        SaveBuiltInResponse,
        BuiltInDiskResponse,
        LeftoversResponse,
        BuiltInDisk,
        TorrentFilesResponse,
        TorrentFilesData,
        SaveTorrentFilesRequest,
        ClientResponse,
        HealthResponse,
        ClientSummary,
        ClientView,
        ClientConfigInput,
        HealthResult,
        DownloadListResponse,
        ActivitySummary,
        DownloadResponse,
        GrabStatus,
        GrabStatusResponse,
        DownloadView,
        RemoveDownloadRequest,
        RetryDownloadRequest,
        RematchDownloadRequest,
        RematchDownloadResponse,
        RematchDownloadPayload,
        RematchOutcome,
        ClearCompletedRequest,
        ClearCompletedResponse,
        ClearRemovedClientRequest,
        PathMappingListResponse,
        PathMappingSuggestionsResponse,
        PathMappingResponse,
        ApplyPathMappingResponse,
        PathMappingView,
        PathMappingInput,
        ReleaseBlacklistInput,
        ReleaseBlacklistView,
        BlacklistListResponse,
        BlacklistResponse,
        CleanupResponse,
        DownloadListParams,
        HistoryParams,
        BlacklistParams,
        ClearCompletedParams,
        RefreshResponse
    )),
    tags((name = "downloads", description = "Download clients, queue, path mappings and release blacklist"))
)]
pub(crate) struct Doc;

// ── Response / request bodies ──────────────────────────────────────────────

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ClientListResponse {
    pub data: Vec<ClientSummary>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct BuiltInResponse {
    pub data: crate::built_in::panel::BuiltInPanel,
}

/// The submitted fields of the built-in client's form, as text; a blank
/// value returns the field to its default. Fields left out are not changed.
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct SaveBuiltInRequest {
    pub values: std::collections::BTreeMap<String, String>,
    /// The `kind` of the disruptive change the user confirmed.
    #[serde(default)]
    pub confirmed: Option<String>,
}

/// Whether the form was saved; when it was not, either the refused fields or
/// the change to confirm.
#[derive(Debug, Default, Serialize, ToSchema)]
pub(crate) struct SaveBuiltInResponse {
    pub saved: bool,
    /// Messages by field.
    pub errors: std::collections::BTreeMap<String, String>,
    pub confirm: Option<crate::built_in::settings::DisruptiveChange>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LeftoversResponse {
    pub data: crate::leftovers::Leftovers,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct BuiltInDiskResponse {
    pub data: BuiltInDisk,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct BuiltInDisk {
    /// Why the built-in client's downloads are paused for lack of space.
    pub low_disk: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TorrentFilesResponse {
    pub data: TorrentFilesData,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TorrentFilesData {
    /// False once the download was imported.
    pub editable: bool,
    /// Empty while a magnet's metadata is not known yet.
    pub files: Vec<crate::model::TorrentFile>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct SaveTorrentFilesRequest {
    /// The indexes of the files to download.
    pub indexes: Vec<u32>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ClientResponse {
    pub data: ClientView,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct HealthResponse {
    pub data: HealthResult,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RefreshResponse {
    pub message: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DownloadListResponse {
    pub data: Vec<DownloadView>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DownloadResponse {
    pub data: DownloadView,
}

#[derive(Debug, Default, Deserialize, ToSchema)]
pub(crate) struct RemoveDownloadRequest {
    /// `cancel`, `clear` or `reject`; defaults to `cancel`.
    pub kind: Option<String>,
    pub delete_files: Option<bool>,
}

#[derive(Debug, Default, Deserialize, ToSchema)]
pub(crate) struct RetryDownloadRequest {
    /// `import` or `regrab`; inferred when omitted.
    pub kind: Option<String>,
}

/// Body of `POST /downloads/{id}/rematch`: the corrected media item (and the
/// episode for a TV file) an already-imported download should be re-matched
/// to (`Queue.rematch_imported_download/3`).
#[derive(Debug, Default, Deserialize, ToSchema)]
pub(crate) struct RematchDownloadRequest {
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RematchDownloadResponse {
    pub data: RematchDownloadPayload,
}

/// `{:ok, :enqueued}` / `{:ok, :unchanged}`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RematchDownloadPayload {
    pub download_id: Uuid,
    pub status: RematchOutcome,
}

#[derive(Debug, Default, Deserialize, ToSchema)]
pub(crate) struct ClearCompletedRequest {
    pub delete_files: Option<bool>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ClearCompletedResponse {
    pub cleared: u64,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct ClearRemovedClientRequest {
    /// The name the orphaned downloads reference.
    pub client: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PathMappingListResponse {
    pub data: Vec<PathMappingView>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PathMappingSuggestionsResponse {
    pub data: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PathMappingResponse {
    pub data: PathMappingView,
}

/// `apply_mapping_and_retry`: the created mapping and how many downloads were
/// re-queued.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ApplyPathMappingResponse {
    pub data: PathMappingView,
    pub retried: u64,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct BlacklistListResponse {
    pub data: Vec<ReleaseBlacklistView>,
    pub total: u64,
    pub failure_reasons: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct BlacklistResponse {
    pub data: ReleaseBlacklistView,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct CleanupResponse {
    pub deleted: u64,
}

// ── Query parameters ───────────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub(crate) struct DownloadListParams {
    /// `all` (default), `active`, `completed`, `imported`, `failed`,
    /// `unresolved_files`.
    pub filter: Option<String>,
    /// Alias for `filter`.
    pub status: Option<String>,
    pub media_item_id: Option<String>,
    pub episode_id: Option<String>,
}

#[derive(Debug, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub(crate) struct HistoryParams {
    pub filter: Option<String>,
    pub media_item_id: Option<String>,
    pub episode_id: Option<String>,
}

#[derive(Debug, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub(crate) struct BlacklistParams {
    pub failure_reason: Option<String>,
    pub limit: Option<String>,
    pub offset: Option<String>,
}

#[derive(Debug, Default, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub(crate) struct ClearCompletedParams {
    pub delete_files: Option<bool>,
}

/// Elixir's 404 body for an unknown download client on its own routes.
fn client_not_found(error: DownloadsError) -> Response {
    match error {
        DownloadsError::NotFound(_) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "Download client not found"})),
        )
            .into_response(),
        other => ApiError::from(other).into_response(),
    }
}

fn service(state: &AppState) -> Downloads {
    Downloads::from_state(state)
}

fn parse_uuid_param(value: Option<&String>, field: &str) -> Result<Option<Uuid>, DownloadsError> {
    match value {
        None => Ok(None),
        Some(raw) if raw.trim().is_empty() => Ok(None),
        Some(raw) => Uuid::parse_str(raw)
            .map(Some)
            .map_err(|_| DownloadsError::invalid(format!("invalid {field}"))),
    }
}

fn parse_filter(value: Option<&String>) -> Result<Option<String>, DownloadsError> {
    match value.map(|v| v.trim().to_ascii_lowercase()) {
        None => Ok(None),
        Some(filter)
            if matches!(
                filter.as_str(),
                "all" | "active" | "completed" | "imported" | "failed" | "unresolved_files"
            ) =>
        {
            Ok(Some(filter))
        }
        Some(other) => Err(DownloadsError::invalid(format!(
            "filter must be one of: all, active, completed, imported, failed, unresolved_files (got {other:?})"
        ))),
    }
}

// ── Download client endpoints ──────────────────────────────────────────────

/// Lists all configured download clients with health status.
#[utoipa::path(
    get,
    path = "/clients",
    operation_id = "downloads_list_clients",
    tag = "downloads",
    responses(
        (status = 200, description = "Download clients with health", body = ClientListResponse),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn list_clients(
    State(state): State<AppState>,
    CurrentUser(_): CurrentUser,
) -> Result<Json<ClientListResponse>, ApiError> {
    let downloads = service(&state);
    let rows = downloads.check_all_client_health().await?;
    let mut data = Vec::with_capacity(rows.len());
    for (config, health) in rows {
        let pending_download_count = downloads.count_downloads_for_client(&config.name).await?;
        data.push(ClientSummary::new(&config, health, pending_download_count));
    }
    Ok(Json(ClientListResponse { data }))
}

/// The built-in torrent client's panel state (admin).
#[utoipa::path(
    get,
    path = "/built-in",
    operation_id = "downloads_get_built_in",
    tag = "downloads",
    responses(
        (status = 200, description = "Built-in client panel state", body = BuiltInResponse),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn built_in_panel(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<BuiltInResponse>, ApiError> {
    Ok(Json(BuiltInResponse {
        data: service(&state).built_in_panel(),
    }))
}

/// Saves the built-in torrent client's settings and applies them (admin).
/// Nothing is written while a field is refused or a disruptive change is not
/// confirmed.
#[utoipa::path(
    put,
    path = "/built-in",
    operation_id = "downloads_save_built_in",
    tag = "downloads",
    request_body = SaveBuiltInRequest,
    responses(
        (status = 200, description = "Whether it was saved, and if not why", body = SaveBuiltInResponse),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn save_built_in(
    State(state): State<AppState>,
    AtLeast(principal): AdminUser,
    Json(body): Json<SaveBuiltInRequest>,
) -> Result<Json<SaveBuiltInResponse>, ApiError> {
    use crate::built_in::settings::SaveOutcome;
    let outcome = service(&state)
        .save_built_in_settings(
            &mydia_settings::Settings::from_state(&state),
            &body.values,
            body.confirmed.as_deref(),
            Some(principal.user_id),
        )
        .await?;
    Ok(Json(match outcome {
        SaveOutcome::Saved => SaveBuiltInResponse {
            saved: true,
            ..SaveBuiltInResponse::default()
        },
        SaveOutcome::Invalid(errors) => SaveBuiltInResponse {
            errors,
            ..SaveBuiltInResponse::default()
        },
        SaveOutcome::Confirm(change) => SaveBuiltInResponse {
            confirm: Some(change),
            ..SaveBuiltInResponse::default()
        },
    }))
}

/// Starts the built-in torrent client's engine again after a crash (admin).
#[utoipa::path(
    post,
    path = "/built-in/restart",
    operation_id = "downloads_restart_built_in",
    tag = "downloads",
    responses(
        (status = 204, description = "Restarting"),
        (status = 403, description = "Not an admin"),
        (status = 409, description = "It has not crashed, or is not running")
    )
)]
pub(crate) async fn restart_built_in(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<StatusCode, ApiError> {
    service(&state)
        .restart_built_in()
        .await
        .map_err(|error| DownloadsError::conflict(error.to_string()))?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether the built-in client's downloads are paused for lack of space.
#[utoipa::path(
    get,
    path = "/built-in/disk",
    operation_id = "downloads_get_built_in_disk",
    tag = "downloads",
    responses((status = 200, description = "Disk state", body = BuiltInDiskResponse))
)]
pub(crate) async fn built_in_disk(
    State(state): State<AppState>,
    CurrentUser(_): CurrentUser,
) -> Json<BuiltInDiskResponse> {
    Json(BuiltInDiskResponse {
        data: BuiltInDisk {
            low_disk: service(&state).built_in_low_disk(),
        },
    })
}

/// What the built-in client's download folder holds that the library does not
/// need (admin).
#[utoipa::path(
    get,
    path = "/built-in/leftovers",
    operation_id = "downloads_list_built_in_leftovers",
    tag = "downloads",
    responses(
        (status = 200, description = "The leftovers", body = LeftoversResponse),
        (status = 403, description = "Admin only"),
        (status = 503, description = "The built-in client is not running")
    )
)]
pub(crate) async fn built_in_leftovers(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<LeftoversResponse>, ApiError> {
    Ok(Json(LeftoversResponse {
        data: service(&state).leftovers().await?,
    }))
}

/// Deletes the chosen leftovers (admin). One that is no longer a leftover is
/// kept.
#[utoipa::path(
    post,
    path = "/built-in/leftovers/delete",
    operation_id = "downloads_delete_built_in_leftovers",
    tag = "downloads",
    request_body = crate::leftovers::DeleteLeftovers,
    responses(
        (status = 200, description = "What was deleted", body = crate::leftovers::DeletedLeftovers),
        (status = 403, description = "Admin only"),
        (status = 503, description = "The built-in client is not running")
    )
)]
pub(crate) async fn delete_built_in_leftovers(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Json(chosen): Json<crate::leftovers::DeleteLeftovers>,
) -> Result<Json<crate::leftovers::DeletedLeftovers>, ApiError> {
    Ok(Json(service(&state).delete_leftovers(&chosen).await?))
}

fn files_error(error: crate::torrent_files::TorrentFilesError) -> ApiError {
    use crate::torrent_files::TorrentFilesError as E;
    match error {
        E::Imported | E::Unsupported => DownloadsError::conflict(error.to_string()).into(),
        E::NoImportableFile => DownloadsError::invalid(error.to_string()).into(),
        E::Client(error) => DownloadsError::from(error).into(),
        E::Downloads(error) => error.into(),
    }
}

/// The files of a download's torrent.
#[utoipa::path(
    get,
    path = "/{id}/files",
    operation_id = "downloads_list_files",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    responses(
        (status = 200, description = "Files", body = TorrentFilesResponse),
        (status = 404, description = "Download not found"),
        (status = 409, description = "The client cannot select files")
    )
)]
pub(crate) async fn list_files(
    State(state): State<AppState>,
    CurrentUser(_): CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Json<TorrentFilesResponse>, ApiError> {
    let row = load_row(&state, id).await?;
    let (files, editable) = service(&state)
        .torrent_files(&row)
        .await
        .map_err(files_error)?;
    Ok(Json(TorrentFilesResponse {
        data: TorrentFilesData { editable, files },
    }))
}

/// Chooses which files of a download's torrent are downloaded.
#[utoipa::path(
    put,
    path = "/{id}/files",
    operation_id = "downloads_save_files",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    request_body = SaveTorrentFilesRequest,
    responses(
        (status = 204, description = "Saved"),
        (status = 404, description = "Download not found"),
        (status = 409, description = "Already imported, or the client cannot select files"),
        (status = 422, description = "No video file is selected")
    )
)]
pub(crate) async fn save_files(
    State(state): State<AppState>,
    AtLeast(_): EditorUser,
    Path(id): Path<Uuid>,
    Json(body): Json<SaveTorrentFilesRequest>,
) -> Result<StatusCode, ApiError> {
    load_row(&state, id).await?;
    service(&state)
        .save_torrent_files(id, &body.indexes)
        .await
        .map_err(files_error)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Creates a download client configuration.
#[utoipa::path(
    post,
    path = "/clients",
    operation_id = "downloads_create_client",
    tag = "downloads",
    request_body = ClientConfigInput,
    responses(
        (status = 201, description = "Created", body = ClientResponse),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Invalid configuration")
    )
)]
pub(crate) async fn create_client(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Json(input): Json<ClientConfigInput>,
) -> Result<(StatusCode, Json<ClientResponse>), ApiError> {
    let downloads = service(&state);
    let config = downloads.create_client_config(input).await?;
    let view = ClientView::new(&config, HealthResult::unknown());
    Ok((StatusCode::CREATED, Json(ClientResponse { data: view })))
}

/// Shows one download client with health status.
#[utoipa::path(
    get,
    path = "/clients/{id}",
    operation_id = "downloads_show_client",
    tag = "downloads",
    params(("id" = String, Path, description = "Download client id")),
    responses(
        (status = 200, description = "Download client", body = ClientResponse),
        (status = 404, description = "Download client not found")
    )
)]
pub(crate) async fn show_client(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<ClientResponse>, Response> {
    let downloads = service(&state);
    let config = downloads
        .get_client_config(&id)
        .await
        .map_err(client_not_found)?;
    let health = downloads
        .check_client_health(&config.id, false)
        .await
        .map_err(client_not_found)?;
    let mut data = ClientView::new(&config, health);
    if !principal.is_admin() {
        // The seedbox password or key lives in there; the edit form needs it,
        // nobody else does.
        data.username = None;
        data.connection_settings = json!({});
    }
    Ok(Json(ClientResponse { data }))
}

/// Updates a download client configuration.
#[utoipa::path(
    patch,
    path = "/clients/{id}",
    operation_id = "downloads_update_client",
    tag = "downloads",
    params(("id" = String, Path, description = "Download client id")),
    request_body = ClientConfigInput,
    responses(
        (status = 200, description = "Updated", body = ClientResponse),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Download client not found"),
        (status = 409, description = "Name already taken"),
        (status = 422, description = "Invalid configuration")
    )
)]
pub(crate) async fn update_client(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
    Json(input): Json<ClientConfigInput>,
) -> Result<Json<ClientResponse>, ApiError> {
    let downloads = service(&state);
    let config = downloads.update_client_config(&id, input).await?;
    let view = ClientView::new(&config, HealthResult::unknown());
    Ok(Json(ClientResponse { data: view }))
}

/// Deletes a download client configuration.
#[utoipa::path(
    delete,
    path = "/clients/{id}",
    operation_id = "downloads_delete_client",
    tag = "downloads",
    params(("id" = String, Path, description = "Download client id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Download client not found"),
        (status = 422, description = "Runtime-configured client is read-only")
    )
)]
pub(crate) async fn delete_client(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    service(&state).delete_client_config(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Tests connection to a download client (forces a fresh check).
#[utoipa::path(
    post,
    path = "/clients/{id}/test",
    operation_id = "downloads_test_client",
    tag = "downloads",
    params(("id" = String, Path, description = "Download client id")),
    responses(
        (status = 200, description = "Health result", body = HealthResponse),
        (status = 404, description = "Download client not found")
    )
)]
pub(crate) async fn test_client(
    State(state): State<AppState>,
    CurrentUser(_): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<HealthResponse>, Response> {
    let health = service(&state)
        .check_client_health(&id, true)
        .await
        .map_err(client_not_found)?;
    Ok(Json(HealthResponse { data: health }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct ClientTestRequest {
    /// The stored client being edited; its values fill in what `config` omits.
    pub id: Option<String>,
    pub config: ClientConfigInput,
}

/// Tests the values in the client form, saved or not.
#[utoipa::path(
    post,
    path = "/clients/test",
    operation_id = "downloads_test_client_input",
    tag = "downloads",
    request_body = ClientTestRequest,
    responses(
        (status = 200, description = "Health result", body = HealthResponse),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Download client not found"),
        (status = 422, description = "Unknown client type")
    )
)]
pub(crate) async fn test_client_input(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Json(body): Json<ClientTestRequest>,
) -> Result<Json<HealthResponse>, ApiError> {
    let health = service(&state)
        .test_client_input(body.id.as_deref(), &body.config)
        .await?;
    Ok(Json(HealthResponse { data: health }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct SeedboxTestRequest {
    /// `connection_settings.remote_fetch` as the form holds it.
    pub remote_fetch: serde_json::Value,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SeedboxTestResponse {
    pub ok: bool,
    pub error: Option<String>,
}

/// Opens an SFTP connection with the seedbox values in the client form.
#[utoipa::path(
    post,
    path = "/clients/test-seedbox",
    operation_id = "downloads_test_seedbox",
    tag = "downloads",
    request_body = SeedboxTestRequest,
    responses(
        (status = 200, description = "Whether the connection opened", body = SeedboxTestResponse),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn test_seedbox(
    AtLeast(_): AdminUser,
    Json(body): Json<SeedboxTestRequest>,
) -> Json<SeedboxTestResponse> {
    let error = Downloads::test_seedbox_connection(&body.remote_fetch)
        .await
        .err();
    Json(SeedboxTestResponse {
        ok: error.is_none(),
        error,
    })
}

/// Forces a refresh of all download client health checks.
#[utoipa::path(
    post,
    path = "/clients/refresh",
    operation_id = "downloads_refresh_clients",
    tag = "downloads",
    responses(
        (status = 202, description = "Refresh initiated", body = RefreshResponse),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn refresh_clients(
    State(state): State<AppState>,
    CurrentUser(_): CurrentUser,
) -> Result<(StatusCode, Json<RefreshResponse>), ApiError> {
    service(&state).refresh_all_client_health()?;
    Ok((
        StatusCode::ACCEPTED,
        Json(RefreshResponse {
            message: "Health check refresh initiated".to_owned(),
        }),
    ))
}

// ── Download queue endpoints ───────────────────────────────────────────────

async fn list_views(
    state: &AppState,
    principal: &Principal,
    params: &ListDownloads,
) -> Result<Json<DownloadListResponse>, ApiError> {
    let mut data = service(state).list_downloads_with_status(params).await?;
    attach_titles(state, principal, &mut data).await?;
    service(state).annotate_stalls(&mut data).await?;
    Ok(Json(DownloadListResponse { data }))
}

fn download_params(params: &DownloadListParams) -> Result<ListDownloads, DownloadsError> {
    let filter = parse_filter(params.filter.as_ref().or(params.status.as_ref()))?;
    Ok(ListDownloads {
        filter,
        media_item_id: parse_uuid_param(params.media_item_id.as_ref(), "media_item_id")?,
        episode_id: parse_uuid_param(params.episode_id.as_ref(), "episode_id")?,
        ..ListDownloads::default()
    })
}

/// Lists downloads enriched with live client status.
#[utoipa::path(
    get,
    path = "/",
    operation_id = "downloads_list_downloads",
    tag = "downloads",
    params(DownloadListParams),
    responses(
        (status = 200, description = "Downloads with live status", body = DownloadListResponse),
        (status = 401, description = "Not signed in"),
        (status = 422, description = "Invalid filter or id")
    )
)]
pub(crate) async fn list_downloads(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Query(params): Query<DownloadListParams>,
) -> Result<Json<DownloadListResponse>, ApiError> {
    list_views(&state, &principal, &download_params(&params)?).await
}

/// What is downloading now, from the clients' last cached answers.
#[utoipa::path(
    get,
    path = "/activity",
    operation_id = "downloads_get_activity",
    tag = "downloads",
    responses(
        (status = 200, description = "Active downloads, speed and progress", body = ActivitySummary),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn activity_summary(
    State(state): State<AppState>,
    CurrentUser(_): CurrentUser,
) -> Result<Json<ActivitySummary>, ApiError> {
    Ok(Json(service(&state).activity_summary().await?))
}

/// Lists download history (the same rows, filter defaults to all).
#[utoipa::path(
    get,
    path = "/history",
    operation_id = "downloads_list_history",
    tag = "downloads",
    params(HistoryParams),
    responses(
        (status = 200, description = "Download history", body = DownloadListResponse),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn list_history(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Query(params): Query<HistoryParams>,
) -> Result<Json<DownloadListResponse>, ApiError> {
    let filter = parse_filter(params.filter.as_ref())?.or_else(|| Some("all".to_owned()));
    list_views(
        &state,
        &principal,
        &ListDownloads {
            filter,
            media_item_id: parse_uuid_param(params.media_item_id.as_ref(), "media_item_id")?,
            episode_id: parse_uuid_param(params.episode_id.as_ref(), "episode_id")?,
            ..ListDownloads::default()
        },
    )
    .await
}

/// Shows one download with live status.
#[utoipa::path(
    get,
    path = "/{id}",
    operation_id = "downloads_show_download",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    responses(
        (status = 200, description = "Download", body = DownloadResponse),
        (status = 404, description = "Download not found")
    )
)]
pub(crate) async fn show_download(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Json<DownloadResponse>, ApiError> {
    let mut data = [service(&state).download_view(id).await?];
    attach_titles(&state, &principal, &mut data).await?;
    service(&state).annotate_stalls(&mut data).await?;
    let [data] = data;
    Ok(Json(DownloadResponse { data }))
}

/// Where a manual grab stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GrabStatus {
    /// No download client has taken it yet.
    Pending,
    /// A download client has it.
    Completed,
    Failed,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct GrabStatusResponse {
    status: GrabStatus,
    /// Why it failed.
    reason: Option<String>,
}

/// Shows where a manual grab stands, from its row alone: no client is asked.
/// For a page that may have missed the grab's `download.grab_*` event.
#[utoipa::path(
    get,
    path = "/{id}/grab",
    operation_id = "downloads_get_grab",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    responses(
        (status = 200, description = "Grab status", body = GrabStatusResponse),
        (status = 404, description = "Download not found: a duplicate, or removed")
    )
)]
pub(crate) async fn show_grab(
    State(state): State<AppState>,
    CurrentUser(_): CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Json<GrabStatusResponse>, ApiError> {
    let row = load_row(&state, id).await?;
    let (status, reason) = if row.download_client.is_some() {
        (GrabStatus::Completed, None)
    } else if row.error_message.is_some() {
        (GrabStatus::Failed, row.error_message)
    } else {
        (GrabStatus::Pending, None)
    };
    Ok(Json(GrabStatusResponse { status, reason }))
}

pub(crate) async fn load_row(
    state: &AppState,
    id: Uuid,
) -> Result<crate::entities::downloads::Model, ApiError> {
    service(state)
        .get_download(id)
        .await?
        .ok_or_else(|| DownloadsError::not_found("Download").into())
}

/// Pauses a download in its client.
#[utoipa::path(
    post,
    path = "/{id}/pause",
    operation_id = "downloads_pause_download",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    responses(
        (status = 200, description = "Paused", body = DownloadResponse),
        (status = 404, description = "Download not found"),
        (status = 503, description = "Download client unavailable")
    )
)]
pub(crate) async fn pause_download(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<Uuid>,
) -> Result<Json<DownloadResponse>, ApiError> {
    let downloads = service(&state);
    let row = load_row(&state, id).await?;
    downloads
        .pause_download(row, "user", &p.user_id.to_string())
        .await?;
    Ok(Json(DownloadResponse {
        data: downloads.download_view(id).await?,
    }))
}

/// Resumes a paused download in its client.
#[utoipa::path(
    post,
    path = "/{id}/resume",
    operation_id = "downloads_resume_download",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    responses(
        (status = 200, description = "Resumed", body = DownloadResponse),
        (status = 404, description = "Download not found"),
        (status = 503, description = "Download client unavailable")
    )
)]
pub(crate) async fn resume_download(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<Uuid>,
) -> Result<Json<DownloadResponse>, ApiError> {
    let downloads = service(&state);
    let row = load_row(&state, id).await?;
    downloads
        .resume_download(row, "user", &p.user_id.to_string())
        .await?;
    Ok(Json(DownloadResponse {
        data: downloads.download_view(id).await?,
    }))
}

/// Cancels a download, removes it from its client and deletes its row.
#[utoipa::path(
    post,
    path = "/{id}/cancel",
    operation_id = "downloads_cancel_download",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    responses(
        (status = 200, description = "Cancelled", body = DownloadResponse),
        (status = 404, description = "Download not found"),
        (status = 503, description = "Download client unavailable")
    )
)]
pub(crate) async fn cancel_download(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<Uuid>,
    Query(query): Query<ClearCompletedParams>,
) -> Result<Json<DownloadResponse>, ApiError> {
    let downloads = service(&state);
    let row = load_row(&state, id).await?;
    let view = downloads
        .download_view(id)
        .await
        .unwrap_or_else(|_| crate::history::basic_view(&row));
    downloads
        .cancel_download(
            row,
            query.delete_files.unwrap_or(false),
            "user",
            &p.user_id.to_string(),
        )
        .await?;
    Ok(Json(DownloadResponse { data: view }))
}

#[derive(Debug, Default, Deserialize, ToSchema)]
pub(crate) struct RejectDownloadRequest {
    pub failure_reason: Option<String>,
    pub ttl_days: Option<i64>,
}

/// Rejects a release: blacklists it, removes it from its client, deletes the
/// row and queues a replacement search.
#[utoipa::path(
    post,
    path = "/{id}/reject",
    operation_id = "downloads_reject_download",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    request_body = RejectDownloadRequest,
    responses(
        (status = 200, description = "Rejected", body = DownloadResponse),
        (status = 404, description = "Download not found")
    )
)]
pub(crate) async fn reject_download(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<Uuid>,
    body: Option<Json<RejectDownloadRequest>>,
) -> Result<Json<DownloadResponse>, ApiError> {
    let downloads = service(&state);
    let row = load_row(&state, id).await?;
    let view = downloads
        .download_view(id)
        .await
        .unwrap_or_else(|_| crate::history::basic_view(&row));
    let body = body.map(|Json(body)| body).unwrap_or_default();
    downloads
        .reject_release(
            row,
            body.failure_reason.as_deref().unwrap_or("rejected_by_user"),
            body.ttl_days,
            "user",
            &p.user_id.to_string(),
        )
        .await?;
    Ok(Json(DownloadResponse { data: view }))
}

/// Retries an import or re-grabs the release.
#[utoipa::path(
    post,
    path = "/{id}/retry",
    operation_id = "downloads_retry_download",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    request_body = RetryDownloadRequest,
    responses(
        (status = 200, description = "Retried", body = DownloadResponse),
        (status = 404, description = "Download not found"),
        (status = 409, description = "`already_imported`, `import_running` or `rematch_running`"),
        (status = 422, description = "Invalid retry kind")
    )
)]
pub(crate) async fn retry_download(
    State(state): State<AppState>,
    AtLeast(_): EditorUser,
    Path(id): Path<Uuid>,
    body: Option<Json<RetryDownloadRequest>>,
) -> Result<Json<DownloadResponse>, ApiError> {
    let downloads = service(&state);
    let kind = match body
        .and_then(|Json(body)| body.kind)
        .as_deref()
        .map(str::trim)
    {
        None | Some("") => None,
        Some("import") => Some(RetryKind::Import),
        Some("regrab") => Some(RetryKind::Regrab),
        Some(other) => {
            return Err(DownloadsError::invalid(format!(
                "kind must be one of: import, regrab (got {other:?})"
            ))
            .into());
        }
    };
    let updated = downloads.retry_download(id, kind).await?;
    Ok(Json(DownloadResponse {
        data: downloads.download_view(updated.id.0).await?,
    }))
}

/// Records a removal request for a download (executed asynchronously by
/// `Mydia.Jobs.RemoveDownload`).
#[utoipa::path(
    post,
    path = "/{id}/remove",
    operation_id = "downloads_remove_download",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    request_body = RemoveDownloadRequest,
    responses(
        (status = 202, description = "Removal requested", body = DownloadResponse),
        (status = 404, description = "Download not found"),
        (status = 409, description = "Removal already in progress")
    )
)]
pub(crate) async fn remove_download(
    State(state): State<AppState>,
    AtLeast(_): EditorUser,
    Path(id): Path<Uuid>,
    body: Option<Json<RemoveDownloadRequest>>,
) -> Result<(StatusCode, Json<DownloadResponse>), ApiError> {
    let downloads = service(&state);
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let kind = match body.kind.as_deref() {
        None | Some("" | "cancel") => RemovalKind::Cancel,
        Some("clear") => RemovalKind::Clear,
        Some("reject") => RemovalKind::Reject,
        Some(other) => {
            return Err(DownloadsError::invalid(format!(
                "kind must be one of: cancel, clear, reject (got {other:?})"
            ))
            .into());
        }
    };
    downloads
        .request_removal(id, kind, body.delete_files.unwrap_or(false))
        .await?;
    let view = downloads.download_view(id).await?;
    Ok((StatusCode::ACCEPTED, Json(DownloadResponse { data: view })))
}

/// Retries a removal that gave up.
#[utoipa::path(
    post,
    path = "/{id}/retry-removal",
    operation_id = "downloads_retry_removal",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    responses(
        (status = 202, description = "Removal requested", body = DownloadResponse),
        (status = 404, description = "Download not found")
    )
)]
pub(crate) async fn retry_removal(
    State(state): State<AppState>,
    AtLeast(_): EditorUser,
    Path(id): Path<Uuid>,
) -> Result<(StatusCode, Json<DownloadResponse>), ApiError> {
    let downloads = service(&state);
    downloads.retry_removal(id).await?;
    let view = downloads.download_view(id).await?;
    Ok((StatusCode::ACCEPTED, Json(DownloadResponse { data: view })))
}

/// Re-matches an already-imported download to a corrected movie or episode
/// (`Mydia.Downloads.Queue.rematch_imported_download/3`): validates the
/// download, target and destination library, then enqueues
/// `Mydia.Jobs.MediaRematch`. Answers `unchanged` when the target already
/// matches; refusals carry Elixir's error codes as the message
/// (`not_imported`, `not_single_target`, `multiple_files`,
/// `no_imported_file`, `no_library_path`, `library_type_mismatch`).
#[utoipa::path(
    post,
    path = "/{id}/rematch",
    operation_id = "downloads_rematch_download",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    request_body = RematchDownloadRequest,
    responses(
        (status = 200, description = "Re-match result", body = RematchDownloadResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user"),
        (status = 404, description = "Download not found"),
        (status = 409, description = "`rematch_running`: a re-match of this download is running"),
        (status = 422, description = "Re-match refused (error code in message)")
    )
)]
pub(crate) async fn rematch_download(
    State(state): State<AppState>,
    AtLeast(principal): EditorUser,
    Path(id): Path<Uuid>,
    body: Option<Json<RematchDownloadRequest>>,
) -> Result<Json<RematchDownloadResponse>, ApiError> {
    let request = body.map(|Json(body)| body).unwrap_or_default();
    if let Some(media_item_id) = request.media_item_id {
        crate::matching_api::check_visible(&state, &principal, media_item_id).await?;
    }
    if let Some(episode_id) = request.episode_id {
        crate::matching_api::check_episode_visible(&state, &principal, episode_id).await?;
    }
    let outcome = service(&state)
        .rematch_imported_download(id, request.media_item_id, request.episode_id)
        .await?;
    Ok(Json(RematchDownloadResponse {
        data: RematchDownloadPayload {
            download_id: id,
            status: outcome,
        },
    }))
}

/// Dismisses a download row without contacting its client.
#[utoipa::path(
    delete,
    path = "/{id}",
    operation_id = "downloads_dismiss_download",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Download id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "Download not found")
    )
)]
pub(crate) async fn dismiss_download(
    State(state): State<AppState>,
    AtLeast(_): EditorUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let downloads = service(&state);
    let row = load_row(&state, id).await?;
    downloads.dismiss_download(row).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Clears all imported downloads (removing them from their clients first).
#[utoipa::path(
    post,
    path = "/clear-completed",
    operation_id = "downloads_clear_completed",
    tag = "downloads",
    params(ClearCompletedParams),
    request_body = ClearCompletedRequest,
    responses(
        (status = 200, description = "Cleared count", body = ClearCompletedResponse),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn clear_completed(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Query(query): Query<ClearCompletedParams>,
    body: Option<Json<ClearCompletedRequest>>,
) -> Result<Json<ClearCompletedResponse>, ApiError> {
    let delete_files = body
        .and_then(|Json(body)| body.delete_files)
        .or(query.delete_files)
        .unwrap_or(false);
    let cleared = service(&state)
        .clear_all_completed(delete_files, "user", &p.user_id.to_string())
        .await?;
    Ok(Json(ClearCompletedResponse { cleared }))
}

/// Deletes the orphaned downloads that reference a client Mydia no longer
/// tracks (the Issues tab's "Clear them"). Removes records from Mydia only.
#[utoipa::path(
    post,
    path = "/removed-clients/clear",
    operation_id = "downloads_clear_removed_client",
    tag = "downloads",
    request_body = ClearRemovedClientRequest,
    responses(
        (status = 200, description = "Cleared count", body = ClearCompletedResponse),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn clear_removed_client(
    State(state): State<AppState>,
    AtLeast(_): EditorUser,
    Json(body): Json<ClearRemovedClientRequest>,
) -> Result<Json<ClearCompletedResponse>, ApiError> {
    let cleared = service(&state)
        .clear_downloads_for_removed_client(&body.client)
        .await?;
    Ok(Json(ClearCompletedResponse { cleared }))
}

// ── Path mapping endpoints ─────────────────────────────────────────────────

/// Lists path mappings, longest remote prefix first.
#[utoipa::path(
    get,
    path = "/path-mappings",
    operation_id = "downloads_list_path_mappings",
    tag = "downloads",
    responses(
        (status = 200, description = "Path mappings", body = PathMappingListResponse),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_path_mappings(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<PathMappingListResponse>, ApiError> {
    Ok(Json(PathMappingListResponse {
        data: service(&state).list_path_mappings().await?,
    }))
}

/// Lists distinct remote paths from failed path-mapping mismatches.
#[utoipa::path(
    get,
    path = "/path-mappings/suggestions",
    operation_id = "downloads_list_path_mapping_suggestions",
    tag = "downloads",
    responses(
        (status = 200, description = "Suggested remote prefixes", body = PathMappingSuggestionsResponse)
    )
)]
pub(crate) async fn path_mapping_suggestions(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<PathMappingSuggestionsResponse>, ApiError> {
    Ok(Json(PathMappingSuggestionsResponse {
        data: service(&state).list_failed_remote_paths().await?,
    }))
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirectoriesQuery {
    #[serde(default)]
    path: String,
}

/// Lists the directories on Mydia's own filesystem a partly typed local
/// prefix may mean.
#[utoipa::path(
    get,
    path = "/path-mappings/directories",
    operation_id = "downloads_list_path_mapping_directories",
    tag = "downloads",
    params(("path" = Option<String>, Query, description = "The path typed so far")),
    responses(
        (status = 200, description = "Matching directories", body = PathMappingSuggestionsResponse)
    )
)]
pub(crate) async fn path_mapping_directories(
    AtLeast(_): AdminUser,
    Query(query): Query<DirectoriesQuery>,
) -> Result<Json<PathMappingSuggestionsResponse>, ApiError> {
    let data = tokio::task::spawn_blocking(move || crate::directories::suggest(&query.path))
        .await
        .unwrap_or_default();
    Ok(Json(PathMappingSuggestionsResponse { data }))
}

/// Creates a path mapping.
#[utoipa::path(
    post,
    path = "/path-mappings",
    operation_id = "downloads_create_path_mapping",
    tag = "downloads",
    request_body = PathMappingInput,
    responses(
        (status = 201, description = "Created", body = PathMappingResponse),
        (status = 409, description = "Remote prefix already taken"),
        (status = 422, description = "Invalid mapping")
    )
)]
pub(crate) async fn create_path_mapping(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Json(input): Json<PathMappingInput>,
) -> Result<(StatusCode, Json<PathMappingResponse>), ApiError> {
    let view = service(&state).create_path_mapping(input).await?;
    Ok((
        StatusCode::CREATED,
        Json(PathMappingResponse { data: view }),
    ))
}

/// Creates a path mapping and re-runs every failed import it covers
/// (`apply_mapping_and_retry` in `DownloadsLive.Index`).
#[utoipa::path(
    post,
    path = "/path-mappings/apply",
    operation_id = "downloads_apply_path_mapping",
    tag = "downloads",
    request_body = PathMappingInput,
    responses(
        (status = 200, description = "Mapping applied and affected downloads retried", body = ApplyPathMappingResponse),
        (status = 409, description = "Remote prefix already taken"),
        (status = 422, description = "Invalid mapping")
    )
)]
pub(crate) async fn apply_path_mapping(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Json(input): Json<PathMappingInput>,
) -> Result<Json<ApplyPathMappingResponse>, ApiError> {
    let downloads = service(&state);
    let view = downloads.create_path_mapping(input).await?;
    let retried = downloads
        .retry_path_mapping_mismatches(&view.remote_prefix)
        .await?;
    Ok(Json(ApplyPathMappingResponse {
        data: view,
        retried: u64::try_from(retried).unwrap_or(u64::MAX),
    }))
}

/// Shows one path mapping.
#[utoipa::path(
    get,
    path = "/path-mappings/{id}",
    operation_id = "downloads_show_path_mapping",
    tag = "downloads",
    params(("id" = String, Path, description = "Path mapping id")),
    responses(
        (status = 200, description = "Path mapping", body = PathMappingResponse),
        (status = 404, description = "Path mapping not found")
    )
)]
pub(crate) async fn show_path_mapping(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
) -> Result<Json<PathMappingResponse>, ApiError> {
    Ok(Json(PathMappingResponse {
        data: service(&state).get_path_mapping(&id).await?,
    }))
}

/// Updates a path mapping.
#[utoipa::path(
    patch,
    path = "/path-mappings/{id}",
    operation_id = "downloads_update_path_mapping",
    tag = "downloads",
    params(("id" = String, Path, description = "Path mapping id")),
    request_body = PathMappingInput,
    responses(
        (status = 200, description = "Updated", body = PathMappingResponse),
        (status = 404, description = "Path mapping not found"),
        (status = 409, description = "Remote prefix already taken"),
        (status = 422, description = "Invalid or runtime-configured mapping")
    )
)]
pub(crate) async fn update_path_mapping(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
    Json(input): Json<PathMappingInput>,
) -> Result<Json<PathMappingResponse>, ApiError> {
    Ok(Json(PathMappingResponse {
        data: service(&state).update_path_mapping(&id, input).await?,
    }))
}

/// Deletes a path mapping.
#[utoipa::path(
    delete,
    path = "/path-mappings/{id}",
    operation_id = "downloads_delete_path_mapping",
    tag = "downloads",
    params(("id" = String, Path, description = "Path mapping id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "Path mapping not found"),
        (status = 422, description = "Runtime-configured mapping is read-only")
    )
)]
pub(crate) async fn delete_path_mapping(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    service(&state).delete_path_mapping(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ── Release blacklist endpoints ────────────────────────────────────────────

/// Lists release-blacklist rows newest first, with the total and filter options.
#[utoipa::path(
    get,
    path = "/release-blacklist",
    operation_id = "downloads_list_blacklist",
    tag = "downloads",
    params(BlacklistParams),
    responses(
        (status = 200, description = "Blacklist rows", body = BlacklistListResponse),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_blacklist(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Query(params): Query<BlacklistParams>,
) -> Result<Json<BlacklistListResponse>, ApiError> {
    let limit = match params.limit.as_deref() {
        None => 50,
        Some(raw) => raw
            .trim()
            .parse::<u64>()
            .map_err(|_| DownloadsError::invalid("limit must be a non-negative integer"))?,
    };
    let offset = match params.offset.as_deref() {
        None => 0,
        Some(raw) => raw
            .trim()
            .parse::<u64>()
            .map_err(|_| DownloadsError::invalid("offset must be a non-negative integer"))?,
    };
    let downloads = service(&state);
    let data = downloads
        .list_blacklist(params.failure_reason.as_deref(), limit, offset)
        .await?;
    let total = downloads
        .count_blacklist(params.failure_reason.as_deref())
        .await?;
    let failure_reasons = downloads.list_blacklist_failure_reasons().await?;
    Ok(Json(BlacklistListResponse {
        data,
        total,
        failure_reasons,
    }))
}

/// Adds a release-blacklist row.
#[utoipa::path(
    post,
    path = "/release-blacklist",
    operation_id = "downloads_create_blacklist",
    tag = "downloads",
    request_body = ReleaseBlacklistInput,
    responses(
        (status = 201, description = "Created", body = BlacklistResponse),
        (status = 422, description = "Invalid row")
    )
)]
pub(crate) async fn create_blacklist(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Json(input): Json<ReleaseBlacklistInput>,
) -> Result<(StatusCode, Json<BlacklistResponse>), ApiError> {
    let opts = crate::blacklist::BanOptions {
        expires_at: input.expires_at.map(Some),
        ttl_days: input.ttl_days,
        info_hash: input.info_hash.clone(),
        fallback_guid: input.fallback_guid.clone(),
    };
    let row = service(&state)
        .add_blacklist(
            &input.indexer,
            &input.guid,
            &input.title,
            &input.failure_reason,
            &opts,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(BlacklistResponse { data: row })))
}

/// Removes a blacklist row.
#[utoipa::path(
    delete,
    path = "/release-blacklist/{id}",
    operation_id = "downloads_delete_blacklist",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Blacklist row id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "Blacklist row not found")
    )
)]
pub(crate) async fn delete_blacklist(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    service(&state).remove_blacklist(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Blocks a blacklist row forever (clears `expires_at`).
#[utoipa::path(
    post,
    path = "/release-blacklist/{id}/block-forever",
    operation_id = "downloads_block_forever_blacklist",
    tag = "downloads",
    params(("id" = Uuid, Path, description = "Blacklist row id")),
    responses(
        (status = 200, description = "Blocked forever", body = BlacklistResponse),
        (status = 404, description = "Blacklist row not found")
    )
)]
pub(crate) async fn block_forever_blacklist(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<Uuid>,
) -> Result<Json<BlacklistResponse>, ApiError> {
    Ok(Json(BlacklistResponse {
        data: service(&state).block_blacklist_forever(id).await?,
    }))
}

/// Deletes all expired blacklist rows.
#[utoipa::path(
    post,
    path = "/release-blacklist/cleanup",
    operation_id = "downloads_cleanup_blacklist",
    tag = "downloads",
    responses(
        (status = 200, description = "Rows deleted", body = CleanupResponse)
    )
)]
pub(crate) async fn cleanup_blacklist(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<CleanupResponse>, ApiError> {
    Ok(Json(CleanupResponse {
        deleted: service(&state).cleanup_expired_blacklist().await?,
    }))
}
