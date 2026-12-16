//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType` (conventions: `mydia_graphql`).
//!
//! - `candidates`: `streamingCandidates`.
//! - `playback`: progress, watched marks, Continue Watching and the
//!   `upNext`/`unwatched` rails.
//! - `session`: `startStreamingSession`, `endStreamingSession` and the
//!   audio/subtitle preference mutations.

#![allow(
    clippy::doc_markdown,
    reason = "doc comments are the GraphQL descriptions, verbatim from Elixir's SDL"
)]

mod candidates;
mod playback;
mod session;

use async_graphql::MergedObject;

pub use candidates::{
    CandidatesQuery, StreamingCandidate, StreamingCandidateStrategy, StreamingCandidatesResult,
    StreamingMetadataObject,
};
pub use playback::{
    ContinueWatchingItem, PlaybackMutation, PlaybackQuery, RemoveFromContinueWatchingResult,
    UpNextItem,
};
pub use session::{
    AudioLanguagePreferenceResult, PlaylistMode, RELAY_BITRATE_CAP, RELAY_HEIGHT_CAP,
    SessionMutation, StreamingSessionResult, StreamingStrategy, SubtitlePreferenceResult,
    clamp_start_position, effective_quality,
};

/// Root query fields owned by `streaming`.
#[derive(Default, MergedObject)]
pub struct StreamingQuery(CandidatesQuery, PlaybackQuery);

/// Root mutation fields owned by `streaming`.
#[derive(Default, MergedObject)]
pub struct StreamingMutation(PlaybackMutation, SessionMutation);
