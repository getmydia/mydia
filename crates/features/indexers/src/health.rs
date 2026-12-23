//! In-memory indexer health cache/failure tracking and rate limiting
//! (`Mydia.Indexers.Health`, `Mydia.Indexers.RateLimiter`).
//!
//! Like Elixir, health results (5-minute TTL) and rate limit state live in
//! process memory and reset on restart.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use mydia_core::clock::Clock;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::error::{IndexerError, RateLimitSource};
use crate::model::PausedIndexer;
use crate::service::IndexersService;

/// Health result shape (`Health.health_result/0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerHealth)]
pub struct HealthResult {
    /// `healthy`, `unhealthy`, `unknown`, `disabled`, `degraded` or
    /// `needs_login`.
    pub status: String,
    pub checked_at: Option<DateTime<Utc>>,
    pub details: Value,
    pub error: Option<String>,
}

impl HealthResult {
    pub fn unknown() -> Self {
        Self {
            status: "unknown".to_owned(),
            checked_at: None,
            details: json!({}),
            error: None,
        }
    }

    pub fn disabled() -> Self {
        Self {
            status: "disabled".to_owned(),
            checked_at: None,
            details: json!({}),
            error: None,
        }
    }

    pub fn healthy(details: Value, now: DateTime<Utc>) -> Self {
        Self {
            status: "healthy".to_owned(),
            checked_at: Some(now),
            details,
            error: None,
        }
    }

    pub fn unhealthy(error: impl Into<String>, now: DateTime<Utc>) -> Self {
        Self {
            status: "unhealthy".to_owned(),
            checked_at: Some(now),
            details: json!({}),
            error: Some(error.into()),
        }
    }
}

/// Rate limiter stats (`RateLimiter.get_stats/1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerRateLimitStats)]
pub struct RateLimitStats {
    pub requests_last_minute: i64,
    pub window_start: i64,
    pub current_time: i64,
}

#[derive(Debug, Clone)]
struct CachedHealth {
    result: HealthResult,
    cached_at: DateTime<Utc>,
}

const HEALTH_TTL_SECONDS: i64 = 5 * 60;

#[derive(Debug, Clone)]
struct Cooldown {
    until: DateTime<Utc>,
    level: usize,
}

const COOLDOWN_LADDER_SECONDS: [i64; 7] = [60, 300, 900, 1800, 3600, 10_800, 21_600];
pub(crate) const MAX_RETRY_AFTER_SECONDS: i64 = 24 * 3600;
const RETRY_HINT_MAX_AGE_SECONDS: i64 = 5 * 60;
const COOLDOWN_IDLE_SECONDS: i64 = 24 * 3600;

/// Background indexer health checks run every 3 minutes
/// (`Health.@check_interval`).
pub const INDEXER_HEALTH_CHECK_INTERVAL: StdDuration = StdDuration::from_mins(3);

impl IndexersService {
    /// Starts the immediate boot check and the 3-minute loop
    /// (`Health` init plus the boot `refresh_all_indexers/0`).
    pub fn spawn_health_scheduler(&self) {
        let mut slot = self
            .health_scheduler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_some() {
            return;
        }
        let service = self.clone();
        let handle = tokio::spawn(async move {
            let _ = service.refresh_all_indexers().await;
            let mut interval = tokio::time::interval(INDEXER_HEALTH_CHECK_INTERVAL);
            interval.tick().await;
            loop {
                interval.tick().await;
                let _ = service.refresh_all_indexers().await;
            }
        });
        *slot = Some(handle);
    }

    /// Stops the background indexer health checks.
    pub fn stop_health_scheduler(&self) {
        if let Some(handle) = self
            .health_scheduler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }
}

#[derive(Debug, Default)]
struct HealthInner {
    health: HashMap<String, CachedHealth>,
    failures: HashMap<String, i32>,
}

#[derive(Debug, Default)]
struct RateInner {
    /// (indexer_id, timestamp_millis) search slots.
    search_slots: HashMap<String, Vec<i64>>,
    /// (tracker key, timestamp) daily query slots.
    query_slots: HashMap<String, Vec<i64>>,
    cooldowns: HashMap<String, Cooldown>,
    retry_hints: HashMap<String, (i64, DateTime<Utc>)>,
    last_success: HashMap<String, DateTime<Utc>>,
}

