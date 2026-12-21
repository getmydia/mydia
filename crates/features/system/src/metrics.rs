//! Prometheus scrape endpoint (`Mydia.Metrics` and `MydiaWeb.MetricsController`).
//!
//! Off unless `MYDIA_METRICS_ENABLED` is exactly `true`, `1`, `yes` or `on`
//! (untrimmed and case-sensitive, as `config/runtime.exs`) and
//! `MYDIA_CLI_MODE` is not exactly `"true"`.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use mydia_config::Config;
use mydia_http::AppState;
use mydia_jobs::{JobMetricsSnapshot, Jobs, PENDING_STATES, QUEUES};

use crate::status;

/// Peep's `le` label for each finite job duration bucket: its `upper_bound/2`
/// is `to_string(bound * 1.0)` and `format_value/1` keeps Elixir's float
/// spelling, so 1000 ms renders as `1.0e3`.
const JOB_DURATION_BUCKET_LABELS: [&str; 9] = [
    "100.0", "500.0", "1.0e3", "5.0e3", "1.5e4", "6.0e4", "3.0e5", "9.0e5", "3.6e6",
];

/// Whether `GET /metrics` is enabled (`Mydia.Metrics.enabled?/0`).
pub fn is_enabled(config: &Config) -> bool {
    let cli_mode = config
        .env_with_prefix("MYDIA_CLI_MODE")
        .get("MYDIA_CLI_MODE")
        .is_some_and(|v| v == "true");
    if cli_mode {
        return false;
    }
    config
        .env_with_prefix("MYDIA_METRICS_ENABLED")
        .get("MYDIA_METRICS_ENABLED")
        .is_some_and(|v| matches!(v.as_str(), "true" | "1" | "yes" | "on"))
}

fn escape_label(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out
}

/// Exports Prometheus text exposition (`0.0.4`), or `None` when disabled.
// SIMPLIFIED(route:GET /metrics): exposes `mydia_uptime_seconds`,
// `mydia_build_info`, `mydia_vm_memory_bytes` (VmRSS as `kind="total"`),
// `mydia_oban_jobs` (from `mydia_jobs::Jobs`), and the Oban job duration
// histogram and failure counter recorded by the jobs engine; HTTP, library,
// downloads, streaming and indexer metrics require a shared kernel metrics
// registry or cross-slice hooks.
pub async fn export(state: &AppState) -> Option<String> {
    if !is_enabled(&state.config.current()) {
        return None;
    }

    let mut out = String::new();

    if let Some(rss) = status::memory_used_bytes() {
        out.push_str("# HELP mydia_vm_memory_bytes Process resident memory in bytes\n");
        out.push_str("# TYPE mydia_vm_memory_bytes gauge\n");
        let _ = writeln!(out, "mydia_vm_memory_bytes{{kind=\"total\"}} {rss}");
    }

    out.push_str("# HELP mydia_uptime_seconds Seconds since the node started\n");
    out.push_str("# TYPE mydia_uptime_seconds gauge\n");
    let _ = writeln!(out, "mydia_uptime_seconds {}", status::uptime_seconds());

    out.push_str("# HELP mydia_build_info Always 1; the version is the label\n");
    out.push_str("# TYPE mydia_build_info gauge\n");
    let _ = writeln!(
        out,
        "mydia_build_info{{version=\"{}\"}} 1",
        escape_label(&crate::compat::server_version())
    );

    let jobs = state
        .services
        .get::<Jobs>()
        .unwrap_or_else(|| std::sync::Arc::new(Jobs::new(state.db.clone(), state.clock.clone())));

    match jobs.pending_by_queue_and_state().await {
        Ok(counts) => {
            let mut queues: BTreeSet<&str> = QUEUES.iter().map(|(q, _)| *q).collect();
            for (q, _) in counts.keys() {
                queues.insert(q.as_str());
            }
            out.push_str(
                "# HELP mydia_oban_jobs Oban jobs waiting, scheduled, running or retrying, by queue and state\n",
            );
            out.push_str("# TYPE mydia_oban_jobs gauge\n");
            for queue in queues {
                let q_escaped = escape_label(queue);
                for job_state in PENDING_STATES {
                    let count = counts
                        .get(&(queue.to_owned(), job_state))
                        .copied()
                        .unwrap_or(0);
                    let _ = writeln!(
                        out,
                        "mydia_oban_jobs{{queue=\"{q_escaped}\",state=\"{}\"}} {count}",
                        job_state.as_str()
                    );
                }
            }
        }
        Err(error) => {
            tracing::warn!(%error, "metrics measurement oban failed");
        }
    }

    render_job_metrics(&mut out, &jobs.job_metrics());

    Some(out)
}

fn job_labels(queue: &str, worker: &str) -> String {
    format!(
        "queue=\"{}\",worker=\"{}\"",
        escape_label(queue),
        escape_label(worker)
    )
}

/// The two Oban job families (`Mydia.Metrics.Definitions.oban/0`), as
/// `Peep.Prometheus` writes them: a family with no recorded series has no
/// samples, and Peep omits it entirely until one is observed.
fn render_job_metrics(out: &mut String, snapshot: &JobMetricsSnapshot) {
    if !snapshot.durations.is_empty() {
        out.push_str("# HELP mydia_oban_job_duration_milliseconds Oban job duration\n");
        out.push_str("# TYPE mydia_oban_job_duration_milliseconds histogram\n");
        for series in &snapshot.durations {
            let labels = job_labels(&series.queue, &series.worker);
            let mut cumulative = 0u64;
            for (label, count) in JOB_DURATION_BUCKET_LABELS.iter().zip(&series.buckets) {
                cumulative = cumulative.saturating_add(*count);
                let _ = writeln!(
                    out,
                    "mydia_oban_job_duration_milliseconds_bucket{{{labels},le=\"{label}\"}} {cumulative}"
                );
            }
            cumulative = cumulative.saturating_add(series.overflow);
            let _ = writeln!(
                out,
                "mydia_oban_job_duration_milliseconds_bucket{{{labels},le=\"+Inf\"}} {cumulative}"
            );
            let _ = writeln!(
                out,
                "mydia_oban_job_duration_milliseconds_sum{{{labels}}} {}",
                series.sum_ms
            );
            let _ = writeln!(
                out,
                "mydia_oban_job_duration_milliseconds_count{{{labels}}} {}",
                series.count
            );
        }
    }

    if !snapshot.failures.is_empty() {
        out.push_str(
            "# HELP mydia_oban_job_failures_total Oban job attempts that raised or returned an error\n",
        );
        out.push_str("# TYPE mydia_oban_job_failures_total counter\n");
        for series in &snapshot.failures {
            let labels = job_labels(&series.queue, &series.worker);
            let _ = writeln!(
                out,
                "mydia_oban_job_failures_total{{{labels}}} {}",
                series.count
            );
        }
    }
}
