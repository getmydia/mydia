//! REST under `/api/v1/system`: the activity feed for any signed-in user
//! (restricted to what they may read) and the status figures for admins.
//! Thin: everything goes through [`System`]. Filter values are parsed like
//! the Elixir feed's chips: anything unrecognised is its default.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mydia_http::auth::{AdminUser, AtLeast, CurrentUser};
use mydia_http::{ApiError, AppState};
use mydia_jobs::{Crontab, JobState, Jobs};
use serde::Deserialize;
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::activity::{ActivityCategory, ActivityPage, ActivityQuery, ActivityView, DatePreset};
use crate::changelog::{self, ChangelogEntry, ChangelogNotice, ChangelogResponse};
use crate::crash_reporter::{CrashReporter, CrashStats};
use crate::errors::{
    ErrorDetailView, ErrorFilter, ErrorOccurrenceView, ErrorPage, ErrorStatus, ErrorSummary,
};
use crate::feedback::FeedbackType;
use crate::feedback::api::{
    self as feedback, FeedbackFailure, FeedbackFailureCode, FeedbackFailureDetail,
    SendFeedbackRequest,
};
use crate::health::{HealthAlert, HealthAlerts};
use crate::hooks::ChangelogSeen;
use crate::jobs_admin::{
    AdminJobView, ExecutingJobView, JobErrorView, JobListFilter, JobListResponse, QueueStateCount,
    ScheduleResponse, ScheduledJobStats, ScheduledJobView, WorkerCountsView,
};
use crate::self_update::{SelfUpdater, Unsupported, UpdateError, UpdateState, UpdateStatus};
use crate::stats::{DayPlays, PlaybackStats};
use crate::status::{Adapter, Counts, DatabaseStatus, Status, SystemInfo};
use crate::tools::provisioner::status_without_provisioner;
use crate::tools::{ToolStatus, ToolsProvisioner, ToolsStatus};
use crate::update_check::{AvailableUpdate, UpdateCheckSlot};
use crate::{System, SystemError};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/activity", get(activity))
        .route("/status", get(status))
        .route("/health-alerts", get(health_alerts))
        .route("/playback-stats", get(playback_stats))
        .route("/errors", get(list_errors))
        .route("/errors/{id}", get(get_error).delete(delete_error))
        .route("/errors/{id}/resolve", post(resolve_error))
        .route("/errors/{id}/unresolve", post(unresolve_error))
        .route("/errors/{id}/mute", post(mute_error))
        .route("/errors/{id}/unmute", post(unmute_error))
        .route("/jobs", get(list_jobs))
        .route("/jobs/executing", get(list_executing_jobs))
        .route("/jobs/schedule", get(scheduled_jobs))
        .route("/jobs/trigger", post(trigger_job))
        .route("/jobs/{id}", get(get_job))
        .route("/jobs/{id}/retry", post(retry_job))
        .route("/jobs/{id}/cancel", post(cancel_job))
        .route("/jobs/{id}/discard", post(discard_job))
        .route("/changelog", get(list_changelog))
        .route("/changelog/notice", get(get_changelog_notice))
        .route("/changelog/seen", post(mark_changelog_seen))
        .route(
            "/crash-reports",
            get(get_crash_reports).delete(clear_crash_reports),
        )
        .route("/feedback", post(feedback::send_feedback))
        .route("/update", get(update_status).post(start_update))
        .route("/tools", get(tools_status))
        .route("/tools/retry", post(retry_tools))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        activity,
        status,
        health_alerts,
        playback_stats,
        list_errors,
        get_error,
        resolve_error,
        unresolve_error,
        mute_error,
        unmute_error,
        delete_error,
        list_jobs,
        list_executing_jobs,
        scheduled_jobs,
        trigger_job,
        get_job,
        retry_job,
        cancel_job,
        discard_job,
        list_changelog,
        get_changelog_notice,
        mark_changelog_seen,
        get_crash_reports,
        clear_crash_reports,
        feedback::send_feedback,
        update_status,
        start_update,
        tools_status,
        retry_tools
    ),
    components(schemas(
        ActivityPage,
        ActivityView,
        ActivityCategory,
        DatePreset,
        Status,
        HealthAlert,
        HealthAlertsResponse,
        DatabaseStatus,
        Adapter,
        SystemInfo,
        AvailableUpdate,
        Counts,
        PlaybackStats,
        DayPlays,
        ErrorStatus,
        ErrorSummary,
        ErrorOccurrenceView,
        ErrorPage,
        ErrorDetailView,
        JobErrorView,
        AdminJobView,
        QueueStateCount,
        ExecutingJobView,
        WorkerCountsView,
        JobListResponse,
        ScheduleResponse,
        ScheduledJobView,
        ScheduledJobStats,
        TriggerJobRequest,
        ChangelogEntry,
        ChangelogNotice,
        ChangelogResponse,
        CrashStats,
        SendFeedbackRequest,
        FeedbackType,
        FeedbackFailure,
        FeedbackFailureDetail,
        FeedbackFailureCode,
        ToolsStatus,
        ToolStatus,
        UpdateStatus,
        UpdateState,
        Unsupported
    )),
    tags((name = "system", description = "Activity feed, error tracker, jobs, changelog, media tools and server status"))
)]
pub(crate) struct Doc;

