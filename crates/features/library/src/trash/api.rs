//! REST under `/api/v1/library/trash` for admins (Elixir's
//! `AdminTrashLive`): the page of trashed files with its reason counts,
//! single restore and purge, emptying, bulk actions in the background, and
//! the trash directory audit and sweep. Thin: everything goes through
//! [`Library`]. The sweep takes no path from the client: the server re-runs
//! the audit and sweeps what it reports.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use mydia_core::error::ErrorKind;
use mydia_http::auth::AdminUser;
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use super::store::{Audit, AuditEntry, Restored, SweepResult};
use super::{
    BulkAction, BulkResult, ReasonFilter, Selection, TrashActionDone, TrashError, TrashSummary,
    TrashedFile, retention_days,
};
use crate::Library;

/// Rows per page, as Elixir's `@per_page`.
const PER_PAGE: u64 = 50;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/trash", get(list))
        .route("/trash/empty", post(empty))
        .route("/trash/bulk", post(bulk))
        .route("/trash/audit", post(audit))
        .route("/trash/sweep", post(sweep))
        .route("/trash/{id}/restore", post(restore))
        .route("/trash/{id}", delete(purge))
}

#[derive(OpenApi)]
#[openapi(
    paths(list, restore, purge, empty, bulk, audit, sweep),
    components(schemas(
        TrashPage,
        TrashReasonCount,
        TrashedFile,
        TrashSummary,
        RestoreOutcome,
        RestoreStatus,
        PurgeOutcome,
        EmptyOutcome,
        BulkRequest,
        BulkAction,
        BulkSelection,
        BulkResult,
        Audit,
        AuditEntry,
        SweepResult
    )),
    tags((name = "library", description = "Library listing"))
)]
pub(crate) struct Doc;

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListParams {
    /// A trash reason, `unknown` for none, or empty/absent for all.
    reason: Option<String>,
    /// Zero-based page; clamped to the last page that holds a row.
    page: Option<u64>,
}

/// Visible trashed rows for one reason (`null`: unknown).
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TrashReasonCount {
    reason: Option<String>,
    count: u64,
}

