//! The activity recorder (`Mydia.Events.Writer`): stores every valid
//! [`ActivityRecord`] as an `events` row, batching inserts, then publishes
//! each stored row as [`ActivityCreated`].
//!
//! Two tasks share a pending queue. The reader drains the bus as fast as
//! records arrive, so a slow insert never makes it lag; the writer stores
//! the queue's front. A batch is written once it holds 100 records or 200 ms
//! after the writer saw its first record, whichever comes first, as one
//! multi-row insert. The queue holds at most 5000 records; beyond that the
//! oldest is dropped (counted and logged at the next flush, like Elixir's
//! `@max_buffer`). An invalid record is logged and dropped; a failed insert
//! drops its batch (logged) and publishes nothing for it, like Elixir.
//! [`Recorder::shutdown`] stores what is still pending, as Elixir's
//! `terminate/2`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use sea_orm::{EntityTrait as _, IntoActiveModel as _};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

use crate::activity::{ActivityCreated, ActivityView, validate};
use crate::entities::events;

/// Rows per insert (`@max_batch`).
pub const MAX_BATCH: usize = 100;
/// How long the first record of a batch waits (`@flush_interval_ms`).
pub const FLUSH_INTERVAL: Duration = Duration::from_millis(200);
/// Records waiting to be stored before the oldest is dropped (`@max_buffer`).
pub const MAX_PENDING: usize = 5_000;
/// How long [`Recorder::shutdown`] waits for the last inserts (Elixir's
/// writer `shutdown: 10_000`).
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// Records waiting to be stored.
#[derive(Debug, Default)]
pub struct Pending {
    rows: VecDeque<events::Model>,
    /// Dropped since the last flush because the queue was full.
    dropped: usize,
    /// The reader has stopped; the writer stores the rest and exits.
    closed: bool,
}

impl Pending {
    /// Queues `row`, dropping the oldest when [`MAX_PENDING`] are waiting.
    pub fn push(&mut self, row: events::Model) {
        if self.rows.len() >= MAX_PENDING {
            self.rows.pop_front();
            self.dropped += 1;
        }
        self.rows.push_back(row);
    }

