//! Library segments jobs.

use std::sync::Arc;

use mydia_http::AppState;
use mydia_jobs::{CronEntry, Worker};

pub(crate) fn workers(_state: &AppState) -> Vec<Arc<dyn Worker>> {
    vec![]
}

pub(crate) fn cron() -> Vec<CronEntry> {
    vec![]
}
