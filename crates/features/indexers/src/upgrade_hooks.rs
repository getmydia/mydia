//! The indexers slice's hook implementations for the library slice's
//! `Mydia.Upgrades` domain: search backoff reads/deletes over
//! `search_backoffs`, and job constructors for the two upgrade workers.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_library::hooks::{UpgradeBackoff, UpgradeBackoffs, UpgradeJobFactory};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use serde_json::Value;
use uuid::Uuid;

use crate::backoff::SearchBackoffs;
use crate::entities::search_backoffs;
use crate::jobs::{UPGRADE_FINALIZE, UPGRADE_SWEEP};

/// `Mydia.Search.SearchBackoff` reads and language-bucket deletes for
/// `Mydia.Upgrades`.
#[derive(Clone)]
pub struct IndexersUpgradeBackoffs {
    db: Db,
}

impl IndexersUpgradeBackoffs {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

#[async_trait]
impl UpgradeBackoffs for IndexersUpgradeBackoffs {
    async fn backoff(
        &self,
        resource_type: &str,
        resource_id: Uuid,
        season_number: Option<i32>,
    ) -> Result<Option<UpgradeBackoff>, String> {
        let row = SearchBackoffs::new(self.db.clone())
            .get(resource_type, resource_id, season_number)
            .await
            .map_err(|error| error.to_string())?;
        Ok(row.map(|row| UpgradeBackoff {
            next_eligible_at: row.next_eligible_at.map(UtcSeconds::get),
            first_failed_at: row.first_failed_at.map(UtcSeconds::get),
        }))
    }

    async fn backing_off_ids(
        &self,
        resource_type: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, String> {
        let rows: Vec<DbUuid> = search_backoffs::Entity::find()
            .select_only()
            .column(search_backoffs::Column::ResourceId)
            .distinct()
            .filter(search_backoffs::Column::ResourceType.eq(resource_type))
            .filter(search_backoffs::Column::NextEligibleAt.is_not_null())
            .filter(search_backoffs::Column::NextEligibleAt.gt(UtcSeconds::new(now)))
            .into_tuple()
            .all(self.db.conn())
            .await
            .map_err(|error| error.to_string())?;
        Ok(rows.into_iter().map(|id| id.0).collect())
    }

    async fn given_up_ids(
        &self,
        resource_type: &str,
        cutoff: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, String> {
        let rows: Vec<DbUuid> = search_backoffs::Entity::find()
            .select_only()
            .column(search_backoffs::Column::ResourceId)
            .distinct()
            .filter(search_backoffs::Column::ResourceType.eq(resource_type))
            .filter(search_backoffs::Column::FirstFailedAt.is_not_null())
            .filter(search_backoffs::Column::FirstFailedAt.lt(UtcSeconds::new(cutoff)))
            .into_tuple()
            .all(self.db.conn())
            .await
            .map_err(|error| error.to_string())?;
        Ok(rows.into_iter().map(|id| id.0).collect())
    }

    async fn clear_language_backoffs(
        &self,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
    ) -> Result<(), String> {
        let item_types = ["movie_language_upgrade", "season_language_upgrade"];
        search_backoffs::Entity::delete_many()
            .filter(search_backoffs::Column::ResourceId.eq(DbUuid(media_item_id)))
            .filter(search_backoffs::Column::ResourceType.is_in(item_types))
            .exec(self.db.conn())
            .await
            .map_err(|error| error.to_string())?;
        for chunk in episode_ids.chunks(500) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            search_backoffs::Entity::delete_many()
                .filter(search_backoffs::Column::ResourceType.eq("episode_language_upgrade"))
                .filter(search_backoffs::Column::ResourceId.is_in(keys))
                .exec(self.db.conn())
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

/// `Mydia.Jobs.UpgradeSweep` / `Mydia.Jobs.UpgradeFinalize` job builders for
/// the library slice's enqueue points.
pub struct IndexersUpgradeJobs;

impl UpgradeJobFactory for IndexersUpgradeJobs {
    fn sweep_job(&self, args: Value) -> mydia_jobs::NewJob {
        UPGRADE_SWEEP.new_job(args)
    }

    fn finalize_job(&self, args: Value) -> mydia_jobs::NewJob {
        UPGRADE_FINALIZE.new_job(args)
    }
}
