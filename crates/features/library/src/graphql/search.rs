//! The discovery root queries: `search` (`SearchResolver`), `recentlyAdded`
//! and `trendingInLibrary` (`DiscoveryResolver`) and `calendar`
//! (`CalendarResolver`). Every one needs a signed-in user.

use std::sync::Arc;

use async_graphql::{Context, Enum, ID, Object, Result, SimpleObject};
use mydia_graphql::{CtxExt as _, GqlDate, RequireAuth, cursor};

use super::files::MediaFile;
use super::loaders::{FileOwner, library};
use super::types::{Artwork, MediaType, RecentlyAddedItem, gql_err, media_files};
use crate::TrendingError;
use crate::calendar::{CalendarEntry, CalendarKind, EntryType};
use crate::hooks::{CuratedLists, SearchExtras};
use crate::legacy::image_url_opt;
use crate::search::{self, SearchKind, SearchResult as Hit, SearchSection as Section};
use mydia_graphql::GqlDateTime;

/// `@default_limit` of `SearchResolver`.
const SEARCH_DEFAULT: i32 = 20;
const SEARCH_MIN: i32 = 1;
const SEARCH_MAX: i32 = 100;
/// `first` of `recentlyAdded` and `trendingInLibrary` when the client sends none.
const RAIL_DEFAULT: i32 = 20;

/// Library search result types
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum SearchResultType {
    /// A movie
    Movie,
    /// A TV show
    TvShow,
    /// A TV episode
    Episode,
    /// A user collection
    Collection,
}

impl From<SearchResultType> for SearchKind {
    fn from(t: SearchResultType) -> Self {
        match t {
            SearchResultType::Movie => SearchKind::Movie,
            SearchResultType::TvShow => SearchKind::TvShow,
            SearchResultType::Episode => SearchKind::Episode,
            SearchResultType::Collection => SearchKind::Collection,
        }
    }
}

impl From<SearchKind> for SearchResultType {
    fn from(k: SearchKind) -> Self {
        match k {
            SearchKind::Movie => SearchResultType::Movie,
            SearchKind::TvShow => SearchResultType::TvShow,
            SearchKind::Episode => SearchResultType::Episode,
            SearchKind::Collection => SearchResultType::Collection,
        }
    }
}

/// Whether a calendar entry is an episode or a movie
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum CalendarEntryKind {
    /// A TV episode, dated by its air date
    Episode,
    /// A movie, dated by its release date
    Movie,
}

/// Search result with relevance score
#[derive(SimpleObject, Clone)]
pub struct SearchResult {
    pub id: ID,
    #[graphql(name = "type")]
    pub kind: SearchResultType,
    pub title: String,
    pub year: Option<i32>,
    pub artwork: Option<Artwork>,
    /// Relevance score: 100, 75, 50 or 25
    pub score: Option<f64>,
    /// Parent show title for episodes, item count for collections
    pub subtitle: Option<String>,
    /// Season number, episodes only
    pub season_number: Option<i32>,
    /// Episode number, episodes only
    pub episode_number: Option<i32>,
    /// Owning show ID, episodes only
    pub parent_id: Option<ID>,
    /// TMDB id of the movie or show. Null for episodes and collections.
    pub tmdb_id: Option<i32>,
    /// TVDB id of the movie or show. Null for episodes and collections.
    pub tvdb_id: Option<i32>,
    /// IMDb id of the movie or show. Null for episodes and collections.
    pub imdb_id: Option<String>,
}

impl From<Hit> for SearchResult {
    fn from(h: Hit) -> Self {
        // `build_artwork/1`: nil unless one of the three paths is set.
        let artwork = (h.poster_path.is_some()
            || h.backdrop_path.is_some()
            || h.still_path.is_some())
        .then(|| Artwork {
            poster_url: image_url_opt(h.poster_path.as_deref(), "w500"),
            backdrop_url: image_url_opt(h.backdrop_path.as_deref(), "w1280"),
            thumbnail_url: image_url_opt(h.still_path.as_deref(), "w300"),
        });
        SearchResult {
            id: ID(h.id.to_string()),
            kind: h.kind.into(),
            title: h.title,
            year: h.year,
            artwork,
            score: Some(h.score),
            subtitle: h.subtitle,
            season_number: h.season_number,
            episode_number: h.episode_number,
            parent_id: h.parent_id.map(|id| ID(id.to_string())),
            tmdb_id: h.tmdb_id,
            tvdb_id: h.tvdb_id,
            imdb_id: h.imdb_id,
        }
    }
}

/// One grouped section of search results
#[derive(SimpleObject, Clone)]
pub struct SearchSection {
    #[graphql(name = "type")]
    pub kind: SearchResultType,
    pub results: Vec<SearchResult>,
    /// True number of matches, not the length of results
    pub total_count: i32,
}

