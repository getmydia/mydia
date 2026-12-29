//! REST under `/api/v1/library` for the `/import` and `/review` pages:
//! import runs, candidate/group review, edits, local show creation and the
//! queued accept/delete/rematch operations. Thin: everything goes through
//! [`Library`]. Import and review actions require an editor
//! (`Authorization.authorize_import_media/1`, `can_create_media?` =
//! admin/user); deleting candidate files uses the same admin/user delete
//! permission Elixir's `authorize_delete_media/1` checks.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use mydia_http::auth::{AtLeast, EditorUser};
use mydia_http::{ApiError, AppState};
use mydia_jobs::Jobs;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use super::review::{
    BandCounts, BulkSelection, CandidateFilter, CandidatePage, CandidatePatch, CandidateStatus,
    GroupMatchInput, ImportCandidateGroupView, ImportCandidateView, ImportMembers,
    LibraryImportCounts, QueueApplyResult, QueueDeleteResult, QueueRematchResult, ReviewBand,
};
use super::run_files::{ImportedTitle, ImportedTitles};
use super::runs::{ImportMode, ImportPhase, ImportRunView, ImportStatus};
use crate::{Library, LibraryError};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/import/runs", get(list_runs).post(start_run))
        .route("/import/runs/active", get(active_runs))
        .route("/import/runs/last", get(last_run))
        .route("/import/runs/{id}", get(get_run))
        .route("/import/runs/{id}/stop", post(stop_run))
        .route("/import/runs/{id}/titles", get(run_titles))
        .route("/import/clear", post(clear))
        .route("/import/libraries", get(library_counts))
        .route("/import/pending", get(pending_count))
        .route("/import/candidates", get(list_candidates))
        .route("/import/candidates/bands", get(band_counts))
        .route("/import/candidates/dismiss", post(dismiss))
        .route("/import/candidates/restore", post(restore))
        .route("/import/candidates/accept", post(accept))
        .route("/import/candidates/accept-all", post(accept_all))
        .route("/import/candidates/cancel", post(cancel))
        .route("/import/candidates/delete", post(queue_delete))
        .route("/import/candidates/delete/count", post(count_delete))
        .route("/import/candidates/rematch", post(rematch))
        .route(
            "/import/candidates/{id}",
            get(get_candidate)
                .patch(patch_candidate)
                .delete(delete_candidate),
        )
        .route("/import/candidates/{id}/episode", patch(update_episode))
        .route("/import/groups/{anchor_key}", get(get_group))
        .route("/import/groups/{anchor_key}/members", get(group_members))
        .route("/import/groups/{anchor_key}/match", post(change_match))
        .route(
            "/import/groups/{anchor_key}/local-show",
            post(create_local_show),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_runs,
        active_runs,
        last_run,
        get_run,
        run_titles,
        start_run,
        stop_run,
        clear,
        library_counts,
        pending_count,
        list_candidates,
        band_counts,
        get_candidate,
        patch_candidate,
        update_episode,
        delete_candidate,
        dismiss,
        restore,
        accept,
        accept_all,
        cancel,
        queue_delete,
        count_delete,
        rematch,
        get_group,
        group_members,
        change_match,
        create_local_show
    ),
    components(schemas(
        ImportRunView,
        ImportMode,
        ImportStatus,
        ImportPhase,
        ImportedTitle,
        ImportedTitles,
        ImportCandidateView,
        ImportCandidateGroupView,
        CandidatePage,
        CandidatePatch,
        GroupMatchInput,
        BulkSelection,
        BandCounts,
        QueueApplyResult,
        QueueDeleteResult,
        QueueRematchResult,
        ImportMembers,
        LibraryImportCounts,
        StartImportRequest,
        ClearImportRequest,
        ClearImportResult,
        LibraryPathBody,
        UpdateEpisodeBody,
        UpdatedCount,
        QueueCancelResult,
        SelectionFileCount,
        LocalShowResult,
        PendingCount
    )),
    tags((name = "library", description = "Library listing"))
)]
pub(crate) struct Doc;

