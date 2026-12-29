//! Prometheus scrape endpoint (`Mydia.Metrics` and `MydiaWeb.MetricsController`).
//!
//! Off unless `MYDIA_METRICS_ENABLED` is exactly `true`, `1`, `yes` or `on`
//! (untrimmed and case-sensitive, as `config/runtime.exs`) and
//! `MYDIA_CLI_MODE` is not exactly `"true"`.

use std::collections::BTreeSet;
use std::fmt::{Display, Write as _};
use std::sync::Arc;

use mydia_config::Config;
use mydia_core::metrics::Histogram;
use mydia_http::AppState;
use mydia_http::metrics::HttpMetrics;
use mydia_jobs::{JobMetricsSnapshot, Jobs, PENDING_STATES, QUEUES};

use crate::hooks::{
    DownloadMetricsSource, IndexerCallMetrics, IndexerMetricsSource, LibraryMetricsSource,
    StreamingMetricsSource,
};
use crate::status;

/// The states of `mydia_library_episodes`, all exported even when zero.
const EPISODE_STATES: [&str; 4] = ["downloaded", "missing", "upcoming", "tba"];

/// The `le` labels of [`mydia_http::metrics::HttpHistogram`]'s buckets, in
/// the spelling of [`JOB_DURATION_BUCKET_LABELS`].
const HTTP_DURATION_BUCKET_LABELS: [&str; 10] = [
    "5.0", "10.0", "25.0", "50.0", "100.0", "250.0", "500.0", "1.0e3", "5.0e3", "3.0e4",
];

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
/// Gauges are computed for each scrape. A family whose source is missing or
/// fails is left out, and as with Peep, so is one with no recorded series.
pub async fn export(state: &AppState) -> Option<String> {
    if !is_enabled(&state.config.current()) {
        return None;
    }

    let mut out = String::new();
    process(&mut out);
    if let Some(http) = state.services.get::<HttpMetrics>() {
        requests(&mut out, &http);
    }
    jobs(&mut out, state).await;
    if let Some(source) = state.services.get::<dyn LibraryMetricsSource>() {
        library(&mut out, &*source).await;
    }
    if let Some(source) = state.services.get::<dyn DownloadMetricsSource>() {
        downloads(&mut out, &*source).await;
    }
    if let Some(source) = state.services.get::<dyn StreamingMetricsSource>() {
        streaming(&mut out, &*source).await;
    }
    if let Some(source) = state.services.get::<dyn IndexerMetricsSource>() {
        indexers(&mut out, &source.indexer_calls());
    }
    Some(out)
}

/// `name="value",...` in the given order (Peep's is alphabetical).
fn labels(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{name}=\"{}\"", escape_label(value)))
        .collect::<Vec<_>>()
        .join(",")
}

fn header(out: &mut String, name: &str, kind: &str, help: &str) {
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}");
}

/// One `gauge` or `counter` family; nothing without samples.
fn family<V: Display>(
    out: &mut String,
    name: &str,
    kind: &str,
    help: &str,
    samples: impl IntoIterator<Item = (String, V)>,
) {
    let mut samples = samples.into_iter().peekable();
    if samples.peek().is_none() {
        return;
    }
    header(out, name, kind, help);
    for (labels, value) in samples {
        let _ = if labels.is_empty() {
            writeln!(out, "{name} {value}")
        } else {
            writeln!(out, "{name}{{{labels}}} {value}")
        };
    }
}

/// One `histogram` family; nothing without series.
fn histogram<'a, const N: usize>(
    out: &mut String,
    name: &str,
    help: &str,
    bucket_labels: &[&str; N],
    series: impl IntoIterator<Item = (String, &'a Histogram<N>)>,
) {
    let mut series = series.into_iter().peekable();
    if series.peek().is_none() {
        return;
    }
    header(out, name, "histogram", help);
    for (labels, histogram) in series {
        let mut cumulative = 0u64;
        for (le, count) in bucket_labels.iter().zip(&histogram.buckets) {
            cumulative = cumulative.saturating_add(*count);
            let _ = writeln!(out, "{name}_bucket{{{labels},le=\"{le}\"}} {cumulative}");
        }
        let _ = writeln!(
            out,
            "{name}_bucket{{{labels},le=\"+Inf\"}} {count}\n\
             {name}_sum{{{labels}}} {sum}\n\
             {name}_count{{{labels}}} {count}",
            count = histogram.count,
            sum = histogram.sum_ms,
        );
    }
}

/// The VM family. The BEAM's run queue and process count, and its memory
/// kinds other than `total`, have no counterpart in this process.
fn process(out: &mut String) {
    family(
        out,
        "mydia_vm_memory_bytes",
        "gauge",
        "Process resident memory in bytes",
        status::memory_used_bytes().map(|rss| (labels(&[("kind", "total")]), rss)),
    );
    family(
        out,
        "mydia_uptime_seconds",
        "gauge",
        "Seconds since the node started",
        [(String::new(), status::uptime_seconds())],
    );
    family(
        out,
        "mydia_build_info",
        "gauge",
        "Always 1; the version is the label",
        [(
            labels(&[("version", &crate::compat::server_version())]),
            1u8,
        )],
    );
}

fn requests(out: &mut String, http: &HttpMetrics) {
    let series = http.snapshot();
    histogram(
        out,
        "mydia_http_request_duration_milliseconds",
        "HTTP request duration by route pattern",
        &HTTP_DURATION_BUCKET_LABELS,
        series.iter().map(|(l, histogram)| {
            let labels = labels(&[
                ("method", l.method),
                ("route", &l.route),
                ("status_class", l.status_class),
            ]);
            (labels, histogram)
        }),
    );
}

