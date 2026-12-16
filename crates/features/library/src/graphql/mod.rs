//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType` (conventions: `mydia_graphql`).
//!
//! - `types`: the browse types (`Node`, `Movie`, `TvShow`, `Season`,
//!   `Episode`, `LibraryPath`, connections, `WatchStatus`, `Progress`, ...).
//! - `files`: `MediaFile` and its streams, segments and subtitles.
//! - `browse`: the root queries (`node`, `libraries`, `movie`, `tvShow`,
//!   `episode`, `seasonEpisodes`).
//! - `lists`: the `movies` and `tvShows` connections, their sorts and the
//!   seeded random order.
//! - `rail`: `arrange` and `rail_items`, for rails other slices build from
//!   item rows (favorites, a collection's items), and the browse objects,
//!   artwork and files for rows other slices loaded (continue watching).
//! - `search`: `search`, `recentlyAdded`, `trendingInLibrary` and `calendar`.
//! - `loaders`: the request's `DataLoader`s over library reads and the
//!   cross-slice hooks (`crate::hooks`).

#![allow(
    clippy::doc_markdown,
    reason = "doc comments are the GraphQL descriptions, verbatim from Elixir's SDL"
)]

mod browse;
mod files;
mod lists;
mod loaders;
mod rail;
mod search;
mod types;

use async_graphql::{EmptyMutation, MergedObject};

pub use browse::BrowseQuery;
pub use files::{
    MediaFile, MediaSegment, MediaStream, MediaStreamType, SegmentType, SubtitleFormat,
    SubtitlePreference, SubtitlePreferenceMode, SubtitleTrack,
};
pub use lists::{
    ListsQuery, MovieConnection, MovieEdge, SortDirection, SortField, SortInput, TvShowConnection,
    TvShowEdge,
};
pub use rail::{
    arrange, episode, episode_artwork, item_artwork, movie, rail_items, tv_show, version_files,
};
pub use search::{
    CalendarEntryKind, CalendarItem, DiscoveryQuery, SearchResult, SearchResultType, SearchResults,
    SearchSection,
};
pub use types::{
    Artwork, CastMember, Episode, LibraryPath, LibraryType, MediaCategory, MediaType, Movie, Node,
    NodeConnection, NodeEdge, PageInfo, Progress, RecentlyAddedItem, Season, ShowNextUp, TvShow,
    WatchStatus,
};

/// Root query fields owned by `library`.
#[derive(Default, MergedObject)]
pub struct LibraryQuery(BrowseQuery, ListsQuery, DiscoveryQuery);

/// Root mutation fields owned by `library`.
#[derive(Default, MergedObject)]
pub struct LibraryMutation(EmptyMutation);
