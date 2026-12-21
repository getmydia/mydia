//! `TrackerGrabRecency`: the latest grab per tracker over the `downloads`
//! table, registered by `DownloadsFeature::provide`
//! (`Mydia.Indexers.TrackerSightings.recently_grabbed_keys/1`).

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mydia_db::Db;
use mydia_db::types::UtcSeconds;
use mydia_indexers::configs::tracker_key;
use mydia_indexers::hooks::TrackerGrabRecency;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};

use crate::entities::downloads;

/// `TrackerSightings.recently_grabbed_keys/1`: grabs per tracker key among
/// `downloads` rows whose `indexer` is set and inserted at or after `cutoff`.
/// Keys use [`tracker_key`], so case and surrounding-whitespace spellings
/// merge, and the most recent grab time wins. Failed grabs still count.
#[derive(Clone)]
pub struct DownloadsTrackerGrabRecency {
    db: Db,
}

impl DownloadsTrackerGrabRecency {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

#[async_trait]
impl TrackerGrabRecency for DownloadsTrackerGrabRecency {
    async fn last_grabs_since(
        &self,
        cutoff: DateTime<Utc>,
    ) -> Result<HashMap<String, DateTime<Utc>>, String> {
        let rows: Vec<(Option<String>, Option<UtcSeconds>)> = downloads::Entity::find()
            .select_only()
            .column(downloads::Column::Indexer)
            .column_as(downloads::Column::InsertedAt.max(), "last_grab_at")
            .filter(downloads::Column::InsertedAt.gte(UtcSeconds::new(cutoff)))
            .filter(downloads::Column::Indexer.is_not_null())
            .group_by(downloads::Column::Indexer)
            .into_tuple()
            .all(self.db.conn())
            .await
            .map_err(|e| e.to_string())?;
        let mut times: HashMap<String, DateTime<Utc>> = HashMap::new();
        for (indexer, at) in rows {
            let (Some(indexer), Some(at)) = (indexer, at) else {
                continue;
            };
            let at = at.get();
            times
                .entry(tracker_key(&indexer))
                .and_modify(|existing| {
                    if at > *existing {
                        *existing = at;
                    }
                })
                .or_insert(at);
        }
        Ok(times)
    }
}