/// Shared in-memory state for health and rate limiting.
#[derive(Clone)]
pub struct RuntimeState {
    clock: Arc<dyn Clock>,
    health: Arc<Mutex<HealthInner>>,
    rate: Arc<Mutex<RateInner>>,
}

impl RuntimeState {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            health: Arc::new(Mutex::new(HealthInner::default())),
            rate: Arc::new(Mutex::new(RateInner::default())),
        }
    }

    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    // ---- Health ----

    pub fn cached_health(&self, id: &str) -> Option<HealthResult> {
        let inner = self
            .health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cached = inner.health.get(id)?;
        (self.now() - cached.cached_at < Duration::seconds(HEALTH_TTL_SECONDS))
            .then(|| cached.result.clone())
    }

    pub fn last_health(&self, id: &str) -> Option<HealthResult> {
        let inner = self
            .health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.health.get(id).map(|c| c.result.clone())
    }

    pub fn cache_health(&self, id: &str, result: &HealthResult) {
        let mut inner = self
            .health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.health.insert(
            id.to_owned(),
            CachedHealth {
                result: result.clone(),
                cached_at: self.now(),
            },
        );
    }

    pub fn failure_count(&self, id: &str) -> i32 {
        let inner = self
            .health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.failures.get(id).copied().unwrap_or(0)
    }

    pub fn track_failure(&self, id: &str, name: &str) -> i32 {
        let mut inner = self
            .health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = inner.failures.entry(id.to_owned()).or_insert(0);
        *count += 1;
        let count = *count;
        if count == 5 || count % 5 == 0 {
            tracing::error!(
                indexer = name,
                consecutive_failures = count,
                "Indexer health check failed repeatedly"
            );
        } else {
            tracing::warn!(
                indexer = name,
                consecutive_failures = count,
                "Indexer health check failed"
            );
        }
        count
    }

    pub fn reset_failures(&self, id: &str) {
        let mut inner = self
            .health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.failures.remove(id);
    }

    pub fn reset_on_success(&self, id: &str) {
        self.reset_failures(id);
    }

    /// Status map for display, reading cache only (`Health.status_map/1`).
    pub fn display_health(&self, id: &str, enabled: bool) -> HealthResult {
        if !enabled {
            return HealthResult::disabled();
        }
        if let Some(until) = self.cooldown_until(id) {
            return self.cooling_result(until);
        }
        self.cached_health(id).unwrap_or_else(HealthResult::unknown)
    }

    pub fn cooling_result(&self, until: DateTime<Utc>) -> HealthResult {
        HealthResult {
            status: "unknown".to_owned(),
            checked_at: None,
            details: json!({ "cooling_until": until }),
            error: Some(format!(
                "Cooling down after HTTP 429 until {}",
                until.format("%H:%M")
            )),
        }
    }

    // ---- Rate limiting ----

    pub fn search_requests_last_minute(&self, id: &str) -> i64 {
        let now_ms = self.now().timestamp_millis();
        let cutoff = now_ms - 60_000;
        let mut inner = self
            .rate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slots = inner.search_slots.entry(id.to_owned()).or_default();
        slots.retain(|t| *t > cutoff);
        slots.len() as i64
    }

    pub fn rate_limit_stats(&self, id: &str) -> RateLimitStats {
        let now_ms = self.now().timestamp_millis();
        let cutoff = now_ms - 60_000;
        let count = {
            let mut inner = self
                .rate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let slots = inner.search_slots.entry(id.to_owned()).or_default();
            slots.retain(|t| *t > cutoff);
            slots.len() as i64
        };
        RateLimitStats {
            requests_last_minute: count,
            window_start: cutoff,
            current_time: now_ms,
        }
    }

    /// Take one per-minute search slot (`RateLimiter.take_search_slot/2`).
    pub fn take_search_slot(&self, id: &str, limit: Option<i32>) -> Result<(), i32> {
        let Some(limit) = limit.filter(|l| *l > 0) else {
            return Ok(());
        };
        let now_ms = self.now().timestamp_millis();
        let cutoff = now_ms - 60_000;
        let mut inner = self
            .rate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slots = inner.search_slots.entry(id.to_owned()).or_default();
        slots.retain(|t| *t > cutoff);
        if slots.len() >= usize::try_from(limit).unwrap_or(usize::MAX) {
            return Err(slots.len() as i32);
        }
        slots.push(now_ms);
        Ok(())
    }

    pub fn cooldown_until(&self, id: &str) -> Option<DateTime<Utc>> {
        let inner = self
            .rate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cooldown = inner.cooldowns.get(id)?;
        (cooldown.until > self.now()).then_some(cooldown.until)
    }

    /// `RateLimiter.note_retry_after/2`.
    pub fn note_retry_after(&self, id: &str, ms: i64) {
        if ms < 0 {
            return;
        }
        // A tracker can ask for a wait that overflows the clock.
        let ms = ms.min(MAX_RETRY_AFTER_SECONDS * 1000);
        let now = self.now();
        let mut inner = self
            .rate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let new_end = now + Duration::milliseconds(ms);
        match inner.retry_hints.get(id).copied() {
            Some((old_ms, old_noted)) => {
                let old_end = old_noted + Duration::milliseconds(old_ms);
                if now - old_noted <= Duration::seconds(RETRY_HINT_MAX_AGE_SECONDS)
                    && old_end > new_end
                {
                    let noted = old_noted.max(now);
                    inner
                        .retry_hints
                        .insert(id.to_owned(), ((old_end - noted).num_milliseconds(), noted));
                } else {
                    inner.retry_hints.insert(id.to_owned(), (ms, now));
                }
            }
            None => {
                inner.retry_hints.insert(id.to_owned(), (ms, now));
            }
        }
    }

    /// `RateLimiter.record_rate_limited/2`.
    pub fn record_rate_limited(&self, id: &str, retry_after_ms: Option<u64>) -> DateTime<Utc> {
        let now = self.now();
        let mut inner = self
            .rate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let hint = inner.retry_hints.remove(id).and_then(|(ms, noted)| {
            (now - noted <= Duration::seconds(RETRY_HINT_MAX_AGE_SECONDS)).then_some(ms)
        });
        let retry_ms = retry_after_ms
            .map(|v| i64::try_from(v).unwrap_or(i64::MAX))
            .or(hint)
            .unwrap_or(0)
            .min(MAX_RETRY_AFTER_SECONDS * 1000);
        let (level, previous_until) = match inner.cooldowns.get(id).cloned() {
            None => (0, None),
            Some(entry) => {
                let level = if entry.until > now {
                    entry.level
                } else if entry.until + Duration::seconds(COOLDOWN_IDLE_SECONDS) < now {
                    0
                } else {
                    (entry.level + 1).min(COOLDOWN_LADDER_SECONDS.len() - 1)
                };
                (level, Some(entry.until))
            }
        };
        let ladder = COOLDOWN_LADDER_SECONDS
            .get(level)
            .copied()
            .unwrap_or(COOLDOWN_LADDER_SECONDS[0])
            * 1000;
        let wait = ladder.max(retry_ms);
        let candidate = now + Duration::milliseconds(wait);
        let until = previous_until.map_or(candidate, |previous| previous.max(candidate));
        inner
            .cooldowns
            .insert(id.to_owned(), Cooldown { until, level });
        until
    }

    pub fn record_success(&self, id: &str) {
        let mut inner = self
            .rate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.cooldowns.remove(id);
        inner.retry_hints.remove(id);
        inner.last_success.insert(id.to_owned(), self.now());
    }

    pub fn last_success_at(&self, id: &str) -> Option<DateTime<Utc>> {
        let inner = self
            .rate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.last_success.get(id).copied()
    }

    /// Rolling-window reservation for a tracker's daily query cap.
    pub fn reserve_tracker_query(&self, key: &str, limit: i32) -> Result<(), i32> {
        if limit <= 0 {
            return Ok(());
        }
        let now = self.now().timestamp_millis();
        let cutoff = now - 24 * 3600 * 1000;
        let mut inner = self
            .rate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slots = inner.query_slots.entry(key.to_owned()).or_default();
        slots.retain(|t| *t > cutoff);
        if slots.len() >= usize::try_from(limit).unwrap_or(usize::MAX) {
            return Err(slots.len() as i32);
        }
        slots.push(now);
        Ok(())
    }

    /// `SearchGate.check_cooldown/2` / `take_search_slot/3`.
    pub fn gate(&self, id: &str, name: &str, rate_limit: Option<i32>) -> Result<(), IndexerError> {
        if let Some(until) = self.cooldown_until(id) {
            let clock = until.format("%H:%M");
            tracing::info!(indexer = name, until = %clock, "Skipping: cooling down after HTTP 429");
            return Err(IndexerError::rate_limited(
                format!("Cooling down after HTTP 429 until {clock}"),
                None,
                Some(RateLimitSource::Cooldown),
                Some(until),
            ));
        }
        if let Some(limit) = rate_limit.filter(|l| *l > 0)
            && let Err(_) = self.take_search_slot(id, Some(limit))
        {
            let reason = format!("Mydia's limit of {limit} searches/minute reached");
            tracing::info!(indexer = name, %reason, "Skipping");
            return Err(IndexerError::rate_limited(
                reason,
                Some(60_000),
                Some(RateLimitSource::LocalLimit),
                None,
            ));
        }
        Ok(())
    }

    /// `SearchGate.record_outcome/3`.
    pub fn record_outcome<T>(
        &self,
        id: &str,
        name: &str,
        result: Result<T, IndexerError>,
    ) -> Result<T, IndexerError> {
        match result {
            Ok(value) => {
                self.record_success(id);
                Ok(value)
            }
            Err(IndexerError::RateLimited {
                message: _,
                retry_after,
                origin: None,
                ..
            }) => {
                let until = self.record_rate_limited(id, retry_after);
                let clock = until.format("%H:%M");
                tracing::warn!(indexer = name, "answered HTTP 429; pausing until {clock}");
                Err(IndexerError::rate_limited(
                    format!("Tracker answered HTTP 429; paused until {clock}"),
                    retry_after,
                    Some(RateLimitSource::Tracker),
                    Some(until),
                ))
            }
            Err(error) => Err(error),
        }
    }

    /// Tag an untagged rate limit as tracker-originated (Prowlarr).
    pub fn tag_tracker_rate_limit<T>(result: Result<T, IndexerError>) -> Result<T, IndexerError> {
        match result {
            Err(IndexerError::RateLimited {
                message,
                retry_after,
                origin: None,
                until,
            }) => Err(IndexerError::rate_limited(
                message,
                retry_after,
                Some(RateLimitSource::Tracker),
                until,
            )),
            other => other,
        }
    }
}

