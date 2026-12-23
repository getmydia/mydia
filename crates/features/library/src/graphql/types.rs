//! The player's browse types (`media_types.ex`, the `Node` interface in
//! `query_types.ex`, and `Artwork`, `Progress`, `PageInfo`, `LibraryPath`
//! from `common_types.ex`): movies, shows, seasons, episodes and library
//! paths, with Elixir's field resolvers. Files and their streams, segments
//! and subtitles are in [`super::files`].

use std::sync::Arc;
use std::time::Duration;

use async_graphql::{Context, Enum, ID, Interface, Object, Result, SimpleObject};
use mydia_core::auth::Principal;
use mydia_graphql::cursor;
use mydia_graphql::node_id::{self, NodeRef};
use mydia_graphql::{CtxExt as _, GqlDate, GqlDateTime};
use serde_json::Value;
use uuid::Uuid;

use super::files::MediaFile;
use super::loaders::{self, FileOwner, library, viewer};
use crate::LibraryError;
use crate::browse::SeasonData;
use crate::detail::{Meta, effective_poster};
use crate::entities::{episodes, media_items};
use crate::hooks::{ItemKey, LibraryPathData, ProgressData, Recommendations};
use crate::legacy::image_url_opt;
use crate::watch::{self, EpisodeRef, MIN_POSITION_SECONDS, NextUpState, WatchStatusData};

/// The `first` of a `children` connection when the client sends none.
const CHILDREN_FIRST: i32 = 20;

/// How long `similar` waits for live recommendations. Players that ask for it
/// with the show's detail wait for this too.
const RECOMMENDATIONS_WAIT: Duration = Duration::from_secs(2);

/// A media item row with its parsed metadata.
pub(crate) struct ItemRow {
    pub(crate) model: media_items::Model,
    pub(crate) meta: Meta,
}

impl ItemRow {
    pub(crate) fn new(model: media_items::Model) -> Arc<ItemRow> {
        let meta = Meta::parse(model.metadata.as_deref());
        Arc::new(ItemRow { model, meta })
    }

    fn id(&self) -> Uuid {
        self.model.id.0
    }

    fn is_show(&self) -> bool {
        self.model.r#type == "tv_show"
    }

    /// `ItemBuilder.artwork/1` / `MediaResolver.resolve_artwork/3`.
    pub(crate) fn artwork(&self) -> Artwork {
        Artwork {
            poster_url: image_url_opt(effective_poster(&self.model, &self.meta).as_deref(), "w500"),
            backdrop_url: image_url_opt(self.meta.str("backdrop_path").as_deref(), "w1280"),
            thumbnail_url: None,
        }
    }

    fn genres(&self) -> Vec<String> {
        self.meta
            .list("genres")
            .iter()
            .filter_map(|g| match g {
                Value::String(name) => Some(name.clone()),
                Value::Object(o) => o.get("name").and_then(Value::as_str).map(str::to_owned),
                _ => None,
            })
            .collect()
    }

    fn cast(&self) -> Vec<CastMember> {
        self.meta
            .list("cast")
            .iter()
            .filter_map(Value::as_object)
            .map(|m| {
                let s = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_owned);
                CastMember {
                    name: s("name").unwrap_or_default(),
                    character: s("character"),
                    profile_url: image_url_opt(s("profile_path").as_deref(), "w185"),
                }
            })
            .collect()
    }

    /// `resolve_trailer_url/3`: the first video, when it is on `YouTube`.
    fn trailer_url(&self) -> Option<String> {
        let first = self.meta.list("videos").first()?.as_object()?;
        if first.get("site").and_then(Value::as_str) != Some("YouTube") {
            return None;
        }
        let key = first.get("key").and_then(Value::as_str)?;
        Some(format!("https://www.youtube.com/watch?v={key}"))
    }

    fn int(&self, key: &str) -> Option<i64> {
        self.meta.raw(key).as_i64()
    }

    fn category(&self) -> Option<MediaCategory> {
        MediaCategory::parse(self.model.category.as_deref()?)
    }

    fn added_at(&self) -> GqlDateTime {
        GqlDateTime::secs(self.model.inserted_at.get())
    }

    /// `resolve_similar/3`, from TMDB's live recommendations rather than the
    /// ones stored with the item, which stand in when those cannot be had.
    async fn similar(&self, ctx: &Context<'_>) -> Result<Vec<RecentlyAddedItem>> {
        let Some(p) = viewer(ctx) else {
            return Ok(Vec::new());
        };
        let own = self.model.tmdb_id.map(i64::from);
        let mut ids = match self.live_recommendations(ctx).await {
            Some(ids) => ids,
            None => self
                .meta
                .list("recommended_tmdb_ids")
                .iter()
                .filter_map(Value::as_i64)
                .collect(),
        };
        ids.retain(|id| Some(*id) != own);
        let items = library(ctx)
            .similar(p, &self.model.r#type, &ids)
            .await
            .map_err(gql_err)?;
        Ok(items
            .into_iter()
            .map(|m| RecentlyAddedItem::new(ItemRow::new(m)))
            .collect())
    }

    /// The [`Recommendations`] hook's answer, or `None` without a hook or a
    /// TMDB id, on a failure, and after [`RECOMMENDATIONS_WAIT`]. The lookup
    /// runs in its own task, so a slow answer still reaches the metadata
    /// cache for the next visit.
    async fn live_recommendations(&self, ctx: &Context<'_>) -> Option<Vec<i64>> {
        let hook = ctx.gql().state.services.get::<dyn Recommendations>()?;
        let tmdb_id = i64::from(self.model.tmdb_id?);
        let kind = self.model.r#type.clone();
        let lookup = tokio::spawn(async move { hook.tmdb_ids(tmdb_id, &kind).await });
        match tokio::time::timeout(RECOMMENDATIONS_WAIT, lookup).await {
            Ok(Ok(Ok(ids))) => Some(ids),
            Ok(Ok(Err(reason))) => {
                tracing::debug!(tmdb_id, reason, "live recommendations failed");
                None
            }
            Ok(Err(error)) => {
                tracing::warn!(tmdb_id, %error, "live recommendations task failed");
                None
            }
            Err(_) => {
                tracing::debug!(tmdb_id, "live recommendations are slow");
                None
            }
        }
    }
}