fn library(state: &AppState) -> Library {
    Library::from_state(state)
}

pub(super) fn jobs_for(state: &AppState) -> Jobs {
    state.services.get::<Jobs>().map_or_else(
        || Jobs::new(state.db.clone(), state.clock.clone()),
        |jobs| (*jobs).clone(),
    )
}

fn parse_uuid_param(value: &str, name: &str) -> Result<Uuid, LibraryError> {
    Uuid::parse_str(value).map_err(|_| LibraryError::Invalid(format!("`{name}` must be a UUID")))
}

fn parse_optional_uuid(value: Option<&str>, name: &str) -> Result<Option<Uuid>, LibraryError> {
    match value.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(v) => Ok(Some(parse_uuid_param(v, name)?)),
    }
}

fn parse_status_band(status: Option<&str>, band: Option<&str>) -> (CandidateStatus, ReviewBand) {
    let mut parsed_status = status
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(CandidateStatus::parse);
    let mut parsed_band = ReviewBand::All;
    if let Some(raw) = band.map(str::trim).filter(|s| !s.is_empty()) {
        match raw {
            "queued" => parsed_status = Some(CandidateStatus::Queued),
            "ignored" | "dismissed" => parsed_status = Some(CandidateStatus::Ignored),
            other => parsed_band = ReviewBand::parse(other).unwrap_or(ReviewBand::All),
        }
    }
    (
        parsed_status.unwrap_or(CandidateStatus::Pending),
        parsed_band,
    )
}

// --- Request / response types -----------------------------------------------

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryImportStartRequest)]
pub(crate) struct StartImportRequest {
    library_path_id: Uuid,
    /// `review` (default) or `unattended`.
    mode: Option<ImportMode>,
    /// Elixir's start form parameter: true selects unattended mode.
    auto_import: Option<bool>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryImportLibraryPathBody)]
pub(crate) struct LibraryPathBody {
    library_path_id: Uuid,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryImportClearResult)]
pub(crate) struct ClearImportResult {
    /// Undismissed candidates removed (plus run history rows).
    candidates: u64,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryImportClearRequest)]
