//! Oban-compatible workers and cron entries owned by `downloads`:
//! `Mydia.Jobs.DownloadMonitor`, `Mydia.Jobs.BlacklistCleanup`,
//! `Mydia.Jobs.RemoveClientTorrent`, `Mydia.Jobs.RemoveDownload` and
//! `Mydia.Jobs.PathMappingSuggestionBackfill`.

pub mod blacklist_cleanup;
pub mod download_monitor;
pub mod path_mapping_suggestion_backfill;
pub mod remove_client_torrent;
pub mod remove_download;

use std::sync::Arc;

use mydia_http::AppState;
use mydia_jobs::{CronEntry, JobState, Unique, UniqueField, UniqueStates, Worker, WorkerDef};

pub use blacklist_cleanup::BlacklistCleanup;
pub use download_monitor::DownloadMonitor;
pub use path_mapping_suggestion_backfill::{PathMappingSuggestionBackfill, enqueue_once};
pub use remove_client_torrent::RemoveClientTorrent;
pub use remove_download::RemoveDownload;

use crate::service::Downloads;

/// `use Oban.Worker, queue: :default, max_attempts: 5,
/// unique: [period: 120, states: :incomplete]`
pub const DOWNLOAD_MONITOR: WorkerDef = WorkerDef::new("Mydia.Jobs.DownloadMonitor")
    .queue("default")
    .max_attempts(5)
    .unique(Unique::new().period(120).states(UniqueStates::Incomplete));

/// `use Oban.Worker, queue: :maintenance, max_attempts: 3`
pub const BLACKLIST_CLEANUP: WorkerDef = WorkerDef::new("Mydia.Jobs.BlacklistCleanup")
    .queue("maintenance")
    .max_attempts(3);

/// `use Oban.Worker, queue: :client_removals, max_attempts: 5,
/// unique: [keys: [:client, :client_id], states: :incomplete, period: :infinity]`
pub const REMOVE_CLIENT_TORRENT: WorkerDef = WorkerDef::new("Mydia.Jobs.RemoveClientTorrent")
    .queue("client_removals")
    .max_attempts(5)
    .unique(
        Unique::new()
            .infinity()
            .keys(&["client", "client_id"])
            .states(UniqueStates::Incomplete),
    );

/// `use Oban.Worker, queue: :client_removals, max_attempts: 5,
/// unique: [keys: [:download_id], states: :incomplete, period: :infinity]`
pub const REMOVE_DOWNLOAD: WorkerDef = WorkerDef::new("Mydia.Jobs.RemoveDownload")
    .queue("client_removals")
    .max_attempts(5)
    .unique(
        Unique::new()
            .infinity()
            .keys(&["download_id"])
            .states(UniqueStates::Incomplete),
    );

/// `use Oban.Worker, queue: :maintenance, max_attempts: 3,
/// unique: [period: 300, fields: [:worker], states: <incomplete>]`
pub const PATH_MAPPING_SUGGESTION_BACKFILL: WorkerDef =
    WorkerDef::new("Mydia.Jobs.PathMappingSuggestionBackfill")
        .queue("maintenance")
        .max_attempts(3)
        .unique(
            Unique::new()
                .period(300)
                .fields(&[UniqueField::Worker])
                .states(UniqueStates::Incomplete),
        );

pub fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    let downloads = Downloads::from_state(state);
    let reporter = state
        .services
        .get::<dyn mydia_core::error_report::ErrorReporter>();
    vec![
        Arc::new(DownloadMonitor::new(downloads.clone()).with_error_reporter(reporter)),
        Arc::new(BlacklistCleanup::new(downloads.clone())),
        Arc::new(RemoveClientTorrent::new(downloads.clone())),
        Arc::new(RemoveDownload::new(downloads.clone())),
        Arc::new(PathMappingSuggestionBackfill::new(downloads)),
    ]
}

pub fn cron() -> Vec<CronEntry> {
    vec![
        CronEntry::new("*/2 * * * *", DOWNLOAD_MONITOR),
        CronEntry::new("30 5 * * *", BLACKLIST_CLEANUP),
    ]
}

/// States the backfill reschedule unique check uses: the incomplete set
/// without `executing`, so a followup inserted while the parent is running is
/// not blocked by its own row.
pub(crate) const RESCHEDULE_UNIQUE_STATES: &[JobState] = &[
    JobState::Suspended,
    JobState::Available,
    JobState::Scheduled,
    JobState::Retryable,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_and_worker_defs_match_elixir() {
        let entries = cron();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].expr, "*/2 * * * *");
        assert_eq!(entries[0].worker.name, "Mydia.Jobs.DownloadMonitor");
        assert_eq!(entries[1].expr, "30 5 * * *");
        assert_eq!(entries[1].worker.name, "Mydia.Jobs.BlacklistCleanup");

        for (def, queue, attempts) in [
            (DOWNLOAD_MONITOR, "default", 5),
            (BLACKLIST_CLEANUP, "maintenance", 3),
            (REMOVE_CLIENT_TORRENT, "client_removals", 5),
            (REMOVE_DOWNLOAD, "client_removals", 5),
            (PATH_MAPPING_SUGGESTION_BACKFILL, "maintenance", 3),
        ] {
            assert_eq!(def.queue, queue, "{}", def.name);
            assert_eq!(def.max_attempts, attempts, "{}", def.name);
        }
    }
}
