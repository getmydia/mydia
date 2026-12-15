//! Hooks other slices implement for the library. The library depends on no
//! slice: `downloads` implements [`DownloadActivity`] and registers it in the
//! kernel `Services` registry; handlers look it up per request. With no hook
//! registered, the library treats every set as empty.

use std::collections::HashSet;

use async_trait::async_trait;
use uuid::Uuid;

/// Items and episodes with an active download (Elixir's
/// `download_active?/1`: `completed_at IS NULL AND error_message IS NULL`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveDownloads {
    /// Of the asked media item ids, those with an active download.
    pub items: HashSet<Uuid>,
    /// Every episode with an active download. Not narrowed to the asked
    /// items' episodes (the downloads slice cannot read `episodes`); callers
    /// intersect with the episodes they hold.
    pub episodes: HashSet<Uuid>,
}

/// Download state the library needs, provided by the `downloads` slice.
#[async_trait]
pub trait DownloadActivity: Send + Sync {
    /// Active downloads for the listing's availability status.
    async fn active(&self, media_item_ids: &[Uuid]) -> Result<ActiveDownloads, String>;

    /// Of `episode_ids`, those with a download still in flight (Elixir's
    /// `Downloads.Queries.in_flight/1`): `imported_at`, `error_message`,
    /// `removal_requested_at` and `client_removed_at` all NULL, and either
    /// `import_failed_at` NULL or `import_next_retry_at` set. For the
    /// calendar.
    async fn in_flight_episodes(&self, episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String>;

    /// Of `media_item_ids`, those with a download in flight by the same
    /// rule as [`DownloadActivity::in_flight_episodes`], matched on
    /// `downloads.media_item_id`. For the calendar's movies.
    async fn in_flight_items(&self, media_item_ids: &[Uuid]) -> Result<HashSet<Uuid>, String>;
}
