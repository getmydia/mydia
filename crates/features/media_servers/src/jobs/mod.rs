//! Background jobs owned by `media_servers`: `Mydia.Jobs.MediaServerLinkSeed`,
//! `Mydia.Jobs.MediaServerWatchedSync` and `Mydia.Jobs.SyncRunCleanup`, plus
//! the cron entries that schedule them.

pub mod link_seed;
pub mod sync_run_cleanup;
pub mod watched_sync;

use std::sync::Arc;

use mydia_http::AppState;
use mydia_jobs::{CronEntry, Inserted, JobsError, Worker};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::MediaServersError;
use crate::service::MediaServers;

pub use link_seed::{MEDIA_SERVER_LINK_SEED, MediaServerLinkSeed, seeded_before};
pub use sync_run_cleanup::{DEFAULT_RETENTION_DAYS, SYNC_RUN_CLEANUP, SyncRunCleanup};
pub use watched_sync::{MEDIA_SERVER_WATCHED_SYNC, MediaServerWatchedSync};

/// `use Oban.Worker, queue: :integrations, max_attempts: 3, unique: [period: 120, keys: [:config_id]]`.
pub const LINK_SEED_DEF: &str = "Mydia.Jobs.MediaServerLinkSeed";

impl MediaServers {
    /// Enqueues account seeding for one config.
    pub async fn enqueue_link_seed(&self, config_id: &str) -> Result<(), MediaServersError> {
        self.jobs
            .insert(MEDIA_SERVER_LINK_SEED.new_job(json!({ "config_id": config_id })))
            .await?;
        Ok(())
    }

    /// Enqueues a server-mode watched sync (`MediaServerWatchedSync` with
    /// `{"mode":"server","config_id":...}`).
    pub async fn enqueue_watched_sync_server(
        &self,
        config_id: &str,
    ) -> Result<Inserted, MediaServersError> {
        Ok(self
            .jobs
            .insert(
                MEDIA_SERVER_WATCHED_SYNC
                    .new_job(json!({ "mode": "server", "config_id": config_id })),
            )
            .await?)
    }

    /// Enqueues one user-mode watched sync.
    pub async fn enqueue_watched_sync_user(
        &self,
        config_id: &str,
        user_id: Uuid,
        link_id: Uuid,
    ) -> Result<Inserted, MediaServersError> {
        Ok(self
            .jobs
            .insert(MEDIA_SERVER_WATCHED_SYNC.new_job(json!({
                "config_id": config_id,
                "user_id": user_id.to_string(),
                "link_id": link_id.to_string(),
            })))
            .await?)
    }

    /// Enqueues the all-enabled scheduler pass.
    pub async fn enqueue_watched_sync_all(&self) -> Result<Inserted, MediaServersError> {
        Ok(self
            .jobs
            .insert(MEDIA_SERVER_WATCHED_SYNC.new_job(json!({ "mode": "all_enabled" })))
            .await?)
    }

    /// Inserts an arbitrary job, used by tests of worker error paths.
    pub async fn enqueue_raw(
        &self,
        worker: &mydia_jobs::WorkerDef,
        args: Value,
    ) -> Result<Inserted, JobsError> {
        self.jobs.insert(worker.new_job(args)).await
    }
}

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    vec![
        Arc::new(MediaServerLinkSeed::from_state(state)),
        Arc::new(MediaServerWatchedSync::from_state(state)),
        Arc::new(SyncRunCleanup::from_state(state)),
    ]
}

pub(crate) fn cron() -> Vec<CronEntry> {
    vec![
        CronEntry::new("*/30 * * * *", MEDIA_SERVER_WATCHED_SYNC)
            .args(json!({ "mode": "all_enabled" })),
        CronEntry::new("0 4 * * *", SYNC_RUN_CLEANUP),
    ]
}
