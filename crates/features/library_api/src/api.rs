//! Cookie-, bearer- or API-key-authenticated REST routes for the SPA:
//!
//! - `POST /api/v1/library/add/movie` and `POST /api/v1/library/add/tv-show`
//!   (the Discover add flow)
//! - `POST /api/v1/library/items/{id}/search`,
//!   `POST /api/v1/library/items/{id}/seasons/{season}/search`,
//!   `POST /api/v1/library/episodes/{id}/search` (the media detail page's
//!   automatic searches)
//! - `POST /api/v1/library/items/batch/search` (the listing batch search)
//! - `POST /api/v1/library/calendar/missing/search` and
//!   `POST /api/v1/library/calendar/missing/search-all` (the calendar missing
//!   list's searches)
//!
//! They take [`EditorUser`] (so cookie sessions need CSRF like any other
//! write, and guests/readonly users get Elixir's 403), run the same metadata
//! resolution, `Media.AddDefaults.resolve/3` and search-on-add behavior as
//! the Library GraphQL `addMovie`/`addTvShow` mutations (`crate::add`), and
//! the same `Mydia.Search` queueing as the GraphQL search mutations
//! (`crate::search`). Add failures answer with the media item summary, whether
//! it was created, and Elixir's `userErrors` shapes (also on 4xx/5xx so a
//! client can branch on `code`).
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use mydia_core::error::ErrorKind;
use mydia_http::auth::{AtLeast, EditorUser};
use mydia_http::{ApiError, AppState};
use mydia_jobs::Inserted;
use mydia_library::Library;
use mydia_library::LibraryError;
use mydia_library::api_items::ApiItem;
use mydia_library::calendar::{CalendarMissing, EntryType};
use mydia_library::settings::MINIMUM_AVAILABILITY;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::add::{AddErrorCode, AddMovieRequest, AddOutcome, AddTvShowRequest, AddUserError};
use crate::search::{
    queue_auto_searches, queue_calendar_search, queue_episode_search, queue_media_search,
    queue_season_search,
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/library/add/movie", post(add_movie))
        .route("/api/v1/library/add/tv-show", post(add_tv_show))
        .route(
            "/api/v1/library/items/batch/search",
            post(search_items_batch),
        )
        .route("/api/v1/library/items/{id}/search", post(search_item))
        .route(
            "/api/v1/library/items/{id}/seasons/{season}/search",
            post(search_season),
        )
        .route("/api/v1/library/episodes/{id}/search", post(search_episode))
        .route(
            "/api/v1/library/calendar/missing/search",
            post(search_missing_entry),
        )
        .route(
            "/api/v1/library/calendar/missing/search-all",
            post(search_all_missing),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(
        add_movie,
        add_tv_show,
        search_item,
        search_season,
        search_episode,
        search_items_batch,
        search_missing_entry,
        search_all_missing
    ),
    components(schemas(
        AddMovieBody,
        AddTvShowBody,
        AddMediaResponse,
        AddedMedia,
        AddUserErrorView,
        AddErrorCodeView,
        SearchQueuedResponse,
        BatchSearchBody,
        BatchSearchResponse,
        BatchSearchItem,
        MissingSearchBody,
        MissingSearchAllResponse
    )),
    tags((name = "library", description = "Library listing"))
)]
pub(crate) struct Doc;

/// Body of `POST /api/v1/library/add/movie`.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryAddMovieRequest)]
pub(crate) struct AddMovieBody {
    /// TMDB movie id.
    tmdb_id: i32,
    /// Quality profile UUID; omit or null for the `AddDefaults` chain.
    quality_profile_id: Option<String>,
    /// Library path id; omit or null for the `AddDefaults` chain (a movie's
    /// franchise library is tried before the configured default).
    library_path_id: Option<String>,
    /// Monitor the new item; omit or null to use `AddDefaults`.
    monitored: Option<bool>,
    /// Queue an automatic search after adding; omit or null to use
    /// `AddDefaults` (`media.auto_search_on_add` or the user preference).
    search_now: Option<bool>,
}

