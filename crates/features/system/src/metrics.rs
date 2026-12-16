//! Prometheus scrape endpoint (`Mydia.Metrics` and `MydiaWeb.MetricsController`).
//!
//! Off unless `MYDIA_METRICS_ENABLED` is truthy (`true`, `1`, `yes`, `on`) and
//! `MYDIA_CLI_MODE` is not `"true"`.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use mydia_config::Config;
use mydia_http::AppState;
use mydia_jobs::{Jobs, PENDING_STATES, QUEUES};

use crate::status;

/// Whether `GET /metrics` is enabled (`Mydia.Metrics.enabled?/0`).
pub fn is_enabled(config: &Config) -> bool {
    let cli_mode = config
        .env_with_prefix("MYDIA_CLI_MODE")
        .get("MYDIA_CLI_MODE")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
    if cli_mode {
        return false;
    }
    config
        .env_with_prefix("MYDIA_METRICS_ENABLED")
        .get("MYDIA_METRICS_ENABLED")
        .is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "true" | "1" | "yes" | "on"
            )
        })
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
// `mydia_build_info`, `mydia_vm_memory_bytes` (VmRSS as `kind="total"`), and
// `mydia_oban_jobs` (from `mydia_jobs::Jobs`) directly; HTTP, library,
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
        escape_label(env!("CARGO_PKG_VERSION"))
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

    Some(out)
}
