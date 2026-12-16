//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType` (conventions: `mydia_graphql`).
//!
//! - `types`: the browse types (`Node`, `Movie`, `TvShow`, `Season`,
//!   `Episode`, `LibraryPath`, connections, `WatchStatus`, `Progress`, ...).
//! - `files`: `MediaFile` and its streams, segments and subtitles.
//! - `browse`: the root queries (`node`, `libraries`, `movie`, `tvShow`,
//!   `episode`, `seasonEpisodes`).
//! - `loaders`: the request's `DataLoader`s over library reads and the
//!   cross-slice hooks (`crate::hooks`).

#![allow(
    clippy::doc_markdown,
    reason = "doc comments are the GraphQL descriptions, verbatim from Elixir's SDL"
)]

mod browse;
mod files;
mod loaders;
mod types;

use async_graphql::{EmptyMutation, MergedObject};

pub use browse::BrowseQuery;
pub use files::{
    MediaFile, MediaSegment, MediaStream, MediaStreamType, SegmentType, SubtitleFormat,
    SubtitlePreference, SubtitlePreferenceMode, SubtitleTrack,
};
pub use types::{
    Artwork, CastMember, Episode, LibraryPath, LibraryType, MediaCategory, MediaType, Movie, Node,
    NodeConnection, NodeEdge, PageInfo, Progress, RecentlyAddedItem, Season, ShowNextUp, TvShow,
    WatchStatus,
};

/// Root query fields owned by `library`.
#[derive(Default, MergedObject)]
pub struct LibraryQuery(BrowseQuery);

/// Root mutation fields owned by `library`.
#[derive(Default, MergedObject)]
pub struct LibraryMutation(EmptyMutation);
