//! `Mydia.Jobs.MonitoringRepair`: one-shot boot repair restoring monitoring on
//! items that were silently re-enabled without a recorded operator decision.

use std::collections::HashMap;
use std::sync::Arc;

use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_http::AppState;
use mydia_jobs::{
    Job, JobState, Jobs, Outcome, Unique, UniqueField, UniqueStates, Worker, WorkerDef,
};
use mydia_system::{ActivityCreated, ResourceDecision, System};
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
/// How many media item ids go into one `resource_id IN (...)` list.
const ID_CHUNK_SIZE: usize = 200;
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

/// Decision events for `ids`, newest first (`MonitoringRepair.decision_events_query/1`).
async fn decision_events(lib: &Library, ids: &[Uuid]) -> Result<Vec<ResourceDecision>, String> {
    let system = System::new(lib.db.clone(), lib.clock.clone());
    system
        .resource_decisions("media_item", ids, &DECISION_EVENT_TYPES)
        .await
        .map_err(|e| e.to_string())
}

/// Latest monitoring decision recorded for `id` (`MonitoringRepair.latest_decision/1`).
pub async fn latest_decision(lib: &Library, id: Uuid) -> Result<Option<Decision>, String> {
    let events = decision_events(lib, &[id]).await?;
    Ok(events
        .iter()
        .find_map(|ev| decision(&ev.kind, ev.metadata.as_ref())))
}

/// IDs of monitored items whose newest recorded decision was a disable, ordered
/// deterministically by `id asc` (`MonitoringRepair.pending_ids/1`).
pub async fn pending_ids(lib: &Library, limit: usize) -> Result<Vec<Uuid>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let monitored: Vec<Uuid> = media_items::Entity::find()
        .filter(media_items::Column::Monitored.eq(true))
        .order_by_asc(media_items::Column::Id)
        .all(lib.db.conn())
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|m| m.id.0)
        .collect();

    let mut disabled = Vec::new();
    for chunk in monitored.chunks(ID_CHUNK_SIZE) {
        let events = decision_events(lib, chunk).await?;
        let mut latest: HashMap<Uuid, Decision> = HashMap::new();
        // Rows are newest first, so the first decision event per item is its
        // latest (`Enum.find_value/2` over the newest-first group).
        for ev in events {
            if let Some(dec) = decision(&ev.kind, ev.metadata.as_ref()) {
                latest.entry(ev.resource_id).or_insert(dec);
            }
        }
        for id in chunk {
            if latest.get(id) == Some(&Decision::Disable) {
                disabled.push(*id);
                if disabled.len() >= limit {
                    return Ok(disabled);
                }
            }
        }
    }
    Ok(disabled)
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
                let system = System::new(lib_for_txn.db.clone(), lib_for_txn.clock.clone());
                let event = system
                    .record_activity_in(
                        txn,
                        &ActivityRecord {
                            category: "media".into(),
                            kind: "media_item.monitoring_changed".into(),
                            actor_type: Some("job".into()),
                            actor_id: Some("monitoring_repair".into()),
                            resource_type: Some("media_item".into()),
                            resource_id: Some(saved.id.0),
                            severity: Severity::Info,
                            metadata: json!({
                                "title": saved.title.as_str(),
                                "media_type": saved.r#type.as_str(),
                                "monitored": false,
                            }),
                        },
                    )
                    .await
                    .map_err(|e| mydia_db::DbError::Query(sea_orm::DbErr::Custom(e.to_string())))?;
                Ok(Some(event))
            })
        })
        .await
        .map_err(|e| e.to_string())?;

    let Some(event) = updated_item else {
        return Ok(RepairOneOutcome::Skipped);
    };
    lib.events.publish(ActivityCreated { event });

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
