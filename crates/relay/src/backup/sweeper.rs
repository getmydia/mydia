//! `MetadataRelay.Backup.Sweeper`: runs [`Backup::sweep`] every hour
//! (`backup.sweep_interval_ms`), deleting vaults idle for 180 days with their
//! slot files.

use std::time::Duration;

use super::Backup;
use crate::AppState;
use crate::jobs::Jobs;

/// `backup.sweep_interval_ms`.
pub const SWEEP_INTERVAL: Duration = Duration::from_hours(1);

/// Registers `job:backup_sweeper`: `Backup.sweep` every hour, a failed run
/// logged.
pub fn register_jobs(state: &AppState, jobs: &mut Jobs) {
    let state = state.clone();
    jobs.spawn_periodic("backup_sweeper", SWEEP_INTERVAL, move || {
        let backup = Backup::from_state(&state);
        let now = state.clock.now();
        Box::pin(async move {
            if let Err(error) = backup.sweep(now).await {
                tracing::error!("[Backup] Sweep failed: {error}");
            }
        })
    });
}