    /// The next batch: up to [`MAX_BATCH`] of the oldest rows.
    pub fn take_batch(&mut self) -> Vec<events::Model> {
        let n = self.rows.len().min(MAX_BATCH);
        self.rows.drain(..n).collect()
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The drop count since the last call, reset.
    pub fn take_dropped(&mut self) -> usize {
        std::mem::take(&mut self.dropped)
    }
}

struct Shared {
    pending: Mutex<Pending>,
    /// Wakes the writer: a record was queued or the reader stopped.
    wake: Notify,
}

impl Shared {
    /// The lock is never held across an await.
    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A running recorder.
#[derive(Debug)]
pub struct Recorder {
    stop: oneshot::Sender<()>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl Recorder {
    /// Stops reading the bus, stores every record already published (in
    /// batches) and returns once done, or after [`SHUTDOWN_TIMEOUT`]
    /// (logged; the rest is dropped, as Elixir).
    pub async fn shutdown(self) {
        let _ = self.stop.send(());
        let _ = self.reader.await;
        let writer = self.writer;
        tokio::pin!(writer);
        if tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut writer)
            .await
            .is_err()
        {
            tracing::warn!("activity recorder did not finish storing pending events in time");
            writer.abort();
        }
    }
}

/// Subscribes to [`ActivityRecord`] now (records published after this call
/// are seen) and spawns the recorder's tasks on the current runtime. Dropping
/// the [`Recorder`] leaves them running.
pub fn spawn(db: Db, events: EventBus, clock: Arc<dyn Clock>) -> Recorder {
    let rx = events.subscribe::<ActivityRecord>();
    let shared = Arc::new(Shared {
        pending: Mutex::new(Pending::default()),
        wake: Notify::new(),
    });
    let (stop, stopped) = oneshot::channel();
    Recorder {
        stop,
        reader: tokio::spawn(read(rx, stopped, Arc::clone(&shared), clock)),
        writer: tokio::spawn(write(shared, db, events)),
    }
}

/// Moves records from the bus to the pending queue until stopped, then
/// takes what is still in the channel and closes the queue.
async fn read(
    mut rx: Receiver<ActivityRecord>,
    mut stopped: oneshot::Receiver<()>,
    shared: Arc<Shared>,
    clock: Arc<dyn Clock>,
) {
    let mut stop_armed = true;
    loop {
        let received = if stop_armed {
            tokio::select! {
                r = rx.recv() => r,
                s = &mut stopped => {
                    if s.is_ok() {
                        break;
                    }
                    // The Recorder was dropped: run until the bus closes.
                    stop_armed = false;
                    continue;
                }
            }
        } else {
            rx.recv().await
        };
        match received {
            Ok(record) => queue(&shared, &record, clock.as_ref()),
            Err(RecvError::Lagged(missed)) => {
                tracing::warn!(
                    missed,
                    "activity recorder fell behind; records were dropped"
                );
            }
            Err(RecvError::Closed) => break,
        }
    }
    loop {
        match rx.try_recv() {
            Ok(record) => queue(&shared, &record, clock.as_ref()),
            Err(TryRecvError::Lagged(missed)) => {
                tracing::warn!(
                    missed,
                    "activity recorder fell behind; records were dropped"
                );
            }
            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
        }
    }
    shared.lock().closed = true;
    shared.wake.notify_one();
}

fn queue(shared: &Shared, record: &ActivityRecord, clock: &dyn Clock) {
    if let Some(row) = build(record, clock) {
        shared.lock().push(row);
        shared.wake.notify_one();
    }
}

/// Stores the pending queue in batches until the reader closes it and it
/// is empty.
async fn write(shared: Arc<Shared>, db: Db, events: EventBus) {
    loop {
        // Wait for a first record (or the close).
        loop {
            let (empty, closed) = {
                let pending = shared.lock();
                (pending.is_empty(), pending.closed)
            };
            if !empty {
                break;
            }
            if closed {
                return;
            }
            shared.wake.notified().await;
        }
        // Then for a full batch, the timer, or the close.
        let deadline = Instant::now() + FLUSH_INTERVAL;
        loop {
            let (full, closed) = {
                let pending = shared.lock();
                (pending.len() >= MAX_BATCH, pending.closed)
            };
            if full || closed {
                break;
            }
            tokio::select! {
                () = shared.wake.notified() => {}
                () = tokio::time::sleep_until(deadline) => break,
            }
        }
        let (batch, dropped) = {
            let mut pending = shared.lock();
            (pending.take_batch(), pending.take_dropped())
        };
        if dropped > 0 {
            tracing::warn!("Events.Writer buffer full, dropped {dropped} event(s)");
        }
        flush(&db, &events, batch).await;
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;

    fn row(n: usize) -> events::Model {
        events::Model {
            id: DbUuid(Uuid::new_v4()),
            category: "system".to_owned(),
            r#type: "download.completed".to_owned(),
            actor_type: None,
            actor_id: Some(n.to_string()),
            resource_type: None,
            resource_id: None,
            severity: "info".to_owned(),
            metadata: None,
            inserted_at: UtcSeconds::new(chrono::DateTime::UNIX_EPOCH),
        }
    }

    /// Elixir's `buffer/2`: at `@max_buffer` the oldest is dropped.
    #[test]
    fn pending_drops_the_oldest_beyond_max_pending() {
        let mut pending = Pending::default();
        for n in 0..MAX_PENDING + 3 {
            pending.push(row(n));
        }
        assert_eq!(pending.len(), MAX_PENDING);
        assert_eq!(pending.take_dropped(), 3);
        assert_eq!(pending.take_dropped(), 0);
        let batch = pending.take_batch();
        assert_eq!(batch.len(), MAX_BATCH);
        assert_eq!(batch[0].actor_id.as_deref(), Some("3"));
        assert_eq!(pending.len(), MAX_PENDING - MAX_BATCH);
    }
}
