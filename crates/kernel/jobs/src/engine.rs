//! The engine: queues, executor, stager, pruner, cron and shutdown.
//!
//! Lifecycle (the server does this after every feature's `after_start`):
//! [`Engine::builder`] with the registered workers and cron entries,
//! [`Engine::start`] (boot reset of stale `executing` rows, then one task per
//! queue plus the stager, pruner and cron tasks), and on shutdown
//! [`Engine::shutdown`] (stop fetching, wait for running jobs up to a grace
//! period, leave the rest `executing` for the next boot reset).
//!
//! Tests drive the same code deterministically without background tasks:
//! [`EngineBuilder::manual`], then [`Engine::stage`], [`Engine::run_once`],
//! [`Engine::drain`], [`Engine::cron_tick`] and [`Engine::prune`], with an
//! injected [`mydia_core::clock::Clock`].

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, TimeDelta, Timelike, Utc};
use mydia_core::error_report::{ErrorReport, ErrorReporter, PANIC_KIND, StackFrame};
use mydia_db::{Backend, DbError};
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use crate::cron::{CronExpr, entry_name};
use crate::events::{JobFinished, JobStarted};
use crate::jobs::Claim;
use crate::sql::{self, Ack};
use crate::unique::{UniqueField, UniqueStates};
use crate::{
    CronEntry, Inserted, Job, JobState, Jobs, JobsConfig, JobsError, Outcome, QUEUES, Unique,
    Worker,
};

/// How long an `executing` row that this process does not run must be
/// untouched before it is made `available` again (Elixir's
/// `timeout_minutes: 60`).
pub const STALE_EXECUTING_AFTER: TimeDelta = TimeDelta::minutes(60);

/// How often the pruner runs (Oban Pruner's default `interval`).
pub const PRUNE_INTERVAL: Duration = Duration::from_secs(30);

/// Rows deleted per prune run (Oban Pruner's default `limit`).
pub const PRUNE_LIMIT: u64 = 10_000;

/// Unique options for a cron entry whose worker declares none: one job per
/// entry per minute, whatever its state, so a repeated tick (two processes,
/// a restart within the minute) cannot enqueue twice. Oban relies on leader
/// election for this instead.
// SIMPLIFIED(table:oban_jobs): cron dedup by a unique guard instead of Oban's leader election; cron_name is not phash2.
pub const CRON_GUARD: Unique = Unique::new()
    .period(59)
    .fields(&[UniqueField::Worker, UniqueField::Meta])
    .keys(&["cron_name"])
    .states(UniqueStates::All);

/// Builds an [`Engine`].
pub struct EngineBuilder {
    jobs: Jobs,
    config: JobsConfig,
    events: Option<EventBus>,
    reporter: Option<Arc<dyn ErrorReporter>>,
    workers: Vec<Arc<dyn Worker>>,
    cron: Vec<CronEntry>,
    queues: Vec<(String, usize)>,
    node: String,
    manual: bool,
}

impl EngineBuilder {
    /// Poll interval and prune age (default: [`JobsConfig::default`]).
    #[must_use]
    pub fn config(mut self, config: JobsConfig) -> Self {
        self.config = config;
        self
    }

    /// Publishes [`JobStarted`]/[`JobFinished`] on `events`.
    #[must_use]
    pub fn events(mut self, events: EventBus) -> Self {
        self.events = Some(events);
        self
    }

    /// Reports every failed attempt to the error tracker, as
    /// `ErrorTracker.Integrations.Oban` does on `[:oban, :job, :exception]`.
    #[must_use]
    pub fn error_reporter(mut self, reporter: Arc<dyn ErrorReporter>) -> Self {
        self.reporter = Some(reporter);
        self
    }

    #[must_use]
    pub fn worker(mut self, worker: Arc<dyn Worker>) -> Self {
        self.workers.push(worker);
        self
    }

    #[must_use]
    pub fn workers(mut self, workers: impl IntoIterator<Item = Arc<dyn Worker>>) -> Self {
        self.workers.extend(workers);
        self
    }

    #[must_use]
    pub fn cron(mut self, entries: impl IntoIterator<Item = CronEntry>) -> Self {
        self.cron.extend(entries);
        self
    }

