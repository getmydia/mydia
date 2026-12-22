//! `Mydia.Jobs.BlacklistCleanup`: deletes expired release-blacklist rows.

use mydia_jobs::{Job, Outcome, Worker, WorkerDef};

use super::BLACKLIST_CLEANUP;
use crate::service::Downloads;

pub struct BlacklistCleanup {
    downloads: Downloads,
}

impl BlacklistCleanup {
    pub fn new(downloads: Downloads) -> Self {
        Self { downloads }
    }
}

#[mydia_jobs::async_trait]
impl Worker for BlacklistCleanup {
    fn def(&self) -> &WorkerDef {
        &BLACKLIST_CLEANUP
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        match self.downloads.cleanup_expired_blacklist().await {
            Ok(deleted) => {
                tracing::info!(
                    deleted_count = deleted,
                    "Release blacklist cleanup completed"
                );
                Outcome::Ok
            }
            Err(error) => Outcome::Error(error.to_string()),
        }
    }
}