/// Feed query parameters.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ActivityParams {
    /// Filter chip (default `all`); `errors` is every error-severity entry.
    #[param(value_type = Option<ActivityCategory>)]
    category: Option<String>,
    /// Date preset (default `all`); `today` and `yesterday` are days in
    /// the caller's time zone.
    #[param(value_type = Option<DatePreset>)]
    date: Option<String>,
    /// Only what happened to this media item.
    media_item: Option<Uuid>,
    /// Rows to skip (default 0).
    offset: Option<u64>,
}

/// One page (50) of the activity feed the caller may read, newest first.
#[utoipa::path(
    get,
    path = "/activity",
    operation_id = "system_list_activity",
    tag = "system",
    params(ActivityParams),
    responses(
        (status = 200, description = "Feed page", body = ActivityPage),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn activity(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Query(params): Query<ActivityParams>,
) -> Result<Json<ActivityPage>, ApiError> {
    let query = ActivityQuery {
        category: params
            .category
            .as_deref()
            .map(ActivityCategory::parse_or_default)
            .unwrap_or_default(),
        date: params
            .date
            .as_deref()
            .map(DatePreset::parse_or_default)
            .unwrap_or_default(),
        media_item: params.media_item,
        // Postgres takes a signed 64-bit offset.
        offset: params.offset.unwrap_or(0).min(i64::MAX.unsigned_abs()),
    };
    let system = System::new(state.db.clone(), state.clock.clone());
    Ok(Json(system.activity(&p, query).await?))
}

/// The database, process and configuration figures of the status page.
#[utoipa::path(
    get,
    path = "/status",
    operation_id = "system_get_status",
    tag = "system",
    responses(
        (status = 200, description = "Status", body = Status),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn status(State(state): State<AppState>, AtLeast(_): AdminUser) -> Json<Status> {
    let mut status = System::status(&state.db, &state.config).await;
    status.system.available_update = state
        .services
        .get::<UpdateCheckSlot>()
        .and_then(|slot| crate::update_check::available_update(&state.config.current(), &slot));
    Json(status)
}

/// The fatal health alerts (`Alerts.current/0`).
#[derive(Debug, serde::Serialize, ToSchema)]
pub(crate) struct HealthAlertsResponse {
    /// Oldest first; empty when nothing is wrong or the watcher is not running.
    alerts: Vec<HealthAlert>,
}

/// The fatal health alerts the sidebar banner and the home card show to admins.
/// Changes are pushed on the `system.health_alerts` event.
#[utoipa::path(
    get,
    path = "/health-alerts",
    operation_id = "system_list_health_alerts",
    tag = "system",
    responses(
        (status = 200, description = "Current alerts", body = HealthAlertsResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn health_alerts(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Json<HealthAlertsResponse> {
    Json(HealthAlertsResponse {
        alerts: state
            .services
            .get::<HealthAlerts>()
            .map(|alerts| alerts.current())
            .unwrap_or_default(),
    })
}

/// Query parameters of the playback stats.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct StatsParams {
    /// Days in the window, today included (default 30, 1 to 365).
    days: Option<u32>,
}

/// Plays per day in the server's time zone, from `playback.started` events.
#[utoipa::path(
    get,
    path = "/playback-stats",
    operation_id = "system_get_playback_stats",
    tag = "system",
    params(StatsParams),
    responses(
        (status = 200, description = "Playback figures", body = PlaybackStats),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn playback_stats(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Query(params): Query<StatsParams>,
) -> Result<Json<PlaybackStats>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    Ok(Json(
        system
            .playback_stats(
                params.days.unwrap_or(30),
                &state.config.current().instance_time_zone(),
            )
            .await?,
    ))
}

/// Query parameters for listing tracked errors.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ErrorListParams {
    /// Filter by status: `unresolved`, `resolved`, or `all`.
    status: Option<String>,
    /// Filter by muted flag.
    muted: Option<bool>,
    /// Filter by exact error `kind`.
    kind: Option<String>,
    /// Case-insensitive substring match against `kind` or `reason`.
    search: Option<String>,
    /// Page size (default 50, max 100).
    limit: Option<u64>,
    /// Rows to skip (default 0).
    offset: Option<u64>,
}

/// Lists tracked error groups, newest occurrence first.
#[utoipa::path(
    get,
    path = "/errors",
    operation_id = "system_list_errors",
    tag = "system",
    params(ErrorListParams),
    responses(
        (status = 200, description = "Tracked errors", body = ErrorPage),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Invalid filter")
    )
)]
pub(crate) async fn list_errors(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Query(params): Query<ErrorListParams>,
) -> Result<Json<ErrorPage>, ApiError> {
    let status = match params.status.as_deref().map(str::trim) {
        None | Some("" | "all") => None,
        Some(raw) => Some(
            ErrorStatus::parse(raw)
                .ok_or_else(|| SystemError::Invalid(format!("invalid status: {raw}")))?,
        ),
    };
    let filter = ErrorFilter {
        status,
        muted: params.muted,
        kind: params.kind,
        search: params.search,
        limit: params.limit.unwrap_or(50),
        offset: params.offset.unwrap_or(0).min(i64::MAX.unsigned_abs()),
    };
    let system = System::new(state.db.clone(), state.clock.clone());
    Ok(Json(system.list_errors(&filter).await?))
}

/// Query parameters for error detail occurrences pagination.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ErrorDetailParams {
    /// Occurrences page size (default 20, max 100).
    limit: Option<u64>,
    /// Occurrences to skip (default 0).
    offset: Option<u64>,
}