/// One page of the trash.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TrashPage {
    files: Vec<TrashedFile>,
    /// Counts by reason, for the filter chips.
    counts: Vec<TrashReasonCount>,
    /// Rows the filter matches.
    total_matching: u64,
    /// The page shown, after clamping.
    page: u64,
    page_size: u64,
    summary: TrashSummary,
    /// `media.trash_retention_days`.
    retention_days: i64,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RestoreStatus {
    Restored,
    /// The library path was occupied: the trashed copy was kept.
    TrashCopyRetained,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RestoreOutcome {
    status: RestoreStatus,
    label: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PurgeOutcome {
    label: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct EmptyOutcome {
    count: u64,
}

/// A bulk selection: explicit ids, or every row matching a reason filter.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum BulkSelection {
    Ids { ids: Vec<Uuid> },
    AllMatching { reason: Option<String> },
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub(crate) struct BulkRequest {
    action: BulkAction,
    selection: BulkSelection,
}

fn gone() -> ApiError {
    ApiError::not_found("That file is no longer in the trash.")
}

fn parse_id(id: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(id).map_err(|_| gone())
}

fn matching(counts: &std::collections::BTreeMap<Option<String>, u64>, f: ReasonFilter) -> u64 {
    match f {
        ReasonFilter::All => counts.values().sum(),
        ReasonFilter::Unknown => counts.get(&None).copied().unwrap_or(0),
        ReasonFilter::Reason(r) => counts
            .get(&Some(r.as_str().to_owned()))
            .copied()
            .unwrap_or(0),
    }
}

/// A page of the trash, newest first, with the reason counts, the header
/// summary and the retention.
#[utoipa::path(
    get,
    path = "/trash",
    operation_id = "library_list_trash",
    tag = "library",
    params(ListParams),
    responses(
        (status = 200, description = "The page", body = TrashPage),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list(
    State(state): State<AppState>,
    _admin: AdminUser,
    Query(params): Query<ListParams>,
) -> Result<Json<TrashPage>, ApiError> {
    let lib = Library::from_state(&state);
    let filter = ReasonFilter::parse(params.reason.as_deref().filter(|r| !r.is_empty()));
    let counts = lib.count_trashed_media_files().await?;
    let total_matching = matching(&counts, filter);
    let page = if total_matching == 0 {
        0
    } else {
        params
            .page
            .unwrap_or(0)
            .min((total_matching - 1) / PER_PAGE)
    };
    let files = lib
        .list_trashed_media_files(filter, Some(PER_PAGE), Some(page * PER_PAGE))
        .await?;
    Ok(Json(TrashPage {
        files,
        counts: counts
            .into_iter()
            .map(|(reason, count)| TrashReasonCount { reason, count })
            .collect(),
        total_matching,
        page,
        page_size: PER_PAGE,
        summary: lib.trashed_summary().await?,
        retention_days: retention_days(&state.config.current()),
    }))
}

async fn trashed(lib: &Library, id: Uuid) -> Result<String, ApiError> {
    let row = lib.get_trashed_media_file(id).await?.ok_or_else(gone)?;
    let labels = lib.file_labels(std::slice::from_ref(&row)).await?;
    Ok(labels.get(&id).cloned().unwrap_or_default())
}

/// Restores one trashed file. `trash_copy_retained`: the library path was
/// occupied, so the trashed copy stays (the audit finds it).
#[utoipa::path(
    post,
    path = "/trash/{id}/restore",
    operation_id = "library_restore_trash_file",
    tag = "library",
    params(("id" = String, Path, description = "Media file id")),
    responses(
        (status = 200, description = "Restored", body = RestoreOutcome),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Not in the trash"),
        (status = 409, description = "The bytes could not be moved back")
    )
)]
pub(crate) async fn restore(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<RestoreOutcome>, ApiError> {
    let id = parse_id(&id)?;
    let lib = Library::from_state(&state);
    let label = trashed(&lib, id).await?;
    let status = match lib.restore_media_file(id).await {
        Ok(Restored::Restored) => RestoreStatus::Restored,
        Ok(Restored::TrashCopyRetained) => RestoreStatus::TrashCopyRetained,
        Err(TrashError::NotTrashed) => return Err(gone()),
        Err(e) => return Err(e.into()),
    };
    Ok(Json(RestoreOutcome { status, label }))
}

/// Deletes one trashed file permanently: bytes, then row.
#[utoipa::path(
    delete,
    path = "/trash/{id}",
    operation_id = "library_purge_trash_file",
    tag = "library",
    params(("id" = String, Path, description = "Media file id")),
    responses(
        (status = 200, description = "Deleted", body = PurgeOutcome),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Not in the trash"),
        (status = 409, description = "The bytes could not be deleted")
    )
)]
pub(crate) async fn purge(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<PurgeOutcome>, ApiError> {
    let id = parse_id(&id)?;
    let lib = Library::from_state(&state);
    let label = trashed(&lib, id).await?;
    match lib.purge_media_file(id).await {
        Ok(()) => Ok(Json(PurgeOutcome { label })),
        Err(TrashError::NotTrashed) => Err(gone()),
        Err(e) => Err(e.into()),
    }
}

/// Purges everything the page shows, now.
#[utoipa::path(
    post,
    path = "/trash/empty",
    operation_id = "library_empty_trash",
    tag = "library",
    responses(
        (status = 200, description = "Rows purged", body = EmptyOutcome),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn empty(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<EmptyOutcome>, ApiError> {
    let count = Library::from_state(&state).empty_trash().await?;
    Ok(Json(EmptyOutcome { count }))
}

/// Restores or purges a selection in the background (Elixir enqueues the
/// `TrashAction` job); `library.trash_action_done` reports the counts.
#[utoipa::path(
    post,
    path = "/trash/bulk",
    operation_id = "library_bulk_trash_action",
    tag = "library",
    request_body = BulkRequest,
    responses(
        (status = 202, description = "Started"),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "No files selected")
    )
)]
pub(crate) async fn bulk(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(req): Json<BulkRequest>,
) -> Result<StatusCode, ApiError> {
    let selection = match &req.selection {
        BulkSelection::Ids { ids } if ids.is_empty() => {
            return Err(ApiError::new(
                ErrorKind::Invalid,
                "invalid",
                "no files selected",
            ));
        }
        BulkSelection::Ids { ids } => Selection::Ids(ids.clone()),
        BulkSelection::AllMatching { reason } => Selection::AllMatching(ReasonFilter::parse(
            reason.as_deref().filter(|r| !r.is_empty()),
        )),
    };
    if let Some(jobs) = state.services.get::<mydia_jobs::Jobs>() {
        let args = serde_json::to_value(&req)
            .map_err(|e| ApiError::new(ErrorKind::Internal, "internal_error", e.to_string()))?;
        jobs.insert(super::jobs::TRASH_ACTION.new_job(args))
            .await
            .map_err(|e| ApiError::new(ErrorKind::Internal, "internal_error", e.to_string()))?;
        return Ok(StatusCode::ACCEPTED);
    }
    // SIMPLIFIED(job:Mydia.Jobs.TrashAction): falls back to an unpersisted
    // spawned task when the jobs service is absent from AppState (e.g.
    // lightweight router tests). Full server runs enqueue `TRASH_ACTION`.
    let lib = Library::from_state(&state);
    let events = state.events.clone();
    let action = req.action;
    tokio::spawn(async move {
        match lib.bulk_trash_action(action, selection).await {
            Ok(result) => events.publish(TrashActionDone { action, result }),
            Err(e) => tracing::error!(error = %e, ?action, "Bulk trash action failed"),
        }
    });
    Ok(StatusCode::ACCEPTED)
}

/// Walks the local trash directories for containers nothing will purge on
/// its own: `retained` copies and `orphaned` ones.
#[utoipa::path(
    post,
    path = "/trash/audit",
    operation_id = "library_audit_trash",
    tag = "library",
    responses(
        (status = 200, description = "The audit", body = Audit),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn audit(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Audit>, ApiError> {
    Ok(Json(Library::from_state(&state).trash_audit().await?))
}

/// Re-runs the audit and deletes what it reports, skipping containers
/// written in the last hour.
#[utoipa::path(
    post,
    path = "/trash/sweep",
    operation_id = "library_sweep_trash",
    tag = "library",
    responses(
        (status = 200, description = "Swept", body = SweepResult),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn sweep(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<SweepResult>, ApiError> {
    // SIMPLIFIED(page:/admin/trash): Elixir sweeps the audit the page
    // showed; this re-runs the audit, so containers that became orphaned
    // since the scan (older than an hour) are swept too.
    Ok(Json(Library::from_state(&state).trash_sweep().await?))
}