/// A library error as a field error.
#[expect(clippy::needless_pass_by_value, reason = "a `map_err` adapter")]
pub(crate) fn gql_err(e: LibraryError) -> async_graphql::Error {
    async_graphql::Error::new(e.to_string())
}

/// Elixir `WatchStatus` for a show (`WatchStatus.for_show/1`), or for one
/// of its seasons.
async fn show_watch_status(
    ctx: &Context<'_>,
    show: Uuid,
    season: Option<i32>,
) -> Result<Option<WatchStatus>> {
    if viewer(ctx).is_none() {
        return Ok(None);
    }
    let bundle = loaders::show_bundle(ctx, show).await?;
    let eps: Vec<EpisodeRef> = bundle
        .episodes
        .iter()
        .filter(|e| season.is_none_or(|n| e.season_number == n))
        .copied()
        .collect();
    let keys: Vec<ItemKey> = eps.iter().map(|e| ItemKey::Episode(e.id)).collect();
    let progress = by_episode(loaders::progress(ctx, &keys).await?);
    Ok(Some(
        watch::from_episodes(&eps, &bundle.with_files, &progress).into(),
    ))
}

fn by_episode(
    rows: std::collections::HashMap<ItemKey, ProgressData>,
) -> std::collections::HashMap<Uuid, ProgressData> {
    rows.into_iter()
        .filter_map(|(k, v)| match k {
            ItemKey::Episode(id) => Some((id, v)),
            ItemKey::Movie(_) => None,
        })
        .collect()
}

/// A movie's or an episode's watch status (`WatchStatus.from_progress/1`).
async fn leaf_watch_status(ctx: &Context<'_>, key: ItemKey) -> Result<Option<WatchStatus>> {
    if viewer(ctx).is_none() {
        return Ok(None);
    }
    let progress = loaders::progress_one(ctx, key).await?;
    Ok(Some(watch::from_progress(progress.as_ref()).into()))
}

/// A movie's or an episode's progress row.
async fn progress_of(ctx: &Context<'_>, key: ItemKey) -> Result<Option<Progress>> {
    Ok(loaders::progress_one(ctx, key).await?.map(Progress))
}

/// The version files of `owner`.
pub(crate) async fn media_files(ctx: &Context<'_>, owner: FileOwner) -> Result<Vec<MediaFile>> {
    let rows = loaders::files(ctx, owner).await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let root = loaders::root(ctx, row.library_path_id.map(|u| u.0)).await?;
        out.push(MediaFile::new(row, root));
    }
    Ok(out)
}

/// The next episode of `show` for the viewer (`Playback.get_next_episode/2`):
/// `None` when nothing has a file or everything is watched, and for an
/// anonymous caller (every root field needs a user, so Elixir's anonymous
/// branch is unreachable).
async fn next_up(ctx: &Context<'_>, show: Uuid) -> Result<Option<(NextUpState, Episode)>> {
    let lib = library(ctx);
    let Some(p) = viewer(ctx) else {
        return Ok(None);
    };
    let bundle = loaders::show_bundle(ctx, show).await?;
    let candidates = bundle.playable_episodes();
    if candidates.is_empty() {
        return Ok(None);
    }
    let keys: Vec<ItemKey> = candidates.iter().map(|id| ItemKey::Episode(*id)).collect();
    let progress = by_episode(loaders::progress(ctx, &keys).await?);
    let Some((state, id)) = watch::determine(&candidates, &progress, MIN_POSITION_SECONDS) else {
        return Ok(None);
    };
    // Unrestricted in Elixir; the show is visible, so its episodes are too.
    match lib.episode_for(p, id).await {
        Ok(e) => Ok(Some((state, Episode::new(e)))),
        Err(LibraryError::NotFound) => Ok(None),
        Err(e) => Err(gql_err(e)),
    }
}

/// Media category (auto-classified or user-override)
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum MediaCategory {
    /// Standard movie
    Movie,
    /// Anime movie
    AnimeMovie,
    /// Animated/cartoon movie
    CartoonMovie,
    /// Standard TV show
    TvShow,
    /// Anime series
    AnimeSeries,
    /// Animated/cartoon series
    CartoonSeries,
}

