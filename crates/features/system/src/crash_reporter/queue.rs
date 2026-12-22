//! `Mydia.CrashReporter.Queue`: the in-memory queue of sanitized reports
//! waiting for the relay, with exponential backoff, a retry cap and a maximum
//! age.
//!
//! Defaults match Elixir's `config :mydia, Mydia.CrashReporter.Queue`: initial
//! retry delay 60 s, max delay 480 s, 10 retries, 24 h max retry duration,
//! and a 30 s background sweep. A 400 or 413 from the relay discards the
//! report at once; successful delivery removes it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use rand::RngCore as _;
use serde::Serialize;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::CrashReport;
use super::sender::{self, SendError};

/// Retry behavior (`config :mydia, Mydia.CrashReporter.Queue`).
#[derive(Debug, Clone, Copy)]
pub struct QueueConfig {
    pub initial_retry_delay: Duration,
    pub max_retry_delay: Duration,
    pub max_retries: u32,
    pub max_retry_duration: Duration,
    pub process_interval: Duration,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            initial_retry_delay: Duration::from_mins(1),
            max_retry_delay: Duration::from_mins(8),
            max_retries: 10,
            max_retry_duration: Duration::from_hours(24),
            process_interval: Duration::from_secs(30),
        }
    }
}

/// One queued report and its retry bookkeeping.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QueuedReport {
    pub id: String,
    pub report: CrashReport,
    pub retries: u32,
    pub enqueued_at: DateTime<Utc>,
    pub last_attempt_at: Option<DateTime<Utc>>,
    pub next_retry_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct Entry {
    id: String,
    report: CrashReport,
    retries: u32,
    enqueued_at: DateTime<Utc>,
    last_attempt_at: Option<DateTime<Utc>>,
    next_retry_at: DateTime<Utc>,
}

impl Entry {
    fn view(&self) -> QueuedReport {
        QueuedReport {
            id: self.id.clone(),
            report: self.report.clone(),
            retries: self.retries,
            enqueued_at: self.enqueued_at,
            last_attempt_at: self.last_attempt_at,
            next_retry_at: self.next_retry_at,
        }
    }
}

struct Inner {
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    queue_config: QueueConfig,
    entries: Mutex<HashMap<String, Entry>>,
    processing: tokio::sync::Mutex<()>,
    wake: Notify,
    worker: Mutex<Option<JoinHandle<()>>>,
}

/// The running queue; cheap to clone through its `Arc`.
#[derive(Clone)]
pub struct Queue {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Queue {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("Queue")
            .field("queued", &self.count())
            .finish_non_exhaustive()
    }
}

