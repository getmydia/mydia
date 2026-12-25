//! Hook seams for slice dependencies in this wave.
//!
//! `indexers` is registered below `downloads`/`library` in the slice order,
//! so it defines the traits it needs and looks them up in `Services`; the
//! owning slice implements them. `downloads` implements [`DownloadGrab`] in
//! `DownloadsFeature::provide` backed by
//! `Mydia.Downloads.Queue.initiate_download/2`, and [`ReleaseBlacklist`]
//! backed by `Mydia.Downloads.Blacklists.reject_blacklisted/2`;
//! [`TrackerGrabCounts`] and [`TrackerGrabRecency`] are backed by `downloads`
//! over its `downloads` rows (`Mydia.Indexers.TrackerLimits.grab_counts/0`,
//! `Mydia.Indexers.TrackerSightings.recently_grabbed_keys/1`).
//! `UpgradeFinalize` is implemented by `library_api`, delegating to the
//! library slice's `Mydia.Upgrades` domain (`Library::finalize_upgrade`).
//! Search workers resolve the hooks from `Services`; a missing grab hook is a
//! wiring error.

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::model::{
    BlockingDownload, ManualFilePreview, ManualGrabInput, ManualGrabOutcome, ManualSearchContext,
    PriorAttempt, SearchResult,
};

/// Which media item an automatic search is buying for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrabTarget {
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub season_number: Option<i32>,
    /// For a season pack, the missing episodes the pack was searched for
    /// (`SearchResultMetadata.season_pack/3`'s `episode_ids`). A single
    /// episode grab leaves this empty.
    pub episode_ids: Vec<Uuid>,
    /// An upgrade grab is `manual: true` in Elixir's `Queue.initiate_download/2`:
    /// it bypasses the existing-media-files check (the target file exists by
    /// definition), while an active download still blocks it.
    pub manual: bool,
    /// The file an upgrade grab replaces and why; `DownloadsGrab` stamps
    /// `upgrade_target_media_file_id` and `upgrade_reason` into the download
    /// metadata (`attach_upgrade_target/3`).
    pub upgrade_target: Option<UpgradeGrabTarget>,
}

/// The upgrade metadata patch an upgrade grab carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeGrabTarget {
    pub media_file_id: Uuid,
    /// `quality` or `language` (`Upgrades.upgrade_reason/5`).
    pub reason: String,
}

/// Drop results banned in the release blacklist
/// (`Mydia.Downloads.Blacklists.reject_blacklisted/2`).
#[async_trait]
pub trait ReleaseBlacklist: Send + Sync {
    async fn reject(&self, results: Vec<SearchResult>) -> Result<Vec<SearchResult>, String>;
}

/// Why an automatic grab did not start a download, which decides what the
/// search does next. Each carries the reason text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AutoGrabError {
    /// The target needs no grab now: its download is under way, waits for the
    /// operator, or it already has files. Nothing failed.
    #[error("{0}")]
    NotNeeded(String),
    /// This release's torrent is downloading for another title or episode, or
    /// belongs to an old download that is still listed.
    /// Nothing failed, and another release may be grabbed.
    #[error("{0}")]
    InUse(String),
    /// This release could not be grabbed; another one may be.
    #[error("{0}")]
    Release(String),
    /// Nothing can be grabbed at the moment (no client, client unreachable,
    /// VPN not ready, disk full). It says nothing about the release.
    #[error("{0}")]
    Unavailable(String),
}

/// Initiate a download for the best ranked result
/// (`Mydia.Downloads.initiate_download/2`).
#[async_trait]
pub trait DownloadGrab: Send + Sync {
    /// The implementation bans a release it finds unusable, so that later
    /// searches filter it out through [`ReleaseBlacklist`].
    async fn initiate(
        &self,
        result: &SearchResult,
        target: &GrabTarget,
    ) -> Result<(), AutoGrabError>;

