//! `Mydia.Jobs.SmartSpaceCleanup` worker and `30 5 * * *` cron entry.

use std::sync::Arc;

use mydia_http::AppState;
use mydia_jobs::{CronEntry, Job, Outcome, Unique, Worker, WorkerDef};

use super::service::{RunOutcome, SmartSpace};

/// `use Oban.Worker, queue: :maintenance, max_attempts: 3, unique: [period: 3600]`.
pub const SMART_SPACE_CLEANUP: WorkerDef = WorkerDef::new("Mydia.Jobs.SmartSpaceCleanup")
    .queue("maintenance")
    .max_attempts(3)
    .unique(Unique::new().period(3600));

/// Daily job that moves watched TV to the trash when Smart Space is enabled.
pub struct SmartSpaceCleanupWorker {
    state: AppState,
}

impl SmartSpaceCleanupWorker {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[mydia_jobs::async_trait]
impl Worker for SmartSpaceCleanupWorker {
    fn def(&self) -> &WorkerDef {
        &SMART_SPACE_CLEANUP
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        match SmartSpace::from_state(&self.state).run(None).await {
            Ok(RunOutcome::Completed(summary)) => {
                tracing::info!(?summary, "Smart Space cleanup completed");
                Outcome::Ok
            }
            Ok(RunOutcome::Misconfigured) => {
                // Already recorded as a warning event; retrying would not change it.
                tracing::warn!("Smart Space cleanup skipped: selected users do not resolve");
                Outcome::Ok
            }
            Err(err) => Outcome::Error(err.to_string()),
        }
    }
}

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    vec![Arc::new(SmartSpaceCleanupWorker::new(state.clone()))]
}

pub(crate) fn cron() -> Vec<CronEntry> {
    vec![CronEntry::new("30 5 * * *", SMART_SPACE_CLEANUP)]
}
