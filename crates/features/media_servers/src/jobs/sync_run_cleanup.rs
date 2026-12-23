//! `Mydia.Jobs.SyncRunCleanup`: prunes old rows from `sync_runs`.

use mydia_http::AppState;
use mydia_jobs::{Job, Outcome, Worker, WorkerDef};

use crate::service::MediaServers;

/// Default retention period in days (`@default_retention_days`).
pub const DEFAULT_RETENTION_DAYS: i64 = 30;

/// `use Oban.Worker, queue: :maintenance, max_attempts: 3`.
pub const SYNC_RUN_CLEANUP: WorkerDef = WorkerDef::new("Mydia.Jobs.SyncRunCleanup")
    .queue("maintenance")
    .max_attempts(3);

/// Worker pruning `sync_runs` past the retention period.
pub struct SyncRunCleanup {
    servers: MediaServers,
    retention_days: i64,
}

impl SyncRunCleanup {
    pub fn new(servers: MediaServers) -> Self {
        Self {
            servers,
            retention_days: DEFAULT_RETENTION_DAYS,
        }
    }

    pub fn from_state(state: &AppState) -> Self {
        Self::new(MediaServers::from_state(state))
    }

    #[must_use]
    pub fn with_retention_days(mut self, days: i64) -> Self {
        self.retention_days = days.max(1);
        self
    }
}

#[mydia_jobs::async_trait]
impl Worker for SyncRunCleanup {
    fn def(&self) -> &WorkerDef {
        &SYNC_RUN_CLEANUP
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        tracing::info!(
            retention_days = self.retention_days,
            "Starting sync run cleanup job"
        );
        match self.servers.prune_sync_runs(self.retention_days).await {
            Ok(deleted_count) => {
                tracing::info!(
                    deleted_count,
                    retention_days = self.retention_days,
                    "Sync run cleanup completed"
                );
                Outcome::Ok
            }
            Err(err) => Outcome::Error(err.to_string()),
        }
    }
}