/// Returns one error group and its recent occurrences.
#[utoipa::path(
    get,
    path = "/errors/{id}",
    operation_id = "system_get_error",
    tag = "system",
    params(
        ("id" = i64, Path, description = "Error ID"),
        ErrorDetailParams
    ),
    responses(
        (status = 200, description = "Error details", body = ErrorDetailView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Error not found")
    )
)]
pub(crate) async fn get_error(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<i64>,
    Query(params): Query<ErrorDetailParams>,
) -> Result<Json<ErrorDetailView>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    Ok(Json(
        system
            .get_error(
                id,
                params.limit.unwrap_or(20),
                params.offset.unwrap_or(0).min(i64::MAX.unsigned_abs()),
            )
            .await?,
    ))
}

/// Marks a tracked error as resolved.
#[utoipa::path(
    post,
    path = "/errors/{id}/resolve",
    operation_id = "system_resolve_error",
    tag = "system",
    params(("id" = i64, Path, description = "Error ID")),
    responses(
        (status = 200, description = "Resolved error", body = ErrorSummary),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Error not found")
    )
)]
pub(crate) async fn resolve_error(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<i64>,
) -> Result<Json<ErrorSummary>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    Ok(Json(
        system.set_error_status(id, ErrorStatus::Resolved).await?,
    ))
}

/// Reopens a resolved error as unresolved.
#[utoipa::path(
    post,
    path = "/errors/{id}/unresolve",
    operation_id = "system_unresolve_error",
    tag = "system",
    params(("id" = i64, Path, description = "Error ID")),
    responses(
        (status = 200, description = "Unresolved error", body = ErrorSummary),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Error not found")
    )
)]
pub(crate) async fn unresolve_error(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<i64>,
) -> Result<Json<ErrorSummary>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    Ok(Json(
        system.set_error_status(id, ErrorStatus::Unresolved).await?,
    ))
}

/// Mutes a tracked error.
#[utoipa::path(
    post,
    path = "/errors/{id}/mute",
    operation_id = "system_mute_error",
    tag = "system",
    params(("id" = i64, Path, description = "Error ID")),
    responses(
        (status = 200, description = "Muted error", body = ErrorSummary),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Error not found")
    )
)]
pub(crate) async fn mute_error(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<i64>,
) -> Result<Json<ErrorSummary>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    Ok(Json(system.set_error_muted(id, true).await?))
}

/// Unmutes a tracked error.
#[utoipa::path(
    post,
    path = "/errors/{id}/unmute",
    operation_id = "system_unmute_error",
    tag = "system",
    params(("id" = i64, Path, description = "Error ID")),
    responses(
        (status = 200, description = "Unmuted error", body = ErrorSummary),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Error not found")
    )
)]
pub(crate) async fn unmute_error(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<i64>,
) -> Result<Json<ErrorSummary>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    Ok(Json(system.set_error_muted(id, false).await?))
}