    /// Replaces the queues to run (default: [`QUEUES`]).
    #[must_use]
    pub fn queues<S: Into<String>>(mut self, queues: impl IntoIterator<Item = (S, usize)>) -> Self {
        self.queues = queues
            .into_iter()
            .map(|(q, n)| (q.into(), n.max(1)))
            .collect();
        self
    }

    /// Drops `queue` from the queues to run (a feature switch's pruned Oban
    /// queue list, as Elixir's `Mydia.Player.prune_oban_config/2`).
    #[must_use]
    pub fn without_queue(mut self, queue: &str) -> Self {
        self.queues.retain(|(q, _)| q.as_str() != queue);
        self
    }

    /// The node name written to `attempted_by` (default: the host name, as
    /// Oban's `Config.node_name/0` outside a distributed node).
    #[must_use]
    pub fn node(mut self, node: impl Into<String>) -> Self {
        self.node = node.into();
        self
    }

    /// "Engine off": [`Engine::start`] runs only the boot reset and spawns
    /// no task; jobs run when a test calls [`Engine::run_once`] or
    /// [`Engine::drain`] (Oban's `testing: :manual`).
    #[must_use]
    pub fn manual(mut self) -> Self {
        self.manual = true;
        self
    }

    /// Checks the registrations: worker names unique, every cron
    /// expression valid and naming a registered worker.
    pub fn build(self) -> Result<Engine, JobsError> {
        let mut workers = HashMap::new();
        for worker in self.workers {
            let name = worker.def().name;
            if workers.insert(name.to_owned(), worker).is_some() {
                return Err(JobsError::DuplicateWorker(name.to_owned()));
            }
        }
        let mut cron = Vec::new();
        for entry in self.cron {
            let expr = CronExpr::parse(&entry.expr)?;
            if !workers.contains_key(entry.worker.name) {
                return Err(JobsError::CronWorker {
                    expr: entry.expr,
                    worker: entry.worker.name.to_owned(),
                });
            }
            cron.push((entry, expr));
        }
        let mut worker_names: Vec<String> = workers.keys().cloned().collect();
        worker_names.sort_unstable();
        Ok(Engine {
            inner: Arc::new(Inner {
                jobs: self.jobs,
                config: self.config,
                events: self.events,
                reporter: self.reporter,
                workers,
                worker_names,
                cron,
                queues: self.queues,
                node: self.node,
                manual: self.manual,
                running: Mutex::new(None),
            }),
        })
    }
}

/// The job engine. Cheap to clone.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

struct Inner {
    jobs: Jobs,
    config: JobsConfig,
    events: Option<EventBus>,
    reporter: Option<Arc<dyn ErrorReporter>>,
    workers: HashMap<String, Arc<dyn Worker>>,
    /// The registered worker names: the only rows a fetch claims.
    worker_names: Vec<String>,
    cron: Vec<(CronEntry, CronExpr)>,
    queues: Vec<(String, usize)>,
    node: String,
    manual: bool,
    running: Mutex<Option<Running>>,
}

struct Running {
    stop: watch::Sender<Option<Instant>>,
    tasks: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("workers", &self.inner.workers.len())
            .field("cron", &self.inner.cron.len())
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// An engine inserting and fetching through `jobs` (whose inserts then
    /// wake the engine's queues).
    pub fn builder(jobs: Jobs) -> EngineBuilder {
        EngineBuilder {
            jobs,
            config: JobsConfig::default(),
            events: None,
            reporter: None,
            workers: Vec::new(),
            cron: Vec::new(),
            queues: QUEUES.iter().map(|(q, n)| ((*q).to_owned(), *n)).collect(),
            node: host_name(),
            manual: false,
        }
    }

    pub fn jobs(&self) -> &Jobs {
        &self.inner.jobs
    }

    pub fn config(&self) -> JobsConfig {
        self.inner.config
    }