/// Body of `POST /api/v1/library/add/tv-show`. Give `tvdb_id` or `tmdb_id`;
/// `tvdb_id` wins when both are set.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryAddTvShowRequest)]
pub(crate) struct AddTvShowBody {
    /// TVDB series id.
    tvdb_id: Option<i32>,
    /// TMDB show id, used when `tvdb_id` is absent.
    tmdb_id: Option<i32>,
    /// Quality profile UUID; omit or null for the `AddDefaults` chain.
    quality_profile_id: Option<String>,
    /// Library path id; omit or null for the `AddDefaults` chain.
    library_path_id: Option<String>,
    /// Monitor the new item; omit or null to use `AddDefaults`.
    monitored: Option<bool>,
    /// `all`, `future`, `latest`, `first` or `none`; omit or null to use
    /// `AddDefaults` (`media.default_season_monitoring` or the user preference).
    season_monitoring: Option<String>,
    /// Queue an automatic search once episodes land; omit or null to use
    /// `AddDefaults` (`media.auto_search_on_add` or the user preference).
    search_now: Option<bool>,
    /// Fetch the episodes before answering instead of in a background job. Set
    /// it when a release download follows: an import that runs before every
    /// episode exists leaves files unresolved.
    #[serde(default)]
    episodes_inline: bool,
}

/// The media item an add created, or the one already in the library.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryAddedMedia)]
pub(crate) struct AddedMedia {
    pub id: Uuid,
    pub title: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub monitored: bool,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
}

impl From<&ApiItem> for AddedMedia {
    fn from(item: &ApiItem) -> Self {
        Self {
            id: item.id,
            title: item.title.clone(),
            kind: item.kind.clone(),
            monitored: item.monitored,
            year: item.year,
            tmdb_id: item.tmdb_id,
            tvdb_id: item.tvdb_id,
        }
    }
}

/// The Elixir `UserErrorCode` values, serialized as GraphQL spells them.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[schema(as = LibraryAddErrorCode)]
pub(crate) enum AddErrorCodeView {
    AlreadyInLibrary,
    MetadataUnavailable,
    InvalidInput,
    NotFound,
}

impl From<AddErrorCode> for AddErrorCodeView {
    fn from(code: AddErrorCode) -> Self {
        match code {
            AddErrorCode::AlreadyInLibrary => Self::AlreadyInLibrary,
            AddErrorCode::MetadataUnavailable => Self::MetadataUnavailable,
            AddErrorCode::InvalidInput => Self::InvalidInput,
            AddErrorCode::NotFound => Self::NotFound,
        }
    }
}

/// One Elixir `UserError`: code, human message, and the argument path when
/// one caused it.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryAddUserError)]
pub(crate) struct AddUserErrorView {
    /// Argument path in the request's `snake_case` spelling (`["input",
    /// "quality_profile_id"]`), or null.
    pub field: Option<Vec<String>>,
    pub code: AddErrorCodeView,
    pub message: String,
}

impl From<AddUserError> for AddUserErrorView {
    fn from(error: AddUserError) -> Self {
        Self {
            field: (!error.field.is_empty()).then_some(error.field),
            code: error.code.into(),
            message: error.message,
        }
    }
}

/// The result of an add: the media item summary, whether it was created,
/// and any Elixir `userErrors`. Failures still carry this shape (and the
/// matching 4xx/5xx status) so a client can branch on `user_errors[].code`.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryAddResponse)]
pub(crate) struct AddMediaResponse {
    pub media_item: Option<AddedMedia>,
    pub created: bool,
    pub user_errors: Vec<AddUserErrorView>,
}

fn response_body(
    media_item: Option<AddedMedia>,
    created: bool,
    errors: Vec<AddUserError>,
) -> AddMediaResponse {
    AddMediaResponse {
        media_item,
        created,
        user_errors: errors.into_iter().map(AddUserErrorView::from).collect(),
    }
}

async fn load_added_media(state: &AppState, id: Uuid) -> Result<Option<AddedMedia>, ApiError> {
    let items = Library::from_state(state)
        .api_items(&[id])
        .await
        .map_err(ApiError::from)?;
    Ok(items.first().map(AddedMedia::from))
}

