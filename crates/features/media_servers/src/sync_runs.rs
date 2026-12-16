//! The sync-run audit trail (`Mydia.Sync` and `Mydia.Sync.Run`): provider-
//! agnostic rows in `sync_runs` recording every attempt, skip and error.

use chrono::{DateTime, Duration, Utc};
use mydia_db::types::{DbUuid, UtcMicros, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::sync_runs;
use crate::error::MediaServersError;
use crate::service::MediaServers;

/// Valid `sync_runs.status` values.
pub const STATUSES: &[&str] = &["ok", "partial", "error", "skipped"];
/// Valid `sync_runs.direction` values.
pub const DIRECTIONS: &[&str] = &["import", "export", "bidirectional"];

/// A sync run as the admin API shows it.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct SyncRunView {
    pub id: Uuid,
    pub provider: String,
    pub provider_instance_id: String,
    pub user_id: Option<Uuid>,
    pub direction: Option<String>,
    pub status: String,
    pub skip_reason: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Counters, e.g. `{"imported": 3, "exported": 1}`.
    pub counts: Value,
    pub error: Option<String>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<sync_runs::Model> for SyncRunView {
    fn from(m: sync_runs::Model) -> Self {
        Self {
            id: m.id.0,
            provider: m.provider,
            provider_instance_id: m.provider_instance_id,
            user_id: m.user_id.map(|u| u.0),
            direction: m.direction,
            status: m.status,
            skip_reason: m.skip_reason,
            started_at: m.started_at.map(UtcSeconds::get),
            finished_at: m.finished_at.map(UtcSeconds::get),
            counts: counts_value(m.counts.as_deref()),
            error: m.error,
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }
}

fn counts_value(raw: Option<&str>) -> Value {
    match raw.and_then(|s| serde_json::from_str::<Value>(s).ok()) {
        Some(Value::Object(map)) => Value::Object(map),
        _ => json!({}),
    }
}

fn counts_raw(counts: &Value) -> Result<String, MediaServersError> {
    match counts {
        Value::Null => Ok("{}".to_owned()),
        Value::Object(map) => Ok(Value::Object(stringify_keys(map)).to_string()),
        _ => Err(MediaServersError::Invalid("counts is invalid".into())),
    }
}

fn stringify_keys(map: &Map<String, Value>) -> Map<String, Value> {
    map.iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect::<Map<_, _>>()
}

fn validate_required(value: &str, field: &'static str) -> Result<(), MediaServersError> {
    if value.trim().is_empty() {
        Err(MediaServersError::Invalid(format!(
            "{field} can't be blank"
        )))
    } else {
        Ok(())
    }
}

fn validate_status(status: &str) -> Result<(), MediaServersError> {
    if STATUSES.contains(&status) {
        Ok(())
    } else {
        Err(MediaServersError::Invalid("status is invalid".into()))
    }
}

fn validate_direction(direction: Option<&str>) -> Result<(), MediaServersError> {
    match direction {
        Some(d) if !DIRECTIONS.contains(&d) => {
            Err(MediaServersError::Invalid("direction is invalid".into()))
        }
        _ => Ok(()),
    }
}

/// A completed run recorded in one insert (`Sync.record_run/1`).
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct RecordRunInput {
    pub provider: String,
    pub provider_instance_id: String,
    pub user_id: Option<Uuid>,
    pub direction: Option<String>,
    pub status: String,
    pub skip_reason: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub counts: Option<Value>,
    pub error: Option<String>,
}

/// Optional filters for the sync-runs listing routes.
#[derive(Debug, Clone, Default)]
pub struct SyncRunFilter {
    pub provider: Option<String>,
    pub provider_instance_id: Option<String>,
    pub user_id: Option<Uuid>,
    pub limit: Option<u64>,
}

impl MediaServers {
    /// `Sync.start_run/1`: inserts an `ok` run with `started_at` now.
    pub async fn start_run(
        &self,
        provider: &str,
        provider_instance_id: &str,
        user_id: Option<Uuid>,
        direction: Option<&str>,
    ) -> Result<SyncRunView, MediaServersError> {
        validate_required(provider, "provider")?;
        validate_required(provider_instance_id, "provider_instance_id")?;
        validate_direction(direction)?;
        let now = UtcMicros::new(self.clock.now());
        let started = UtcSeconds::new(self.clock.now());
        let active = sync_runs::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            provider: Set(provider.to_owned()),
            provider_instance_id: Set(provider_instance_id.to_owned()),
            user_id: Set(user_id.map(DbUuid)),
            direction: Set(direction.map(str::to_owned)),
            status: Set("ok".to_owned()),
            skip_reason: Set(None),
            started_at: Set(Some(started)),
            finished_at: Set(None),
            counts: Set(Some("{}".to_owned())),
            error: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
        };
        let model = active.insert(self.db.conn()).await?;
        Ok(SyncRunView::from(model))
    }

    /// `Sync.finish_run/4`: writes the outcome and `finished_at` now.
    pub async fn finish_run(
        &self,
        run_id: Uuid,
        status: &str,
        counts: &Value,
        error: Option<&str>,
    ) -> Result<SyncRunView, MediaServersError> {
        validate_status(status)?;
        let counts = counts_raw(counts)?;
        let Some(model) = sync_runs::Entity::find_by_id(DbUuid(run_id))
            .one(self.db.conn())
            .await?
        else {
            return Err(MediaServersError::NotFound("Sync run not found".into()));
        };
        let now = UtcMicros::new(self.clock.now());
        let mut active = model.into_active_model();
        active.status = Set(status.to_owned());
        active.counts = Set(Some(counts));
        active.error = Set(error.map(str::to_owned));
        active.finished_at = Set(Some(UtcSeconds::new(self.clock.now())));
        active.updated_at = Set(now);
        let updated = active.update(self.db.conn()).await?;
        Ok(SyncRunView::from(updated))
    }

    /// `Sync.record_run/1`: inserts a run that already finished (or is in
    /// whatever state the caller reports).
    pub async fn record_run(
        &self,
        input: RecordRunInput,
    ) -> Result<SyncRunView, MediaServersError> {
        validate_required(&input.provider, "provider")?;
        validate_required(&input.provider_instance_id, "provider_instance_id")?;
        validate_status(&input.status)?;
        validate_direction(input.direction.as_deref())?;
        let counts = counts_raw(input.counts.as_ref().unwrap_or(&Value::Null))?;
        let now = UtcMicros::new(self.clock.now());
        let active = sync_runs::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            provider: Set(input.provider),
            provider_instance_id: Set(input.provider_instance_id),
            user_id: Set(input.user_id.map(DbUuid)),
            direction: Set(input.direction),
            status: Set(input.status),
            skip_reason: Set(input.skip_reason),
            started_at: Set(input.started_at.map(UtcSeconds::new)),
            finished_at: Set(input.finished_at.map(UtcSeconds::new)),
            counts: Set(Some(counts)),
            error: Set(input.error),
            inserted_at: Set(now),
            updated_at: Set(now),
        };
        let model = active.insert(self.db.conn()).await?;
        Ok(SyncRunView::from(model))
    }

    /// `Sync.record_skip/3`: records that a sync did not run, and why.
    pub async fn record_skip(
        &self,
        provider: &str,
        provider_instance_id: &str,
        user_id: Option<Uuid>,
        reason: &str,
    ) -> Result<SyncRunView, MediaServersError> {
        validate_required(provider, "provider")?;
        validate_required(provider_instance_id, "provider_instance_id")?;
        let now = UtcSeconds::new(self.clock.now());
        let micros = UtcMicros::new(self.clock.now());
        let active = sync_runs::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            provider: Set(provider.to_owned()),
            provider_instance_id: Set(provider_instance_id.to_owned()),
            user_id: Set(user_id.map(DbUuid)),
            direction: Set(None),
            status: Set("skipped".to_owned()),
            skip_reason: Set(Some(reason.to_owned())),
            started_at: Set(Some(now)),
            finished_at: Set(Some(now)),
            counts: Set(Some("{}".to_owned())),
            error: Set(None),
            inserted_at: Set(micros),
            updated_at: Set(micros),
        };
        let model = active.insert(self.db.conn()).await?;
        Ok(SyncRunView::from(model))
    }

    /// `Sync.skip_run/2`: turns an already-started run into a recorded skip.
    pub async fn skip_run(
        &self,
        run_id: Uuid,
        reason: &str,
    ) -> Result<SyncRunView, MediaServersError> {
        let Some(model) = sync_runs::Entity::find_by_id(DbUuid(run_id))
            .one(self.db.conn())
            .await?
        else {
            return Err(MediaServersError::NotFound("Sync run not found".into()));
        };
        let mut active = model.into_active_model();
        active.status = Set("skipped".to_owned());
        active.skip_reason = Set(Some(reason.to_owned()));
        active.finished_at = Set(Some(UtcSeconds::new(self.clock.now())));
        active.updated_at = Set(UtcMicros::new(self.clock.now()));
        let updated = active.update(self.db.conn()).await?;
        Ok(SyncRunView::from(updated))
    }

    /// The newest run for one provider instance (`Sync.last_run/2`).
    pub async fn last_run(
        &self,
        provider: &str,
        provider_instance_id: &str,
    ) -> Result<Option<SyncRunView>, MediaServersError> {
        Ok(sync_runs::Entity::find()
            .filter(sync_runs::Column::Provider.eq(provider))
            .filter(sync_runs::Column::ProviderInstanceId.eq(provider_instance_id))
            .order_by_desc(sync_runs::Column::InsertedAt)
            .order_by_desc(sync_runs::Column::Id)
            .one(self.db.conn())
            .await?
            .map(SyncRunView::from))
    }

    /// When `user_id`'s newest finished, successful run on the instance
    /// started (`Sync.last_successful_run_started_at/3`).
    pub async fn last_successful_run_started_at(
        &self,
        provider: &str,
        provider_instance_id: &str,
        user_id: Uuid,
    ) -> Result<Option<DateTime<Utc>>, MediaServersError> {
        let rows: Vec<Option<UtcSeconds>> = sync_runs::Entity::find()
            .select_only()
            .column(sync_runs::Column::StartedAt)
            .filter(sync_runs::Column::Provider.eq(provider))
            .filter(sync_runs::Column::ProviderInstanceId.eq(provider_instance_id))
            .filter(sync_runs::Column::UserId.eq(DbUuid(user_id)))
            .filter(sync_runs::Column::Status.eq("ok"))
            .filter(sync_runs::Column::FinishedAt.is_not_null())
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(rows.into_iter().flatten().map(UtcSeconds::get).max())
    }

    /// `Sync.prune/1`: deletes runs inserted more than `older_than_days` ago.
    pub async fn prune_sync_runs(&self, older_than_days: i64) -> Result<u64, MediaServersError> {
        let cutoff = self.now_seconds() - Duration::days(older_than_days);
        let deleted = sync_runs::Entity::delete_many()
            .filter(sync_runs::Column::InsertedAt.lt(UtcMicros::new(cutoff)))
            .exec(self.db.conn())
            .await?;
        Ok(deleted.rows_affected)
    }

    /// Runs matching `filter`, newest first.
    pub async fn list_sync_runs(
        &self,
        filter: &SyncRunFilter,
    ) -> Result<Vec<SyncRunView>, MediaServersError> {
        let mut query = sync_runs::Entity::find();
        if let Some(provider) = &filter.provider {
            query = query.filter(sync_runs::Column::Provider.eq(provider.as_str()));
        }
        if let Some(instance) = &filter.provider_instance_id {
            query = query.filter(sync_runs::Column::ProviderInstanceId.eq(instance.as_str()));
        }
        if let Some(user) = filter.user_id {
            query = query.filter(sync_runs::Column::UserId.eq(DbUuid(user)));
        }
        query = query
            .order_by_desc(sync_runs::Column::InsertedAt)
            .order_by_desc(sync_runs::Column::Id);
        if let Some(limit) = filter.limit {
            query = query.limit(limit);
        }
        Ok(query
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(SyncRunView::from)
            .collect())
    }
}
