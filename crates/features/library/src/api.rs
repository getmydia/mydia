//! REST under `/api/v1/library`: the movies/TV listing, the sidebar counts
//! and the detail page for any signed-in user, restricted to what they may
//! see, and the monitoring and category edits for users who may edit media.
//! Thin: everything goes through [`Library`]. Filter values are parsed like
//! Elixir's `ListingParams.parse/2`: anything unrecognised is its default.
//! A malformed or hidden id is 404, like a missing one. Edit routes take
//! [`EditorUser`], so guests and readonly users get Elixir's 403 body; the
//! service checks again.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use mydia_http::auth::{AtLeast, CurrentUser, EditorUser};
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::detail::{
    CastMember, CrewMember, EpisodeDetail, MediaDetail, MediaFileView, Season, Video,
};
use crate::edits::{ItemChanges, MonitoringPreset, NewSeasons};
use crate::hooks::DownloadActivity;
use crate::listing::{
    Availability, EpisodeCount, LibraryCounts, LibraryRow, ListingPage, ListingQuery, MediaKind,
    Quality, ShowStatus, SortKey, Status,
};
use crate::{Library, LibraryError};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/items", get(items))
        .route("/counts", get(counts))
        .route("/items/batch/monitored", post(batch_monitored))
        .route("/items/{id}", get(item).patch(update_item))
        .route("/items/{id}/category/reset", post(reset_category))
        .route(
            "/items/{id}/seasons/{season}/monitoring",
            post(season_monitoring),
        )
        .route("/items/{id}/episode-monitoring", post(episode_monitoring))
        .route("/episodes/{id}", patch(update_episode))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        items,
        counts,
        item,
        update_item,
        reset_category,
        update_episode,
        season_monitoring,
        episode_monitoring,
        batch_monitored
    ),
    components(schemas(
        MediaDetail,
        CastMember,
        CrewMember,
        Video,
        MediaFileView,
        Season,
        EpisodeDetail,
        NewSeasons,
        MonitoringPreset,
        ItemPatch,
        MonitoredBody,
        PresetBody,
        BatchMonitoredBody,
        Updated,
        ListingPage,
        LibraryRow,
        Availability,
        Status,
        EpisodeCount,
        ShowStatus,
        MediaKind,
        Quality,
        SortKey,
        LibraryCounts
    )),
    tags((name = "library", description = "Library listing"))
)]
pub(crate) struct Doc;

/// The library service for a request, publishing on the app's bus, with
/// the `downloads` hook when one is registered.
pub(crate) fn library(state: &AppState) -> Library {
    let lib = Library::new(state.db.clone(), state.clock.clone()).with_events(state.events.clone());
    match state.services.get::<dyn DownloadActivity>() {
        Some(activity) => lib.with_download_activity(activity),
        None => lib,
    }
}

/// Listing query parameters, with Elixir's URL names.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ItemsParams {
    /// `movie` or `tv_show`.
    #[serde(rename = "type")]
    kind: MediaKind,
    /// Search over title, original title and year, then the overview.
    q: Option<String>,
    /// Library path id: items with files there, plus file-less items
    /// targeting it.
    library: Option<String>,
    /// Availability state.
    #[param(value_type = Option<Status>)]
    progress: Option<String>,
    /// `true` or `false`.
    #[param(value_type = Option<bool>)]
    monitored: Option<String>,
    /// Resolution, matched by height.
    #[param(value_type = Option<Quality>)]
    quality: Option<String>,
    /// Sort key (default `title_asc`).
    #[param(value_type = Option<SortKey>)]
    sort: Option<String>,
    /// Rows to skip (default 0).
    offset: Option<usize>,
    /// Rows to return, 1 to 1000 (default 50).
    limit: Option<usize>,
}

impl ItemsParams {
    fn into_query(self) -> ListingQuery {
        let mut q = ListingQuery::new(self.kind);
        q.q = self.q.unwrap_or_default();
        q.library_path_id = self.library.and_then(|l| Uuid::parse_str(&l).ok());
        q.progress = self.progress.as_deref().and_then(Status::parse_filter);
        q.monitored = match self.monitored.as_deref() {
            Some("true") => Some(true),
            Some("false") => Some(false),
            _ => None,
        };
        q.quality = self.quality.as_deref().and_then(Quality::parse);
        q.sort = self
            .sort
            .as_deref()
            .map_or(SortKey::TitleAsc, SortKey::parse_or_default);
        q.offset = self.offset.unwrap_or(0);
        q.limit = self.limit.unwrap_or(ListingQuery::DEFAULT_LIMIT);
        q
    }
}

/// One page of movies or TV shows the caller may see, with availability,
/// resolutions, size and episode counts, plus figures over every match.
#[utoipa::path(
    get,
    path = "/items",
    operation_id = "library_list_items",
    tag = "library",
    params(ItemsParams),
    responses(
        (status = 200, description = "Listing page", body = ListingPage),
        (status = 400, description = "Missing or invalid `type`"),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn items(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Query(params): Query<ItemsParams>,
) -> Result<Json<ListingPage>, ApiError> {
    Ok(Json(
        library(&state).listing(&p, params.into_query()).await?,
    ))
}

/// Movies and TV shows the caller may see (sidebar counts).
#[utoipa::path(
    get,
    path = "/counts",
    operation_id = "library_get_counts",
    tag = "library",
    responses(
        (status = 200, description = "Counts", body = LibraryCounts),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn counts(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
) -> Result<Json<LibraryCounts>, ApiError> {
    Ok(Json(library(&state).counts(&p).await?))
}

/// A path id; a malformed one is not found.
fn parse_id(id: &str) -> Result<Uuid, LibraryError> {
    Uuid::parse_str(id).map_err(|_| LibraryError::NotFound)
}

/// Item fields to change; absent ones stay.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryItemPatch)]
pub(crate) struct ItemPatch {
    monitored: Option<bool>,
    monitor_new_seasons: Option<NewSeasons>,
    /// One of `movie`, `anime_movie`, `cartoon_movie`, `tv_show`,
    /// `anime_series`, `cartoon_series`; marks the category as set by hand.
    category: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryMonitoredBody)]
pub(crate) struct MonitoredBody {
    monitored: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryPresetBody)]
