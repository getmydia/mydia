//! The slice's job workers and cron entries, gathered from the modules that
//! own them (`scan`, `analysis`, `segments`).

use std::sync::Arc;

use mydia_http::AppState;
use mydia_jobs::{CronEntry, Worker};

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    let mut all = crate::scan::workers(state);
    all.extend(crate::analysis::workers(state));
    all.extend(crate::segments::workers(state));
    all.extend(crate::trash::jobs::workers(state));
    all.extend(crate::maintenance::workers(state));
    all.extend(crate::imports::jobs::workers(state));
    all
}

pub(crate) fn cron() -> Vec<CronEntry> {
    let mut all = crate::scan::cron();
    all.extend(crate::analysis::cron());
    all.extend(crate::segments::cron());
    all.extend(crate::trash::jobs::cron());
    all
}
