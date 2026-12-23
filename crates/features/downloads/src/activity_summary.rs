//! `Downloads.ActivitySummary`: what is downloading now, for Home's Downloads
//! tile. Reads the clients' last cached answers only, never a client: the tile
//! refreshes every few seconds while something is active.

use std::collections::HashMap;

use chrono::TimeDelta;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use serde::Serialize;
use utoipa::ToSchema;

use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::model::DownloadStatus;
use crate::service::Downloads;

/// The monitor refreshes the cache every two minutes, so an older answer than
/// this means the client stopped answering.
const STALE_AFTER: TimeDelta = TimeDelta::minutes(5);

/// The active downloads together.
#[derive(Debug, Clone, Default, PartialEq, Serialize, ToSchema)]
#[schema(as = DownloadActivitySummary)]
pub struct ActivitySummary {
    pub active: u64,
    /// Bytes per second; null when no active download has a fresh answer.
    pub speed: Option<i64>,
    /// `0.0..=1.0`, weighted by size; null when no size is known.
    pub progress: Option<f64>,
}

impl Downloads {
    /// Counts what is neither done, failed nor on its way out.
    pub async fn activity_summary(&self) -> Result<ActivitySummary, DownloadsError> {
        let rows: Vec<(Option<String>, Option<String>)> = downloads::Entity::find()
            .select_only()
            .columns([
                downloads::Column::DownloadClient,
                downloads::Column::DownloadClientId,
            ])
            .filter(downloads::Column::CompletedAt.is_null())
            .filter(downloads::Column::ImportFailedAt.is_null())
            .filter(downloads::Column::RemovalRequestedAt.is_null())
            .filter(downloads::Column::ErrorMessage.is_null())
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let active = rows.len() as u64;
        let mut by_client: HashMap<String, Vec<String>> = HashMap::new();
        for (client, id) in rows {
            if let (Some(client), Some(id)) = (client, id) {
                by_client.entry(client).or_default().push(id);
            }
        }
        let now = self.clock.now();
        let mut torrents: Vec<DownloadStatus> = Vec::new();
        for (client, ids) in by_client {
            let Some(mut cached) = self.cached_client_statuses(&client) else {
                continue;
            };
            if now - cached.fetched_at <= STALE_AFTER {
                torrents.extend(ids.iter().filter_map(|id| cached.torrents.remove(id)));
            }
        }
        Ok(ActivitySummary {
            active,
            speed: (!torrents.is_empty()).then(|| torrents.iter().map(|t| t.download_speed).sum()),
            progress: progress(&torrents),
        })
    }
}

/// Each client's own percentage weighted by size. Transmission's byte counter
/// keeps counting data fetched twice, so bytes over size can pass 100%.
#[expect(
    clippy::cast_precision_loss,
    reason = "a torrent size is far below f64's 2^53"
)]
fn progress(torrents: &[DownloadStatus]) -> Option<f64> {
    let sized = || torrents.iter().filter(|t| t.size > 0);
    let total: f64 = sized().map(|t| t.size as f64).sum();
    let done: f64 = sized()
        .map(|t| t.size as f64 * t.progress.clamp(0.0, 100.0) / 100.0)
        .sum();
    (total > 0.0).then(|| done / total)
}
