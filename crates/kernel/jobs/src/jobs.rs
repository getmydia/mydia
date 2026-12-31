//! [`Jobs`]: inserting and cancelling jobs, usable from anywhere.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use mydia_core::clock::Clock;
use mydia_db::{Db, DbError, dialect};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbErr};
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use crate::metrics::{JobMetrics, JobMetricsSnapshot};
use crate::{Job, JobState, JobsError, NewJob, sql};

/// The result of [`Jobs::insert`].
#[derive(Debug, Clone, PartialEq)]
pub struct Inserted {
    /// The new row, or on a conflict the existing row it duplicates.
    pub job: Job,
    /// `true` when a unique check found a matching job and nothing was
    /// inserted (Oban's `conflict?`).
    pub conflict: bool,
}

/// The result of [`Jobs::replace_in`].
#[derive(Debug, Clone, PartialEq)]
pub enum Replaced {
    /// The new row; every job it stands in for is cancelled.
    Inserted(Job),
    /// One of the jobs it would stand in for is running in this process right
    /// now. Nothing was inserted.
    Running(Job),
}

/// State shared by a [`Jobs`] handle and the engine running its queues.
#[derive(Default)]
pub(crate) struct Shared {
    wake: Mutex<HashMap<String, Arc<Notify>>>,
    /// The jobs this process claimed, from the fetch that marks them executing
    /// until their outcome is recorded.
    running: Mutex<HashMap<i64, Running>>,
    metrics: JobMetrics,
}

/// The newest claim on a job.
struct Running {
    /// Shared with the [`Claim`] that made this entry, so an older claim on
    /// the same job cannot end it.
    token: Arc<()>,
    /// Set once `perform` runs.
    handle: Option<AbortHandle>,
}

impl Shared {
    pub(crate) fn notifier(&self, queue: &str) -> Arc<Notify> {
        let mut wake = self.wake.lock().unwrap_or_else(PoisonError::into_inner);
        wake.entry(queue.to_owned()).or_default().clone()
    }

    pub(crate) fn wake(&self, queue: &str) {
        self.notifier(queue).notify_one();
    }

    fn lock_running(&self) -> MutexGuard<'_, HashMap<i64, Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes that this process holds job `id`, until the claim is dropped.
    pub(crate) fn claim(self: &Arc<Self>, id: i64) -> Claim {
        let token = Arc::new(());
        let entry = Running {
            token: token.clone(),
            handle: None,
        };
        self.lock_running().insert(id, entry);
        Claim {
            shared: self.clone(),
            id,
            token,
        }
    }

    fn abort(&self, id: i64) {
        if let Some(handle) = self
            .lock_running()
            .get(&id)
            .and_then(|entry| entry.handle.as_ref())
        {
            handle.abort();
        }
    }
}

/// This process's hold on one executing job (see [`Jobs::is_running`]).
pub(crate) struct Claim {
    shared: Arc<Shared>,
    id: i64,
    token: Arc<()>,
}

impl Claim {
    /// Notes the task running the job, so [`Jobs::cancel`] can stop it.
    pub(crate) fn track(&self, handle: AbortHandle) {
        if let Some(entry) = self.shared.lock_running().get_mut(&self.id)
            && Arc::ptr_eq(&entry.token, &self.token)
        {
            entry.handle = Some(handle);
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut running = self.shared.lock_running();
        if running
            .get(&self.id)
            .is_some_and(|entry| Arc::ptr_eq(&entry.token, &self.token))
        {
            running.remove(&self.id);
        }
    }
}

/// Inserts, cancels and reads jobs. Cheap to clone.
///
/// The server provides one in `Services` (`state.services.get::<Jobs>()`),
/// wired to the running engine so an insert wakes its queue at once. A slice
/// may also build its own with [`Jobs::new`] (in `Feature::provide`, from
/// `ProvideCtx`'s `db` and `clock`); its inserts are then picked up at the
/// next poll (`oban.poll_interval`, 1 s by default).
#[derive(Clone)]
pub struct Jobs {
    db: Db,
    clock: Arc<dyn Clock>,
    pub(crate) shared: Arc<Shared>,
}

impl std::fmt::Debug for Jobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Jobs").finish_non_exhaustive()
    }
}

