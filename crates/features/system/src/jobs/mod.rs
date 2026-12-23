//! Background jobs owned by `system`: `Mydia.Jobs.EventCleanup` and
//! `Mydia.Jobs.UpdateCheck`.

pub mod event_cleanup;
pub mod update_check;

use std::sync::Arc;

use mydia_http::AppState;
use mydia_jobs::{CronEntry, Worker};

pub use event_cleanup::{DEFAULT_RETENTION_DAYS, EVENT_CLEANUP, EventCleanup};
pub use update_check::{UPDATE_CHECK, UpdateCheck, enqueue_after_boot};

use crate::System;

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    let system = System::new(state.db.clone(), state.clock.clone());
    vec![
        Arc::new(EventCleanup::new(system)),
        Arc::new(UpdateCheck::from_state(state)),
    ]
}

pub(crate) fn cron() -> Vec<CronEntry> {
    vec![
        CronEntry::new("0 2 * * 0", EVENT_CLEANUP),
        CronEntry::new("0 6 * * 1", UPDATE_CHECK),
    ]
}