async fn outcome_response(state: &AppState, outcome: AddOutcome) -> Result<Response, ApiError> {
    match outcome {
        AddOutcome::Created(id) => {
            let media = load_added_media(state, id).await?;
            Ok((
                StatusCode::CREATED,
                Json(response_body(media, true, Vec::new())),
            )
                .into_response())
        }
        AddOutcome::AlreadyInLibrary(id) => {
            let media = load_added_media(state, id).await?;
            let title = media
                .as_ref()
                .map_or_else(String::new, |item| item.title.clone());
            Ok((
                StatusCode::CONFLICT,
                Json(response_body(
                    media,
                    false,
                    vec![AddUserError::already_in_library(&title)],
                )),
            )
                .into_response())
        }
        AddOutcome::Restricted => Err(ApiError::new(
            ErrorKind::Forbidden,
            "forbidden",
            crate::add::RESTRICTED,
        )),
        AddOutcome::Failed(errors) => {
            let status = if errors
                .iter()
                .any(|error| error.code == AddErrorCode::MetadataUnavailable)
            {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            Ok((status, Json(response_body(None, false, errors))).into_response())
        }
    }
}

/// Adds a movie by its TMDB id. Editors and admins; cookie sessions need
/// `x-mydia-csrf: 1`.
#[utoipa::path(
    post,
    path = "/api/v1/library/add/movie",
    operation_id = "library_api_add_movie",
    tag = "library",
    request_body = AddMovieBody,
    responses(
        (status = 201, description = "Created the movie", body = AddMediaResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user, a title outside the caller's content restrictions, or missing CSRF header"),
        (status = 409, description = "Already in the library (mediaItem is the existing item)", body = AddMediaResponse),
        (status = 422, description = "Invalid input or field validation error", body = AddMediaResponse),
        (status = 503, description = "The metadata relay could not provide the title", body = AddMediaResponse)
    )
)]
pub(crate) async fn add_movie(
    State(state): State<AppState>,
    AtLeast(principal): EditorUser,
    Json(body): Json<AddMovieBody>,
) -> Result<Response, ApiError> {
    let outcome = crate::add::add_movie(
        &state,
        &principal,
        AddMovieRequest {
            tmdb_id: body.tmdb_id,
            quality_profile_id: body.quality_profile_id,
            library_path_id: body.library_path_id,
            monitored: body.monitored,
            search_now: body.search_now,
        },
    )
    .await?;
    outcome_response(&state, outcome).await
}

/// Adds a TV show by its TVDB or TMDB id. Editors and admins; cookie
/// sessions need `x-mydia-csrf: 1`.
#[utoipa::path(
    post,
    path = "/api/v1/library/add/tv-show",
    operation_id = "library_api_add_tv_show",
    tag = "library",
    request_body = AddTvShowBody,
    responses(
        (status = 201, description = "Created the TV show", body = AddMediaResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user, a title outside the caller's content restrictions, or missing CSRF header"),
        (status = 409, description = "Already in the library (mediaItem is the existing item)", body = AddMediaResponse),
        (status = 422, description = "Invalid input or field validation error", body = AddMediaResponse),
        (status = 503, description = "The metadata relay could not provide the title", body = AddMediaResponse)
    )
)]
pub(crate) async fn add_tv_show(
    State(state): State<AppState>,
    AtLeast(principal): EditorUser,
    Json(body): Json<AddTvShowBody>,
) -> Result<Response, ApiError> {
    let outcome = crate::add::add_tv_show(
        &state,
        &principal,
        AddTvShowRequest {
            tvdb_id: body.tvdb_id,
            tmdb_id: body.tmdb_id,
            quality_profile_id: body.quality_profile_id,
            library_path_id: body.library_path_id,
            monitored: body.monitored,
            season_monitoring: body.season_monitoring,
            search_now: body.search_now,
            episodes_inline: body.episodes_inline,
        },
    )
    .await?;
    outcome_response(&state, outcome).await
}