impl Queue {
    pub fn new(config: ConfigHandle, clock: Arc<dyn Clock>, queue_config: QueueConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                clock,
                queue_config,
                entries: Mutex::new(HashMap::new()),
                processing: tokio::sync::Mutex::new(()),
                wake: Notify::new(),
                worker: Mutex::new(None),
            }),
        }
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.inner
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// `Queue.enqueue/1`: adds a report and wakes the worker to send it now.
    pub fn enqueue(&self, report: CrashReport) {
        let now = self.inner.clock.now();
        let entry = Entry {
            id: generate_id(now),
            report,
            retries: 0,
            enqueued_at: now,
            last_attempt_at: None,
            next_retry_at: now,
        };
        self.entries().insert(entry.id.clone(), entry);
        self.inner.wake.notify_one();
    }

    /// `Queue.count/0`.
    pub fn count(&self) -> u64 {
        self.entries().len() as u64
    }

    /// `Queue.list_all/0`, oldest first.
    pub fn list_all(&self) -> Vec<QueuedReport> {
        let mut entries: Vec<Entry> = self.entries().values().cloned().collect();
        entries.sort_by(|a, b| {
            a.enqueued_at
                .cmp(&b.enqueued_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        entries.iter().map(Entry::view).collect()
    }

    /// `Queue.clear_all/0`.
    pub fn clear_all(&self) {
        self.entries().clear();
    }

    /// Starts the 30-second sweep and enqueue-triggered background worker.
    pub fn start(&self) {
        let mut slot = self
            .inner
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if slot.is_some() {
            return;
        }
        let this = self.clone();
        *slot = Some(tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = tokio::time::sleep(this.inner.queue_config.process_interval) => {}
                    () = this.inner.wake.notified() => {}
                }
                this.process_all().await;
            }
        }));
    }

    /// Stops the background worker.
    pub fn stop(&self) {
        if let Some(handle) = self
            .inner
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }

    /// `Queue.process_all/0`: attempts every due report once, oldest first.
    pub async fn process_all(&self) {
        let _guard = self.inner.processing.lock().await;
        let mut due: Vec<Entry> = self.entries().values().cloned().collect();
        due.sort_by(|a, b| {
            a.enqueued_at
                .cmp(&b.enqueued_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        for entry in due {
            let now = self.inner.clock.now();
            if !should_retry(&entry, now, &self.inner.queue_config) {
                continue;
            }
            let config = self.inner.config.current();
            match sender::send_report(&config, &entry.report).await {
                Ok(id) => {
                    self.entries().remove(&entry.id);
                    tracing::debug!(report_id = %entry.id, sent_id = %id, "Crash report sent successfully");
                }
                Err(SendError::ValidationError(response)) => {
                    self.entries().remove(&entry.id);
                    tracing::warn!(
                        report_id = %entry.id,
                        error_type = %entry.report.error_type,
                        response = ?response,
                        "Crash report rejected by the relay, discarding"
                    );
                }
                Err(reason) => {
                    let now = self.inner.clock.now();
                    let retries = entry.retries + 1;
                    let delay = retry_delay(&self.inner.queue_config, retries);
                    let next_retry_at = now + to_delta(delay);
                    let max_retries = self.inner.queue_config.max_retries;
                    let max_duration = to_delta(self.inner.queue_config.max_retry_duration);
                    if retries >= max_retries {
                        self.entries().remove(&entry.id);
                        tracing::warn!(
                            report_id = %entry.id,
                            max_retries,
                            reason = %reason,
                            "Crash report failed after max attempts, discarding"
                        );
                    } else if now - entry.enqueued_at >= max_duration {
                        self.entries().remove(&entry.id);
                        tracing::warn!(
                            report_id = %entry.id,
                            reason = %reason,
                            "Crash report exceeded max retry duration, discarding"
                        );
                    } else {
                        let mut entries = self.entries();
                        if let Some(current) = entries.get_mut(&entry.id) {
                            current.retries = retries;
                            current.last_attempt_at = Some(now);
                            current.next_retry_at = next_retry_at;
                        }
                        tracing::debug!(
                            report_id = %entry.id,
                            retries,
                            delay_seconds = delay.as_secs(),
                            reason = %reason,
                            "Crash report failed, will retry"
                        );
                    }
                }
            }
        }
    }
}

/// `should_retry?/1`: not past the retry cap or max age, and its next attempt
/// is due.
fn should_retry(entry: &Entry, now: DateTime<Utc>, config: &QueueConfig) -> bool {
    if entry.retries >= config.max_retries {
        return false;
    }
    if now - entry.enqueued_at >= to_delta(config.max_retry_duration) {
        return false;
    }
    now >= entry.next_retry_at
}

/// `retry_delay/1`: `initial * 2^retries` milliseconds, capped at
/// `max_retry_delay`.
pub fn retry_delay(config: &QueueConfig, retries: u32) -> Duration {
    let factor = 2_u128.saturating_pow(retries.min(31));
    let initial = config.initial_retry_delay.as_millis();
    let max = config.max_retry_delay.as_millis();
    let millis = initial.saturating_mul(factor).min(max);
    Duration::from_millis(u64::try_from(millis).unwrap_or(u64::MAX))
}

fn to_delta(duration: Duration) -> TimeDelta {
    TimeDelta::seconds(i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
}

/// `generate_id/0`: timestamp and 8 random bytes, as lowercase hex.
fn generate_id(now: DateTime<Utc>) -> String {
    use std::fmt::Write as _;

    let mut bytes = [0_u8; 8];
    rand::rng().fill_bytes(&mut bytes);
    let mut random = String::with_capacity(16);
    for byte in bytes {
        let _ = write!(random, "{byte:02x}");
    }
    format!("{}-{random}", now.timestamp_millis())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;

    #[test]
    fn retry_delays_double_and_cap_at_max() {
        let config = QueueConfig::default();
        let seconds = |retries| retry_delay(&config, retries).as_secs();
        assert_eq!(seconds(0), 60);
        assert_eq!(seconds(1), 120);
        assert_eq!(seconds(2), 240);
        assert_eq!(seconds(3), 480);
        assert_eq!(seconds(4), 480);
    }

    #[test]
    fn generated_ids_are_unique() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let ids: std::collections::HashSet<_> = (0..20).map(|_| generate_id(now)).collect();
        assert_eq!(ids.len(), 20);
    }
}