/// Deletes a tracked error group and its occurrences.
#[utoipa::path(
    delete,
    path = "/errors/{id}",
    operation_id = "system_delete_error",
    tag = "system",
    params(("id" = i64, Path, description = "Error ID")),
    responses(
        (status = 204, description = "Error deleted"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Error not found")
    )
)]
pub(crate) async fn delete_error(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    system.delete_error(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Query parameters for listing background jobs.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct JobListParams {
    /// Filter by worker module name (e.g. `Mydia.Jobs.EventCleanup`).
    worker: Option<String>,
    /// Filter by Oban job state (`available`, `scheduled`, `executing`, `retryable`, `completed`, `discarded`, `cancelled`, `suspended`).
    state: Option<String>,
    /// Page size (default 20, max 100).
    limit: Option<u64>,
    /// Rows to skip (default 0).
    offset: Option<u64>,
}

/// Lists background jobs with queue counts, executing jobs, and worker stats.
#[utoipa::path(
    get,
    path = "/jobs",
    operation_id = "system_list_jobs",
    tag = "system",
    params(JobListParams),
    responses(
        (status = 200, description = "Background jobs and queue counts", body = JobListResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Invalid filter")
    )
)]
pub(crate) async fn list_jobs(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Query(params): Query<JobListParams>,
) -> Result<Json<JobListResponse>, ApiError> {
    let job_state = match params.state.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(raw) => Some(
            JobState::parse(raw)
                .ok_or_else(|| SystemError::Invalid(format!("invalid job state: {raw}")))?,
        ),
    };
    let filter = JobListFilter {
        worker: params.worker,
        state: job_state,
        limit: params.limit.unwrap_or(20),
        offset: params.offset.unwrap_or(0).min(i64::MAX.unsigned_abs()),
    };
    let system = System::new(state.db.clone(), state.clock.clone());
    let jobs = state.services.get::<Jobs>();
    Ok(Json(system.list_jobs(jobs.as_deref(), &filter).await?))
}

/// The running jobs alone, for the sidebar. The full list counts the whole
/// job history, too much to ask on every job event.
#[utoipa::path(
    get,
    path = "/jobs/executing",
    operation_id = "system_list_executing_jobs",
    tag = "system",
    responses(
        (status = 200, description = "Running jobs, oldest first", body = Vec<ExecutingJobView>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_executing_jobs(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<Vec<ExecutingJobView>>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    let jobs = state.services.get::<Jobs>();
    Ok(Json(system.executing_jobs(jobs.as_deref()).await?))
}

/// Returns a single background job by ID.
#[utoipa::path(
    get,
    path = "/jobs/{id}",
    operation_id = "system_get_job",
    tag = "system",
    params(("id" = i64, Path, description = "Oban job ID")),
    responses(
        (status = 200, description = "Job details", body = AdminJobView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Job not found")
    )
)]
pub(crate) async fn get_job(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<i64>,
) -> Result<Json<AdminJobView>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    let jobs = state.services.get::<Jobs>();
    Ok(Json(system.get_job(jobs.as_deref(), id).await?))
}

/// Retries a scheduled, retryable, discarded, cancelled or suspended job immediately.
#[utoipa::path(
    post,
    path = "/jobs/{id}/retry",
    operation_id = "system_retry_job",
    tag = "system",
    params(("id" = i64, Path, description = "Oban job ID")),
    responses(
        (status = 200, description = "Job queued for retry", body = AdminJobView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Job not found"),
        (status = 409, description = "Job cannot be retried in its current state")
    )
)]
pub(crate) async fn retry_job(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<i64>,
) -> Result<Json<AdminJobView>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    let jobs = state.services.get::<Jobs>();
    Ok(Json(system.retry_job(jobs.as_deref(), id).await?))
}

