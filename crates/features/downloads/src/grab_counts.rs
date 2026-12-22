//! `TrackerGrabCounts`: per-tracker grabs in the last 24 hours over the
//! `downloads` table, registered by `DownloadsFeature::provide`
//! (`Mydia.Indexers.TrackerLimits.grab_counts/0`).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Duration;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::UtcSeconds;
use mydia_indexers::configs::tracker_key;
use mydia_indexers::hooks::TrackerGrabCounts;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};

use crate::entities::downloads;

/// Rolling grab window (`Mydia.Indexers.TrackerLimits.@window_seconds`).
const WINDOW_SECONDS: i64 = 24 * 3600;

/// `TrackerLimits.grab_counts/0`: grabs per tracker key in the last 24 hours,
/// counted from `downloads` rows whose `indexer` is set. Counts are keyed by
/// [`tracker_key`], so spellings that differ only by case or surrounding
/// whitespace merge, and failed grabs still count.
#[derive(Clone)]
pub struct DownloadsTrackerGrabCounts {
    db: Db,
    clock: Arc<dyn Clock>,
}

impl DownloadsTrackerGrabCounts {
    pub fn new(db: Db, clock: Arc<dyn Clock>) -> Self {
        Self { db, clock }
    }
}

#[async_trait]
impl TrackerGrabCounts for DownloadsTrackerGrabCounts {
    async fn grab_counts(&self) -> Result<HashMap<String, i64>, String> {
        let cutoff = UtcSeconds::new(self.clock.now() - Duration::seconds(WINDOW_SECONDS));
        let rows: Vec<(Option<String>, i64)> = downloads::Entity::find()
            .select_only()
            .column(downloads::Column::Indexer)
            .column_as(downloads::Column::Id.count(), "count")
            .filter(downloads::Column::InsertedAt.gte(cutoff))
            .filter(downloads::Column::Indexer.is_not_null())
            .group_by(downloads::Column::Indexer)
            .into_tuple()
            .all(self.db.conn())
            .await
            .map_err(|e| e.to_string())?;
        let mut counts: HashMap<String, i64> = HashMap::new();
        for (indexer, count) in rows {
            if let Some(indexer) = indexer {
                *counts.entry(tracker_key(&indexer)).or_default() += count;
            }
        }
        Ok(counts)
    }
}