async fn jobs(out: &mut String, state: &AppState) {
    let jobs = state
        .services
        .get::<Jobs>()
        .unwrap_or_else(|| Arc::new(Jobs::new(state.db.clone(), state.clock.clone())));
    match jobs.pending_by_queue_and_state().await {
        Ok(counts) => {
            let mut queues: BTreeSet<&str> = QUEUES.iter().map(|(q, _)| *q).collect();
            queues.extend(counts.keys().map(|(q, _)| q.as_str()));
            let samples = queues.into_iter().flat_map(|queue| {
                let counts = &counts;
                PENDING_STATES.into_iter().map(move |job_state| {
                    let count = counts.get(&(queue.to_owned(), job_state));
                    (
                        labels(&[("queue", queue), ("state", job_state.as_str())]),
                        count.copied().unwrap_or(0),
                    )
                })
            });
            family(
                out,
                "mydia_oban_jobs",
                "gauge",
                "Oban jobs waiting, scheduled, running or retrying, by queue and state",
                samples,
            );
        }
        Err(error) => tracing::warn!(%error, "metrics measurement oban failed"),
    }
    job_attempts(out, &jobs.job_metrics());
}

fn job_attempts(out: &mut String, snapshot: &JobMetricsSnapshot) {
    let job_labels = |queue: &str, worker: &str| labels(&[("queue", queue), ("worker", worker)]);
    histogram(
        out,
        "mydia_oban_job_duration_milliseconds",
        "Oban job duration",
        &JOB_DURATION_BUCKET_LABELS,
        snapshot
            .durations
            .iter()
            .map(|s| (job_labels(&s.queue, &s.worker), &s.histogram)),
    );
    family(
        out,
        "mydia_oban_job_failures_total",
        "counter",
        "Oban job attempts that raised or returned an error",
        snapshot
            .failures
            .iter()
            .map(|s| (job_labels(&s.queue, &s.worker), s.count)),
    );
}

async fn library(out: &mut String, source: &dyn LibraryMetricsSource) {
    let metrics = match source.library_metrics().await {
        Ok(metrics) => metrics,
        Err(error) => {
            tracing::warn!(%error, "metrics measurement library failed");
            return;
        }
    };
    family(
        out,
        "mydia_library_items",
        "gauge",
        "Movies and shows in the library",
        [("movie", metrics.movies), ("tv_show", metrics.tv_shows)]
            .map(|(kind, count)| (labels(&[("type", kind)]), count)),
    );
    let episodes = EPISODE_STATES.iter().flat_map(|state| {
        [true, false].map(|monitored| {
            let count = metrics.episodes.get(&((*state).to_owned(), monitored));
            (
                labels(&[("monitored", &monitored.to_string()), ("state", state)]),
                count.copied().unwrap_or(0),
            )
        })
    });
    family(
        out,
        "mydia_library_episodes",
        "gauge",
        "Episodes by availability",
        episodes,
    );
    family(
        out,
        "mydia_library_media_files",
        "gauge",
        "Media files, excluding trash",
        [(String::new(), metrics.media_files)],
    );
    family(
        out,
        "mydia_library_size_bytes",
        "gauge",
        "Bytes of media, excluding trash",
        [(String::new(), metrics.size_bytes)],
    );
}

async fn downloads(out: &mut String, source: &dyn DownloadMetricsSource) {
    match source.download_counts().await {
        Ok(counts) => family(
            out,
            "mydia_downloads",
            "gauge",
            "Downloads by derived state",
            [
                ("active", counts.active),
                ("failed", counts.failed),
                ("awaiting_import", counts.awaiting_import),
            ]
            .map(|(state, count)| (labels(&[("state", state)]), count)),
        ),
        Err(error) => tracing::warn!(%error, "metrics measurement downloads failed"),
    }
    match source.clients_up().await {
        Ok(clients) => family(
            out,
            "mydia_download_client_up",
            "gauge",
            "1 when the client's last health check passed",
            clients
                .iter()
                .map(|(name, up)| (labels(&[("client", name)]), u8::from(*up))),
        ),
        Err(error) => tracing::warn!(%error, "metrics measurement download_clients failed"),
    }
}

async fn streaming(out: &mut String, source: &dyn StreamingMetricsSource) {
    let counts = source.session_counts().await;
    family(
        out,
        "mydia_hls_sessions",
        "gauge",
        "Running HLS sessions",
        [
            ("copy", counts.hls_copy),
            ("transcode", counts.hls_transcode),
        ]
        .map(|(mode, count)| (labels(&[("mode", mode)]), count)),
    );
    family(
        out,
        "mydia_direct_play_sessions",
        "gauge",
        "Running direct-play and remux sessions",
        [("direct", counts.direct), ("remux", counts.remux)]
            .map(|(kind, count)| (labels(&[("kind", kind)]), count)),
    );
}

fn indexers(out: &mut String, calls: &IndexerCallMetrics) {
    family(
        out,
        "mydia_indexer_search_total",
        "counter",
        "Indexer calls by indexer, engine, kind and outcome",
        calls.totals.iter().map(|((l, outcome), count)| {
            let labels = labels(&[
                ("engine", &l.engine),
                ("indexer_name", &l.indexer_name),
                ("kind", &l.kind),
                ("outcome", outcome),
            ]);
            (labels, count)
        }),
    );
    histogram(
        out,
        "mydia_indexer_search_duration_milliseconds",
        "Indexer call duration, failures included",
        &JOB_DURATION_BUCKET_LABELS,
        calls.durations.iter().map(|(l, histogram)| {
            let labels = labels(&[
                ("engine", &l.engine),
                ("indexer_name", &l.indexer_name),
                ("kind", &l.kind),
            ]);
            (labels, histogram)
        }),
    );
}
