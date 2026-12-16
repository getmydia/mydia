//! Hook seams for slice dependencies not yet ported in this wave.
//!
//! `indexers` is registered below `downloads`/`library` in the slice order,
//! so it defines the traits it needs and looks them up in `Services`; the
//! owning slice implements them when its grab API lands. Until a hook is
//! registered, search jobs run their search side and return a clear error
//! instead of pretending a grab succeeded.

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
