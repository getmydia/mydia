//! REST under `/api/v1/metadata`: the `/discover` page's data (curated
//! lists, TMDB discover, search, genres, details) and the caller's ignore
//! list. Thin: queries parse leniently like Elixir's `DiscoverLive.UrlParams`
//! and everything goes through [`Metadata`] and the library's
//! [`Library::library_status`].
//!
//! A principal with any content restriction gets empty results: Elixir's
//! `RemoteFilter` (which narrows remote titles to the allowed categories and
//! ratings) is not ported, so the port fails closed.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get};
use axum::{Json, Router};
use mydia_core::auth::Principal;
use mydia_core::error::ErrorKind;
use mydia_http::auth::CurrentUser;
use mydia_http::{ApiError, AppState};
use mydia_library::Library;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::ignores::IgnoreKey;
use crate::options::{DiscoverOptions, FetchOptions, SearchOptions};
use crate::service::{Metadata, default_append_to_response};
use crate::types::{
    CastMember, CrewMember, CuratedList, ExternalIds, Genre, MediaKind, MediaMetadata, Provider,
    Ref, SearchResult, SeasonInfo, Video,
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/discover", get(discover))
        .route("/genres", get(genres))
        .route("/details/{ref}", get(details))
        .route("/ignores", get(list_ignores).post(add_ignore))
        .route("/ignores/{media_type}/{ref}", delete(remove_ignore))
}

#[derive(OpenApi)]
#[openapi(
    paths(discover, genres, details, list_ignores, add_ignore, remove_ignore),
    components(schemas(
        DiscoverPage,
        DiscoverItem,
        DiscoverCategory,
        SearchResult,
        MediaKind,
        Provider,
        Genre,
        MediaMetadata,
        CastMember,
        CrewMember,
        ExternalIds,
        SeasonInfo,
        Video,
        IgnoredTitle
    )),
    tags((name = "metadata", description = "Discover: TMDB and TVDB catalogues through the metadata relay"))
)]
pub(crate) struct Doc;

/// What a discover page shows: a curated list, TMDB discover (any filter
/// set), or a search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverCategory {
    Trending,
    Popular,
    Upcoming,
    NowPlaying,
    OnTheAir,
    AiringToday,
    Discover,
    Search,
}

impl DiscoverCategory {
    fn curated(self) -> Option<CuratedList> {
        Some(match self {
            Self::Trending => CuratedList::Trending,
            Self::Popular => CuratedList::Popular,
            Self::Upcoming => CuratedList::Upcoming,
            Self::NowPlaying => CuratedList::NowPlaying,
            Self::OnTheAir => CuratedList::OnTheAir,
            Self::AiringToday => CuratedList::AiringToday,
            Self::Discover | Self::Search => return None,
        })
    }

    /// `UrlParams.parse_category/2`: a category the type lacks is trending.
    fn parse(s: Option<&str>, kind: MediaKind) -> Self {
        match (s, kind) {
            (Some("discover"), _) => Self::Discover,
            (Some("popular"), _) => Self::Popular,
            (Some("upcoming"), MediaKind::Movie) => Self::Upcoming,
            (Some("now_playing"), MediaKind::Movie) => Self::NowPlaying,
            (Some("on_the_air"), MediaKind::TvShow) => Self::OnTheAir,
            (Some("airing_today"), MediaKind::TvShow) => Self::AiringToday,
            _ => Self::Trending,
        }
    }
}

/// One title, with what the caller's library and ignore list say about it.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DiscoverItem {
    #[serde(flatten)]
    pub result: SearchResult,
    /// The library item with this provider id and type, if any.
    pub library_item_id: Option<Uuid>,
    /// On the caller's ignore list.
    pub ignored: bool,
}

/// One page of discover results.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DiscoverPage {
    /// The category answered: `discover` when any filter is set, `search`
    /// with a query.
    pub category: DiscoverCategory,
    pub media_type: MediaKind,
    pub results: Vec<DiscoverItem>,
    pub page: u32,
    /// Search answers one page (`total_pages` = `page`).
    pub total_pages: u32,
    /// The caller has content restrictions, so remote titles are withheld.
    pub restricted: bool,
}

