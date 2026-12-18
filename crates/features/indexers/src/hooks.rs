//! Hook seams for slice dependencies in this wave.
//!
//! `indexers` is registered below `downloads`/`library` in the slice order,
//! so it defines the traits it needs and looks them up in `Services`; the
//! owning slice implements them. `downloads` implements [`DownloadGrab`] in
//! `DownloadsFeature::provide` backed by
//! `Mydia.Downloads.Queue.initiate_download/2`, and [`ReleaseBlacklist`]
//! backed by `Mydia.Downloads.Blacklists.reject_blacklisted/2`;
//! [`TrackerGrabCounts`] is backed by `downloads` over its `downloads` rows
//! (`Mydia.Indexers.TrackerLimits.grab_counts/0`).
//! `UpgradeFinalize` has no owner yet (`Mydia.Upgrades` is not ported).
//! Search workers resolve the hooks from `Services`; a missing grab hook is a
//! wiring error.

use std::collections::HashMap;

use async_trait::async_trait;
use uuid::Uuid;

use crate::model::SearchResult;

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
}

/// Drop results banned in the release blacklist
/// (`Mydia.Downloads.Blacklists.reject_blacklisted/2`).
#[async_trait]
pub trait ReleaseBlacklist: Send + Sync {
    async fn reject(&self, results: Vec<SearchResult>) -> Result<Vec<SearchResult>, String>;
}

/// Initiate a download for the best ranked result
/// (`Mydia.Downloads.initiate_download/2`).
#[async_trait]
pub trait DownloadGrab: Send + Sync {
    async fn initiate(&self, result: &SearchResult, target: &GrabTarget) -> Result<(), String>;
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