pub(crate) struct ClearImportRequest {
    library_path_id: Uuid,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct RunsParams {
    library_path_id: Option<String>,
    limit: Option<u64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct RunListParams {
    library_path_id: String,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct RunTitlesParams {
    offset: Option<usize>,
    /// 20 by default, at most 200.
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct LibraryPathQuery {
    library_path_id: String,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct CandidateParams {
    library_path_id: Option<String>,
    /// `pending` (default), `queued`, `ignored`/`dismissed` or `all`.
    status: Option<String>,
    /// `all` (default), `ready`, `needs_attention`, `no_match`, or the status
    /// shorthands `queued` / `ignored`.
    band: Option<String>,
    q: Option<String>,
    anchor_key: Option<String>,
    offset: Option<u64>,
    limit: Option<u64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct BandParams {
    library_path_id: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct GroupParams {
    library_path_id: String,
    status: Option<String>,
    band: Option<String>,
    q: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryImportEpisodeUpdate)]
pub(crate) struct UpdateEpisodeBody {
    season: Option<Value>,
    episode: Option<Value>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryImportUpdated)]
pub(crate) struct UpdatedCount {
    updated: u64,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryQueueCancelResult)]
pub(crate) struct QueueCancelResult {
    returned: u64,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibrarySelectionFileCount)]
pub(crate) struct SelectionFileCount {
    files: u64,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryLocalShowResult)]
pub(crate) struct LocalShowResult {
    media_item_id: Uuid,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryImportPendingCount)]
pub(crate) struct PendingCount {
    pending: u64,
}

// --- Import runs ------------------------------------------------------------

/// Lists import runs, newest first.
#[utoipa::path(
    get,
    path = "/import/runs",
    operation_id = "library_list_import_runs",
    tag = "library",
    params(RunsParams),
    responses(
        (status = 200, description = "Import runs", body = Vec<ImportRunView>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn list_runs(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Query(params): Query<RunsParams>,
) -> Result<Json<Vec<ImportRunView>>, ApiError> {
    let lp = parse_optional_uuid(params.library_path_id.as_deref(), "library_path_id")?;
    Ok(Json(
        library(&state)
            .list_import_runs(&p, lp, params.limit)
            .await?,
    ))
}

/// Active (`running` or `stopping`) import runs.
#[utoipa::path(
    get,
    path = "/import/runs/active",
    operation_id = "library_list_active_import_runs",
    tag = "library",
    responses(
        (status = 200, description = "Active runs", body = Vec<ImportRunView>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn active_runs(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
) -> Result<Json<Vec<ImportRunView>>, ApiError> {
    Ok(Json(library(&state).list_active_import_runs(&p).await?))
}

/// Most recent run for one library path, or `null`.
#[utoipa::path(
    get,
    path = "/import/runs/last",
    operation_id = "library_get_last_import_run",
    tag = "library",
    params(RunListParams),
    responses(
        (status = 200, description = "The last run, or null", body = Option<ImportRunView>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn last_run(
    State(state): State<AppState>,
    AtLeast(_p): EditorUser,
    Query(params): Query<RunListParams>,
) -> Result<Json<Option<ImportRunView>>, ApiError> {
    let lp = parse_uuid_param(&params.library_path_id, "library_path_id")?;
    Ok(Json(library(&state).last_import_run(lp).await?))
}

/// One import run.
#[utoipa::path(
    get,
    path = "/import/runs/{id}",
    operation_id = "library_get_import_run",
    tag = "library",
    params(("id" = String, Path, description = "Import run id")),
    responses(
        (status = 200, description = "The run", body = ImportRunView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media"),
        (status = 404, description = "No such run")
    )
)]
pub(crate) async fn get_run(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<ImportRunView>, ApiError> {
    let id = parse_uuid_param(&id, "id")?;
    Ok(Json(library(&state).get_import_run(&p, id).await?))
}

/// The movies and shows an import run added files to on its own, by title.
#[utoipa::path(
    get,
    path = "/import/runs/{id}/titles",
    operation_id = "library_list_import_run_titles",
    tag = "library",
    params(("id" = String, Path, description = "Import run id"), RunTitlesParams),
    responses(
        (status = 200, description = "A page of titles", body = ImportedTitles),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media"),
        (status = 404, description = "No such run")
    )
)]
pub(crate) async fn run_titles(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Query(params): Query<RunTitlesParams>,
) -> Result<Json<ImportedTitles>, ApiError> {
    let id = parse_uuid_param(&id, "id")?;
    let page = library(&state)
        .import_run_titles(&p, id, params.offset.unwrap_or(0), params.limit)
        .await?;
    Ok(Json(page))
}

/// Starts an import run for a library path and enqueues `Mydia.Jobs.ImportRun`.
#[utoipa::path(
    post,
    path = "/import/runs",
    operation_id = "library_start_import_run",
    tag = "library",
    request_body = StartImportRequest,
    responses(
        (status = 201, description = "Started", body = ImportRunView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media"),
        (status = 404, description = "No such library path"),
        (status = 409, description = "That library already has an active import run"),
        (status = 422, description = "Library type cannot be imported")
    )
)]
pub(crate) async fn start_run(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<StartImportRequest>,
) -> Result<(StatusCode, Json<ImportRunView>), ApiError> {
    let mode = body.mode.unwrap_or({
        if body.auto_import == Some(true) {
            ImportMode::Unattended
        } else {
            ImportMode::Review
        }
    });
    let jobs = jobs_for(&state);
    let run = library(&state)
        .start_import_run(&p, body.library_path_id, mode, Some(&jobs))
        .await?;
    Ok((StatusCode::CREATED, Json(run)))
}

/// Requests cooperative stop for a running import run.
#[utoipa::path(
    post,
    path = "/import/runs/{id}/stop",
    operation_id = "library_stop_import_run",
    tag = "library",
    params(("id" = String, Path, description = "Import run id")),
    responses(
        (status = 200, description = "Stop requested", body = ImportRunView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media"),
        (status = 404, description = "No such run"),
        (status = 422, description = "The run is not running")
    )
)]
pub(crate) async fn stop_run(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<ImportRunView>, ApiError> {
    let id = parse_uuid_param(&id, "id")?;
    Ok(Json(library(&state).stop_import_run(&p, id).await?))
}

/// Clears a library path's undismissed candidates and run history.
#[utoipa::path(
    post,
    path = "/import/clear",
    operation_id = "library_clear_import_state",
    tag = "library",
    request_body = ClearImportRequest,
    responses(
        (status = 200, description = "Cleared", body = ClearImportResult),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media"),
        (status = 409, description = "Library path has an active import run")
    )
)]
pub(crate) async fn clear(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<ClearImportRequest>,
) -> Result<Json<ClearImportResult>, ApiError> {
    let candidates = library(&state)
        .clear_library_import_state(&p, body.library_path_id)
        .await?;
    Ok(Json(ClearImportResult { candidates }))
}

/// Per-library pending group counts for the import picker.
#[utoipa::path(
    get,
    path = "/import/libraries",
    operation_id = "library_list_import_library_counts",
    tag = "library",
    responses(
        (status = 200, description = "Counts by library", body = LibraryImportCounts),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn library_counts(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
) -> Result<Json<LibraryImportCounts>, ApiError> {
    Ok(Json(library(&state).import_library_counts(&p).await?))
}

/// Total pending groups across importable library paths (the nav badge).
#[utoipa::path(
    get,
    path = "/import/pending",
    operation_id = "library_count_pending_import_candidates",
    tag = "library",
    responses(
        (status = 200, description = "Pending groups", body = PendingCount),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn pending_count(
    State(state): State<AppState>,
    AtLeast(_p): EditorUser,
) -> Result<Json<PendingCount>, ApiError> {
    let pending = library(&state).count_pending_candidates().await?;
    Ok(Json(PendingCount { pending }))
}

// --- Candidates / groups ----------------------------------------------------

/// Lists candidates and group rollups with band counts.
#[utoipa::path(
    get,
    path = "/import/candidates",
    operation_id = "library_list_import_candidates",
    tag = "library",
    params(CandidateParams),
    responses(
        (status = 200, description = "One page of review candidates", body = CandidatePage),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn list_candidates(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Query(params): Query<CandidateParams>,
) -> Result<Json<CandidatePage>, ApiError> {
    let library_path_id =
        parse_optional_uuid(params.library_path_id.as_deref(), "library_path_id")?;
    let (status, band) = parse_status_band(params.status.as_deref(), params.band.as_deref());
    let page = library(&state)
        .list_import_candidates(
            &p,
            CandidateFilter {
                library_path_id,
                status,
                band,
                anchor_key: params.anchor_key,
                q: params.q,
                offset: params.offset.unwrap_or(0),
                limit: params.limit.unwrap_or(0),
            },
        )
        .await?;
    Ok(Json(page))
}

/// Pending band counts plus queued and ignored group counts.
#[utoipa::path(
    get,
    path = "/import/candidates/bands",
    operation_id = "library_get_import_band_counts",
    tag = "library",
    params(BandParams),
    responses(
        (status = 200, description = "Band counts", body = BandCounts),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn band_counts(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Query(params): Query<BandParams>,
) -> Result<Json<BandCounts>, ApiError> {
    let _ = p;
    let lp = parse_optional_uuid(params.library_path_id.as_deref(), "library_path_id")?;
    Ok(Json(library(&state).band_counts(lp).await?))
}

fn candidate_gone() -> ApiError {
    ApiError::not_found("Import candidate not found")
}

fn group_gone() -> ApiError {
    ApiError::not_found("That group is no longer available.")
}

/// One import candidate.
#[utoipa::path(
    get,
    path = "/import/candidates/{id}",
    operation_id = "library_get_import_candidate",
    tag = "library",
    params(("id" = String, Path, description = "Import candidate id")),
    responses(
        (status = 200, description = "The candidate", body = ImportCandidateView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media"),
        (status = 404, description = "No such candidate")
    )
)]
pub(crate) async fn get_candidate(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<ImportCandidateView>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| candidate_gone())?;
    library(&state)
        .get_import_candidate(&p, id)
        .await
        .map(Json)
        .map_err(ApiError::from)
}

/// Patches a candidate's assignment (provider, season/episode, title, dismissal).
#[utoipa::path(
    patch,
    path = "/import/candidates/{id}",
    operation_id = "library_update_import_candidate",
    tag = "library",
    params(("id" = String, Path, description = "Import candidate id")),
    request_body = CandidatePatch,
    responses(
        (status = 200, description = "The candidate, changed", body = ImportCandidateView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media"),
        (status = 404, description = "No such candidate"),
        (status = 422, description = "Invalid value")
    )
)]
pub(crate) async fn patch_candidate(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(patch): Json<CandidatePatch>,
) -> Result<Json<ImportCandidateView>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| candidate_gone())?;
    Ok(Json(
        library(&state)
            .update_import_candidate(&p, id, patch)
            .await?,
    ))
}

/// Updates one candidate's season and episode numbers.
#[utoipa::path(
    patch,
    path = "/import/candidates/{id}/episode",
    operation_id = "library_update_import_candidate_episode",
    tag = "library",
    params(("id" = String, Path, description = "Import candidate id")),
    request_body = UpdateEpisodeBody,
    responses(
        (status = 200, description = "The candidate, changed", body = ImportCandidateView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media"),
        (status = 404, description = "No such candidate")
    )
)]
pub(crate) async fn update_episode(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(body): Json<UpdateEpisodeBody>,
) -> Result<Json<ImportCandidateView>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| candidate_gone())?;
    Ok(Json(
        library(&state)
            .update_candidate_episode(&p, id, body.season.as_ref(), body.episode.as_ref())
            .await?,
    ))
}