/// Discover query parameters. Unknown or out-of-range values fall back to
/// their defaults, as Elixir's URL parsing does.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DiscoverParams {
    /// `movie` (default) or `tv_show`.
    #[serde(rename = "type")]
    #[param(rename = "type")]
    media_type: Option<String>,
    /// `trending` (default), `popular`, `upcoming`/`now_playing` (movies),
    /// `on_the_air`/`airing_today` (shows) or `discover`.
    category: Option<String>,
    /// A search query; wins over the category.
    q: Option<String>,
    /// Page (default 1).
    page: Option<String>,
    /// Comma-separated TMDB genre ids (all must match).
    genre: Option<String>,
    /// Original language (ISO 639-1).
    language: Option<String>,
    /// First release year (1900..2099).
    year_from: Option<String>,
    /// Last release year (1900..2099).
    year_to: Option<String>,
    /// Minimum TMDB rating (0..10).
    rating: Option<String>,
    /// `popularity.desc` (default), `vote_average.desc`, or the type's date
    /// field (`primary_release_date` or `first_air_date`) `.desc`/`.asc`.
    sort: Option<String>,
}

fn kind_param(s: Option<&str>) -> MediaKind {
    if s == Some("tv_show") {
        MediaKind::TvShow
    } else {
        MediaKind::Movie
    }
}

fn nonblank(s: Option<&String>) -> Option<&str> {
    s.map(|s| s.trim()).filter(|s| !s.is_empty())
}

fn year_param(s: Option<&String>) -> Option<i32> {
    nonblank(s)?
        .parse::<i32>()
        .ok()
        .filter(|y| (1900..2100).contains(y))
}

fn rating_param(s: Option<&String>) -> Option<String> {
    let rating = nonblank(s)?.parse::<f64>().ok()?;
    (0.0..=10.0).contains(&rating).then(|| format!("{rating}"))
}

fn page_param(s: Option<&String>) -> u32 {
    nonblank(s)
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|p| *p >= 1)
        .unwrap_or(1)
}

/// `Messages.sort_options/1` plus the default; anything else is the default.
fn sort_param(s: Option<&String>, kind: MediaKind) -> String {
    let date = match kind {
        MediaKind::TvShow => "first_air_date",
        MediaKind::Movie => "primary_release_date",
    };
    let allowed = [
        "popularity.desc".to_owned(),
        "vote_average.desc".to_owned(),
        format!("{date}.desc"),
        format!("{date}.asc"),
    ];
    nonblank(s)
        .filter(|s| allowed.iter().any(|a| a == s))
        .map_or_else(|| "popularity.desc".to_owned(), str::to_owned)
}