impl MediaCategory {
    /// A stored `media_items.category`.
    pub fn parse(raw: &str) -> Option<MediaCategory> {
        Some(match raw {
            "movie" => MediaCategory::Movie,
            "anime_movie" => MediaCategory::AnimeMovie,
            "cartoon_movie" => MediaCategory::CartoonMovie,
            "tv_show" => MediaCategory::TvShow,
            "anime_series" => MediaCategory::AnimeSeries,
            "cartoon_series" => MediaCategory::CartoonSeries,
            _ => return None,
        })
    }

    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            MediaCategory::Movie => "movie",
            MediaCategory::AnimeMovie => "anime_movie",
            MediaCategory::CartoonMovie => "cartoon_movie",
            MediaCategory::TvShow => "tv_show",
            MediaCategory::AnimeSeries => "anime_series",
            MediaCategory::CartoonSeries => "cartoon_series",
        }
    }
}

/// Media type enum
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum MediaType {
    /// A movie
    Movie,
    /// A TV show
    TvShow,
    /// A TV episode
    Episode,
}

/// Library path type
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum LibraryType {
    /// Movie library
    Movies,
    /// TV series library
    Series,
    /// Mixed content library
    Mixed,
}

/// Artwork URLs for a media item
#[derive(SimpleObject, Clone, Debug, PartialEq, Eq)]
pub struct Artwork {
    /// Poster image URL
    pub poster_url: Option<String>,
    /// Backdrop/fanart image URL
    pub backdrop_url: Option<String>,
    /// Thumbnail image URL
    pub thumbnail_url: Option<String>,
}

/// A cast member (actor) on a movie or TV show
#[derive(SimpleObject, Clone, Debug, PartialEq, Eq)]
pub struct CastMember {
    pub name: String,
    pub character: Option<String>,
    pub profile_url: Option<String>,
}

/// Rolled-up watch state for a browsable item
#[derive(SimpleObject, Clone, Copy, Debug, PartialEq)]
pub struct WatchStatus {
    /// Movie or episode watched, or every has-file non-special episode watched
    pub watched: bool,
    /// Resume point, 0-100. Null for shows and seasons.
    pub percentage: Option<f64>,
    /// Unwatched episodes that have a file, excluding season 0. Null for movies.
    pub unwatched_episode_count: Option<i64>,
}

impl From<WatchStatusData> for WatchStatus {
    fn from(d: WatchStatusData) -> Self {
        WatchStatus {
            watched: d.watched,
            percentage: d.percentage,
            unwatched_episode_count: d.unwatched_episode_count,
        }
    }
}

/// User playback progress on a media item or episode
pub struct Progress(pub ProgressData);

#[Object]
impl Progress {
    /// Current position in seconds
    async fn position_seconds(&self) -> i32 {
        self.0.position_seconds
    }

    /// Total duration in seconds
    async fn duration_seconds(&self) -> Option<i32> {
        self.0.duration_seconds
    }

    /// Completion percentage (0-100)
    async fn percentage(&self) -> Option<f64> {
        self.0.completion_percentage
    }

    /// Whether marked as watched
    async fn watched(&self) -> bool {
        self.0.watched
    }

    /// Last watched timestamp
    async fn last_watched_at(&self) -> Option<GqlDateTime> {
        self.0.last_watched_at.map(GqlDateTime::secs)
    }
}

/// Pagination info for cursor-based pagination
#[derive(SimpleObject, Clone, Debug, PartialEq, Eq)]
pub struct PageInfo {
    pub has_next_page: bool,
    pub has_previous_page: bool,
    pub start_cursor: Option<String>,
    pub end_cursor: Option<String>,
}

impl From<cursor::PageInfoData> for PageInfo {
    fn from(d: cursor::PageInfoData) -> Self {
        PageInfo {
            has_next_page: d.has_next_page,
            has_previous_page: d.has_previous_page,
            start_cursor: d.start_cursor,
            end_cursor: d.end_cursor,
        }
    }
}

/// A node that can be fetched by global ID with hierarchical navigation
#[derive(Interface, Clone)]
#[graphql(
    field(name = "id", ty = "ID", desc = "Global node ID"),
    field(
        name = "parent",
        ty = "Option<Node>",
        desc = "Parent node in the hierarchy"
    ),
    field(
        name = "children",
        ty = "Option<NodeConnection>",
        arg(name = "first", ty = "Option<i32>", default = 20),
        arg(name = "after", ty = "Option<String>")
    ),
    field(
        name = "ancestors",
        ty = "Option<Vec<Option<Node>>>",
        desc = "Full path from root to this node"
    ),
    field(
        name = "is_playable",
        ty = "bool",
        desc = "Whether this node can be played"
    )
)]
pub enum Node {
    Movie(Movie),
    TvShow(TvShow),
    Season(Season),
    Episode(Episode),
    LibraryPath(LibraryPath),
}

/// Edge for node connection
#[derive(SimpleObject, Clone)]
pub struct NodeEdge {
    pub node: Node,
    pub cursor: String,
}

/// Connection for paginated node children
#[derive(SimpleObject, Clone)]
pub struct NodeConnection {
    pub edges: Vec<NodeEdge>,
    pub page_info: PageInfo,
    pub total_count: i64,
}

/// `BrowseResolver.resolve_children/3`'s pagination over `children`.
fn connection(children: Vec<Node>, first: Option<i32>, after: Option<&str>) -> NodeConnection {
    let first = usize::try_from(first.unwrap_or(CHILDREN_FIRST)).unwrap_or(0);
    let page = cursor::paginate(children, first, after);
    NodeConnection {
        edges: page
            .edges
            .into_iter()
            .map(|(cursor, node)| NodeEdge { node, cursor })
            .collect(),
        page_info: page.page_info.into(),
        total_count: i64::try_from(page.total_count).unwrap_or(i64::MAX),
    }
}