/// The scheduled (cron) jobs with their latest run, next run and figures.
#[utoipa::path(
    get,
    path = "/jobs/schedule",
    operation_id = "system_list_scheduled_jobs",
    tag = "system",
    responses(
        (status = 200, description = "Scheduled jobs", body = ScheduleResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn scheduled_jobs(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<ScheduleResponse>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    let jobs = state.services.get::<Jobs>();
    let crontab = state.services.get::<Crontab>().unwrap_or_default();
    Ok(Json(
        system.scheduled_jobs(jobs.as_deref(), &crontab).await?,
    ))
}

/// Body of `POST /jobs/trigger`.
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct TriggerJobRequest {
    /// The worker module of a scheduled job, e.g. `Mydia.Jobs.LibraryScanner`.
    worker: String,
}

/// Enqueues a scheduled job now, outside its schedule.
#[utoipa::path(
    post,
    path = "/jobs/trigger",
    operation_id = "system_trigger_job",
    tag = "system",
    request_body = TriggerJobRequest,
    responses(
        (status = 200, description = "The queued job", body = AdminJobView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No scheduled job runs that worker")
    )
)]
pub(crate) async fn trigger_job(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Json(body): Json<TriggerJobRequest>,
) -> Result<Json<AdminJobView>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    let jobs = state.services.get::<Jobs>();
    let crontab = state.services.get::<Crontab>().unwrap_or_default();
    Ok(Json(
        system
            .trigger_job(jobs.as_deref(), &crontab, &body.worker)
            .await?,
    ))
}

/// Cancels a non-final job.
#[utoipa::path(
    post,
    path = "/jobs/{id}/cancel",
    operation_id = "system_cancel_job",
    tag = "system",
    params(("id" = i64, Path, description = "Oban job ID")),
    responses(
        (status = 200, description = "Job cancelled", body = AdminJobView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Job not found"),
        (status = 409, description = "Job is already finished")
    )
)]
pub(crate) async fn cancel_job(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<i64>,
) -> Result<Json<AdminJobView>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    let jobs = state.services.get::<Jobs>();
    Ok(Json(system.cancel_job(jobs.as_deref(), id).await?))
}

/// Discards an available, scheduled, retryable or suspended job.
#[utoipa::path(
    post,
    path = "/jobs/{id}/discard",
    operation_id = "system_discard_job",
    tag = "system",
    params(("id" = i64, Path, description = "Oban job ID")),
    responses(
        (status = 200, description = "Job discarded", body = AdminJobView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Job not found"),
        (status = 409, description = "Job cannot be discarded in its current state")
    )
)]
pub(crate) async fn discard_job(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<i64>,
) -> Result<Json<AdminJobView>, ApiError> {
    let system = System::new(state.db.clone(), state.clock.clone());
    let jobs = state.services.get::<Jobs>();
    Ok(Json(system.discard_job(jobs.as_deref(), id).await?))
}

/// Query parameters for bundled release notes.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ChangelogParams {
    /// Last-seen version string; entries newer than this are marked `unseen: true`.
    since: Option<String>,
}