    /// A manual grab from the manual search dialog (`Downloads.grab_async/2`):
    /// creates the optimistic client-less download row with `manual: true`
    /// (the operator's explicit escape hatch, so existing files and the
    /// release blacklist do not block it, and season packs use the requested
    /// season) and returns it with its target before the background grab task
    /// finishes. The task's outcome is published as a `download.grab_*` event.
    async fn initiate_manual(
        &self,
        request: &ManualGrabInput,
    ) -> Result<ManualGrabOutcome, GrabError>;

    /// Whether the client a torrent grab would use can choose files
    /// (`Downloads.file_choice_available?/0`).
    async fn file_choice_available(&self) -> bool;

    /// Lists the release's files with Mydia's picks, adding nothing
    /// (`Downloads.preview_files/2`). The grab's `file_choice` names the
    /// listing.
    async fn preview_files(
        &self,
        request: &ManualGrabInput,
    ) -> Result<ManualFilePreview, FilePreviewError>;
}

/// Why a release's files could not be listed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FilePreviewError {
    #[error("duplicate_download")]
    DuplicateDownload,
    #[error("already_have_files")]
    AlreadyHaveFiles,
    /// An NZB, or a client that cannot select files.
    #[error("unsupported")]
    Unsupported,
    #[error("no_files")]
    NoFiles,
    #[error("{0}")]
    Failed(String),
}

/// Why a manual grab was refused, carrying the API error classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrabError {
    Invalid(String),
    NotFound(String),
    Conflict(String),
    Unavailable(String),
    Internal(String),
}

impl GrabError {
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(message)
            | Self::NotFound(message)
            | Self::Conflict(message)
            | Self::Unavailable(message)
            | Self::Internal(message) => message,
        }
    }
}

impl std::fmt::Display for GrabError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for GrabError {}

/// Download rows behind the manual search dialog's context panels: blocking
/// downloads (`Mydia.Downloads.blocking_downloads/2`) and prior attempts
/// (`Mydia.Downloads.PriorAttempts.for_results/3`). `downloads` implements it
/// over its tables and registers it in `Services`. A missing hook or a failed
/// lookup leaves those panels empty (the search itself still answers).
#[async_trait]
pub trait ManualSearchDownloads: Send + Sync {
    async fn blocking_downloads(
        &self,
        target: &ManualSearchContext,
    ) -> Result<Vec<BlockingDownload>, String>;

    async fn prior_attempts(
        &self,
        target: &ManualSearchContext,
        results: &[SearchResult],
    ) -> Result<HashMap<String, PriorAttempt>, String>;
}

/// Decide whether a freshly imported upgrade file beats the file it replaces
/// (`Mydia.Upgrades.finalize_upgrade/1`).
#[async_trait]
pub trait UpgradeFinalize: Send + Sync {
    async fn finalize(&self, media_file_id: Uuid) -> Result<(), String>;
}

/// Grabs per tracker over the last 24 hours, keyed by
/// [`crate::configs::tracker_key`] (`Mydia.Indexers.TrackerLimits.grab_counts/0`).
///
/// `downloads` owns the `downloads` rows those counts come from and registers
/// an implementation in `Services` (`DownloadsFeature::provide`); `search_all`
/// uses it to drop a capped tracker's results when `skip_capped_trackers` is
/// set. A missing implementation skips capped-tracker filtering with a debug
/// log.
#[async_trait]
pub trait TrackerGrabCounts: Send + Sync {
    async fn grab_counts(&self) -> Result<HashMap<String, i64>, String>;
}

/// Latest grab time per tracker key among grabs at or after a cutoff, keyed by
/// [`crate::configs::tracker_key`]
/// (`Mydia.Indexers.TrackerSightings.recently_grabbed_keys/1`).
///
/// `downloads` owns the `downloads` rows those grabs come from and registers
/// an implementation in `Services` (`DownloadsFeature::provide`); the tracker
/// list uses it so an override whose tracker was grabbed inside the 30-day
/// window is not reported stale. A missing implementation treats no tracker as
/// recently grabbed.
#[async_trait]
pub trait TrackerGrabRecency: Send + Sync {
    async fn last_grabs_since(
        &self,
        cutoff: DateTime<Utc>,
    ) -> Result<HashMap<String, DateTime<Utc>>, String>;
}