    /// Resets orphaned jobs, then (unless [`EngineBuilder::manual`]) starts
    /// the queues, stager, pruner and cron. Work that must happen before any
    /// queue runs (Elixir's `ImportRunReconciler`) belongs in a feature's
    /// `after_start`, which the server awaits before calling this.
    pub async fn start(&self) -> Result<(), JobsError> {
        if self.lock_running().is_some() {
            return Err(JobsError::AlreadyStarted);
        }
        let reset = self.reset_stale_executing().await?;
        if reset > 0 {
            tracing::info!(count = reset, "reset stale executing jobs to available");
        }
        if self.inner.manual {
            return Ok(());
        }
        for (entry, _) in &self.inner.cron {
            self.outstanding(entry).await?;
        }
        let (stop, rx) = watch::channel(None);
        let mut tasks = Vec::new();
        for (queue, limit) in &self.inner.queues {
            tasks.push(tokio::spawn(queue_loop(
                self.inner.clone(),
                queue.clone(),
                *limit,
                rx.clone(),
            )));
        }
        tasks.push(tokio::spawn(stager_loop(self.clone(), rx.clone())));
        tasks.push(tokio::spawn(pruner_loop(self.clone(), rx.clone())));
        if !self.inner.cron.is_empty() {
            tasks.push(tokio::spawn(cron_loop(self.clone(), rx)));
        }
        *self.lock_running() = Some(Running { stop, tasks });
        Ok(())
    }

    fn lock_running(&self) -> std::sync::MutexGuard<'_, Option<Running>> {
        self.inner
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Stops fetching, waits up to `grace` for running jobs, then stops the
    /// rest, whose rows stay `executing` until the next boot reset (Oban's
    /// `shutdown_grace_period`, 15 s by default).
    pub async fn shutdown(&self, grace: Duration) {
        let Some(running) = self.lock_running().take() else {
            return;
        };
        let _ = running.stop.send(Some(Instant::now() + grace));
        for task in running.tasks {
            let _ = task.await;
        }
    }

    /// Sets `executing` rows attempted more than [`STALE_EXECUTING_AFTER`] ago
    /// back to `available`, except those of jobs running in this process. Runs
    /// at boot and with the pruner: a row left behind just before a restart is
    /// too young for the boot's reset, and until it is reset it blocks every
    /// job that is unique over executing ones. A row on its last attempt can
    /// never be fetched again, so it is discarded.
    pub async fn reset_stale_executing(&self) -> Result<u64, JobsError> {
        let cutoff = self.inner.jobs.now() - STALE_EXECUTING_AFTER;
        // A job claimed after this read is younger than the cutoff.
        let running = self.inner.jobs.running_ids();
        let conn = self.inner.jobs.db().conn();
        let reset = sql::reset_stale(conn, cutoff, running).await?;
        let lost = sql::discard_exhausted(conn, self.inner.jobs.now()).await?;
        if lost > 0 {
            tracing::info!(count = lost, "discarded lost jobs without attempts left");
        }
        Ok(reset)
    }

    /// Promotes due `scheduled`/`retryable` jobs and wakes their queues;
    /// returns the queues that got jobs.
    pub async fn stage(&self) -> Result<Vec<String>, JobsError> {
        let now = self.inner.jobs.now();
        let queues = sql::stage(self.inner.jobs.db().conn(), now).await?;
        for queue in &queues {
            self.inner.jobs.shared.wake(queue);
        }
        Ok(queues)
    }

    /// Deletes finished jobs older than `oban.max_age_days`; returns how many.
    pub async fn prune(&self) -> Result<u64, JobsError> {
        let before =
            self.inner.jobs.now() - TimeDelta::days(i64::from(self.inner.config.max_age_days));
        Ok(sql::prune(self.inner.jobs.db().conn(), before, PRUNE_LIMIT).await?)
    }

    /// Inserts a job for every cron entry matching the minute of `at`. An entry
    /// whose last job still waits or runs gets no other one: a job slower than
    /// its schedule would pile up, fill its queue, and start again as soon as
    /// it was cancelled. Oban inserts it.
    pub async fn cron_tick(&self, at: DateTime<Utc>) -> Result<Vec<Inserted>, JobsError> {
        let mut inserted = Vec::new();
        for (entry, expr) in &self.inner.cron {
            if !expr.matches(at) {
                continue;
            }
            if let Some(job) = self.outstanding(entry).await? {
                tracing::debug!(
                    job_id = job.id,
                    worker = %job.worker,
                    state = job.state.as_str(),
                    "skipped a scheduled job: the last one is not done"
                );
                inserted.push(Inserted {
                    job,
                    conflict: true,
                });
                continue;
            }
            inserted.push(self.inner.jobs.insert(cron_job(entry)).await?);
        }
        Ok(inserted)
    }