/// A search job queued for an automatic search (`Mydia.Search` and the media
/// detail page/calendar events). A repeat inside the worker's 60 s uniqueness
/// window returns `queued: true` with `conflict: true` and the existing job's
/// `job_id`, as Oban's deduplicated insert and the GraphQL `SearchPayload` do.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibrarySearchQueued)]
pub(crate) struct SearchQueuedResponse {
    /// True when a search job is queued for the item, including a repeat
    /// merged into an existing job.
    pub queued: bool,
    /// True when a matching search job was already queued and nothing new was
    /// inserted; `job_id` names that job.
    pub conflict: bool,
    /// The Oban job id of the queued (or existing) search.
    pub job_id: i64,
}

impl From<Inserted> for SearchQueuedResponse {
    fn from(inserted: Inserted) -> Self {
        Self {
            queued: true,
            conflict: inserted.conflict,
            job_id: inserted.job.id,
        }
    }
}

/// Body of `POST /api/v1/library/items/batch/search`: the selected item ids.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryBatchSearchRequest)]
pub(crate) struct BatchSearchBody {
    /// Selected media item ids (movies and/or TV shows).
    pub ids: Vec<Uuid>,
}

/// One selected item that was queued by the batch search.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryBatchSearchItem)]
pub(crate) struct BatchSearchItem {
    pub id: Uuid,
    #[serde(rename = "type")]
    pub kind: String,
    pub job_id: i64,
    /// True when a matching search job was already queued.
    pub conflict: bool,
}

/// Result of the listing's batch auto search (`Media.partition_for_auto_search/1`
/// followed by `Search.queue_auto_searches(items, ignore_availability: true)`).
/// `queued` counts newly inserted jobs only (a repeat merged by the worker's
/// uniqueness window is in `already_queued`, not `queued`), matching Elixir's
/// `auto_search_flash/2`.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryBatchSearchResponse)]
pub(crate) struct BatchSearchResponse {
    /// Jobs newly inserted (conflicts are not counted).
    pub queued: u64,
    /// Existing visible selected items that need no search (they have a
    /// version file or an occupying download, or a show has no eligible
    /// aired monitored episode). Missing or hidden ids are not counted.
    pub skipped: u64,
    /// Candidates whose search job was already queued within the workers'
    /// 60 s uniqueness window.
    pub already_queued: u64,
    /// One entry per candidate, in the order the partition found them.
    pub items: Vec<BatchSearchItem>,
}

/// Body of `POST /api/v1/library/calendar/missing/search`: which missing
/// calendar entry to search, as the agenda's Search button sends it.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryCalendarMissingSearchRequest)]
pub(crate) struct MissingSearchBody {
    /// `episode` or `movie`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The calendar entry id (the episode's or movie's UUID).
    pub id: String,
}

/// Result of `POST /api/v1/library/calendar/missing/search-all`.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryCalendarMissingSearchAllResponse)]
pub(crate) struct MissingSearchAllResponse {
    /// Missing entries whose search job was newly inserted (conflicts are not
    /// counted, as `Calendar.Search.queue_all/1`).
    pub queued: u64,
    /// Missing entries whose search job was already queued.
    pub already_queued: u64,
    /// Missing entries considered (the missing list is capped at 200).
    pub total: u64,
}

fn parse_id(raw: &str, missing: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| ApiError::not_found(missing))
}

fn queue_failure(error: &mydia_jobs::JobsError) -> ApiError {
    tracing::error!(%error, "Failed to queue a search");
    ApiError::new(
        ErrorKind::Internal,
        "internal_error",
        format!("Failed to queue the search: {error}"),
    )
}

fn minimum_availability(state: &AppState) -> String {
    match state.config.current().typed(&MINIMUM_AVAILABILITY) {
        Some(Value::String(level)) => level,
        _ => "released".to_owned(),
    }
}