/// Discover filters (`build_discover_opts/1`).
fn discover_options(params: &DiscoverParams, kind: MediaKind, page: u32) -> DiscoverOptions {
    let genres: Vec<&str> = nonblank(params.genre.as_ref())
        .map(|g| {
            g.split(',')
                .map(str::trim)
                .filter(|g| !g.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut from = year_param(params.year_from.as_ref());
    let mut to = year_param(params.year_to.as_ref());
    // A reversed range is read as the range meant.
    if let (Some(f), Some(t)) = (from, to)
        && f > t
    {
        (from, to) = (Some(t), Some(f));
    }
    DiscoverOptions {
        genres: (!genres.is_empty()).then(|| genres.join(",")),
        original_language: nonblank(params.language.as_ref()).map(str::to_owned),
        release_date_gte: from.map(|y| format!("{y}-01-01")),
        release_date_lte: to.map(|y| format!("{y}-12-31")),
        min_rating: rating_param(params.rating.as_ref()),
        sort_by: Some(sort_param(params.sort.as_ref(), kind)),
        page: Some(page),
        ..DiscoverOptions::default()
    }
}

fn filtered(opts: &DiscoverOptions) -> bool {
    opts.genres.is_some()
        || opts.original_language.is_some()
        || opts.release_date_gte.is_some()
        || opts.release_date_lte.is_some()
        || opts.min_rating.is_some()
}

/// Adds library and ignore status to `results` of `kind`.
async fn enrich(
    state: &AppState,
    metadata: &Metadata,
    p: &Principal,
    kind: MediaKind,
    results: Vec<SearchResult>,
) -> Result<Vec<DiscoverItem>, ApiError> {
    let ids = |provider: Provider| -> Vec<i64> {
        results
            .iter()
            .filter(|r| r.provider == provider)
            .filter_map(|r| r.provider_id.parse().ok())
            .collect()
    };
    let (movie_db, tv_db) = (ids(Provider::Tmdb), ids(Provider::Tvdb));
    let status = Library::from_state(state)
        .library_status(p, kind.as_str(), &movie_db, &tv_db)
        .await?;
    let mut owned: HashMap<Ref, Uuid> = HashMap::new();
    for s in status {
        if let Some(id) = s.tmdb_id {
            owned.entry(Ref::tmdb(id)).or_insert(s.id);
        }
        if let Some(id) = s.tvdb_id {
            owned.entry(Ref::tvdb(id)).or_insert(s.id);
        }
    }
    let ignored = metadata.ignored(p.user_id).await?;
    let mut seen = std::collections::HashSet::new();
    Ok(results
        .into_iter()
        // A title repeated across a page boundary keeps its first sighting.
        .filter(|r| seen.insert((r.provider, r.provider_id.clone())))
        .map(|result| {
            let r = Ref::from_search_result(&result);
            DiscoverItem {
                library_item_id: r.and_then(|r| owned.get(&r).copied()),
                ignored: IgnoreKey::for_result(&result).is_some_and(|k| ignored.contains(&k)),
                result,
            }
        })
        .collect())
}

/// One page of a curated list, TMDB discover or a search, with the
/// caller's library and ignore status on each title.
#[utoipa::path(
    get,
    path = "/discover",
    operation_id = "metadata_list_discover",
    tag = "metadata",
    params(DiscoverParams),
    responses(
        (status = 200, description = "Results page", body = DiscoverPage),
        (status = 401, description = "Not signed in"),
        (status = 503, description = "The metadata relay failed")
    )
)]
pub(crate) async fn discover(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Query(params): Query<DiscoverParams>,
) -> Result<Json<DiscoverPage>, ApiError> {
    let kind = kind_param(params.media_type.as_deref());
    let page = page_param(params.page.as_ref());
    let query = nonblank(params.q.as_ref());
    let opts = discover_options(&params, kind, page);
    let mut category = DiscoverCategory::parse(params.category.as_deref(), kind);
    if query.is_some() {
        category = DiscoverCategory::Search;
    } else if filtered(&opts) {
        category = DiscoverCategory::Discover;
    }
    // SIMPLIFIED(page:/discover): restricted users get no remote titles; Elixir narrows them with `RemoteFilter` (allowed categories and ratings). Port RemoteFilter.
    if !p.restrictions.is_unrestricted() {
        return Ok(Json(DiscoverPage {
            category,
            media_type: kind,
            results: Vec::new(),
            page,
            total_pages: page,
            restricted: true,
        }));
    }
    let metadata = Metadata::from_state(&state);
    let (results, page, total_pages) = if let Some(q) = query {
        let opts = SearchOptions {
            media_type: Some(kind),
            page: Some(page),
            ..SearchOptions::default()
        };
        (metadata.search(q, &opts).await?, page, page)
    } else if let Some(list) = category.curated() {
        let fetched = metadata.curated(list, kind, page).await?;
        (fetched.results, fetched.page, fetched.total_pages)
    } else {
        let fetched = metadata.discover(kind, &opts).await?;
        (fetched.results, fetched.page, fetched.total_pages)
    };
    let results = enrich(&state, &metadata, &p, kind, results).await?;
    Ok(Json(DiscoverPage {
        category,
        media_type: kind,
        results,
        page,
        total_pages,
        restricted: false,
    }))
}

/// Media type query parameter.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct KindParams {
    /// `movie` (default) or `tv_show`.
    #[serde(rename = "type")]
    #[param(rename = "type")]
    media_type: Option<String>,
}

/// TMDB's genres for a media type, for the discover filters.
#[utoipa::path(
    get,
    path = "/genres",
    operation_id = "metadata_list_genres",
    tag = "metadata",
    params(KindParams),
    responses(
        (status = 200, description = "Genres", body = Vec<Genre>),
        (status = 401, description = "Not signed in"),
        (status = 503, description = "The metadata relay failed")
    )
)]
pub(crate) async fn genres(
    State(state): State<AppState>,
    CurrentUser(_): CurrentUser,
    Query(params): Query<KindParams>,
) -> Result<Json<Vec<Genre>>, ApiError> {
    let kind = kind_param(params.media_type.as_deref());
    Ok(Json(Metadata::from_state(&state).genres(kind).await?))
}

fn invalid(message: String) -> ApiError {
    ApiError::new(ErrorKind::Invalid, "invalid", message)
}

