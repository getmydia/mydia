//! The jobs kernel: an in-house replacement for Oban on Oban's own
//! `oban_jobs` table, on SQLite and Postgres (decision record
//! `docs/decisions/0001-jobs.md`).
//!
//! - [`WorkerDef`] (a `const` per worker: Elixir module name, queue,
//!   `max_attempts`, unique options) and the [`Worker`] trait that runs jobs;
//!   features register workers and [`CronEntry`]s through
//!   `mydia_http::Feature::{workers, cron}`.
//! - [`Jobs`]: insert (with Oban's unique semantics and the `conflict` flag,
//!   optionally inside the caller's transaction), `insert_all` (no unique),
//!   cancel, and the read queries `/admin/jobs` needs.
//! - [`Engine`]: the 16 queues ([`QUEUES`]) with Elixir's concurrency, the
//!   stager, pruner, cron scheduler, boot reset and graceful shutdown.
//! - [`settings`]: the `oban.poll_interval` and `oban.max_age_days` keys.
//!
//! See `AGENTS.md` in this crate for the encodings and the deviations.

mod admin;
pub mod cron;
mod engine;
mod error;
pub mod events;
mod job;
mod jobs;
mod metrics;
pub mod queues;
pub mod settings;
mod sql;
mod state;
mod unique;
mod worker;

pub use admin::{ExecutingJob, HistoryFilter, PENDING_STATES};
pub use cron::{CronEntry, CronExpr, Crontab};
pub use engine::{
    CRON_GUARD, Engine, EngineBuilder, PRUNE_INTERVAL, PRUNE_LIMIT, STALE_EXECUTING_AFTER,
};
pub use error::JobsError;
pub use job::{ErrorEntry, Job, NewJob};
pub use jobs::{Inserted, Jobs, Replaced};
pub use metrics::{
    JOB_DURATION_BUCKETS_MS, JobDurationSeries, JobFailureSeries, JobHistogram, JobMetrics,
    JobMetricsSnapshot,
};
pub use queues::QUEUES;
pub use settings::{JobsConfig, settings};
pub use state::JobState;
pub use unique::{Period, Unique, UniqueField, UniqueStates, UniqueTimestamp};
pub use worker::{Outcome, Worker, WorkerDef, default_backoff, default_backoff_base};

/// Re-exported so workers can `#[mydia_jobs::async_trait]` without their own dependency.
pub use async_trait::async_trait;