    /// The job that already does the work of `entry`: one with its arguments
    /// that runs in this process, else the oldest that waits for its turn or a
    /// retry. Cancels the entry's other waiting jobs, which an earlier version
    /// let pile up. A job scheduled for later is a different piece of work.
    async fn outstanding(&self, entry: &CronEntry) -> Result<Option<Job>, JobsError> {
        let jobs = &self.inner.jobs;
        let mut live = jobs.live_jobs(entry.worker.name).await?;
        // A waiting job without attempts left never runs; the next reset discards it.
        live.retain(|job| {
            job.args == entry.args
                && job.state != JobState::Scheduled
                && (job.state == JobState::Executing || job.attempt < job.max_attempts)
        });
        if live.is_empty() {
            return Ok(None);
        }
        let running = live.iter().position(|job| job.state == JobState::Executing);
        let standing = live.remove(running.unwrap_or(0));
        live.retain(|job| job.meta["cron"] == json!(true));
        let extra = live.iter().map(|job| job.id).collect();
        sql::cancel_waiting(jobs.db().conn(), extra, jobs.now()).await?;
        Ok(Some(standing))
    }

    /// Fetches as many available jobs of `queue` as its concurrency allows,
    /// runs them concurrently and waits for them; returns each job's state
    /// afterwards. A queue this engine does not run runs nothing.
    pub async fn run_once(&self, queue: &str) -> Result<Vec<(i64, JobState)>, JobsError> {
        let Some(limit) = self
            .inner
            .queues
            .iter()
            .find(|(q, _)| q == queue)
            .map(|(_, n)| *n)
        else {
            return Ok(Vec::new());
        };
        let attempted_by = self.inner.attempted_by(&uuid::Uuid::new_v4().to_string());
        let jobs = fetch(&self.inner, queue, limit, &attempted_by).await?;
        let mut set = JoinSet::new();
        for (job, claim) in jobs {
            let inner = self.inner.clone();
            set.spawn(async move {
                let id = job.id;
                (id, execute(&inner, job, claim).await)
            });
        }
        let mut out = Vec::new();
        while let Some(done) = set.join_next().await {
            if let Ok((id, Some(state))) = done {
                out.push((id, state));
            }
        }
        out.sort_unstable_by_key(|(id, _)| *id);
        Ok(out)
    }

    /// [`Engine::run_once`] until `queue` has no available job (jobs that
    /// retry or snooze wait for [`Engine::stage`]).
    pub async fn drain(&self, queue: &str) -> Result<Vec<(i64, JobState)>, JobsError> {
        let mut out = Vec::new();
        loop {
            let ran = self.run_once(queue).await?;
            if ran.is_empty() {
                return Ok(out);
            }
            out.extend(ran);
        }
    }
}

impl Inner {
    /// `[node]` on SQLite (Oban Lite), `[node, producer uuid]` on Postgres
    /// (Oban Basic); `import_candidates/requeue.ex` reads either shape.
    fn attempted_by(&self, uuid: &str) -> Vec<String> {
        match self.jobs.db().backend() {
            Backend::Sqlite => vec![self.node.clone()],
            Backend::Postgres => vec![self.node.clone(), uuid.to_owned()],
        }
    }

    fn publish<E: mydia_events::Event>(&self, event: E) {
        if let Some(events) = &self.events {
            events.publish(event);
        }
    }
}

fn cron_job(entry: &CronEntry) -> crate::NewJob {
    let meta = json!({
        "cron": true,
        "cron_expr": entry.expr,
        "cron_name": entry_name(entry),
        "cron_tz": "Etc/UTC",
    });
    let job = entry.worker.new_job(entry.args.clone()).meta(meta);
    if entry.worker.unique.is_some() {
        job
    } else {
        job.unique(CRON_GUARD)
    }
}