impl Node {
    /// `BrowseResolver.resolve_parent/3`: episode → season → show.
    async fn parent_of(&self, ctx: &Context<'_>) -> Result<Option<Node>> {
        match self {
            Node::Episode(e) => {
                let season =
                    season_node(ctx, e.model.media_item_id.0, e.model.season_number).await?;
                Ok(Some(Node::Season(season)))
            }
            Node::Season(s) => Ok(Some(Node::TvShow(show_node(ctx, s.0.show_id).await?))),
            _ => Ok(None),
        }
    }

    /// `resolve_ancestors/3`: this node, then each parent up to the root.
    async fn ancestors_of(&self, ctx: &Context<'_>) -> Result<Vec<Option<Node>>> {
        let mut out = vec![Some(self.clone())];
        let mut node = self.clone();
        while let Ok(Some(parent)) = node.parent_of(ctx).await {
            out.push(Some(parent.clone()));
            node = parent;
        }
        Ok(out)
    }
}

/// The signed-in caller, or `Authentication required`.
fn user<'a>(ctx: &'a Context<'_>) -> Result<&'a Principal> {
    use mydia_graphql::CtxExt as _;
    ctx.user()
}

/// `get_season/3` as a node: `TV show not found` for a hidden show,
/// `Season not found` for a season without visible episodes.
pub(crate) async fn season_node(ctx: &Context<'_>, show: Uuid, n: i32) -> Result<Season> {
    match library(ctx).season_of(user(ctx)?, show, n).await {
        Ok(Some(season)) => Ok(Season(Arc::new(season))),
        Ok(None) => Err(async_graphql::Error::new("Season not found")),
        Err(LibraryError::NotFound) => Err(async_graphql::Error::new("TV show not found")),
        Err(e) => Err(gql_err(e)),
    }
}

/// `get_movie/3`: `Movie not found` when missing or hidden, `Not a movie`
/// for a show.
pub(crate) async fn movie_node(ctx: &Context<'_>, id: Uuid) -> Result<Movie> {
    match library(ctx).item_for(user(ctx)?, id).await {
        Ok(m) if m.r#type == "movie" => Ok(Movie(ItemRow::new(m))),
        Ok(_) => Err(async_graphql::Error::new("Not a movie")),
        Err(LibraryError::NotFound) => Err(async_graphql::Error::new("Movie not found")),
        Err(e) => Err(gql_err(e)),
    }
}

/// `get_tv_show/3`: `TV show not found` when missing or hidden, `Not a TV
/// show` for a movie.
pub(crate) async fn show_node(ctx: &Context<'_>, id: Uuid) -> Result<TvShow> {
    match library(ctx).item_for(user(ctx)?, id).await {
        Ok(m) if m.r#type == "tv_show" => Ok(TvShow(ItemRow::new(m))),
        Ok(_) => Err(async_graphql::Error::new("Not a TV show")),
        Err(LibraryError::NotFound) => Err(async_graphql::Error::new("TV show not found")),
        Err(e) => Err(gql_err(e)),
    }
}

/// `get_episode/3`: `Episode not found` when missing or hidden.
pub(crate) async fn episode_node(ctx: &Context<'_>, id: Uuid) -> Result<Episode> {
    match library(ctx).episode_for(user(ctx)?, id).await {
        Ok(e) => Ok(Episode::new(e)),
        Err(LibraryError::NotFound) => Err(async_graphql::Error::new("Episode not found")),
        Err(e) => Err(gql_err(e)),
    }
}

/// An id argument as a UUID; a malformed one is the not-found error.
pub(crate) fn parse_id(raw: &str, not_found: &str) -> Result<Uuid> {
    Uuid::parse_str(raw).map_err(|_| async_graphql::Error::new(not_found))
}

/// `node(id:)` (`BrowseResolver.get_node/3`).
pub(crate) async fn node(ctx: &Context<'_>, raw: &str) -> Result<Node> {
    Ok(match node_id::decode(raw)? {
        NodeRef::Movie(id) => {
            Node::Movie(movie_node(ctx, parse_id(&id, "Movie not found")?).await?)
        }
        NodeRef::Show(id) => {
            Node::TvShow(show_node(ctx, parse_id(&id, "TV show not found")?).await?)
        }
        NodeRef::Episode(id) => {
            Node::Episode(episode_node(ctx, parse_id(&id, "Episode not found")?).await?)
        }
        NodeRef::Season(show, n) => {
            Node::Season(season_node(ctx, parse_id(&show, "TV show not found")?, n).await?)
        }
        NodeRef::Library(id) => Node::LibraryPath(library_path_node(ctx, &id).await?),
    })
}

/// `get_library_path/3`: `Library path not found` when unknown.
pub(crate) async fn library_path_node(ctx: &Context<'_>, id: &str) -> Result<LibraryPath> {
    let Some(hook) = loaders::library_paths(ctx) else {
        return Err(async_graphql::Error::new("Library path not found"));
    };
    match hook.get(id).await {
        Ok(Some(data)) => Ok(LibraryPath(Arc::new(data))),
        Ok(None) => Err(async_graphql::Error::new("Library path not found")),
        Err(e) => Err(async_graphql::Error::new(e)),
    }
}