impl From<Section> for SearchSection {
    fn from(s: Section) -> Self {
        SearchSection {
            kind: s.kind.into(),
            results: s.results.into_iter().map(Into::into).collect(),
            total_count: clamp(s.total_count),
        }
    }
}

/// Search results container
#[derive(SimpleObject, Clone)]
pub struct SearchResults {
    pub sections: Vec<SearchSection>,
    pub total_count: i32,
}

fn clamp(n: u64) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// One dated item on the player's calendar
pub struct CalendarItem(Arc<CalendarEntry>);

#[Object(name = "CalendarEntry")]
impl CalendarItem {
    /// Episode ID, or media item ID for a movie
    async fn id(&self) -> ID {
        ID(self.0.id.to_string())
    }

    /// Episode or movie
    async fn kind(&self) -> CalendarEntryKind {
        match self.0.kind {
            EntryType::Episode => CalendarEntryKind::Episode,
            EntryType::Movie => CalendarEntryKind::Movie,
        }
    }

    /// Air date, or release date for a movie
    async fn air_date(&self) -> GqlDate {
        GqlDate(self.0.air_date)
    }

    /// Episode title, or movie title
    #[allow(clippy::unused_async, reason = "an `#[Object]` field")]
    async fn title(&self) -> Result<&str> {
        self.0.title.as_deref().ok_or_else(|| {
            async_graphql::Error::new(
                "Cannot return null for non-nullable field CalendarEntry.title",
            )
        })
    }

    /// Season number, null for a movie
    async fn season_number(&self) -> Option<i32> {
        self.0.season_number
    }

    /// Episode number, null for a movie
    async fn episode_number(&self) -> Option<i32> {
        self.0.episode_number
    }

    /// The parent show, or the movie itself
    async fn media_item_id(&self) -> ID {
        ID(self.0.media_item_id.to_string())
    }

    /// Show name, or movie title
    async fn media_item_title(&self) -> &str {
        &self.0.media_item_title
    }

    async fn artwork(&self) -> Option<Artwork> {
        Some(Artwork {
            poster_url: image_url_opt(self.0.poster_path.as_deref(), "w500"),
            backdrop_url: image_url_opt(self.0.backdrop_path.as_deref(), "w1280"),
            thumbnail_url: image_url_opt(self.0.still_path.as_deref(), "w780"),
        })
    }

    /// Playable files for this entry, empty when the library holds nothing
    async fn files(&self, ctx: &Context<'_>) -> Result<Vec<MediaFile>> {
        if !self.0.has_files {
            return Ok(Vec::new());
        }
        // An episode's files hang off the episode, a movie's off the item
        // (which is the entry's id too).
        let owner = match self.0.kind {
            EntryType::Episode => FileOwner::Episode(self.0.id),
            EntryType::Movie => FileOwner::Item(self.0.media_item_id),
        };
        media_files(ctx, owner).await
    }
}

/// `search_queries`, `recently_added`, `trending_in_library` and
/// `calendar_queries` from `query_types.ex`.
#[derive(Default)]
pub struct DiscoveryQuery;