async fn fetch(
    inner: &Inner,
    queue: &str,
    demand: usize,
    attempted_by: &[String],
) -> Result<Vec<(Job, Claim)>, JobsError> {
    let now = inner.jobs.now();
    let queue = queue.to_owned();
    let workers = inner.worker_names.clone();
    let attempted_by = attempted_by.to_vec();
    let shared = inner.jobs.shared.clone();
    Ok(inner
        .jobs
        .db()
        .write_txn(move |txn| {
            Box::pin(async move {
                let jobs =
                    sql::fetch_available(txn, &queue, &workers, demand, now, &attempted_by).await?;
                // Claimed before the commit, so no one ever sees an executing
                // row of this process that `Jobs::is_running` denies.
                Ok::<_, DbError>(
                    jobs.into_iter()
                        .map(|job| {
                            let claim = shared.claim(job.id);
                            (job, claim)
                        })
                        .collect(),
                )
            })
        })
        .await?)
}

/// Aborts the task when dropped, so a cancelled or shut-down execution
/// never leaves its `perform` running.
struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// How `perform` ended.
enum Ran {
    Outcome(Outcome),
    Crashed(String),
    /// Cancelled while running: the row is already `cancelled`.
    Aborted,
}

/// Runs one fetched job and records the outcome; returns its new state, or
/// `None` when the row was no longer this attempt's to update. `claim` is held
/// until the outcome is recorded.
async fn execute(inner: &Arc<Inner>, job: Job, claim: Claim) -> Option<JobState> {
    inner.publish(JobStarted {
        id: job.id,
        worker: job.worker.clone(),
        queue: job.queue.clone(),
        attempt: job.attempt,
    });
    let started = Instant::now();
    // The fetch claims only rows of registered workers.
    let Some(worker) = inner.workers.get(&job.worker).cloned() else {
        tracing::error!(job_id = job.id, worker = %job.worker, "fetched a job of an unregistered worker");
        return None;
    };
    let ran = {
        let (w, j) = (worker.clone(), job.clone());
        let mut handle = AbortOnDrop(tokio::spawn(async move { w.perform(&j).await }));
        claim.track(handle.0.abort_handle());
        let result = (&mut handle.0).await;
        match result {
            Ok(outcome) => Ran::Outcome(outcome),
            Err(err) if err.is_panic() => Ran::Crashed(panic_message(&*err.into_panic())),
            Err(_) => Ran::Aborted,
        }
    };
    let now = inner.jobs.now();
    let backend = inner.jobs.db().backend();
    let failed_attempt = matches!(
        &ran,
        Ran::Outcome(Outcome::Error(_) | Outcome::ErrorTerm(_) | Outcome::Exception { .. })
            | Ran::Crashed(_)
    );
    let tracked = failed_attempt.then(|| tracker_report(&job, &ran));
    let (ack, error) = decide(&job, &*worker, ran, backend, now)?;
    if let Some(text) = &error {
        log_ended(&job, failed_attempt, text);
    }
    let state = ack.state();
    match sql::ack(inner.jobs.db().conn(), &job, &ack, now).await {
        Ok(true) => {}
        Ok(false) => return None,
        Err(err) => {
            tracing::error!(job_id = job.id, error = %err, "cannot record a job's outcome");
            return None;
        }
    }
    drop(claim);
    if let (Some(reporter), Some(mut report)) = (&inner.reporter, tracked) {
        // Oban's exception event reports `:discard` for the last attempt.
        let state = if state == JobState::Discarded {
            "discard"
        } else {
            "failure"
        };
        report.context.insert("state".to_owned(), state.into());
        reporter.report(report);
    }
    let event_error = if failed_attempt { error.clone() } else { None };
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    record_job_metric(inner, &job, failed_attempt, duration_ms);
    inner.publish(JobFinished {
        id: job.id,
        worker: job.worker.clone(),
        queue: job.queue.clone(),
        attempt: job.attempt,
        state,
        duration_ms,
        error,
    });
    if let Some(error_message) = event_error {
        // `Mydia.Jobs.Broadcaster`'s exception handler (`Events.job_failed/3`).
        inner.publish(ActivityRecord {
            category: "system".to_owned(),
            kind: "job.failed".to_owned(),
            actor_type: Some("job".to_owned()),
            actor_id: Some(job.worker.clone()),
            resource_type: None,
            resource_id: None,
            severity: Severity::Error,
            metadata: json!({
                "job_name": job.worker,
                "error_message": error_message,
                "queue": job.queue,
                "attempt": job.attempt,
                "max_attempts": job.max_attempts,
                "args": job.args,
                // `Exception.format_stacktrace/1` of the event's stacktrace:
                // empty for a `{:error, _}` result, which has none; a panic's
                // frames are not kept.
                "stacktrace": "",
            }),
        });
    }
    Some(state)
}

