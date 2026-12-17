//! `Mydia.Jobs.MonitoringRepair`: one-shot boot repair restoring monitoring on
//! items that were silently re-enabled without a recorded operator decision.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::TimeDelta;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_http::AppState;
use mydia_jobs::{
    Job, JobState, Jobs, Outcome, Unique, UniqueField, UniqueStates, Worker, WorkerDef,
};
use mydia_system::System;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, ConnectionTrait as _, EntityTrait as _,
    IntoActiveModel as _, QueryFilter as _, QueryOrder as _, Set,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::Library;
use crate::entities::media_items;

const DEFAULT_BATCH_SIZE: usize = 100;
const EVENT_FEED_PAGE_SIZE: u64 = 500;
const DECISION_EVENT_TYPES: [&str; 2] = ["media_item.updated", "media_item.monitoring_changed"];

/// `use Oban.Worker, queue: :maintenance, max_attempts: 3, unique: [period: 300,
/// fields: [:worker], states: [:suspended, :available, :scheduled, :executing, :retryable]]`.
pub const MONITORING_REPAIR: WorkerDef = WorkerDef::new("Mydia.Jobs.MonitoringRepair")
    .queue("maintenance")
    .max_attempts(3)
    .unique(
        Unique::new()
            .period(300)
            .fields(&[UniqueField::Worker])
            .states(UniqueStates::Incomplete),
    );

/// Follow-up reschedule drops `:executing` so a mid-batch reschedule can insert
/// while this worker is running.
const MONITORING_RESCHEDULE_UNIQUE: Unique = Unique::new()
    .period(300)
    .fields(&[UniqueField::Worker])
    .states(UniqueStates::List(&[
        JobState::Suspended,
        JobState::Available,
        JobState::Scheduled,
        JobState::Retryable,
    ]));

/// Monitoring decision recorded in `events` metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Enable,
    Disable,
}

#[derive(Debug, Deserialize, Default)]
struct MonitoringRepairArgs {
    batch_size: Option<usize>,
}

/// Enqueues `Mydia.Jobs.MonitoringRepair` once on boot (`enqueue_once/0`).
/// Never fails boot if the job queue is unavailable.
pub async fn enqueue_monitoring_repair(state: &AppState) {
    let Some(jobs) = state.services.get::<Jobs>() else {
        return;
    };
    if let Err(error) = jobs.insert(MONITORING_REPAIR.new_job(json!({}))).await {
        tracing::warn!(%error, "Monitoring repair: failed to enqueue on boot");
    }
}

/// Classifies a stored event row into a monitoring decision, matching Elixir's
/// `decision/1`.
#[must_use]
pub fn decision(kind: &str, metadata: Option<&Value>) -> Option<Decision> {
    let meta = metadata?;
    match kind {
        "media_item.monitoring_changed" => match meta.get("monitored").and_then(Value::as_bool) {
            Some(true) => Some(Decision::Enable),
            Some(false) => Some(Decision::Disable),
            None => None,
        },
        "media_item.updated" => match meta.get("reason").and_then(Value::as_str) {
            Some("Monitoring enabled") => Some(Decision::Enable),
            Some("Monitoring disabled") => Some(Decision::Disable),
            _ => None,
        },
        _ => None,
    }
}

// SIMPLIFIED(job:Mydia.Jobs.MonitoringRepair): Elixir queries `events`
// directly by `resource_type == "media_item"` and `resource_id IN ^chunk`
// inside the slice. To respect slice boundaries (never reading `system`'s
// `events` table directly), we scan decision event types through
// `System::event_feed`. A full port could add a targeted `resource_decisions`
// query method to `mydia-system`.
async fn load_latest_decisions(lib: &Library) -> Result<HashMap<Uuid, Decision>, String> {
    let system = System::new(lib.db.clone(), lib.clock.clone());
    let types: Vec<String> = DECISION_EVENT_TYPES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let settled = lib.clock.now() + TimeDelta::days(1);
    let mut after = None;
    let mut latest: HashMap<Uuid, Decision> = HashMap::new();

    loop {
        let page = system
            .event_feed(&types, after, settled, EVENT_FEED_PAGE_SIZE)
            .await
            .map_err(|e| e.to_string())?;
        if page.is_empty() {
            break;
        }
        for ev in &page {
            if ev.resource_type.as_deref() == Some("media_item")
                && let Some(item_id) = ev.resource_id
                && let Some(dec) = decision(&ev.kind, ev.metadata.as_ref())
            {
                // `event_feed` returns oldest-first by `(inserted_at, id)`, so
                // overwriting leaves the newest decision per item.
                latest.insert(item_id, dec);
            }
        }
        let Some(last) = page.last() else {
            break;
        };
        if (page.len() as u64) < EVENT_FEED_PAGE_SIZE {
            break;
        }
        after = Some((last.inserted_at, last.id));
    }
    Ok(latest)
}

/// Latest monitoring decision recorded for `id` (`MonitoringRepair.latest_decision/1`).
pub async fn latest_decision(lib: &Library, id: Uuid) -> Result<Option<Decision>, String> {
    let decisions = load_latest_decisions(lib).await?;
    Ok(decisions.get(&id).copied())
}