/// Bundled release notes, newest first.
#[utoipa::path(
    get,
    path = "/changelog",
    operation_id = "system_list_changelog",
    tag = "system",
    params(ChangelogParams),
    responses(
        (status = 200, description = "Bundled release notes", body = ChangelogResponse),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn list_changelog(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Query(params): Query<ChangelogParams>,
) -> Json<ChangelogResponse> {
    // `?since=` stays available as an explicit override; without it the
    // caller's stored last-seen version drives `unseen`, and a successful
    // read advances it to the latest bundled release.
    if params.since.is_none()
        && let Some(seen) = state.services.get::<dyn ChangelogSeen>()
    {
        let previous = match seen.last_seen(principal.user_id).await {
            Ok(version) => version,
            Err(error) => {
                tracing::warn!(%error, "Changelog: could not read last-seen version");
                None
            }
        };
        let response = changelog::entries(previous.as_deref());
        if let Some(latest) = response.latest.as_deref()
            && previous.as_deref() != Some(latest)
            && let Err(error) = seen.mark_seen(principal.user_id, latest).await
        {
            tracing::warn!(%error, "Changelog: could not store last-seen version");
        }
        return Json(response);
    }
    Json(changelog::entries(params.since.as_deref()))
}

/// The unread release notes the layout announces, or `null`. A user who was
/// never shown any adopts the newest release silently, so nobody is greeted by
/// the whole project history.
#[utoipa::path(
    get,
    path = "/changelog/notice",
    operation_id = "system_get_changelog_notice",
    tag = "system",
    responses(
        (status = 200, description = "Unread release notes, or null", body = Option<ChangelogNotice>),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn get_changelog_notice(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
) -> Json<Option<ChangelogNotice>> {
    let Some(seen) = state.services.get::<dyn ChangelogSeen>() else {
        return Json(None);
    };
    let last_seen = match seen.last_seen(principal.user_id).await {
        Ok(version) => version,
        Err(error) => {
            tracing::warn!(%error, "Changelog: could not read last-seen version");
            return Json(None);
        }
    };
    if let Some(version) = last_seen {
        return Json(changelog::notice(&version));
    }
    if let Some(latest) = changelog::latest()
        && let Err(error) = seen.mark_seen(principal.user_id, latest).await
    {
        tracing::warn!(%error, "Changelog: could not store last-seen version");
    }
    Json(None)
}

/// Marks every bundled release as read, as dismissing the notice does.
#[utoipa::path(
    post,
    path = "/changelog/seen",
    operation_id = "system_mark_changelog_seen",
    tag = "system",
    responses(
        (status = 204, description = "Marked as read"),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn mark_changelog_seen(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
) -> Result<StatusCode, ApiError> {
    if let Some(latest) = changelog::latest()
        && let Some(seen) = state.services.get::<dyn ChangelogSeen>()
    {
        seen.mark_seen(principal.user_id, latest)
            .await
            .map_err(|error| {
                ApiError::new(mydia_core::error::ErrorKind::Internal, "internal", error)
            })?;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn crash_reporter(state: &AppState) -> Result<std::sync::Arc<CrashReporter>, ApiError> {
    state.services.get::<CrashReporter>().ok_or_else(|| {
        ApiError::new(
            mydia_core::error::ErrorKind::Internal,
            "internal",
            "crash reporter unavailable",
        )
    })
}

/// Reports waiting to be sent and errors tracked here
/// (`Mydia.CrashReporter.stats/0`).
#[utoipa::path(
    get,
    path = "/crash-reports",
    operation_id = "system_get_crash_reports",
    tag = "system",
    responses(
        (status = 200, description = "Crash report figures", body = CrashStats),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn get_crash_reports(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<CrashStats>, ApiError> {
    Ok(Json(crash_reporter(&state)?.stats().await))
}

/// Drops the reports waiting to be sent (`Mydia.CrashReporter.clear_queue/0`).
#[utoipa::path(
    delete,
    path = "/crash-reports",
    operation_id = "system_clear_crash_reports",
    tag = "system",
    responses(
        (status = 204, description = "Queue emptied"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn clear_crash_reports(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<StatusCode, ApiError> {
    crash_reporter(&state)?.clear_queue();
    Ok(StatusCode::NO_CONTENT)
}

/// Whether this server can update itself, and what an update is doing.
#[utoipa::path(
    get,
    path = "/update",
    operation_id = "system_get_update",
    tag = "system",
    responses(
        (status = 200, description = "Update status", body = UpdateStatus),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn update_status(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<UpdateStatus>, ApiError> {
    Ok(Json(self_updater(&state)?.status()))
}

/// Installs the newest release, then restarts the server.
#[utoipa::path(
    post,
    path = "/update",
    operation_id = "system_start_update",
    tag = "system",
    responses(
        (status = 200, description = "Update status after starting it", body = UpdateStatus),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 409, description = "This server cannot update itself")
    )
)]
pub(crate) async fn start_update(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<UpdateStatus>, ApiError> {
    let updater = self_updater(&state)?;
    updater.start()?;
    Ok(Json(updater.status()))
}

fn self_updater(state: &AppState) -> Result<std::sync::Arc<SelfUpdater>, UpdateError> {
    state
        .services
        .get::<SelfUpdater>()
        .ok_or(UpdateError::Unsupported(Unsupported::Managed))
}

/// The media tools' provisioning status (`ffmpeg`, `ffprobe`, `fpcalc`).
#[utoipa::path(
    get,
    path = "/tools",
    operation_id = "system_get_tools",
    tag = "system",
    responses(
        (status = 200, description = "Media tools status", body = ToolsStatus),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn tools_status(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Json<ToolsStatus> {
    let status = match state.services.get::<ToolsProvisioner>() {
        Some(provisioner) => provisioner.status(),
        None => status_without_provisioner(&state.config.current()),
    };
    Json(status)
}

/// Starts a run for missing or failed media tools and returns the status.
/// Works even when automatic provisioning is off.
#[utoipa::path(
    post,
    path = "/tools/retry",
    operation_id = "system_retry_tools",
    tag = "system",
    responses(
        (status = 200, description = "Media tools status after starting provisioning", body = ToolsStatus),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn retry_tools(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Json<ToolsStatus> {
    let status = match state.services.get::<ToolsProvisioner>() {
        Some(provisioner) => provisioner.retry(),
        None => status_without_provisioner(&state.config.current()),
    };
    Json(status)
}