/// Logs an attempt that ended with an error text. A cancel or discard is the
/// worker's own decision to stop, not a failure: Oban raises no exception
/// event for it, so `Mydia.Jobs.ErrorLogger` logs nothing.
fn log_ended(job: &Job, failed_attempt: bool, text: &str) {
    let worker = &job.worker;
    if failed_attempt {
        tracing::error!(
            job_id = job.id,
            %worker,
            attempt = job.attempt,
            max_attempts = job.max_attempts,
            "Oban job failed: {worker} (attempt {}/{}): {text}",
            job.attempt,
            job.max_attempts
        );
    } else {
        tracing::info!(job_id = job.id, %worker, "Oban job stopped: {worker}: {text}");
    }
}

/// Records the attempt in the in-process metrics: a failed attempt
/// (`[:oban, :job, :exception]`, raised or returned an error) counts in the
/// failure counter, and every other outcome (`[:oban, :job, :stop]`:
/// completed, snoozed, cancelled or discarded) in the duration histogram.
fn record_job_metric(inner: &Inner, job: &Job, failed_attempt: bool, duration_ms: u64) {
    let labels = (Some(job.queue.as_str()), Some(job.worker.as_str()));
    if failed_attempt {
        inner.jobs.metrics().record_failure(labels.0, labels.1);
    } else {
        inner
            .jobs
            .metrics()
            .record_duration(labels.0, labels.1, duration_ms);
    }
}

/// What `ErrorTracker.Integrations.Oban` reports for a failed attempt: an
/// `{:error, reason}` result is an `Oban.PerformError` and a panic a
/// `RuntimeError`, both at the worker's synthesized `perform/2` frame (no
/// stack, as for a performed error), with the job's context.
fn tracker_report(job: &Job, ran: &Ran) -> ErrorReport {
    let (kind, reason) = match ran {
        Ran::Outcome(Outcome::Error(reason)) => (
            "Oban.PerformError",
            format!("{} failed with {{:error, {}}}", job.worker, inspect(reason)),
        ),
        Ran::Outcome(Outcome::ErrorTerm(term)) => (
            "Oban.PerformError",
            format!("{} failed with {{:error, {term}}}", job.worker),
        ),
        Ran::Outcome(Outcome::Exception { kind, message }) => (*kind, message.clone()),
        Ran::Crashed(message) => (PANIC_KIND, message.clone()),
        _ => ("Oban.PerformError", job.worker.clone()),
    };
    ErrorReport::new(kind, reason)
        .frame(StackFrame::new(job.worker.clone(), "perform", 2))
        .context("job.args", job.args.clone())
        .context("job.attempt", job.attempt)
        .context("job.id", job.id)
        .context("job.priority", job.priority)
        .context("job.queue", job.queue.clone())
        .context("job.worker", job.worker.clone())
}

