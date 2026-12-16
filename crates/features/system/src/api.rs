//! REST under `/api/v1/system`: the activity feed for any signed-in user
//! (restricted to what they may read) and the status figures for admins.
//! Thin: everything goes through [`System`]. Filter values are parsed like
//! the Elixir feed's chips: anything unrecognised is its default.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use mydia_http::auth::{AdminUser, AtLeast, CurrentUser};
use mydia_http::{ApiError, AppState};
use serde::Deserialize;
use utoipa::{IntoParams, OpenApi};

use crate::System;
use crate::activity::{ActivityCategory, ActivityPage, ActivityQuery, ActivityView, DatePreset};
use crate::stats::{DayPlays, PlaybackStats, RecentPlay};
use crate::status::{Adapter, Counts, DatabaseStatus, Status, SystemInfo};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/activity", get(activity))
        .route("/status", get(status))
        .route("/playback-stats", get(playback_stats))
}

#[derive(OpenApi)]
#[openapi(
    paths(activity, status, playback_stats),
    components(schemas(
        ActivityPage,
        ActivityView,
        ActivityCategory,
        DatePreset,
        Status,
        DatabaseStatus,
        Adapter,
        SystemInfo,
        Counts,
        PlaybackStats,
        DayPlays,
        RecentPlay
    )),
    tags((name = "system", description = "Activity feed and server status"))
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
    Json(System::status(&state.db, &state.config).await)
}

/// Query parameters of the playback stats.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct StatsParams {
    /// Days in the window, today included (default 30, 1 to 365).
    days: Option<u32>,
}

/// Plays per UTC day and the most recent plays, from `playback.started`
/// events.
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
        system.playback_stats(params.days.unwrap_or(30)).await?,
    ))
}
