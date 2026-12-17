//! Hook seams for slice dependencies in this wave.
//!
//! `indexers` is registered below `downloads`/`library` in the slice order,
//! so it defines the traits it needs and looks them up in `Services`; the
//! owning slice implements them. `downloads` implements [`DownloadGrab`] in
//! `DownloadsFeature::provide` backed by
//! `Mydia.Downloads.Queue.initiate_download/2`, and [`ReleaseBlacklist`]
//! backed by `Mydia.Downloads.Blacklists.reject_blacklisted/2`.
//! `UpgradeFinalize` has no owner yet (`Mydia.Upgrades` is not ported).
//! Search workers resolve the hooks from `Services`; a missing grab hook is a
//! wiring error.

use async_trait::async_trait;
use uuid::Uuid;

use crate::model::SearchResult;

/// Which media item an automatic search is buying for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrabTarget {
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub season_number: Option<i32>,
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