/// A movie
#[derive(Clone)]
pub struct Movie(pub(crate) Arc<ItemRow>);

#[Object]
impl Movie {
    async fn id(&self) -> ID {
        ID(self.0.id().to_string())
    }

    async fn parent(&self) -> Option<Node> {
        None
    }

    async fn children(
        &self,
        #[graphql(default = 20)] first: Option<i32>,
        after: Option<String>,
    ) -> Option<NodeConnection> {
        Some(connection(Vec::new(), first, after.as_deref()))
    }

    async fn ancestors(&self) -> Option<Vec<Option<Node>>> {
        Some(vec![Some(Node::Movie(self.clone()))])
    }

    async fn is_playable(&self, ctx: &Context<'_>) -> Result<bool> {
        Ok(!loaders::files(ctx, FileOwner::Movie(self.0.id()))
            .await?
            .is_empty())
    }

    async fn title(&self) -> &str {
        &self.0.model.title
    }

    async fn original_title(&self) -> Option<&str> {
        self.0.model.original_title.as_deref()
    }

    async fn year(&self) -> Option<i32> {
        self.0.model.year
    }

    async fn tmdb_id(&self) -> Option<i32> {
        self.0.model.tmdb_id
    }

    async fn tvdb_id(&self) -> Option<i32> {
        self.0.model.tvdb_id
    }

    async fn imdb_id(&self) -> Option<&str> {
        self.0.model.imdb_id.as_deref()
    }

    async fn category(&self) -> Option<MediaCategory> {
        self.0.category()
    }

    async fn monitored(&self) -> bool {
        self.0.model.monitored.unwrap_or(false)
    }

    async fn added_at(&self) -> GqlDateTime {
        self.0.added_at()
    }

    /// Movie overview/synopsis
    async fn overview(&self) -> Option<String> {
        self.0.meta.str("overview")
    }

    /// Movie runtime in minutes
    async fn runtime(&self) -> Option<i64> {
        self.0.int("runtime")
    }

    /// Genres list
    async fn genres(&self) -> Option<Vec<Option<String>>> {
        Some(self.0.genres().into_iter().map(Some).collect())
    }

    /// Content rating (e.g., PG-13, R)
    async fn content_rating(&self) -> Option<String> {
        self.0.meta.str("content_rating")
    }

    /// Watch-page URL for the first available YouTube trailer
    async fn trailer_url(&self) -> Option<String> {
        self.0.trailer_url()
    }

    /// Cast members
    async fn cast(&self) -> Option<Vec<Option<CastMember>>> {
        Some(self.0.cast().into_iter().map(Some).collect())
    }

    /// Recommended titles that are also in this library
    async fn similar(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<RecentlyAddedItem>>>> {
        Ok(Some(
            self.0.similar(ctx).await?.into_iter().map(Some).collect(),
        ))
    }

    /// Average rating (0-10)
    async fn rating(&self) -> Option<f64> {
        self.0.meta.raw("vote_average").as_f64()
    }

    /// Artwork images
    async fn artwork(&self) -> Option<Artwork> {
        Some(self.0.artwork())
    }

    /// Available video files
    async fn files(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<MediaFile>>>> {
        let files = media_files(ctx, FileOwner::Movie(self.0.id())).await?;
        Ok(Some(files.into_iter().map(Some).collect()))
    }

    /// User playback progress
    async fn progress(&self, ctx: &Context<'_>) -> Result<Option<Progress>> {
        progress_of(ctx, ItemKey::Movie(self.0.id())).await
    }

    /// Rolled-up watch state
    async fn watch_status(&self, ctx: &Context<'_>) -> Result<Option<WatchStatus>> {
        leaf_watch_status(ctx, ItemKey::Movie(self.0.id())).await
    }

    /// Whether this item is in user favorites
    async fn is_favorite(&self, ctx: &Context<'_>) -> Result<bool> {
        loaders::is_favorite(ctx, self.0.id()).await
    }
}

/// The episode this user should play next, with the state that selected it
pub struct ShowNextUp {
    episode: Episode,
    state: NextUpState,
}

#[Object]
impl ShowNextUp {
    async fn episode(&self) -> &Episode {
        &self.episode
    }

    /// One of: continue, next, start
    async fn progress_state(&self) -> &'static str {
        self.state.as_str()
    }
}

/// A TV show
#[derive(Clone)]
pub struct TvShow(pub(crate) Arc<ItemRow>);

#[Object]
impl TvShow {
    async fn id(&self) -> ID {
        ID(self.0.id().to_string())
    }

    async fn parent(&self) -> Option<Node> {
        None
    }

    async fn children(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 20)] first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<NodeConnection>> {
        let seasons = library(ctx)
            .seasons_of(user(ctx)?, self.0.id())
            .await
            .map_err(gql_err)?;
        let children = seasons
            .into_iter()
            .map(|s| Node::Season(Season(Arc::new(s))))
            .collect();
        Ok(Some(connection(children, first, after.as_deref())))
    }

    async fn ancestors(&self) -> Option<Vec<Option<Node>>> {
        Some(vec![Some(Node::TvShow(self.clone()))])
    }

    async fn is_playable(&self) -> bool {
        false
    }

    async fn title(&self) -> &str {
        &self.0.model.title
    }

    async fn original_title(&self) -> Option<&str> {
        self.0.model.original_title.as_deref()
    }

    async fn year(&self) -> Option<i32> {
        self.0.model.year
    }

