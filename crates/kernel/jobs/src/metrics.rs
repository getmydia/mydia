//! In-memory Oban job metrics for `GET /metrics` (Elixir's
//! `Mydia.Metrics.Definitions.oban/0`): the job duration histogram and the
//! failure counter, recorded by the engine as each attempt ends.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use mydia_core::metrics::Histogram;

/// Histogram upper bounds in milliseconds (`Mydia.Metrics.Buckets.Job`).
pub const JOB_DURATION_BUCKETS_MS: [u64; 9] = [
    100, 500, 1_000, 5_000, 15_000, 60_000, 300_000, 900_000, 3_600_000,
];

/// `Mydia.Metrics.Tags`'s fallback tag value.
const UNKNOWN: &str = "unknown";

/// A histogram with the [`JOB_DURATION_BUCKETS_MS`] bounds.
pub type JobHistogram = Histogram<{ JOB_DURATION_BUCKETS_MS.len() }>;

/// The Oban job metrics recorded in this process, keyed by `(queue, worker)`.
#[derive(Debug, Default)]
pub struct JobMetrics {
    state: Mutex<MetricsState>,
}

#[derive(Debug, Default)]
struct MetricsState {
    durations: BTreeMap<(String, String), JobHistogram>,
    failures: BTreeMap<(String, String), u64>,
}

/// One `mydia_oban_job_duration_milliseconds` series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobDurationSeries {
    pub queue: String,
    pub worker: String,
    pub histogram: JobHistogram,
}

/// One `mydia_oban_job_failures_total` series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobFailureSeries {
    pub queue: String,
    pub worker: String,
    pub count: u64,
}

/// A point-in-time copy of the recorder, ordered by queue then worker.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobMetricsSnapshot {
    pub durations: Vec<JobDurationSeries>,
    pub failures: Vec<JobFailureSeries>,
}

impl JobMetrics {
    /// Records one non-failing attempt's duration (`[:oban, :job, :stop]`:
    /// completed, snoozed, cancelled or discarded).
    pub fn record_duration(&self, queue: Option<&str>, worker: Option<&str>, duration_ms: u64) {
        self.lock()
            .durations
            .entry(labels(queue, worker))
            .or_default()
            .record(&JOB_DURATION_BUCKETS_MS, Duration::from_millis(duration_ms));
    }

    /// Records one failed attempt (`[:oban, :job, :exception]`: the attempt
    /// raised or returned an error).
    pub fn record_failure(&self, queue: Option<&str>, worker: Option<&str>) {
        let mut state = self.lock();
        let count = state.failures.entry(labels(queue, worker)).or_default();
        *count = count.saturating_add(1);
    }

    pub fn snapshot(&self) -> JobMetricsSnapshot {
        let state = self.lock();
        JobMetricsSnapshot {
            durations: state
                .durations
                .iter()
                .map(|((queue, worker), histogram)| JobDurationSeries {
                    queue: queue.clone(),
                    worker: worker.clone(),
                    histogram: histogram.clone(),
                })
                .collect(),
            failures: state
                .failures
                .iter()
                .map(|((queue, worker), count)| JobFailureSeries {
                    queue: queue.clone(),
                    worker: worker.clone(),
                    count: *count,
                })
                .collect(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, MetricsState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `Mydia.Metrics.Tags.oban_job/1`: both tags, or `"unknown"` for both when
/// the metadata does not carry a job.
fn labels(queue: Option<&str>, worker: Option<&str>) -> (String, String) {
    match (queue, worker) {
        (Some(queue), Some(worker)) => (queue.to_owned(), worker.to_owned()),
        _ => (UNKNOWN.to_owned(), UNKNOWN.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]

    use super::*;

    #[test]
    fn duration_buckets_match_peeps_upper_bounds() {
        let metrics = JobMetrics::default();
        // 99 and 100: the bound is exclusive (Peep's `val < bound`), so 100
        // lands in the next bucket, as Elixir records it.
        for sample in [0, 99, 100, 499, 500, 3_599_999, 3_600_000] {
            metrics.record_duration(Some("default"), Some("Mydia.Jobs.X"), sample);
        }
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.durations.len(), 1);
        let series = &snapshot.durations[0];
        assert_eq!(series.queue, "default");
        assert_eq!(series.worker, "Mydia.Jobs.X");
        assert_eq!(series.histogram.buckets, [2, 2, 1, 0, 0, 0, 0, 0, 1]);
        assert_eq!(series.histogram.overflow, 1);
        assert_eq!(series.histogram.count, 7);
        assert_eq!(
            series.histogram.sum_ms,
            99 + 100 + 499 + 500 + 3_599_999 + 3_600_000
        );
    }

    #[test]
    fn failures_and_durations_are_separate_series_ordered_by_queue_then_worker() {
        let metrics = JobMetrics::default();
        metrics.record_duration(Some("media"), Some("Mydia.Jobs.B"), 10);
        metrics.record_duration(Some("default"), Some("Mydia.Jobs.Z"), 10);
        metrics.record_duration(Some("default"), Some("Mydia.Jobs.A"), 10);
        metrics.record_failure(Some("maintenance"), Some("Mydia.Jobs.Fail"));
        metrics.record_failure(Some("maintenance"), Some("Mydia.Jobs.Fail"));

        let snapshot = metrics.snapshot();
        let durations: Vec<(&str, &str)> = snapshot
            .durations
            .iter()
            .map(|s| (s.queue.as_str(), s.worker.as_str()))
            .collect();
        assert_eq!(
            durations,
            [
                ("default", "Mydia.Jobs.A"),
                ("default", "Mydia.Jobs.Z"),
                ("media", "Mydia.Jobs.B"),
            ]
        );
        assert_eq!(
            snapshot.failures,
            [JobFailureSeries {
                queue: "maintenance".to_owned(),
                worker: "Mydia.Jobs.Fail".to_owned(),
                count: 2,
            }]
        );
    }

    #[test]
    fn missing_job_tags_become_unknown() {
        let metrics = JobMetrics::default();
        metrics.record_duration(None, Some("Mydia.Jobs.X"), 10);
        metrics.record_failure(Some("default"), None);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.durations[0].queue, "unknown");
        assert_eq!(snapshot.durations[0].worker, "unknown");
        assert_eq!(snapshot.failures[0].queue, "unknown");
        assert_eq!(snapshot.failures[0].worker, "unknown");
    }
}