#[Object]
impl DiscoveryQuery {
    /// Get recently added content
    #[graphql(guard = "RequireAuth")]
    async fn recently_added(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 20)] first: Option<i32>,
        after: Option<String>,
        types: Option<Vec<Option<MediaType>>>,
    ) -> Result<Option<Vec<Option<RecentlyAddedItem>>>> {
        let first = usize::try_from(first.unwrap_or(RAIL_DEFAULT)).unwrap_or(0);
        let offset = cursor::start_offset(after.as_deref());
        // `list_recent/2` takes its limit before the page is cut, so it
        // covers the cursor's offset plus the page.
        let limit = offset.saturating_add(first);
        let types = requested_types(types.as_deref());
        let entries = library(ctx)
            .recent_items(ctx.user()?, types.as_deref(), limit)
            .await
            .map_err(gql_err)?;
        Ok(Some(
            entries
                .into_iter()
                .skip(offset)
                .take(first)
                .map(|e| {
                    Some(
                        RecentlyAddedItem::from_model(e.item)
                            .with_added_at(GqlDateTime::secs(e.added))
                            .with_window(e.new_episode_count, e.latest_episode),
                    )
                })
                .collect(),
        ))
    }

    /// Owned, unwatched titles ranked by TMDB trending, then popular. Episodes answer an empty list.
    #[graphql(guard = "RequireAuth")]
    async fn trending_in_library(
        &self,
        ctx: &Context<'_>,
        #[graphql(name = "type")] kind: MediaType,
        #[graphql(default = 20)] first: Option<i32>,
    ) -> Result<Option<Vec<Option<RecentlyAddedItem>>>> {
        let kind = match kind {
            MediaType::Episode => return Ok(Some(Vec::new())),
            MediaType::TvShow => "tv_show",
            MediaType::Movie => "movie",
        };
        let first = usize::try_from(first.unwrap_or(RAIL_DEFAULT).clamp(1, 50)).unwrap_or(1);
        let user = ctx.user()?;
        let lists = ctx.gql().state.services.get::<dyn CuratedLists>();
        let lib = library(ctx);
        let ranked = match lib
            .trending_in_library(user, kind, first, lists.as_deref())
            .await
        {
            Ok(ranked) => ranked,
            Err(TrendingError::Unavailable(_)) => {
                return Err(async_graphql::Error::new(
                    "Trending is unavailable right now",
                ));
            }
            Err(TrendingError::Library(e)) => return Err(gql_err(e)),
        };
        let ids: Vec<_> = ranked.iter().map(|(m, _)| m.id.0).collect();
        let added = lib.added_at(&ids).await.map_err(gql_err)?;
        Ok(Some(
            ranked
                .into_iter()
                .map(|(m, rank)| {
                    let at = added.get(&m.id.0).copied();
                    let item = RecentlyAddedItem::from_model(m).with_trending_rank(Some(rank));
                    Some(match at {
                        Some(at) => item.with_added_at(GqlDateTime::secs(at)),
                        None => item,
                    })
                })
                .collect(),
        ))
    }

    /// Search the library across movies, TV shows, episodes, and collections
    #[graphql(guard = "RequireAuth")]
    async fn search(
        &self,
        ctx: &Context<'_>,
        query: String,
        types: Option<Vec<Option<SearchResultType>>>,
        #[graphql(default = 20)] first: Option<i32>,
    ) -> Result<Option<SearchResults>> {
        let user = ctx.user()?;
        let limit = u64::try_from(
            first
                .unwrap_or(SEARCH_DEFAULT)
                .clamp(SEARCH_MIN, SEARCH_MAX),
        )
        .unwrap_or(1);
        let Some(normalized) = search::normalize(&query) else {
            return Ok(Some(SearchResults {
                sections: Vec::new(),
                total_count: 0,
            }));
        };
        let kinds: Vec<SearchKind> = types.map_or_else(
            || SearchKind::ALL.to_vec(),
            |t| t.into_iter().flatten().map(Into::into).collect(),
        );
        let mut sections = library(ctx)
            .search(user, &normalized, &kinds, limit)
            .await
            .map_err(gql_err)?;
        if kinds.contains(&SearchKind::Collection)
            && let Some(extras) = ctx.gql().state.services.get::<dyn SearchExtras>()
            && let Some(section) = extras
                .collections(user, &normalized, limit)
                .await
                .map_err(async_graphql::Error::new)?
            && section.total_count > 0
        {
            sections.push(section);
        }
        let total: u64 = sections.iter().map(|s| s.total_count).sum();
        Ok(Some(SearchResults {
            sections: sections.into_iter().map(Into::into).collect(),
            total_count: clamp(total),
        }))
    }

    /// Get dated episodes and movies between two dates, both bounds inclusive
    #[graphql(guard = "RequireAuth")]
    async fn calendar(
        &self,
        ctx: &Context<'_>,
        start: GqlDate,
        #[graphql(name = "end")] end_date: GqlDate,
    ) -> Result<Vec<CalendarItem>> {
        let entries = library(ctx)
            .calendar(ctx.user()?, start.0, end_date.0, CalendarKind::All, false)
            .await
            .map_err(gql_err)?;
        // Episodes then movies, stable by air date, then playable entries
        // first, then the show's or movie's title.
        let (mut sorted, movies): (Vec<_>, Vec<_>) = entries
            .into_iter()
            .partition(|e| e.kind == EntryType::Episode);
        sorted.extend(movies);
        sorted.sort_by(|a, b| {
            a.air_date
                .cmp(&b.air_date)
                .then(b.has_files.cmp(&a.has_files))
                .then_with(|| a.media_item_title.cmp(&b.media_item_title))
        });
        Ok(sorted
            .into_iter()
            .map(|e| CalendarItem(Arc::new(e)))
            .collect())
    }
}

/// `requested_types/1`: nil, `[]` and both of movie and show mean no
/// filter; otherwise the `media_items.type` strings (an `EPISODE` matches
/// no row).
fn requested_types(types: Option<&[Option<MediaType>]>) -> Option<Vec<&'static str>> {
    let names: Vec<&'static str> = types?
        .iter()
        .flatten()
        .map(|t| match t {
            MediaType::Movie => "movie",
            MediaType::TvShow => "tv_show",
            MediaType::Episode => "episode",
        })
        .collect();
    if names.is_empty() || (names.contains(&"movie") && names.contains(&"tv_show")) {
        None
    } else {
        Some(names)
    }
}