/// Queues one candidate for deletion from disk (admin/delete-media permission).
#[utoipa::path(
    delete,
    path = "/import/candidates/{id}",
    operation_id = "library_delete_import_candidate",
    tag = "library",
    params(("id" = String, Path, description = "Import candidate id")),
    responses(
        (status = 202, description = "Queued for deletion", body = ImportCandidateView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not delete media"),
        (status = 404, description = "No such pending candidate")
    )
)]
pub(crate) async fn delete_candidate(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<ImportCandidateView>), ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| candidate_gone())?;
    let jobs = jobs_for(&state);
    let view = library(&state)
        .queue_delete_candidate(&p, id, Some(&jobs))
        .await?;
    Ok((StatusCode::ACCEPTED, Json(view)))
}

/// Dismisses a selection of pending candidates.
#[utoipa::path(
    post,
    path = "/import/candidates/dismiss",
    operation_id = "library_dismiss_import_candidates",
    tag = "library",
    request_body = BulkSelection,
    responses(
        (status = 200, description = "Dismissed", body = UpdatedCount),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn dismiss(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(sel): Json<BulkSelection>,
) -> Result<Json<UpdatedCount>, ApiError> {
    let updated = library(&state).dismiss_candidates(&p, sel).await?;
    Ok(Json(UpdatedCount { updated }))
}

/// Restores dismissed candidates to pending review.
#[utoipa::path(
    post,
    path = "/import/candidates/restore",
    operation_id = "library_restore_import_candidates",
    tag = "library",
    request_body = BulkSelection,
    responses(
        (status = 200, description = "Restored", body = UpdatedCount),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn restore(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(sel): Json<BulkSelection>,
) -> Result<Json<UpdatedCount>, ApiError> {
    let updated = library(&state).restore_candidates(&p, sel).await?;
    Ok(Json(UpdatedCount { updated }))
}

/// Queues a selection of eligible groups for import.
#[utoipa::path(
    post,
    path = "/import/candidates/accept",
    operation_id = "library_queue_apply_import_candidates",
    tag = "library",
    request_body = BulkSelection,
    responses(
        (status = 202, description = "Queued", body = QueueApplyResult),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn accept(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(sel): Json<BulkSelection>,
) -> Result<(StatusCode, Json<QueueApplyResult>), ApiError> {
    let jobs = jobs_for(&state);
    let result = library(&state)
        .queue_apply_candidates(&p, sel, Some(&jobs))
        .await?;
    Ok((StatusCode::ACCEPTED, Json(result)))
}

/// Queues every pending provider-matched group (skipping returned files).
#[utoipa::path(
    post,
    path = "/import/candidates/accept-all",
    operation_id = "library_queue_apply_all_import_candidates",
    tag = "library",
    request_body = LibraryPathBody,
    responses(
        (status = 202, description = "Queued", body = QueueApplyResult),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn accept_all(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<LibraryPathBody>,
) -> Result<(StatusCode, Json<QueueApplyResult>), ApiError> {
    let jobs = jobs_for(&state);
    let result = library(&state)
        .queue_apply_candidates(
            &p,
            BulkSelection {
                library_path_id: Some(body.library_path_id),
                status: Some(CandidateStatus::Pending),
                all_matching: true,
                exclude_returned: true,
                ..BulkSelection::default()
            },
            Some(&jobs),
        )
        .await?;
    Ok((StatusCode::ACCEPTED, Json(result)))
}

/// Cancels accept-queued candidates back to pending review.
#[utoipa::path(
    post,
    path = "/import/candidates/cancel",
    operation_id = "library_cancel_queued_import_candidates",
    tag = "library",
    request_body = BulkSelection,
    responses(
        (status = 202, description = "Returned to review", body = QueueCancelResult),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn cancel(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(sel): Json<BulkSelection>,
) -> Result<(StatusCode, Json<QueueCancelResult>), ApiError> {
    let returned = library(&state).cancel_queued_accept(&p, sel).await?;
    Ok((StatusCode::ACCEPTED, Json(QueueCancelResult { returned })))
}

/// Queues a selection of files for permanent deletion from disk.
#[utoipa::path(
    post,
    path = "/import/candidates/delete",
    operation_id = "library_queue_delete_import_candidates",
    tag = "library",
    request_body = BulkSelection,
    responses(
        (status = 202, description = "Deletion queued", body = QueueDeleteResult),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not delete media"),
        (status = 409, description = "Selection file count changed")
    )
)]
pub(crate) async fn queue_delete(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(sel): Json<BulkSelection>,
) -> Result<(StatusCode, Json<QueueDeleteResult>), ApiError> {
    let jobs = jobs_for(&state);
    let result = library(&state)
        .queue_delete_candidates(&p, sel, Some(&jobs))
        .await?;
    Ok((StatusCode::ACCEPTED, Json(result)))
}

/// Counts the files a queued delete of a selection would mark right now.
#[utoipa::path(
    post,
    path = "/import/candidates/delete/count",
    operation_id = "library_count_delete_import_candidates",
    tag = "library",
    request_body = BulkSelection,
    responses(
        (status = 200, description = "File count", body = SelectionFileCount),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not delete media")
    )
)]
pub(crate) async fn count_delete(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(sel): Json<BulkSelection>,
) -> Result<Json<SelectionFileCount>, ApiError> {
    let files = library(&state)
        .count_selected_candidate_files(&p, &sel)
        .await?;
    Ok(Json(SelectionFileCount { files }))
}

/// Queues a selection for metadata re-matching.
#[utoipa::path(
    post,
    path = "/import/candidates/rematch",
    operation_id = "library_queue_rematch_import_candidates",
    tag = "library",
    request_body = BulkSelection,
    responses(
        (status = 202, description = "Re-match queued", body = QueueRematchResult),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn rematch(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(sel): Json<BulkSelection>,
) -> Result<(StatusCode, Json<QueueRematchResult>), ApiError> {
    let jobs = jobs_for(&state);
    let result = library(&state)
        .queue_rematch_candidates(&p, sel, Some(&jobs))
        .await?;
    Ok((StatusCode::ACCEPTED, Json(result)))
}

/// One group's current aggregate row.
#[utoipa::path(
    get,
    path = "/import/groups/{anchor_key}",
    operation_id = "library_get_import_group",
    tag = "library",
    params(
        ("anchor_key" = String, Path, description = "Group anchor key"),
        GroupParams
    ),
    responses(
        (status = 200, description = "The group", body = ImportCandidateGroupView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media"),
        (status = 404, description = "That group is no longer available.")
    )
)]
pub(crate) async fn get_group(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(anchor_key): Path<String>,
    Query(params): Query<GroupParams>,
) -> Result<Json<ImportCandidateGroupView>, ApiError> {
    let lp = parse_uuid_param(&params.library_path_id, "library_path_id")?;
    let (status, band) = parse_status_band(params.status.as_deref(), params.band.as_deref());
    library(&state)
        .get_import_group(&p, lp, &anchor_key, status, band, params.q.as_deref())
        .await?
        .map(Json)
        .ok_or_else(group_gone)
}

/// A group's member candidates (up to 200) and undismissed total.
#[utoipa::path(
    get,
    path = "/import/groups/{anchor_key}/members",
    operation_id = "library_list_import_group_members",
    tag = "library",
    params(
        ("anchor_key" = String, Path, description = "Group anchor key"),
        LibraryPathQuery
    ),
    responses(
        (status = 200, description = "Members", body = ImportMembers),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media")
    )
)]
pub(crate) async fn group_members(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(anchor_key): Path<String>,
    Query(params): Query<LibraryPathQuery>,
) -> Result<Json<ImportMembers>, ApiError> {
    let lp = parse_uuid_param(&params.library_path_id, "library_path_id")?;
    Ok(Json(
        library(&state)
            .list_import_members(&p, lp, &anchor_key)
            .await?,
    ))
}