/// The row update and recorded error for how an attempt ended; `None` when
/// the job was cancelled while running (its row is already updated).
fn decide(
    job: &Job,
    worker: &dyn Worker,
    ran: Ran,
    backend: Backend,
    now: DateTime<Utc>,
) -> Option<(Ack, Option<String>)> {
    let with_error = |text: &str| {
        let mut errors = job.errors.clone();
        errors.push(error_entry(backend, job.attempt, text, now));
        errors
    };
    let perform_error = |tag: &str, reason: &str| {
        format!(
            "** (Oban.PerformError) {} failed with {{:{tag}, {}}}",
            job.worker,
            inspect(reason)
        )
    };
    let term_error = |tag: &str, term: &str| {
        format!(
            "** (Oban.PerformError) {} failed with {{:{tag}, {term}}}",
            job.worker
        )
    };
    Some(match ran {
        Ran::Aborted => return None,
        Ran::Outcome(Outcome::Ok) => (Ack::Complete, None),
        Ran::Outcome(Outcome::Snooze(seconds)) => {
            let mut meta = job.meta.clone();
            let snoozed = meta.get("snoozed").and_then(Value::as_i64).unwrap_or(0) + 1;
            if let Some(map) = meta.as_object_mut() {
                map.insert("snoozed".to_owned(), snoozed.into());
            }
            let at = now + TimeDelta::seconds(i64::try_from(seconds).unwrap_or(i64::MAX / 4));
            (Ack::Snooze { at, meta }, None)
        }
        Ran::Outcome(Outcome::Cancel(reason)) => {
            let text = perform_error("cancel", &reason);
            (
                Ack::Cancel {
                    errors: with_error(&text),
                },
                Some(text),
            )
        }
        Ran::Outcome(Outcome::Discard(reason)) => {
            let text = perform_error("discard", &reason);
            (
                Ack::Discard {
                    errors: with_error(&text),
                },
                Some(text),
            )
        }
        Ran::Outcome(Outcome::Error(reason)) => {
            let text = perform_error("error", &reason);
            failure(job, worker, &with_error(&text), now, text)
        }
        Ran::Outcome(Outcome::ErrorTerm(term)) => {
            let text = term_error("error", &term);
            failure(job, worker, &with_error(&text), now, text)
        }
        Ran::Outcome(Outcome::Exception { kind, message }) => {
            let text = format!("** ({kind}) {message}");
            failure(job, worker, &with_error(&text), now, text)
        }
        Ran::Crashed(message) => {
            let text = format!("** (RuntimeError) {message}");
            failure(job, worker, &with_error(&text), now, text)
        }
    })
}

/// An error attempt: retry after the worker's backoff, or discard when it
/// was the last attempt.
fn failure(
    job: &Job,
    worker: &dyn Worker,
    errors: &[Value],
    now: DateTime<Utc>,
    text: String,
) -> (Ack, Option<String>) {
    if job.attempt >= job.max_attempts {
        return (
            Ack::Discard {
                errors: errors.to_vec(),
            },
            Some(text),
        );
    }
    let backoff = worker.backoff(job);
    let at = now + TimeDelta::seconds(i64::try_from(backoff).unwrap_or(i64::MAX / 4));
    (
        Ack::Retry {
            at,
            errors: errors.to_vec(),
        },
        Some(text),
    )
}

/// One `errors` entry as Oban writes it (`Job.format_attempt/1`): an object
/// `{attempt, at, error}` on Postgres; on SQLite the Lite engine appends it
/// as a JSON-encoded *string* (`json_insert(errors, '$[#]', ?)` with a text
/// parameter), keys in the order `error`, `at`, `attempt`.
pub(crate) fn error_entry(backend: Backend, attempt: i32, text: &str, at: DateTime<Utc>) -> Value {
    let at = at.to_rfc3339_opts(SecondsFormat::Micros, true);
    match backend {
        Backend::Postgres => json!({"attempt": attempt, "at": at, "error": text}),
        Backend::Sqlite => Value::String(format!(
            "{{\"error\":{},\"at\":{},\"attempt\":{attempt}}}",
            Value::from(text),
            Value::from(at)
        )),
    }
}

/// Elixir's `inspect/1` of a string: double-quoted, `"`, `\` and control
/// characters escaped.
fn inspect(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => {
                let _ = write!(out, "\\x{:02X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "the job panicked".to_owned()
    }
}

/// The host name (Oban's node name outside a distributed Erlang node).
fn host_name() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && !s.contains(char::is_whitespace))
        .unwrap_or_else(|| "mydia".to_owned())
}

/// The grace deadline once a stop was requested.
fn stopping(rx: &watch::Receiver<Option<Instant>>) -> Option<Instant> {
    *rx.borrow()
}