/// Queues an automatic search for a movie or TV show from its detail page
/// (`MediaLive.Show.SearchEvents.auto_search_download/2`): a movie searches
/// itself ignoring minimum availability, a show searches its missing
/// monitored episodes. Editors and admins; cookie sessions need
/// `x-mydia-csrf: 1`.
#[utoipa::path(
    post,
    path = "/api/v1/library/items/{id}/search",
    operation_id = "library_api_search_item",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "Search queued", body = SearchQueuedResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user, or missing CSRF header"),
        (status = 404, description = "No such item, or hidden from the caller"),
        (status = 422, description = "Unsupported media item type")
    )
)]
pub(crate) async fn search_item(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<SearchQueuedResponse>, ApiError> {
    let id = parse_id(&id, "Media item not found")?;
    let item = Library::from_state(&state).item_for(&p, id).await?;
    let is_show = match item.r#type.as_str() {
        "movie" => false,
        "tv_show" => true,
        other => {
            return Err(LibraryError::Invalid(format!(
                "Cannot search a media item of type {other}"
            ))
            .into());
        }
    };
    let inserted = queue_media_search(&state, id, is_show, true)
        .await
        .map_err(|error| queue_failure(&error))?;
    Ok(Json(SearchQueuedResponse::from(inserted)))
}

/// Queues the season search for one season of a TV show
/// (`SearchEvents.auto_search_season/2`; `TVShowSearch` in `season` mode,
/// preferring a season pack). Editors and admins; cookie sessions need
/// `x-mydia-csrf: 1`.
#[utoipa::path(
    post,
    path = "/api/v1/library/items/{id}/seasons/{season}/search",
    operation_id = "library_api_search_season",
    tag = "library",
    params(
        ("id" = String, Path, description = "Media item id"),
        ("season" = i32, Path, description = "Season number (0 for specials)")
    ),
    responses(
        (status = 200, description = "Search queued", body = SearchQueuedResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user, or missing CSRF header"),
        (status = 404, description = "No such item, or hidden from the caller"),
        (status = 422, description = "Not a TV show, or a negative season number")
    )
)]
pub(crate) async fn search_season(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path((id, season)): Path<(String, i32)>,
) -> Result<Json<SearchQueuedResponse>, ApiError> {
    let id = parse_id(&id, "Media item not found")?;
    let item = Library::from_state(&state).item_for(&p, id).await?;
    if item.r#type != "tv_show" {
        return Err(
            LibraryError::Invalid("Only TV shows have seasons and episodes".to_owned()).into(),
        );
    }
    if season < 0 {
        return Err(LibraryError::Invalid("Must be 0 or greater".to_owned()).into());
    }
    let inserted = queue_season_search(&state, id, season)
        .await
        .map_err(|error| queue_failure(&error))?;
    Ok(Json(SearchQueuedResponse::from(inserted)))
}

/// Queues an automatic search for one episode
/// (`SearchEvents.auto_search_episode/2`; `TVShowSearch` in `specific`
/// mode). Editors and admins; cookie sessions need `x-mydia-csrf: 1`.
#[utoipa::path(
    post,
    path = "/api/v1/library/episodes/{id}/search",
    operation_id = "library_api_search_episode",
    tag = "library",
    params(("id" = String, Path, description = "Episode id")),
    responses(
        (status = 200, description = "Search queued", body = SearchQueuedResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user, or missing CSRF header"),
        (status = 404, description = "No such episode, or its show is hidden from the caller")
    )
)]
pub(crate) async fn search_episode(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<SearchQueuedResponse>, ApiError> {
    let id = parse_id(&id, "Episode not found")?;
    Library::from_state(&state)
        .episode_for(&p, id)
        .await
        .map_err(|error| match error {
            LibraryError::NotFound => ApiError::not_found("Episode not found"),
            other => other.into(),
        })?;
    let inserted = queue_episode_search(&state, id)
        .await
        .map_err(|error| queue_failure(&error))?;
    Ok(Json(SearchQueuedResponse::from(inserted)))
}

/// Runs the listing's batch automatic search on the selected item ids
/// (`MediaLive.Index.run_batch_auto_search/1`): `Media.partition_for_auto_search/1`
/// picks the items that need a search, then
/// `Search.queue_auto_searches(items, ignore_availability: true)` queues one
/// job each. Editors and admins; cookie sessions need `x-mydia-csrf: 1`.
#[utoipa::path(
    post,
    path = "/api/v1/library/items/batch/search",
    operation_id = "library_api_search_items_batch",
    tag = "library",
    request_body = BatchSearchBody,
    responses(
        (status = 200, description = "Queued and skipped counts", body = BatchSearchResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user, or missing CSRF header")
    )
)]
pub(crate) async fn search_items_batch(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<BatchSearchBody>,
) -> Result<Json<BatchSearchResponse>, ApiError> {
    let library = Library::from_state(&state);
    let partition = library.partition_for_auto_search(&p, &body.ids).await?;
    let queued = queue_auto_searches(&state, &partition.items, true)
        .await
        .map_err(|error| queue_failure(&error))?;
    Ok(Json(BatchSearchResponse {
        queued: queued.queued,
        skipped: partition.skipped,
        already_queued: queued.already_queued,
        items: queued
            .items
            .into_iter()
            .map(|item| BatchSearchItem {
                id: item.id,
                kind: item.kind,
                job_id: item.job_id,
                conflict: item.conflict,
            })
            .collect(),
    }))
}

