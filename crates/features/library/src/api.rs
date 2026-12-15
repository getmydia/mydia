//! REST under `/api/v1/library`: the movies/TV listing and the sidebar
//! counts for any signed-in user, restricted to what they may see. Thin:
//! everything goes through [`Library`]. Filter values are parsed like
//! Elixir's `ListingParams.parse/2`: anything unrecognised is its default.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use mydia_http::auth::CurrentUser;
use mydia_http::{ApiError, AppState};
use serde::Deserialize;
use utoipa::{IntoParams, OpenApi};
use uuid::Uuid;

use crate::Library;
use crate::hooks::DownloadActivity;
use crate::listing::{
    Availability, EpisodeCount, LibraryCounts, LibraryRow, ListingPage, ListingQuery, MediaKind,
    Quality, ShowStatus, SortKey, Status,
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/items", get(items))
        .route("/counts", get(counts))
}

#[derive(OpenApi)]
#[openapi(
    paths(items, counts),
    components(schemas(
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

/// The library service for a request, with the `downloads` hook when one
/// is registered.
fn library(state: &AppState) -> Library {
    let lib = Library::new(state.db.clone(), state.clock.clone());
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