    async fn tmdb_id(&self) -> Option<i32> {
        self.0.model.tmdb_id
    }

    async fn tvdb_id(&self) -> Option<i32> {
        self.0.model.tvdb_id
    }

    async fn imdb_id(&self) -> Option<&str> {
        self.0.model.imdb_id.as_deref()
    }

    async fn category(&self) -> Option<MediaCategory> {
        self.0.category()
    }

    async fn monitored(&self) -> bool {
        self.0.model.monitored.unwrap_or(false)
    }

    async fn added_at(&self) -> GqlDateTime {
        self.0.added_at()
    }

    /// Show overview/synopsis
    async fn overview(&self) -> Option<String> {
        self.0.meta.str("overview")
    }

    /// Show status (Continuing, Ended, etc.)
    async fn status(&self) -> Option<String> {
        self.0.meta.str("status")
    }

    /// Genres list
    async fn genres(&self) -> Option<Vec<Option<String>>> {
        Some(self.0.genres().into_iter().map(Some).collect())
    }

    /// Content rating
    async fn content_rating(&self) -> Option<String> {
        self.0.meta.str("content_rating")
    }

    /// Watch-page URL for the first available YouTube trailer
    async fn trailer_url(&self) -> Option<String> {
        self.0.trailer_url()
    }

    /// Cast members
    async fn cast(&self) -> Option<Vec<Option<CastMember>>> {
        Some(self.0.cast().into_iter().map(Some).collect())
    }