/// Queues a search for one entry from the calendar's missing list
/// (`CalendarLive.Index.handle_event("search_missing", ...)`): episodes run a
/// `specific` episode search, movies repeat the detail page's movie search
/// (bypassing minimum availability). Editors and admins; cookie sessions need
/// `x-mydia-csrf: 1`.
#[utoipa::path(
    post,
    path = "/api/v1/library/calendar/missing/search",
    operation_id = "library_api_search_missing",
    tag = "library",
    request_body = MissingSearchBody,
    responses(
        (status = 200, description = "Search queued", body = SearchQueuedResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user, or missing CSRF header"),
        (status = 404, description = "That item is no longer missing"),
        (status = 422, description = "Invalid type or id")
    )
)]
pub(crate) async fn search_missing_entry(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<MissingSearchBody>,
) -> Result<Json<SearchQueuedResponse>, ApiError> {
    let kind = match body.kind.as_str() {
        "episode" => EntryType::Episode,
        "movie" => EntryType::Movie,
        _ => {
            return Err(LibraryError::Invalid("type must be episode or movie".to_owned()).into());
        }
    };
    let id = Uuid::parse_str(&body.id)
        .map_err(|_| LibraryError::Invalid("id must be a valid UUID".to_owned()))?;
    let library = Library::from_state(&state);
    let level = minimum_availability(&state);
    let missing: CalendarMissing = library.calendar_missing(&p, &level).await?;
    if !missing
        .entries
        .iter()
        .any(|entry| entry.kind == kind && entry.id == id)
    {
        return Err(ApiError::not_found("That item is no longer missing"));
    }
    let inserted = queue_calendar_search(&state, kind, id)
        .await
        .map_err(|error| queue_failure(&error))?;
    Ok(Json(SearchQueuedResponse::from(inserted)))
}

/// Queues a search for every entry in the calendar's missing list
/// (`CalendarLive.Index.handle_event("search_all_missing", ...)`):
/// `Calendar.Search.queue_all/1` inserts one job per entry of the capped list
/// and counts only newly inserted jobs. An entry whose insert fails is logged
/// and skipped, as Elixir's `count/1` does. Editors and admins; cookie sessions
/// need `x-mydia-csrf: 1`.
#[utoipa::path(
    post,
    path = "/api/v1/library/calendar/missing/search-all",
    operation_id = "library_api_search_all_missing",
    tag = "library",
    responses(
        (status = 200, description = "Queued counts", body = MissingSearchAllResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user, or missing CSRF header")
    )
)]
pub(crate) async fn search_all_missing(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
) -> Result<Json<MissingSearchAllResponse>, ApiError> {
    let library = Library::from_state(&state);
    let level = minimum_availability(&state);
    let missing = library.calendar_missing(&p, &level).await?;
    let total = u64::try_from(missing.entries.len()).unwrap_or(u64::MAX);
    let mut queued = 0u64;
    let mut already_queued = 0u64;
    for entry in &missing.entries {
        match queue_calendar_search(&state, entry.kind, entry.id).await {
            Ok(inserted) => {
                if inserted.conflict {
                    already_queued += 1;
                } else {
                    queued += 1;
                }
            }
            Err(error) => tracing::error!(
                %error,
                media_item_id = %entry.media_item_id,
                entry_id = %entry.id,
                "Failed to queue a calendar missing search"
            ),
        }
    }
    Ok(Json(MissingSearchAllResponse {
        queued,
        already_queued,
        total,
    }))
}
