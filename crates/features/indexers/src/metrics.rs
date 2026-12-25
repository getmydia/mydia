//! The indexer series of `GET /metrics`
//! (`Mydia.Metrics.Definitions.indexers/0`), recorded as each call settles.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use mydia_jobs::JOB_DURATION_BUCKETS_MS;
use mydia_system::hooks::{IndexerCallLabels, IndexerCallMetrics, IndexerMetricsSource};

use crate::service::IndexersService;

/// The calls recorded in this process, one series per configured name.
#[derive(Debug, Default)]
pub(crate) struct CallRecorder(Mutex<IndexerCallMetrics>);

impl CallRecorder {
    /// One settled call. `engine` is what a library indexer ran on.
    pub(crate) fn record(
        &self,
        indexer_name: &str,
        engine: Option<&str>,
        kind: &str,
        outcome: &str,
        duration: Duration,
    ) {
        let labels = IndexerCallLabels {
            engine: engine.unwrap_or("none").to_owned(),
            indexer_name: indexer_name.to_owned(),
            kind: kind.to_owned(),
        };
        let mut calls = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        calls
            .durations
            .entry(labels.clone())
            .or_default()
            .record(&JOB_DURATION_BUCKETS_MS, duration);
        *calls
            .totals
            .entry((labels, outcome.to_owned()))
            .or_default() += 1;
    }
}

impl IndexerMetricsSource for IndexersService {
    fn indexer_calls(&self) -> IndexerCallMetrics {
        let calls = &self.runtime().calls.0;
        calls.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}