impl Jobs {
    pub fn new(db: Db, clock: Arc<dyn Clock>) -> Self {
        Jobs {
            db,
            clock,
            shared: Arc::default(),
        }
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// Inserts `job` in its own write transaction (Oban's `insert/1`).
    ///
    /// With unique options, an existing matching job is returned instead
    /// with `conflict: true`. The check and the insert are serialized per
    /// unique key: SQLite's `BEGIN IMMEDIATE` writer lock, a transaction
    /// advisory lock on Postgres, so two concurrent inserts never both
    /// succeed.
    pub async fn insert(&self, job: NewJob) -> Result<Inserted, JobsError> {
        let now = self.now();
        let inserted = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move { insert_with(txn, &job, now).await.map_err(DbError::from) })
            })
            .await?;
        self.shared.wake(&inserted.job.queue);
        Ok(inserted)
    }

    /// Inserts `job` inside the caller's transaction, so it commits or
    /// rolls back with the caller's own writes (Elixir's `Oban.insert` inside
    /// `Repo.transaction`). `txn` must come from [`Db::write_txn`], whose
    /// `BEGIN IMMEDIATE` the SQLite unique check relies on. Callers that roll
    /// back on a conflict (`removal.ex`, `library_move/enqueue.ex`) return an
    /// error from their closure when `conflict` is `true`.
    pub async fn insert_in(
        &self,
        txn: &DatabaseTransaction,
        job: NewJob,
    ) -> Result<Inserted, JobsError> {
        let inserted = insert_with(txn, &job, self.now()).await?;
        // Waking before the commit is harmless: the queue finds nothing yet
        // and the next poll picks the job up.
        self.shared.wake(&inserted.job.queue);
        Ok(inserted)
    }

    /// Inserts every job in one statement, **ignoring unique options**
    /// (Oban's `insert_all/1`, which `segment_detection_scheduler.ex`
    /// relies on). Returns the new rows in order.
    pub async fn insert_all(&self, jobs: Vec<NewJob>) -> Result<Vec<Job>, JobsError> {
        let now = self.now();
        let rows = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    sql::insert_rows(txn, &jobs, now)
                        .await
                        .map_err(DbError::from)
                })
            })
            .await?;
        self.wake_all(&rows);
        Ok(rows)
    }

    fn wake_all(&self, rows: &[Job]) {
        let mut queues: Vec<&str> = rows.iter().map(|j| j.queue.as_str()).collect();
        queues.sort_unstable();
        queues.dedup();
        for queue in queues {
            self.shared.wake(queue);
        }
    }

    /// Cancels the job unless it is already `completed`, `discarded` or
    /// `cancelled` (Oban's `cancel_job/1`, used by `/admin/jobs`). A job
    /// running in this process is stopped. Returns whether it was cancelled.
    pub async fn cancel(&self, id: i64) -> Result<bool, JobsError> {
        let cancelled = sql::cancel(self.db.conn(), id, self.now()).await?;
        if cancelled {
            self.shared.abort(id);
        }
        Ok(cancelled)
    }

    /// Cancels every job of `worker` in one of `states`, recording
    /// `cancelled_at`, and returns how many rows were updated. Unlike
    /// [`Jobs::cancel`], a task running in this process is not stopped and
    /// the caller picks the states.
    pub async fn cancel_matching(
        &self,
        worker: &str,
        states: &[JobState],
    ) -> Result<u64, JobsError> {
        Ok(sql::cancel_matching(self.db.conn(), worker, states, self.now()).await?)
    }

    /// Whether this process's engine is running job `id`: true from the fetch
    /// that marks the row `executing` until its outcome is recorded. An
    /// `executing` row for which this is false was left behind by a server
    /// that stopped (one server runs per database), and nothing runs it.
    pub fn is_running(&self, id: i64) -> bool {
        self.shared.lock_running().contains_key(&id)
    }

    /// The jobs this process runs right now.
    pub(crate) fn running_ids(&self) -> Vec<i64> {
        self.shared.lock_running().keys().copied().collect()
    }

    /// Inserts `job` inside the caller's transaction in place of the
    /// unfinished jobs of the same worker that `stands_for` accepts, which are
    /// cancelled in the same transaction: the waiting ones, and `executing`
    /// rows a stopped server left behind. When one of them is running right
    /// now ([`Jobs::is_running`]), nothing changes and the answer is
    /// [`Replaced::Running`]. `job`'s own unique options are not checked, so
    /// `stands_for` must accept every job they would match.
    ///
    /// For an action whose new arguments must take effect, where
    /// [`Jobs::insert_in`] would keep a waiting job with the old ones.
    pub async fn replace_in(
        &self,
        txn: &DatabaseTransaction,
        job: NewJob,
        stands_for: impl Fn(&Job) -> bool,
    ) -> Result<Replaced, JobsError> {
        let replaced = lock_replaced(txn, &job, stands_for).await?;
        if let Some(running) = replaced.iter().find(|row| self.is_running(row.id)) {
            return Ok(Replaced::Running(running.clone()));
        }
        let row = self.cancel_and_insert(txn, &replaced, &job).await?;
        Ok(Replaced::Inserted(row))
    }

    /// Restarts lost work inside the caller's transaction: when none of the
    /// unfinished jobs of `job`'s worker that `stands_for` accepts waits or is
    /// running, cancels the rows a stopped server left behind and inserts
    /// `job`, with the arguments of the newest of them if there is one. `None`
    /// means a job is there to do the work, and nothing changed. As with
    /// [`Jobs::replace_in`], `stands_for` must accept every job that `job`'s
    /// own unique options would match.
    pub async fn revive_in(
        &self,
        txn: &DatabaseTransaction,
        mut job: NewJob,
        stands_for: impl Fn(&Job) -> bool,
    ) -> Result<Option<Job>, JobsError> {
        let left_behind = lock_replaced(txn, &job, stands_for).await?;
        if left_behind
            .iter()
            .any(|row| row.state != JobState::Executing || self.is_running(row.id))
        {
            return Ok(None);
        }
        if let Some(newest) = left_behind.last() {
            job.args = newest.args.clone();
        }
        let row = self.cancel_and_insert(txn, &left_behind, &job).await?;
        Ok(Some(row))
    }

    async fn cancel_and_insert(
        &self,
        txn: &DatabaseTransaction,
        replaced: &[Job],
        job: &NewJob,
    ) -> Result<Job, JobsError> {
        let now = self.now();
        for row in replaced {
            sql::cancel(txn, row.id, now).await?;
        }
        let row = sql::insert_rows(txn, std::slice::from_ref(job), now)
            .await?
            .pop()
            .ok_or(DbErr::RecordNotInserted)?;
        self.shared.wake(&row.queue);
        Ok(row)
    }

    /// The unfinished jobs of `worker` that wait or are running in this
    /// process, oldest first; `executing` rows a stopped server left behind
    /// are not among them.
    pub async fn live_jobs(&self, worker: &str) -> Result<Vec<Job>, JobsError> {
        let running: HashSet<i64> = self.shared.lock_running().keys().copied().collect();
        let jobs = sql::unfinished(self.db.conn(), worker).await?;
        self.keep_live(jobs, &running).await
    }

    /// Drops the left-behind rows from `jobs`, read after `running` was taken.
    /// A job can start and end around that query, so a row that looks left
    /// behind is read again: its attempt may have ended in a retry.
    async fn keep_live(
        &self,
        jobs: Vec<Job>,
        running: &HashSet<i64>,
    ) -> Result<Vec<Job>, JobsError> {
        let mut live = Vec::with_capacity(jobs.len());
        for job in jobs {
            if job.state != JobState::Executing
                || running.contains(&job.id)
                || self.is_running(job.id)
            {
                live.push(job);
            } else if let Some(now) = self.get(job.id).await?
                && (self.is_running(now.id)
                    || matches!(
                        now.state,
                        JobState::Suspended
                            | JobState::Scheduled
                            | JobState::Available
                            | JobState::Retryable
                    ))
            {
                live.push(now);
            }
        }
        Ok(live)
    }

    /// One job by id.
    pub async fn get(&self, id: i64) -> Result<Option<Job>, JobsError> {
        Ok(sql::get(self.db.conn(), id).await?)
    }

    /// The Oban job metrics the running engine recorded
    /// (`mydia_oban_job_duration_milliseconds` and
    /// `mydia_oban_job_failures_total`).
    pub fn job_metrics(&self) -> JobMetricsSnapshot {
        self.shared.metrics.snapshot()
    }

    pub(crate) fn metrics(&self) -> &JobMetrics {
        &self.shared.metrics
    }
}

