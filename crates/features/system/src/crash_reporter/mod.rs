//! `Mydia.CrashReporter`: privacy-focused crash reporting.
//!
//! Every error lives locally in `ErrorTracker` (the kernel `ErrorReporter`
//! hook's `SystemErrorReporter`) regardless of this setting. When the operator
//! opts in (`crash_reporting.enabled`, or `CRASH_REPORTING_ENABLED` with the
//! stored row winning), sanitized reports are queued and posted to the
//! metadata relay's `POST /crashes/report` at `<METADATA_RELAY_URL>` (default
//! `https://relay.mydia.dev`), with the same payload fields, sanitization,
//! throttle, retry queue and status handling as Elixir.
//!
//! The local `ErrorTracker` write happens in [`crate::errors::SystemErrorReporter`];
//! this module owns the relay half. Automatic capture is the kernel
//! `ErrorReporter` feed and HTTP `500` responses.

pub mod queue;
pub mod sanitizer;
pub mod sender;
pub mod throttle;

use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_config::{Config, ConfigHandle};
use mydia_core::clock::Clock;
use mydia_core::error_report::ErrorReport;
use mydia_db::Db;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::settings::CRASH_REPORTING_ENABLED;
use queue::{Queue, QueueConfig};
use throttle::Throttle;

/// `Mydia.Metadata.metadata_relay_url/0`'s default.
pub const DEFAULT_RELAY_URL: &str = "https://relay.mydia.dev";

/// `Mydia.CrashReporter.Queue`'s config `:environment` fallback (Elixir reads
/// `Application.get_env(:mydia, :environment, "unknown")`; no port config sets
/// it either).
const ENVIRONMENT: &str = "unknown";

/// One report as the relay receives it (`build_report/3`, after sanitization).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CrashReport {
    pub error_type: String,
    pub error_message: String,
    pub stacktrace: Vec<StackEntry>,
    pub version: String,
    // SIMPLIFIED(crash-reporter): the server port has no BEAM runtime, so
    // Elixir's `System.version()` and `System.otp_release()` values are blank;
    // the relay ignores both keys.
    pub elixir_version: String,
    pub otp_version: String,
    pub environment: String,
    pub occurred_at: String,
    pub metadata: Map<String, Value>,
}

/// One formatted stack frame (`format_stacktrace/1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StackEntry {
    pub module: String,
    /// `function/arity`.
    pub function: String,
    pub file: Option<String>,
    pub line: Option<u32>,
}

impl CrashReport {
    /// Builds the report for `error` at `occurred_at`, before sanitization.
    #[must_use]
    pub fn from_error_report(error: &ErrorReport, occurred_at: DateTime<Utc>) -> Self {
        Self {
            error_type: error.kind.clone(),
            error_message: error.reason.clone(),
            stacktrace: error
                .stacktrace
                .iter()
                .map(|frame| StackEntry {
                    module: frame.module.clone(),
                    function: format!("{}/{}", frame.function, frame.arity),
                    file: (!frame.file.is_empty()).then(|| frame.file.clone()),
                    line: frame.line,
                })
                .collect(),
            version: crate::compat::release_version().to_owned(),
            elixir_version: String::new(),
            otp_version: String::new(),
            environment: ENVIRONMENT.to_owned(),
            occurred_at: occurred_at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
            metadata: error.context.clone(),
        }
    }
}

/// Statistics for the admin settings page (`CrashReporter.stats/0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CrashStats {
    pub enabled: bool,
    pub queued_reports: u64,
    pub tracked_errors: u64,
    pub metadata_relay_url: String,
}