async fn queue_loop(
    inner: Arc<Inner>,
    queue: String,
    limit: usize,
    mut stop: watch::Receiver<Option<Instant>>,
) {
    let notify = inner.jobs.shared.notifier(&queue);
    let attempted_by = inner.attempted_by(&uuid::Uuid::new_v4().to_string());
    let poll = inner.config.poll_interval;
    let mut set: JoinSet<()> = JoinSet::new();
    while stopping(&stop).is_none() {
        while set.try_join_next().is_some() {}
        let demand = limit.saturating_sub(set.len());
        if demand > 0 {
            match fetch(&inner, &queue, demand, &attempted_by).await {
                Ok(jobs) => {
                    for (job, claim) in jobs {
                        let inner = inner.clone();
                        set.spawn(async move {
                            execute(&inner, job, claim).await;
                        });
                    }
                }
                Err(err) => tracing::warn!(%queue, error = %err, "cannot fetch jobs"),
            }
        }
        tokio::select! {
            () = notify.notified() => {}
            Some(_) = set.join_next(), if !set.is_empty() => {}
            () = tokio::time::sleep(poll) => {}
            _ = stop.changed() => {}
        }
    }
    let deadline = stopping(&stop).unwrap_or_else(Instant::now);
    let drained = tokio::time::timeout_at(deadline.into(), async {
        while set.join_next().await.is_some() {}
    })
    .await;
    if drained.is_err() {
        tracing::warn!(
            %queue,
            running = set.len(),
            "shutdown grace period over; leaving running jobs executing"
        );
        set.abort_all();
        while set.join_next().await.is_some() {}
    }
}

async fn stager_loop(engine: Engine, mut stop: watch::Receiver<Option<Instant>>) {
    let poll = engine.inner.config.poll_interval;
    while stopping(&stop).is_none() {
        if let Err(err) = engine.stage().await {
            tracing::warn!(error = %err, "cannot stage jobs");
        }
        tokio::select! {
            () = tokio::time::sleep(poll) => {}
            _ = stop.changed() => {}
        }
    }
}

async fn pruner_loop(engine: Engine, mut stop: watch::Receiver<Option<Instant>>) {
    while stopping(&stop).is_none() {
        match engine.prune().await {
            Ok(0) => {}
            Ok(n) => tracing::debug!(count = n, "pruned finished jobs"),
            Err(err) => tracing::warn!(error = %err, "cannot prune jobs"),
        }
        match engine.reset_stale_executing().await {
            Ok(0) => {}
            Ok(n) => tracing::info!(count = n, "reset stale executing jobs to available"),
            Err(err) => tracing::warn!(error = %err, "cannot reset stale executing jobs"),
        }
        tokio::select! {
            () = tokio::time::sleep(PRUNE_INTERVAL) => {}
            _ = stop.changed() => {}
        }
    }
}

/// Evaluates the crontab at the start of every minute; a minute is never
/// evaluated twice and missed minutes are not caught up.
async fn cron_loop(engine: Engine, mut stop: watch::Receiver<Option<Instant>>) {
    let mut last: Option<DateTime<Utc>> = None;
    while stopping(&stop).is_none() {
        let now = engine.inner.jobs.now();
        let into_minute = Duration::from_secs(u64::from(now.second()))
            + Duration::from_nanos(u64::from(now.nanosecond() % 1_000_000_000));
        let wait = Duration::from_mins(1).saturating_sub(into_minute);
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            _ = stop.changed() => continue,
        }
        let minute = minute_of(engine.inner.jobs.now());
        if last.is_some_and(|l| minute <= l) {
            continue;
        }
        last = Some(minute);
        if let Err(err) = engine.cron_tick(minute).await {
            tracing::warn!(error = %err, "cannot insert cron jobs");
        }
    }
}

fn minute_of(at: DateTime<Utc>) -> DateTime<Utc> {
    at.with_second(0)
        .and_then(|t| t.with_nanosecond(0))
        .unwrap_or(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_strings_like_elixir() {
        assert_eq!(inspect("boom"), "\"boom\"");
        assert_eq!(inspect("a \"b\" \\ c\n"), "\"a \\\"b\\\" \\\\ c\\n\"");
    }

    #[test]
    fn error_entries_match_each_engine() {
        let at = DateTime::from_timestamp(1_800_000_000, 5_000).unwrap_or_default();
        assert_eq!(
            error_entry(Backend::Sqlite, 1, "x \"y\"", at),
            Value::String(
                r#"{"error":"x \"y\"","at":"2027-01-15T08:00:00.000005Z","attempt":1}"#.to_owned()
            )
        );
        assert_eq!(
            error_entry(Backend::Postgres, 2, "x", at),
            json!({"attempt": 2, "at": "2027-01-15T08:00:00.000005Z", "error": "x"})
        );
    }
}