fn parse_ref(s: &str) -> Result<Ref, ApiError> {
    s.parse::<Ref>()
        .map_err(|()| invalid(format!("invalid provider ref `{s}`")))
}

/// Full metadata of a title (`tmdb:603`, `tvdb:81189`): cast, crew,
/// videos, seasons. Restricted callers get 404.
#[utoipa::path(
    get,
    path = "/details/{ref}",
    operation_id = "metadata_get_details",
    tag = "metadata",
    params(("ref" = String, Path, description = "Provider ref, `tmdb:<id>` or `tvdb:<id>`"), KindParams),
    responses(
        (status = 200, description = "Metadata", body = MediaMetadata),
        (status = 422, description = "Bad ref"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Unknown title"),
        (status = 503, description = "The metadata relay failed")
    )
)]
pub(crate) async fn details(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(r): Path<String>,
    Query(params): Query<KindParams>,
) -> Result<Json<MediaMetadata>, ApiError> {
    let r = parse_ref(&r)?;
    // SIMPLIFIED(page:/discover): restricted users get no remote titles; Elixir narrows them with `RemoteFilter` (allowed categories and ratings). Port RemoteFilter.
    if !p.restrictions.is_unrestricted() {
        return Err(ApiError::not_found("Not found"));
    }
    let kind = kind_param(params.media_type.as_deref());
    let opts = FetchOptions {
        media_type: Some(kind),
        append_to_response: Some(default_append_to_response(kind)),
        ..FetchOptions::default()
    };
    Ok(Json(Metadata::from_state(&state).fetch(r, &opts).await?))
}

/// One ignored title.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct IgnoredTitle {
    /// `movie` or `tv_show`.
    pub media_type: MediaKind,
    /// `tmdb:<id>` or `tvdb:<id>`.
    #[serde(rename = "ref")]
    #[schema(rename = "ref")]
    pub r#ref: String,
}

impl From<IgnoreKey> for IgnoredTitle {
    fn from(k: IgnoreKey) -> Self {
        Self {
            media_type: k.media_type,
            r#ref: k.r#ref.to_string(),
        }
    }
}

/// The caller's ignored titles.
#[utoipa::path(
    get,
    path = "/ignores",
    operation_id = "metadata_list_ignores",
    tag = "metadata",
    responses(
        (status = 200, description = "Ignored titles", body = Vec<IgnoredTitle>),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn list_ignores(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
) -> Result<Json<Vec<IgnoredTitle>>, ApiError> {
    let mut keys: Vec<IgnoredTitle> = Metadata::from_state(&state)
        .ignored(p.user_id)
        .await?
        .into_iter()
        .map(IgnoredTitle::from)
        .collect();
    keys.sort_by(|a, b| (a.media_type.as_str(), &a.r#ref).cmp(&(b.media_type.as_str(), &b.r#ref)));
    Ok(Json(keys))
}

/// Hides a title from the caller's discover browsing. Idempotent.
#[utoipa::path(
    post,
    path = "/ignores",
    operation_id = "metadata_add_ignore",
    tag = "metadata",
    request_body = IgnoredTitle,
    responses(
        (status = 204, description = "Ignored"),
        (status = 422, description = "Bad ref"),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn add_ignore(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Json(body): Json<IgnoredTitle>,
) -> Result<StatusCode, ApiError> {
    let key = IgnoreKey {
        media_type: body.media_type,
        r#ref: parse_ref(&body.r#ref)?,
    };
    Metadata::from_state(&state).ignore(p.user_id, key).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Brings an ignored title back. Idempotent.
#[utoipa::path(
    delete,
    path = "/ignores/{media_type}/{ref}",
    operation_id = "metadata_remove_ignore",
    tag = "metadata",
    params(
        ("media_type" = MediaKind, Path, description = "`movie` or `tv_show`"),
        ("ref" = String, Path, description = "Provider ref, `tmdb:<id>` or `tvdb:<id>`")
    ),
    responses(
        (status = 204, description = "No longer ignored"),
        (status = 422, description = "Bad media type or ref"),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn remove_ignore(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path((media_type, r)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let media_type = MediaKind::parse(&media_type)
        .ok_or_else(|| invalid(format!("invalid media type `{media_type}`")))?;
    let key = IgnoreKey {
        media_type,
        r#ref: parse_ref(&r)?,
    };
    Metadata::from_state(&state)
        .unignore(p.user_id, key)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