/// Applies a human-picked match to every undismissed candidate in a group.
#[utoipa::path(
    post,
    path = "/import/groups/{anchor_key}/match",
    operation_id = "library_change_import_group_match",
    tag = "library",
    params(
        ("anchor_key" = String, Path, description = "Group anchor key"),
        LibraryPathQuery
    ),
    request_body = GroupMatchInput,
    responses(
        (status = 200, description = "Updated", body = UpdatedCount),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media"),
        (status = 404, description = "That group is no longer available."),
        (status = 422, description = "Invalid match")
    )
)]
pub(crate) async fn change_match(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(anchor_key): Path<String>,
    Query(params): Query<LibraryPathQuery>,
    Json(input): Json<GroupMatchInput>,
) -> Result<Json<UpdatedCount>, ApiError> {
    let lp = parse_uuid_param(&params.library_path_id, "library_path_id")?;
    let updated = library(&state)
        .change_group_match(&p, lp, &anchor_key, input)
        .await?;
    Ok(Json(UpdatedCount { updated }))
}

/// Creates a synthetic local TV show from an anchor folder's candidates.
#[utoipa::path(
    post,
    path = "/import/groups/{anchor_key}/local-show",
    operation_id = "library_create_import_local_show",
    tag = "library",
    params(
        ("anchor_key" = String, Path, description = "Group anchor key"),
        LibraryPathQuery
    ),
    responses(
        (status = 201, description = "Created", body = LocalShowResult),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not import media"),
        (status = 404, description = "That group is no longer available."),
        (status = 409, description = "That show was already created from this folder.")
    )
)]
pub(crate) async fn create_local_show(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(anchor_key): Path<String>,
    Query(params): Query<LibraryPathQuery>,
) -> Result<(StatusCode, Json<LocalShowResult>), ApiError> {
    let lp = parse_uuid_param(&params.library_path_id, "library_path_id")?;
    let media_item_id = library(&state)
        .create_local_show(&p, lp, &anchor_key)
        .await?;
    Ok((StatusCode::CREATED, Json(LocalShowResult { media_item_id })))
}