    /// Recommended titles that are also in this library
    async fn similar(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<RecentlyAddedItem>>>> {
        Ok(Some(
            self.0.similar(ctx).await?.into_iter().map(Some).collect(),
        ))
    }

    /// Average rating (0-10)
    async fn rating(&self) -> Option<f64> {
        self.0.meta.raw("vote_average").as_f64()
    }

    /// Artwork images
    async fn artwork(&self) -> Option<Artwork> {
        Some(self.0.artwork())
    }

    /// List of seasons
    async fn seasons(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<Season>>>> {
        let seasons = library(ctx)
            .seasons_of(user(ctx)?, self.0.id())
            .await
            .map_err(gql_err)?;
        Ok(Some(
            seasons
                .into_iter()
                .map(|s| Some(Season(Arc::new(s))))
                .collect(),
        ))
    }

    /// Total number of seasons
    async fn season_count(&self, ctx: &Context<'_>) -> Result<Option<i64>> {
        let bundle = loaders::show_bundle(ctx, self.0.id()).await?;
        let seasons: std::collections::HashSet<i32> =
            bundle.episodes.iter().map(|e| e.season_number).collect();
        Ok(Some(i64::try_from(seasons.len()).unwrap_or(i64::MAX)))
    }

    /// Total number of episodes
    async fn episode_count(&self, ctx: &Context<'_>) -> Result<Option<i64>> {
        let bundle = loaders::show_bundle(ctx, self.0.id()).await?;
        Ok(Some(
            i64::try_from(bundle.episodes.len()).unwrap_or(i64::MAX),
        ))
    }

    /// Rolled-up watch state
    async fn watch_status(&self, ctx: &Context<'_>) -> Result<Option<WatchStatus>> {
        show_watch_status(ctx, self.0.id(), None).await
    }

    /// Next episode to watch for the current user
    async fn next_episode(&self, ctx: &Context<'_>) -> Result<Option<Episode>> {
        Ok(next_up(ctx, self.0.id()).await?.map(|(_, e)| e))
    }

    /// Next episode to watch, with the state that selected it
    async fn next_up(&self, ctx: &Context<'_>) -> Result<Option<ShowNextUp>> {
        Ok(next_up(ctx, self.0.id())
            .await?
            .map(|(state, episode)| ShowNextUp { episode, state }))
    }

    /// Whether this item is in user favorites
    async fn is_favorite(&self, ctx: &Context<'_>) -> Result<bool> {
        loaders::is_favorite(ctx, self.0.id()).await
    }

    /// Metadata provider used to fetch this show's data (tvdb or tmdb)
    async fn metadata_source(&self) -> Option<&str> {
        self.0.model.metadata_source.as_deref()
    }
}

/// A season of a TV show
#[derive(Clone)]
pub struct Season(pub(crate) Arc<SeasonData>);

impl Season {
    fn episode_list(&self) -> Vec<Episode> {
        self.0.episodes.iter().cloned().map(Episode::new).collect()
    }
}

#[Object]
impl Season {
    /// Season global ID (season:<show_id>:<season_number>)
    async fn id(&self) -> ID {
        ID(node_id::encode(NodeRef::Season(
            self.0.show_id.to_string(),
            self.0.season_number,
        )))
    }

    async fn parent(&self, ctx: &Context<'_>) -> Result<Option<Node>> {
        Node::Season(self.clone()).parent_of(ctx).await
    }

    async fn children(
        &self,
        #[graphql(default = 20)] first: Option<i32>,
        after: Option<String>,
    ) -> Option<NodeConnection> {
        let children = self.episode_list().into_iter().map(Node::Episode).collect();
        Some(connection(children, first, after.as_deref()))
    }

    async fn ancestors(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<Node>>>> {
        Ok(Some(Node::Season(self.clone()).ancestors_of(ctx).await?))
    }

    async fn is_playable(&self) -> bool {
        false
    }

    async fn season_number(&self) -> i32 {
        self.0.season_number
    }

    async fn episode_count(&self) -> i64 {
        i64::try_from(self.0.episodes.len()).unwrap_or(i64::MAX)
    }

    async fn aired_episode_count(&self) -> Option<i64> {
        Some(self.0.aired_episode_count)
    }

    async fn has_files(&self) -> bool {
        self.0.has_files
    }

    /// Rolled-up watch state
    async fn watch_status(&self, ctx: &Context<'_>) -> Result<Option<WatchStatus>> {
        show_watch_status(ctx, self.0.show_id, Some(self.0.season_number)).await
    }

    /// Episodes in this season
    async fn episodes(&self) -> Option<Vec<Option<Episode>>> {
        Some(self.episode_list().into_iter().map(Some).collect())
    }
}

/// A TV episode
#[derive(Clone)]
pub struct Episode {
    pub(crate) model: Arc<episodes::Model>,
    meta: Arc<Meta>,
}

impl Episode {
    pub(crate) fn new(model: episodes::Model) -> Episode {
        let meta = Meta::parse(model.metadata.as_deref());
        Episode {
            model: Arc::new(model),
            meta: Arc::new(meta),
        }
    }

    fn id_(&self) -> Uuid {
        self.model.id.0
    }
}

#[Object]
impl Episode {
    async fn id(&self) -> ID {
        ID(self.id_().to_string())
    }

    async fn parent(&self, ctx: &Context<'_>) -> Result<Option<Node>> {
        Node::Episode(self.clone()).parent_of(ctx).await
    }

    async fn children(
        &self,
        #[graphql(default = 20)] first: Option<i32>,
        after: Option<String>,
    ) -> Option<NodeConnection> {
        Some(connection(Vec::new(), first, after.as_deref()))
    }

    async fn ancestors(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<Node>>>> {
        Ok(Some(Node::Episode(self.clone()).ancestors_of(ctx).await?))
    }

    async fn is_playable(&self, ctx: &Context<'_>) -> Result<bool> {
        Ok(!loaders::files(ctx, FileOwner::Episode(self.id_()))
            .await?
            .is_empty())
    }

    async fn season_number(&self) -> i32 {
        self.model.season_number
    }

    async fn episode_number(&self) -> i32 {
        self.model.episode_number
    }

    async fn title(&self) -> Option<&str> {
        self.model.title.as_deref()
    }

    async fn air_date(&self) -> Option<GqlDate> {
        self.model.air_date.map(|d| GqlDate(d.0))
    }

    async fn monitored(&self) -> bool {
        self.model.monitored.unwrap_or(false)
    }

    /// Episode overview/synopsis
    async fn overview(&self) -> Option<String> {
        self.meta.str("overview")
    }

    /// Episode runtime in minutes
    async fn runtime(&self) -> Option<i64> {
        self.meta.raw("runtime").as_i64()
    }

    /// Episode thumbnail image
    async fn thumbnail_url(&self) -> Option<String> {
        image_url_opt(self.meta.str("still_path").as_deref(), "w300")
    }

    /// Available video files
    async fn files(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<MediaFile>>>> {
        let files = media_files(ctx, FileOwner::Episode(self.id_())).await?;
        Ok(Some(files.into_iter().map(Some).collect()))
    }

    /// User playback progress
    async fn progress(&self, ctx: &Context<'_>) -> Result<Option<Progress>> {
        progress_of(ctx, ItemKey::Episode(self.id_())).await
    }

    /// Rolled-up watch state
    async fn watch_status(&self, ctx: &Context<'_>) -> Result<Option<WatchStatus>> {
        leaf_watch_status(ctx, ItemKey::Episode(self.id_())).await
    }

    /// Whether this episode has at least one file
    async fn has_file(&self, ctx: &Context<'_>) -> Result<bool> {
        Ok(!loaders::files(ctx, FileOwner::Episode(self.id_()))
            .await?
            .is_empty())
    }

    /// Parent TV show info (for context when showing episodes)
    async fn show(&self, ctx: &Context<'_>) -> Result<Option<TvShow>> {
        match library(ctx)
            .item_for(user(ctx)?, self.model.media_item_id.0)
            .await
        {
            Ok(m) => Ok(Some(TvShow(ItemRow::new(m)))),
            Err(LibraryError::NotFound) => Ok(None),
            Err(e) => Err(gql_err(e)),
        }
    }
}

/// A library path for organizing media
#[derive(Clone)]
pub struct LibraryPath(pub(crate) Arc<LibraryPathData>);

#[Object]
impl LibraryPath {
    async fn id(&self) -> ID {
        ID(self.0.id.clone())
    }

    async fn parent(&self) -> Option<Node> {
        None
    }

    async fn children(
        &self,
        #[graphql(default = 20)] first: Option<i32>,
        after: Option<String>,
    ) -> Option<NodeConnection> {
        Some(connection(Vec::new(), first, after.as_deref()))
    }

    async fn ancestors(&self) -> Option<Vec<Option<Node>>> {
        Some(vec![Some(Node::LibraryPath(self.clone()))])
    }

    async fn is_playable(&self) -> bool {
        false
    }

    /// Filesystem path
    async fn path(&self) -> &str {
        &self.0.path
    }

    /// Type of content in this library
    #[graphql(name = "type")]
    async fn kind(&self) -> LibraryType {
        match self.0.r#type.as_str() {
            "movies" => LibraryType::Movies,
            "series" => LibraryType::Series,
            _ => LibraryType::Mixed,
        }
    }

    /// Whether this path is actively monitored
    async fn monitored(&self) -> bool {
        self.0.monitored
    }

    /// Scan interval in seconds
    async fn scan_interval(&self) -> Option<i32> {
        self.0.scan_interval
    }

    /// Last scan timestamp
    async fn last_scan_at(&self) -> Option<GqlDateTime> {
        self.0.last_scan_at.map(GqlDateTime::secs)
    }

    /// Whether auto-organization is enabled
    async fn auto_organize(&self) -> bool {
        self.0.auto_organize
    }

    /// Whether background scans of this library import confident matches
    async fn auto_import(&self) -> bool {
        self.0.auto_import
    }

    /// Whether NFO files are written alongside media
    async fn write_nfo(&self) -> bool {
        self.0.write_nfo
    }

    /// Whether auto-rename on import is enabled
    async fn auto_rename(&self) -> bool {
        self.0.auto_rename
    }

    /// Metadata provider used for TV shows in this library (tvdb or tmdb)
    async fn tv_metadata_source(&self) -> Option<&str> {
        self.0.tv_metadata_source.as_deref()
    }
}

/// An item in the recently added rail (`ItemBuilder.recently_added_item/2`).
#[derive(Clone)]
pub struct RecentlyAddedItem {
    item: Arc<ItemRow>,
    added_at: GqlDateTime,
    new_episode_count: Option<i64>,
    latest_episode: Option<(i32, i32)>,
    trending_rank: Option<i64>,
}

impl RecentlyAddedItem {
    /// The item, added at its `inserted_at`, with no window or rank.
    pub(crate) fn new(item: Arc<ItemRow>) -> RecentlyAddedItem {
        let added_at = item.added_at();
        RecentlyAddedItem {
            item,
            added_at,
            new_episode_count: None,
            latest_episode: None,
            trending_rank: None,
        }
    }

    /// An item row as a rail entry (for other library modules and slices'
    /// GraphQL, through the library's loaders).
    pub fn from_model(model: media_items::Model) -> RecentlyAddedItem {
        RecentlyAddedItem::new(ItemRow::new(model))
    }

    /// Overrides `addedAt` (the content's arrival rather than `inserted_at`).
    #[must_use]
    pub fn with_added_at(mut self, at: GqlDateTime) -> Self {
        self.added_at = at;
        self
    }

    /// Sets `newEpisodeCount` and the latest episode's numbers.
    #[must_use]
    pub fn with_window(
        mut self,
        new_episode_count: Option<i64>,
        latest: Option<(i32, i32)>,
    ) -> Self {
        self.new_episode_count = new_episode_count;
        self.latest_episode = latest;
        self
    }

    /// Sets `trendingRank`.
    #[must_use]
    pub fn with_trending_rank(mut self, rank: Option<i64>) -> Self {
        self.trending_rank = rank;
        self
    }
}

#[Object]
impl RecentlyAddedItem {
    async fn id(&self) -> ID {
        ID(self.item.id().to_string())
    }

    #[graphql(name = "type")]
    async fn kind(&self) -> MediaType {
        if self.item.is_show() {
            MediaType::TvShow
        } else {
            MediaType::Movie
        }
    }

    async fn title(&self) -> &str {
        &self.item.model.title
    }

    async fn year(&self) -> Option<i32> {
        self.item.model.year
    }

    async fn artwork(&self) -> Option<Artwork> {
        // `ItemBuilder.artwork/1`: nil when the item has neither a poster
        // nor metadata.
        let poster = effective_poster(&self.item.model, &self.item.meta);
        (poster.is_some() || self.item.model.metadata.is_some()).then(|| self.item.artwork())
    }

    async fn added_at(&self) -> GqlDateTime {
        self.added_at
    }

    /// Episodes whose first file arrived inside the recently-added window. Null for movies and for unwindowed lists.
    async fn new_episode_count(&self) -> Option<i64> {
        self.new_episode_count
    }

    /// Season of the newest arrived episode. Null for movies and for unmatched files.
    async fn latest_season_number(&self) -> Option<i32> {
        self.latest_episode.map(|(s, _)| s)
    }

    /// Number of the newest arrived episode. Null for movies and for unmatched files.
    async fn latest_episode_number(&self) -> Option<i32> {
        self.latest_episode.map(|(_, e)| e)
    }

    /// TMDB id of the movie or show. Null for episodes and collections.
    async fn tmdb_id(&self) -> Option<i32> {
        self.item.model.tmdb_id
    }

    /// TVDB id of the movie or show. Null for episodes and collections.
    async fn tvdb_id(&self) -> Option<i32> {
        self.item.model.tvdb_id
    }

    /// IMDb id of the movie or show. Null for episodes and collections.
    async fn imdb_id(&self) -> Option<&str> {
        self.item.model.imdb_id.as_deref()
    }

    /// Position among the distinct TMDB trending then popular titles. Null outside trendingInLibrary.
    async fn trending_rank(&self) -> Option<i64> {
        self.trending_rank
    }

    /// Rolled-up watch state
    async fn watch_status(&self, ctx: &Context<'_>) -> Result<Option<WatchStatus>> {
        if self.item.is_show() {
            show_watch_status(ctx, self.item.id(), None).await
        } else {
            leaf_watch_status(ctx, ItemKey::Movie(self.item.id())).await
        }
    }
}
