//! The activity recorder (`Mydia.Events.Writer`): stores every valid
//! [`ActivityRecord`] as an `events` row, batching inserts, then publishes
//! each stored row as [`ActivityCreated`].
//!
//! A batch is written once it holds 100 records or 200 ms after its first
//! record arrived, whichever comes first, as one multi-row insert. An
//! invalid record is logged and dropped; a failed insert drops its batch
//! (logged) and publishes nothing for it, like Elixir.

use std::sync::Arc;
use std::time::Duration;

use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use sea_orm::{EntityTrait as _, IntoActiveModel as _};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

use crate::activity::{ActivityCreated, ActivityView, validate};
use crate::entities::events;

/// Rows per insert (`@max_batch`).
pub const MAX_BATCH: usize = 100;
/// How long the first record of a batch waits (`@flush_interval_ms`).
pub const FLUSH_INTERVAL: Duration = Duration::from_millis(200);

/// Subscribes to [`ActivityRecord`] now (records published after this call
/// are seen) and spawns the recorder on the current runtime.
pub fn spawn(db: Db, events: EventBus, clock: Arc<dyn Clock>) -> JoinHandle<()> {
    let rx = events.subscribe::<ActivityRecord>();
    tokio::spawn(run(rx, db, events, clock))
}

async fn run(
    mut rx: tokio::sync::broadcast::Receiver<ActivityRecord>,
    db: Db,
    events: EventBus,
    clock: Arc<dyn Clock>,
) {
    let mut batch: Vec<events::Model> = Vec::new();
    let mut deadline: Option<Instant> = None;
    loop {
        let received = match deadline {
            Some(at) => tokio::select! {
                r = rx.recv() => Some(r),
                () = tokio::time::sleep_until(at) => None,
            },
            None => Some(rx.recv().await),
        };
        match received {
            None => {
                flush(&db, &events, std::mem::take(&mut batch)).await;
                deadline = None;
            }
            Some(Ok(record)) => {
                if let Some(row) = build(&record, clock.as_ref()) {
                    batch.push(row);
                    deadline.get_or_insert_with(|| Instant::now() + FLUSH_INTERVAL);
                }
                if batch.len() >= MAX_BATCH {
                    flush(&db, &events, std::mem::take(&mut batch)).await;
                    deadline = None;
                }
            }
            Some(Err(RecvError::Lagged(missed))) => {
                tracing::warn!(
                    missed,
                    "activity recorder fell behind; records were dropped"
                );
            }
            Some(Err(RecvError::Closed)) => {
                flush(&db, &events, batch).await;
                return;
            }
        }
    }
}

/// The row for a valid record, stamped now (whole seconds); `None` (logged)
/// for an invalid one.
fn build(record: &ActivityRecord, clock: &dyn Clock) -> Option<events::Model> {
    if let Err(error) = validate(record) {
        tracing::error!(kind = %record.kind, %error, "Failed to create event asynchronously");
        return None;
    }
    let blank_to_none = |v: &Option<String>| v.clone().filter(|s| !s.is_empty());
    let metadata = if record.metadata.is_null() {
        "{}".to_owned()
    } else {
        record.metadata.to_string()
    };
    Some(events::Model {
        id: DbUuid(Uuid::new_v4()),
        category: record.category.clone(),
        r#type: record.kind.clone(),
        actor_type: blank_to_none(&record.actor_type),
        actor_id: blank_to_none(&record.actor_id),
        resource_type: blank_to_none(&record.resource_type),
        resource_id: record.resource_id.map(DbUuid),
        severity: record.severity.as_str().to_owned(),
        metadata: Some(metadata),
        inserted_at: UtcSeconds::new(clock.now()),
    })
}

async fn flush(db: &Db, events: &EventBus, batch: Vec<events::Model>) {
    if batch.is_empty() {
        return;
    }
    let count = batch.len();
    let insert =
        events::Entity::insert_many(batch.iter().cloned().map(events::Model::into_active_model))
            .exec(db.conn())
            .await;
    if let Err(error) = insert {
        tracing::error!(%error, "Events.Writer dropped {count} event(s)");
        return;
    }
    for row in batch {
        events.publish(ActivityCreated {
            event: ActivityView::from(row),
        });
    }
}
