//! Workers: what runs a job, and the static description inserts use.

use async_trait::async_trait;
use serde_json::Value;

use crate::{Job, NewJob, Unique};

/// A worker's static options (Elixir's `use Oban.Worker, ...`). Declare one
/// `const` per worker and use it both to insert jobs ([`WorkerDef::new_job`])
/// and in the [`Worker`] implementation ([`Worker::def`]).
///
/// ```
/// use mydia_jobs::{JobState, Unique, UniqueStates, WorkerDef};
///
/// pub const LIBRARY_SCANNER: WorkerDef = WorkerDef::new("Mydia.Jobs.LibraryScanner")
///     .queue("media")
///     .max_attempts(3)
///     .unique(
///         Unique::new()
///             .infinity()
///             .keys(&["library_path_id"])
///             .states(UniqueStates::List(&[JobState::Available, JobState::Scheduled])),
///     );
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkerDef {
    /// The Elixir module name, exactly (`Mydia.Jobs.LibraryScanner`): rows
    /// Elixir wrote carry it, and Elixir must still recognize rows we write.
    pub name: &'static str,
    pub queue: &'static str,
    pub max_attempts: i32,
    pub priority: i32,
    pub unique: Option<Unique>,
    /// Why nothing in the port enqueues this worker yet, when nothing does
    /// (no `new_job` call and no cron entry). `parity check` fails on a
    /// `WorkerDef` const nothing enqueues unless it carries this, and on a
    /// `verified` ledger entry for a worker that does.
    pub not_enqueued: Option<&'static str>,
}

impl WorkerDef {
    /// Oban's defaults: queue `default`, 20 attempts, priority 0, not unique.
    pub const fn new(name: &'static str) -> Self {
        WorkerDef {
            name,
            queue: "default",
            max_attempts: 20,
            priority: 0,
            unique: None,
            not_enqueued: None,
        }
    }

    #[must_use]
    pub const fn queue(mut self, queue: &'static str) -> Self {
        self.queue = queue;
        self
    }

    #[must_use]
    pub const fn max_attempts(mut self, max_attempts: i32) -> Self {
        self.max_attempts = max_attempts;
        self
    }

    #[must_use]
    pub const fn priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    #[must_use]
    pub const fn unique(mut self, unique: Unique) -> Self {
        self.unique = Some(unique);
        self
    }

    /// Registered, but nothing enqueues it yet; `reason` says what is
    /// missing. Checked by `parity check` (see [`WorkerDef::not_enqueued`]).
    #[must_use]
    pub const fn not_enqueued(mut self, reason: &'static str) -> Self {
        self.not_enqueued = Some(reason);
        self
    }

    /// A job for this worker with its options (Elixir's `Worker.new(args)`).
    pub fn new_job(&self, args: Value) -> NewJob {
        let job = NewJob::new(self.name, args)
            .queue(self.queue)
            .max_attempts(self.max_attempts)
            .priority(self.priority);
        match self.unique {
            Some(unique) => job.unique(unique),
            None => job,
        }
    }
}

/// What a job attempt returned (Elixir's `perform/1` results).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// `:ok` / `{:ok, _}`: `completed`.
    Ok,
    /// `{:error, reason}`: `retryable` with the worker's backoff, or
    /// `discarded` when no attempt is left. The reason is recorded as
    /// Elixir's `inspect/1` of a string.
    Error(String),
    /// `{:error, term}` where `term` is already Elixir's `inspect/1` text
    /// (`:file_not_found`, `{:ffmpeg_error, 1, "..."}`), recorded verbatim
    /// instead of as an inspected string. Retries as [`Outcome::Error`].
    ErrorTerm(String),
    /// An exception the attempt raised, stored as `** (kind) message` (the
    /// kernel keeps no stack trace). Retries as [`Outcome::Error`].
    Exception { kind: &'static str, message: String },
    /// `{:snooze, seconds}`: `scheduled` that far ahead; the attempt is not
    /// counted (`attempt - 1`) and `meta.snoozed` is incremented.
    Snooze(u64),
    /// `{:cancel, reason}`: `cancelled`, reason recorded.
    Cancel(String),
    /// `{:discard, reason}` (deprecated in Oban): `discarded`, reason recorded.
    Discard(String),
}