/// IDs of monitored items whose newest recorded decision was a disable, ordered
/// deterministically by `id asc` (`MonitoringRepair.pending_ids/1`).
pub async fn pending_ids(lib: &Library, limit: usize) -> Result<Vec<Uuid>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let decisions = load_latest_decisions(lib).await?;
    let monitored: Vec<Uuid> = media_items::Entity::find()
        .filter(media_items::Column::Monitored.eq(true))
        .order_by_asc(media_items::Column::Id)
        .all(lib.db.conn())
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|m| m.id.0)
        .collect();

    Ok(monitored
        .into_iter()
        .filter(|id| decisions.get(id) == Some(&Decision::Disable))
        .take(limit)
        .collect())
}

/// Outcome of attempting to repair one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairOneOutcome {
    Updated,
    Skipped,
}

/// Restores `monitored = false` on `id` if its latest recorded decision is
/// still `Disable` (`MonitoringRepair.repair_one/1`).
pub async fn repair_one(lib: &Library, id: Uuid) -> Result<RepairOneOutcome, String> {
    let now = lib.clock.now();
    let lib_for_txn = lib.clone();
    let updated_item = lib
        .db
        .write_txn(move |txn| {
            Box::pin(async move {
                // Serialize with an operator's monitoring edit on Postgres the
                // way SQLite's `BEGIN IMMEDIATE` already does.
                if txn.get_database_backend() == sea_orm::DbBackend::Postgres {
                    txn.execute_unprepared(&format!(
                        "SELECT id FROM media_items WHERE id = '{id}' FOR UPDATE"
                    ))
                    .await?;
                }
                // Re-check the decision inside the write transaction so an
                // operator re-enable recorded after `pending_ids` ran is never
                // undone (`MonitoringRepair.repair_one_tx/1`).
                let decision = latest_decision(&lib_for_txn, id)
                    .await
                    .map_err(|e| mydia_db::DbError::Query(sea_orm::DbErr::Custom(e)))?;
                if decision != Some(Decision::Disable) {
                    tracing::info!(
                        media_item_id = %id,
                        "Monitoring repair skipped item: a newer decision was recorded after selection"
                    );
                    return Ok(None);
                }
                let Some(item) = media_items::Entity::find_by_id(DbUuid(id)).one(txn).await? else {
                    return Ok(None);
                };
                if item.monitored != Some(true) {
                    return Ok(None);
                }
                let mut active = item.into_active_model();
                active.monitored = Set(Some(false));
                active.updated_at = Set(UtcSeconds::new(now));
                let saved = active.update(txn).await?;
                Ok(Some(saved))
            })
        })
        .await
        .map_err(|e| e.to_string())?;

    let Some(saved) = updated_item else {
        return Ok(RepairOneOutcome::Skipped);
    };

    // SIMPLIFIED(job:Mydia.Jobs.MonitoringRepair): Elixir writes the
    // `media_item.monitoring_changed` event synchronously inside the same
    // `Repo.transaction` as the update; `mydia_events` publishes via
    // `EventBus` asynchronously after commit so `system` remains decoupled.
    lib.events.publish(ActivityRecord {
        category: "media".into(),
        kind: "media_item.monitoring_changed".into(),
        actor_type: Some("job".into()),
        actor_id: Some("monitoring_repair".into()),
        resource_type: Some("media_item".into()),
        resource_id: Some(saved.id.0),
        severity: Severity::Info,
        metadata: json!({
            "title": saved.title,
            "media_type": saved.r#type,
            "monitored": false,
        }),
    });

    Ok(RepairOneOutcome::Updated)
}

/// `Mydia.Jobs.MonitoringRepair` worker.
pub struct MonitoringRepairWorker {
    lib: Library,
    jobs: Option<Arc<Jobs>>,
}

impl MonitoringRepairWorker {
    pub fn new(lib: Library, jobs: Option<Arc<Jobs>>) -> Self {
        Self { lib, jobs }
    }
}

#[mydia_jobs::async_trait]
impl Worker for MonitoringRepairWorker {
    fn def(&self) -> &WorkerDef {
        &MONITORING_REPAIR
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let args: MonitoringRepairArgs =
            serde_json::from_value(job.args.clone()).unwrap_or_default();
        let batch_size = args.batch_size.unwrap_or(DEFAULT_BATCH_SIZE).max(1);

        let ids = match pending_ids(&self.lib, batch_size).await {
            Ok(ids) => ids,
            Err(e) => return Outcome::Error(e),
        };
        if ids.is_empty() {
            tracing::info!("Monitoring repair complete, no items pending");
            return Outcome::Ok;
        }

        let mut repaired = 0usize;
        for id in &ids {
            match repair_one(&self.lib, *id).await {
                Ok(RepairOneOutcome::Updated) => repaired += 1,
                Ok(RepairOneOutcome::Skipped) => {}
                Err(error) => {
                    tracing::warn!(media_item_id = %id, %error, "Monitoring repair failed for item");
                }
            }
        }
        tracing::info!(
            repaired,
            selected = ids.len(),
            "Monitoring repair pass finished"
        );

        if let Some(jobs) = &self.jobs
            && let Err(error) = jobs
                .insert(
                    MONITORING_REPAIR
                        .new_job(job.args.clone())
                        .schedule_in(5)
                        .unique(MONITORING_RESCHEDULE_UNIQUE),
                )
                .await
        {
            tracing::warn!(%error, "Monitoring repair: failed to reschedule next batch");
        }

        Outcome::Ok
    }
}