pub(crate) struct PresetBody {
    preset: MonitoringPreset,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryBatchMonitoredBody)]
pub(crate) struct BatchMonitoredBody {
    ids: Vec<Uuid>,
    monitored: bool,
}

/// How many rows an edit wrote.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryUpdated)]
pub(crate) struct Updated {
    updated: u64,
}

/// A movie or show with its metadata, files and (shows) seasons.
#[utoipa::path(
    get,
    path = "/items/{id}",
    operation_id = "library_get_item",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "The item", body = MediaDetail),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn item(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<MediaDetail>, ApiError> {
    Ok(Json(library(&state).detail(&p, parse_id(&id)?).await?))
}

/// Changes an item's monitoring or category in one write; returns the item.
#[utoipa::path(
    patch,
    path = "/items/{id}",
    operation_id = "library_update_item",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    request_body = ItemPatch,
    responses(
        (status = 200, description = "The item, changed", body = MediaDetail),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller"),
        (status = 422, description = "Not a valid category")
    )
)]
pub(crate) async fn update_item(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(patch): Json<ItemPatch>,
) -> Result<Json<MediaDetail>, ApiError> {
    let id = parse_id(&id)?;
    let lib = library(&state);
    lib.update_item(
        &p,
        id,
        ItemChanges {
            monitored: patch.monitored,
            monitor_new_seasons: patch.monitor_new_seasons,
            category: patch.category,
        },
    )
    .await?;
    Ok(Json(lib.detail(&p, id).await?))
}

/// Hands the category back to automatic classification; returns the item.
#[utoipa::path(
    post,
    path = "/items/{id}/category/reset",
    operation_id = "library_reset_item_category",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "The item", body = MediaDetail),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn reset_category(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<MediaDetail>, ApiError> {
    let id = parse_id(&id)?;
    let lib = library(&state);
    lib.reset_category(&p, id).await?;
    Ok(Json(lib.detail(&p, id).await?))
}

/// Monitors or unmonitors one episode.
#[utoipa::path(
    patch,
    path = "/episodes/{id}",
    operation_id = "library_update_episode",
    tag = "library",
    params(("id" = String, Path, description = "Episode id")),
    request_body = MonitoredBody,
    responses(
        (status = 204, description = "Changed"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such episode, or its show is hidden from the caller")
    )
)]
pub(crate) async fn update_episode(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(body): Json<MonitoredBody>,
) -> Result<StatusCode, ApiError> {
    library(&state)
        .set_episode_monitored(&p, parse_id(&id)?, body.monitored)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Monitors or unmonitors every episode of a season.
#[utoipa::path(
    post,
    path = "/items/{id}/seasons/{season}/monitoring",
    operation_id = "library_set_season_monitoring",
    tag = "library",
    params(
        ("id" = String, Path, description = "Media item id"),
        ("season" = i32, Path, description = "Season number")
    ),
    request_body = MonitoredBody,
    responses(
        (status = 200, description = "Episodes written", body = Updated),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn season_monitoring(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path((id, season)): Path<(String, i32)>,
    Json(body): Json<MonitoredBody>,
) -> Result<Json<Updated>, ApiError> {
    let updated = library(&state)
        .set_season_monitored(&p, parse_id(&id)?, season, body.monitored)
        .await?;
    Ok(Json(Updated { updated }))
}

/// Rewrites every episode's monitoring from a preset (TV shows).
#[utoipa::path(
    post,
    path = "/items/{id}/episode-monitoring",
    operation_id = "library_apply_episode_monitoring",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    request_body = PresetBody,
    responses(
        (status = 200, description = "Episodes written", body = Updated),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller"),
        (status = 422, description = "Not a TV show")
    )
)]
pub(crate) async fn episode_monitoring(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(body): Json<PresetBody>,
) -> Result<Json<Updated>, ApiError> {
    let updated = library(&state)
        .apply_episode_monitoring(&p, parse_id(&id)?, body.preset)
        .await?;
    Ok(Json(Updated { updated }))
}

/// Monitors or unmonitors several items; ones the caller may not see are
/// skipped.
#[utoipa::path(
    post,
    path = "/items/batch/monitored",
    operation_id = "library_set_items_monitored",
    tag = "library",
    request_body = BatchMonitoredBody,
    responses(
        (status = 200, description = "Items written", body = Updated),
        (status = 403, description = "May not edit media")
    )
)]
pub(crate) async fn batch_monitored(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<BatchMonitoredBody>,
) -> Result<Json<Updated>, ApiError> {
    let updated = library(&state)
        .set_items_monitored(&p, &body.ids, body.monitored)
        .await?;
    Ok(Json(Updated { updated }))
}
