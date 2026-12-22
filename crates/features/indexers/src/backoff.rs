//! Search backoff persistence (`Mydia.Search`, `Mydia.Search.SearchBackoff`).
//!
//! Schedule: 15m, 30m, 1h, 4h, 12h, 24h, 3 days, 7 days (cap).

use std::collections::HashSet;

use chrono::{DateTime, Duration, SubsecRound as _, Utc};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde::Serialize;
use uuid::Uuid;

use crate::entities::search_backoffs;

pub const BACKOFF_SCHEDULE: [i64; 8] = [900, 1800, 3600, 14_400, 43_200, 86_400, 259_200, 604_800];

/// Allowed `resource_type` values (`SearchBackoff.changeset/2`).
pub const RESOURCE_TYPES: &[&str] = &[
    "movie",
    "tv_show",
    "season",
    "episode",
    "movie_upgrade",
    "episode_upgrade",
    "season_upgrade",
    "movie_language_upgrade",
    "episode_language_upgrade",
    "season_language_upgrade",
    "auto_reject",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackoffInfo {
    pub failure_count: i32,
    pub last_failure_reason: Option<String>,
    pub first_failed_at: Option<DateTime<Utc>>,
    pub next_eligible_at: Option<DateTime<Utc>>,
    pub backoff_duration_seconds: i64,
}

impl From<search_backoffs::Model> for BackoffInfo {
    fn from(m: search_backoffs::Model) -> Self {
        Self {
            failure_count: m.failure_count,
            last_failure_reason: m.last_failure_reason,
            first_failed_at: m.first_failed_at.map(UtcSeconds::get),
            next_eligible_at: m.next_eligible_at.map(UtcSeconds::get),
            backoff_duration_seconds: get_backoff_duration(m.failure_count),
        }
    }
}

pub fn get_backoff_duration(failure_count: i32) -> i64 {
    if failure_count < 1 {
        return 0;
    }
    let index = usize::try_from(failure_count - 1)
        .unwrap_or(usize::MAX)
        .min(BACKOFF_SCHEDULE.len() - 1);
    BACKOFF_SCHEDULE[index]
}

pub fn format_backoff_duration(seconds: i64) -> String {
    if seconds < 60 {
        format!("{seconds} seconds")
    } else if seconds < 3600 {
        format!("{} minutes", seconds / 60)
    } else if seconds < 86_400 {
        format!("{} hours", seconds / 3600)
    } else {
        format!("{} days", seconds / 86_400)
    }
}

pub fn calculate_next_eligible(failure_count: i32, now: DateTime<Utc>) -> DateTime<Utc> {
    now + Duration::seconds(get_backoff_duration(failure_count))
}

#[derive(Clone)]
pub struct SearchBackoffs {
    db: Db,
}

impl SearchBackoffs {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn get(
        &self,
        resource_type: &str,
        resource_id: Uuid,
        season_number: Option<i32>,
    ) -> Result<Option<search_backoffs::Model>, crate::error::IndexerError> {
        let mut q = search_backoffs::Entity::find()
            .filter(search_backoffs::Column::ResourceType.eq(resource_type))
            .filter(search_backoffs::Column::ResourceId.eq(DbUuid(resource_id)));
        q = match season_number {
            Some(n) => q.filter(search_backoffs::Column::SeasonNumber.eq(n)),
            None => q.filter(search_backoffs::Column::SeasonNumber.is_null()),
        };
        Ok(q.one(self.db.conn()).await?)
    }

    pub async fn eligible(
        &self,
        resource_type: &str,
        resource_id: Uuid,
        season_number: Option<i32>,
        now: DateTime<Utc>,
    ) -> Result<bool, crate::error::IndexerError> {
        Ok(
            match self.get(resource_type, resource_id, season_number).await? {
                None => true,
                Some(row) => match row.next_eligible_at {
                    None => true,
                    Some(at) => at.get() <= now,
                },
            },
        )
    }

    pub async fn record_failure(
        &self,
        resource_type: &str,
        resource_id: Uuid,
        reason: &str,
        season_number: Option<i32>,
        now: DateTime<Utc>,
    ) -> Result<search_backoffs::Model, crate::error::IndexerError> {
        if !RESOURCE_TYPES.contains(&resource_type) {
            return Err(crate::error::IndexerError::InvalidConfig(format!(
                "invalid resource_type: {resource_type}"
            )));
        }
        let now = now.trunc_subsecs(0);
        match self.get(resource_type, resource_id, season_number).await? {
            None => {
                let id = Uuid::new_v4();
                Ok(search_backoffs::ActiveModel {
                    id: Set(DbUuid(id)),
                    resource_type: Set(resource_type.to_owned()),
                    resource_id: Set(DbUuid(resource_id)),
                    season_number: Set(season_number),
                    failure_count: Set(1),
                    last_failure_reason: Set(Some(reason.to_owned())),
                    next_eligible_at: Set(Some(UtcSeconds::new(calculate_next_eligible(1, now)))),
                    first_failed_at: Set(Some(UtcSeconds::new(now))),
                    inserted_at: Set(UtcSeconds::new(now)),
                    updated_at: Set(UtcSeconds::new(now)),
                }
                .insert(self.db.conn())
                .await?)
            }
            Some(existing) => {
                let count = existing.failure_count + 1;
                let id = existing.id;
                let mut active: search_backoffs::ActiveModel = existing.into();
                active.failure_count = Set(count);
                active.last_failure_reason = Set(Some(reason.to_owned()));
                active.next_eligible_at =
                    Set(Some(UtcSeconds::new(calculate_next_eligible(count, now))));
                active.updated_at = Set(UtcSeconds::new(now));
                let model = active.update(self.db.conn()).await?;
                let _ = id;
                Ok(model)
            }
        }
    }

    pub async fn reset(
        &self,
        resource_type: &str,
        resource_id: Uuid,
        season_number: Option<i32>,
    ) -> Result<u64, crate::error::IndexerError> {
        let mut delete = search_backoffs::Entity::delete_many()
            .filter(search_backoffs::Column::ResourceType.eq(resource_type))
            .filter(search_backoffs::Column::ResourceId.eq(DbUuid(resource_id)));
        delete = match season_number {
            Some(n) => delete.filter(search_backoffs::Column::SeasonNumber.eq(n)),
            None => delete.filter(search_backoffs::Column::SeasonNumber.is_null()),
        };
        Ok(delete.exec(self.db.conn()).await?.rows_affected)
    }

    pub async fn list_in_backoff(
        &self,
        resource_type: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<search_backoffs::Model>, crate::error::IndexerError> {
        Ok(search_backoffs::Entity::find()
            .filter(search_backoffs::Column::ResourceType.eq(resource_type))
            .filter(search_backoffs::Column::NextEligibleAt.gt(UtcSeconds::new(now)))
            .order_by_asc(search_backoffs::Column::NextEligibleAt)
            .all(self.db.conn())
            .await?)
    }

    /// Of `resource_ids`, those with at least `min_failures` recorded
    /// failures (`AutoRejectCap.exhausted_ids/1`'s query).
    pub async fn with_failures(
        &self,
        resource_type: &str,
        resource_ids: &[Uuid],
        min_failures: i64,
    ) -> Result<HashSet<Uuid>, crate::error::IndexerError> {
        if resource_ids.is_empty() {
            return Ok(HashSet::new());
        }
        Ok(search_backoffs::Entity::find()
            .filter(search_backoffs::Column::ResourceType.eq(resource_type))
            .filter(
                search_backoffs::Column::ResourceId
                    .is_in(resource_ids.iter().map(|id| DbUuid(*id))),
            )
            .filter(search_backoffs::Column::SeasonNumber.is_null())
            .filter(search_backoffs::Column::FailureCount.gte(min_failures))
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|row| row.resource_id.0)
            .collect())
    }

    pub async fn info(
        &self,
        resource_type: &str,
        resource_id: Uuid,
        season_number: Option<i32>,
    ) -> Result<Option<BackoffInfo>, crate::error::IndexerError> {
        Ok(self
            .get(resource_type, resource_id, season_number)
            .await?
            .map(BackoffInfo::from))
    }
}