impl<E: std::fmt::Display> From<Result<(), E>> for Outcome {
    fn from(result: Result<(), E>) -> Self {
        match result {
            Ok(()) => Outcome::Ok,
            Err(err) => Outcome::Error(err.to_string()),
        }
    }
}

/// Runs jobs of one worker. Register implementations through
/// `mydia_http::Feature::workers`.
///
/// `perform` runs on its own tokio task; a panic is caught and recorded as
/// an error attempt. Implementations hold whatever state they need (the
/// `AppState` handed to `Feature::workers`, a service, a clock).
#[async_trait]
pub trait Worker: Send + Sync + 'static {
    /// The worker's static options; [`WorkerDef::name`] routes rows here.
    fn def(&self) -> &WorkerDef;

    /// Runs one attempt of `job` (`job.attempt` already counts it).
    async fn perform(&self, job: &Job) -> Outcome;

    /// Seconds to wait before retrying after an error (Elixir's `backoff/1`).
    /// Defaults to Oban's [`default_backoff`].
    fn backoff(&self, job: &Job) -> u64 {
        default_backoff(job.attempt, job.max_attempts)
    }
}

/// Oban 2.24's `Worker.backoff/1` without jitter: `15 + 2^attempt` seconds,
/// with `attempt` scaled onto 1..20 when `max_attempts` exceeds 20.
pub fn default_backoff_base(attempt: i32, max_attempts: i32) -> u64 {
    const CLAMPED_MAX: i32 = 20;
    let attempt = if max_attempts <= CLAMPED_MAX {
        attempt
    } else {
        // Elixir's `round/1` on a float: half away from zero.
        let scaled = f64::from(attempt) / f64::from(max_attempts) * f64::from(CLAMPED_MAX);
        #[allow(clippy::cast_possible_truncation, reason = "scaled is in 0..=20")]
        let rounded = scaled.round() as i32;
        rounded
    };
    let pow = u32::try_from(attempt.clamp(0, 100)).unwrap_or(0);
    15u64.saturating_add(2u64.saturating_pow(pow))
}

/// Oban 2.24's default backoff: [`default_backoff_base`] plus up to 10%
/// upward jitter (`Backoff.jitter(mode: :inc)`).
pub fn default_backoff(attempt: i32, max_attempts: i32) -> u64 {
    let base = default_backoff_base(attempt, max_attempts);
    jitter_inc(base, rand::random::<f64>())
}

/// `time + trunc(rand * 0.1 * time)` for `rand` in `0.0..1.0`.
pub(crate) fn jitter_inc(time: u64, rand: f64) -> u64 {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "backoffs are far below 2^52 seconds; the product is non-negative"
    )]
    let diff = (rand * 0.1 * time as f64) as u64;
    time.saturating_add(diff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_backoff_matches_oban() {
        assert_eq!(default_backoff_base(1, 20), 17);
        assert_eq!(default_backoff_base(3, 20), 23);
        assert_eq!(default_backoff_base(20, 20), 15 + (1 << 20));
        // max_attempts 1000 scales the attempt onto 1..20.
        assert_eq!(default_backoff_base(50, 1000), 15 + 2);
        assert_eq!(default_backoff_base(1000, 1000), 15 + (1 << 20));
        for _ in 0..100 {
            let b = default_backoff(3, 20);
            assert!((23..=25).contains(&b), "{b}");
        }
        assert_eq!(jitter_inc(200, 0.999), 219);
        assert_eq!(jitter_inc(200, 0.0), 200);
    }

    #[test]
    fn worker_def_fills_new_jobs() {
        const DEF: WorkerDef = WorkerDef::new("Mydia.Jobs.X")
            .queue("media")
            .max_attempts(3)
            .unique(Unique::new().period(30));
        let job = DEF.new_job(serde_json::json!({"a": 1}));
        assert_eq!(job.queue, "media");
        assert_eq!(job.max_attempts, 3);
        assert_eq!(job.unique, Some(Unique::new().period(30)));
        assert_eq!(job.clone().no_unique().unique, None);
    }
}