/// `CrashReporter.enabled?/0`: the stored `crash_reporting.enabled` row wins
/// over `CRASH_REPORTING_ENABLED` (`SettingDef::db_over_env`), default off.
#[must_use]
pub fn enabled(config: &Config) -> bool {
    config
        .typed(&CRASH_REPORTING_ENABLED)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

/// `Mydia.Metadata.metadata_relay_url/0`: `METADATA_RELAY_URL`, else
/// [`DEFAULT_RELAY_URL`]. An explicitly empty variable stays empty, which the
/// sender reports as not configured rather than posting anywhere.
#[must_use]
pub fn metadata_relay_url(config: &Config) -> String {
    match config.env_value("METADATA_RELAY_URL") {
        Some(value) => value.trim().trim_end_matches('/').to_owned(),
        None => DEFAULT_RELAY_URL.to_owned(),
    }
}

/// `<relay>/crashes/report`, or `None` when the relay URL is empty.
#[must_use]
pub fn crash_report_url(config: &Config) -> Option<String> {
    let base = metadata_relay_url(config);
    (!base.is_empty()).then(|| format!("{base}/crashes/report"))
}

/// The crash reporter service: relay forwarding gated by the crash reporting
/// setting, with the shared queue and throttle.
#[derive(Clone)]
pub struct CrashReporter {
    inner: Arc<Inner>,
}

struct Inner {
    config: ConfigHandle,
    db: Db,
    clock: Arc<dyn Clock>,
    queue: Queue,
    throttle: Throttle,
}

impl CrashReporter {
    pub fn new(config: ConfigHandle, db: Db, clock: Arc<dyn Clock>) -> Self {
        Self::with_queue_config(config, db, clock, QueueConfig::default())
    }

    pub fn with_queue_config(
        config: ConfigHandle,
        db: Db,
        clock: Arc<dyn Clock>,
        queue_config: QueueConfig,
    ) -> Self {
        let queue = Queue::new(config.clone(), Arc::clone(&clock), queue_config);
        Self {
            inner: Arc::new(Inner {
                config,
                db,
                clock,
                queue,
                throttle: Throttle::default_limits(),
            }),
        }
    }

    #[must_use]
    pub fn enabled(&self) -> bool {
        enabled(&self.inner.config.current())
    }

    #[must_use]
    pub fn metadata_relay_url(&self) -> String {
        metadata_relay_url(&self.inner.config.current())
    }

    /// `CrashReporter.report/3`'s relay half: when enabled, builds, sanitizes
    /// and queues the report for the relay. The local error tracker is
    /// written by [`crate::errors::SystemErrorReporter`].
    pub fn report(&self, error: &ErrorReport) {
        if !self.enabled() {
            return;
        }
        let report = CrashReport::from_error_report(error, self.inner.clock.now());
        let sanitized = sanitizer::sanitize(report);
        self.inner.queue.enqueue(sanitized);
    }

    /// The automatic crash event path (`TowerReporter.report_event/1`): caps
    /// crash storms at the throttle before reporting.
    // SIMPLIFIED(crash-reporter): Tower's global Phoenix/Bandit/Oban/OTP
    // handler is not ported; the port's `ErrorReporter` feed and HTTP 500
    // middleware call this instead.
    pub fn report_event(&self, error: &ErrorReport) {
        if !self.inner.throttle.allow() {
            tracing::debug!(error_type = %error.kind, "Crash report dropped by throttle");
            return;
        }
        self.report(error);
    }

    /// `CrashReporter.submit_manual_report/3`: sends at once even when
    /// automatic crash reporting is disabled, returning the relay's report id.
    pub async fn submit_manual_report(
        &self,
        error: &ErrorReport,
    ) -> Result<String, sender::SendError> {
        let report = CrashReport::from_error_report(error, self.inner.clock.now());
        let sanitized = sanitizer::sanitize(report);
        sender::send_report(&self.inner.config.current(), &sanitized).await
    }

    /// `CrashReporter.stats/0`. `tracked_errors` is the local
    /// `error_tracker_errors` row count, not reports sent to the relay.
    pub async fn stats(&self) -> CrashStats {
        use sea_orm::{EntityTrait as _, PaginatorTrait as _};

        let tracked_errors = crate::entities::error_tracker_errors::Entity::find()
            .count(self.inner.db.conn())
            .await
            .unwrap_or(0);
        CrashStats {
            enabled: self.enabled(),
            queued_reports: self.queued_reports(),
            tracked_errors,
            metadata_relay_url: self.metadata_relay_url(),
        }
    }

    /// `CrashReporter.list_queued_reports/0`.
    #[must_use]
    pub fn list_queued_reports(&self) -> Vec<queue::QueuedReport> {
        self.inner.queue.list_all()
    }

    /// `CrashReporter.clear_queue/0`.
    pub fn clear_queue(&self) {
        self.inner.queue.clear_all();
    }

    #[must_use]
    pub fn queued_reports(&self) -> u64 {
        self.inner.queue.count()
    }

    /// Sends every due queued report now (`Queue.process_all/0`, used by
    /// tests and the background worker).
    pub async fn process_all(&self) {
        self.inner.queue.process_all().await;
    }

    pub fn start_queue(&self) {
        self.inner.queue.start();
    }

    pub fn stop_queue(&self) {
        self.inner.queue.stop();
    }
}