/// The unfinished jobs of `job`'s worker that `stands_for` accepts, oldest
/// first, locked so that none starts, ends or moves until the transaction ends.
async fn lock_replaced(
    txn: &DatabaseTransaction,
    job: &NewJob,
    stands_for: impl Fn(&Job) -> bool,
) -> Result<Vec<Job>, DbErr> {
    if let Some(unique) = &job.unique {
        dialect::advisory_xact_lock(txn, sql::unique_key(job, unique)).await?;
    }
    let mut rows = sql::lock_unfinished(txn, &job.worker).await?;
    rows.retain(|row| stands_for(row));
    Ok(rows)
}

/// The unique check and insert, on a connection inside a transaction.
async fn insert_with<C: ConnectionTrait>(
    conn: &C,
    job: &NewJob,
    now: DateTime<Utc>,
) -> Result<Inserted, DbErr> {
    if let Some(unique) = &job.unique {
        dialect::advisory_xact_lock(conn, sql::unique_key(job, unique)).await?;
        if let Some(existing) = sql::find_unique(conn, job, unique, now).await? {
            return Ok(Inserted {
                job: existing,
                conflict: true,
            });
        }
    }
    let row = sql::insert_rows(conn, std::slice::from_ref(job), now)
        .await?
        .pop()
        .ok_or_else(|| DbErr::RecordNotInserted)?;
    Ok(Inserted {
        job: row,
        conflict: false,
    })
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use mydia_core::clock::SystemClock;
    use mydia_db::harness::{TestDb, backends};
    use serde_json::json;

    use super::*;
    use crate::WorkerDef;

    /// The job started after the look at what runs, was read as executing, and
    /// went back to waiting before the second look.
    #[tokio::test]
    async fn a_job_whose_attempt_ends_while_listing_is_live() {
        const WORK: WorkerDef = WorkerDef::new("Mydia.Jobs.Work");
        for backend in backends() {
            let db = TestDb::migrated(backend).await;
            let jobs = Jobs::new(db.db().clone(), Arc::new(SystemClock));
            let waiting = jobs.insert(WORK.new_job(json!({}))).await.unwrap().job;
            let mut seen = waiting.clone();
            seen.state = JobState::Executing;
            let live = jobs.keep_live(vec![seen], &HashSet::new()).await.unwrap();
            assert_eq!(live, [waiting], "{backend:?}");
        }
    }

    #[test]
    fn an_older_claim_does_not_end_a_newer_one() {
        let shared = Arc::new(Shared::default());
        let older = shared.claim(1);
        let newer = shared.claim(1);
        drop(older);
        assert!(shared.lock_running().contains_key(&1));
        drop(newer);
        assert!(shared.lock_running().is_empty());
    }
}