/// Merge Prowlarr paused indexers into health details (`Health.do_health_check/1`).
pub fn health_details(
    info: &super::adapters::ConnectionInfo,
    capabilities: Option<&super::adapters::Capabilities>,
    paused: &[PausedIndexer],
) -> Value {
    let mut details = serde_json::to_value(info).unwrap_or_else(|_| json!({}));
    if let Some(object) = details.as_object_mut() {
        if let Some(capabilities) = capabilities {
            object.insert(
                "capabilities".to_owned(),
                serde_json::to_value(capabilities).unwrap_or_else(|_| json!({})),
            );
        }
        object.insert(
            "paused_indexers".to_owned(),
            serde_json::to_value(paused).unwrap_or_else(|_| json!([])),
        );
    }
    details
}

/// `IndexerController` error for cooling health: formatted helper used by
/// display. Kept here so tests can assert the exact wording.
pub fn format_clock(at: DateTime<Utc>) -> String {
    at.format("%H:%M").to_string()
}

#[async_trait::async_trait]
impl mydia_system::hooks::IndexerHealthSource for IndexersService {
    async fn statuses(&self) -> Result<Vec<String>, String> {
        let mut statuses = Vec::new();
        for record in self.list_indexers().await.map_err(|e| e.to_string())? {
            statuses.push(
                self.runtime()
                    .display_health(&record.id, record.enabled)
                    .status,
            );
        }
        if self.cardigann_enabled() {
            let definitions = self
                .definitions()
                .enabled_definitions()
                .await
                .map_err(|e| e.to_string())?;
            for definition in definitions {
                let status = match definition.health_status.as_deref() {
                    Some("healthy" | "degraded") => "healthy",
                    Some("unhealthy" | "needs_login") => "unhealthy",
                    _ => "unknown",
                };
                statuses.push(status.to_owned());
            }
        }
        Ok(statuses)
    }
}
