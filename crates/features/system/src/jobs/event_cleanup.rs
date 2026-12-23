//! `Mydia.Jobs.EventCleanup`: deletes activity events older than 90 days.

use mydia_jobs::{Job, Outcome, Worker, WorkerDef};

use crate::System;

/// Default retention period in days (`@default_retention_days` in Elixir).
pub const DEFAULT_RETENTION_DAYS: i64 = 90;

/// `use Oban.Worker, queue: :maintenance, max_attempts: 3`.
pub const EVENT_CLEANUP: WorkerDef = WorkerDef::new("Mydia.Jobs.EventCleanup")
    .queue("maintenance")
    .max_attempts(3);

/// Worker deleting old rows from `events`.
pub struct EventCleanup {
    system: System,
    retention_days: i64,
}

impl EventCleanup {
    pub fn new(system: System) -> Self {
        Self {
            system,
            retention_days: DEFAULT_RETENTION_DAYS,
        }
    }

    #[must_use]
    pub fn with_retention_days(mut self, days: i64) -> Self {
        self.retention_days = days.max(1);
        self
    }
}

#[mydia_jobs::async_trait]
impl Worker for EventCleanup {
    fn def(&self) -> &WorkerDef {
        &EVENT_CLEANUP
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        tracing::info!(
            retention_days = self.retention_days,
            "Starting event cleanup job"
        );
        match self.system.delete_old_events(self.retention_days).await {
            Ok(deleted_count) => {
                tracing::info!(
                    deleted_count,
                    retention_days = self.retention_days,
                    "Event cleanup completed"
                );
                Outcome::Ok
            }
            Err(err) => Outcome::Error(err.to_string()),
        }
    }
}
