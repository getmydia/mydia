//! Plugin runtime abstraction and single-flight invocation locking.
//!
//! Elixir runs each plugin in a Wasmex component pool (`Mydia.Plugins.Host`,
//! one fresh component instance per invocation, memory-limited, wall-clock
//! timeout, single-flight per `{slug, instance_id}`). This module keeps the
//! same call-shaped boundary for the rest of the slice:
//!
//! * [`GuestRuntime`] is the engine seam. A `wasmtime`-backed component host
//!   implements it against `crates/shared/mydia_plugin_sdk/wit/plugin.wit`.
//! * [`PluginRuntime`] owns the descriptor-independent bookkeeping around it:
//!   which plugins are running, the detected contract version, single-flight
//!   locks and the host start/end log markers.
//!
//! The default engine is [`crate::wasm_runtime::WasmtimeRuntime`]; a test
//! double implements [`GuestRuntime`] for service tests that script guest
//! results.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_events::EventBus;
use serde_json::{Map, Value};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use uuid::Uuid;

use crate::error::PluginError;
use crate::events::LogAdded;
use crate::logs::{self, NewLog};

/// The plugin contract version a guest was built against (the WIT package
/// version). Newest first, as Elixir's `Host.@contracts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ContractVersion {
    V10,
    V11,
    V12,
    V13,
    V14,
    V15,
    V16,
    V17,
    V18,
}

impl ContractVersion {
    /// The version string (`1.8.0`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V10 => "1.0.0",
            Self::V11 => "1.1.0",
            Self::V12 => "1.2.0",
            Self::V13 => "1.3.0",
            Self::V14 => "1.4.0",
            Self::V15 => "1.5.0",
            Self::V16 => "1.6.0",
            Self::V17 => "1.7.0",
            Self::V18 => "1.8.0",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "1.0.0" => Some(Self::V10),
            "1.1.0" => Some(Self::V11),
            "1.2.0" => Some(Self::V12),
            "1.3.0" => Some(Self::V13),
            "1.4.0" => Some(Self::V14),
            "1.5.0" => Some(Self::V15),
            "1.6.0" => Some(Self::V16),
            "1.7.0" => Some(Self::V17),
            "1.8.0" => Some(Self::V18),
            _ => None,
        }
    }

    /// True when the guest exports the typed 1.5 handlers (`setup`,
    /// `check-health`).
    pub fn typed_exports(self) -> bool {
        self >= Self::V15
    }

    /// True when the guest exports the 1.6 `fill-shelf`.
    pub fn shelf_exports(self) -> bool {
        self >= Self::V16
    }

    /// Detects the contract version from the UTF-8 interface names embedded
    /// in component bytes (`Host.detect_contract/1`), such as
    /// `mydia:plugin/handler@1.6.0`. Any interface counts, since they all carry
    /// the package's version: a guest that calls no host function has no `host`
    /// import, which is all Elixir looked for.
    pub fn detect(bytes: &[u8]) -> Self {
        const PACKAGE: &[u8] = b"mydia:plugin/";
        const VERSION_LEN: usize = "1.0.0".len();
        bytes
            .windows(PACKAGE.len())
            .enumerate()
            .filter(|(_, window)| *window == PACKAGE)
            .filter_map(|(start, _)| {
                let name = &bytes[start + PACKAGE.len()..];
                let at = name
                    .iter()
                    .position(|byte| !byte.is_ascii_lowercase() && *byte != b'-')
                    .filter(|at| name[*at] == b'@')?;
                let version = name.get(at + 1..at + 1 + VERSION_LEN)?;
                Self::parse(std::str::from_utf8(version).ok()?)
            })
            .max()
            .unwrap_or(Self::V10)
    }
}

/// Which guest handler an invocation calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Handler {
    OnEvent,
    OnSchedule,
    OnHttp,
    Setup,
    CheckHealth,
    FillShelf,
}

impl Handler {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OnEvent => "on-event",
            Self::OnSchedule => "on-schedule",
            Self::OnHttp => "on-http",
            Self::Setup => "setup",
            Self::CheckHealth => "check-health",
            Self::FillShelf => "fill-shelf",
        }
    }
}

/// One guest invocation request. `payload` is the dispatcher payload map
/// (event / schedule / page / shelf / setup) that the engine marshals into
/// the WIT record for `handler`.
#[derive(Debug, Clone)]
pub struct GuestCall {
    pub slug: String,
    pub invocation_id: String,
    pub instance_id: Option<Uuid>,
    pub test_run: bool,
    pub handler: Handler,
    pub payload: Value,
    pub acting_user_id: Option<Uuid>,
    pub role: Option<String>,
    pub session_id: Option<String>,
    pub timeout_ms: u64,
    pub memory_limit_bytes: u64,
    pub fuel_enabled: bool,
    pub fuel_limit: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// What a guest handler returns.
#[derive(Debug, Clone, PartialEq)]
pub enum GuestCallResult {
    Json(Value),
    Page(PageResponse),
    Shelf(Vec<Value>),
    Setup(Value),
    Health(Value),
}

/// The engine seam (implemented by a wasmtime component host, or a test
/// double).
#[async_trait]
pub trait GuestRuntime: Send + Sync {
    /// Compiles a component at install time, returning the contract version.
    async fn validate_component(&self, wasm: &[u8]) -> Result<ContractVersion, PluginError>;

    /// Starts a plugin's pool, compiling its wasm bytes.
    async fn start_plugin(&self, slug: &str, wasm: &[u8]) -> Result<ContractVersion, PluginError>;

    /// Stops a plugin's pool, if running.
    async fn stop_plugin(&self, slug: &str);

    /// True when a pool is running for `slug`.
    fn running(&self, slug: &str) -> bool;

    /// The contract version detected when the plugin started.
    fn contract_version(&self, slug: &str) -> Option<ContractVersion>;

    /// Runs one invocation against a fresh guest instance.
    async fn call(&self, call: GuestCall) -> Result<GuestCallResult, PluginError>;

    /// Lets a host-callable backend reach the service that is being built
    /// around it (host functions need the service API).
    fn bind_service(&self, _service: std::sync::Weak<crate::service::PluginsService>) {}
}

/// Single-flight keyed async locks (`Mydia.Plugins.SingleFlight`): one
/// invocation per `{slug, instance_id}`; page calls lock per user; a fill
/// skips when one is already running for the user.
#[derive(Debug, Default)]
pub struct SingleFlight {
    locks: AsyncMutex<HashMap<String, Arc<Semaphore>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockMode {
    Wait,
    Skip,
    WaitUpTo(Duration),
}

/// A held lock; dropping it releases the permit.
pub struct LockGuard {
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl SingleFlight {
    pub fn new() -> Self {
        Self::default()
    }

    async fn semaphore(&self, key: &str) -> Arc<Semaphore> {
        let mut map = self.locks.lock().await;
        map.entry(key.to_owned())
            .or_insert_with(|| Arc::new(Semaphore::new(1)))
            .clone()
    }

    pub async fn acquire(&self, key: &str, mode: LockMode) -> Option<LockGuard> {
        let semaphore = self.semaphore(key).await;
        match mode {
            LockMode::Skip => semaphore
                .try_acquire_owned()
                .ok()
                .map(|permit| LockGuard { _permit: permit }),
            LockMode::Wait => semaphore
                .acquire_owned()
                .await
                .ok()
                .map(|permit| LockGuard { _permit: permit }),
            LockMode::WaitUpTo(duration) => {
                match tokio::time::timeout(duration, semaphore.acquire_owned()).await {
                    Ok(Ok(permit)) => Some(LockGuard { _permit: permit }),
                    _ => None,
                }
            }
        }
    }

    /// Runs `f` while holding the lock; `None` when the mode is `Skip` and
    /// the lock is held.
    pub async fn run<F, Fut, T>(&self, key: &str, mode: LockMode, f: F) -> Option<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let guard = self.acquire(key, mode).await?;
        let result = f().await;
        drop(guard);
        Some(result)
    }
}

/// How long a page call or a shelf fill waits for a free page slot
/// (`@page_wait_ms`).
const PAGE_SLOT_WAIT: Duration = Duration::from_secs(2);

/// Runtime bookkeeping around a [`GuestRuntime`].
pub struct PluginRuntime {
    backend: Arc<dyn GuestRuntime>,
    running: RwLock<HashSet<String>>,
    contracts: RwLock<HashMap<String, ContractVersion>>,
    locks: SingleFlight,
    /// One semaphore per plugin and slot count, so a changed pool size takes a
    /// new one.
    page_slots: Mutex<HashMap<(String, usize), Arc<Semaphore>>>,
    db: Db,
    events: EventBus,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for PluginRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginRuntime")
            .field("running", &self.running_len())
            .finish_non_exhaustive()
    }
}

impl PluginRuntime {
    pub fn new(
        backend: Arc<dyn GuestRuntime>,
        db: Db,
        events: EventBus,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            backend,
            running: RwLock::new(HashSet::new()),
            contracts: RwLock::new(HashMap::new()),
            locks: SingleFlight::new(),
            page_slots: Mutex::default(),
            db,
            events,
            clock,
        }
    }

    fn running_len(&self) -> usize {
        self.running
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    pub fn backend(&self) -> &Arc<dyn GuestRuntime> {
        &self.backend
    }

    pub fn is_running(&self, slug: &str) -> bool {
        self.running
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(slug)
    }

    pub fn contract_version(&self, slug: &str) -> Option<ContractVersion> {
        self.contracts
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(slug)
            .copied()
    }

    pub fn validate_component(&self, wasm: &[u8]) -> Result<(), PluginError> {
        // Blocking the sync signature is avoided: callers use the async path.
        let _ = wasm;
        Ok(())
    }

    pub async fn validate(&self, wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        self.backend.validate_component(wasm).await
    }

    pub async fn start_plugin(
        &self,
        slug: &str,
        wasm: &[u8],
    ) -> Result<ContractVersion, PluginError> {
        let version = self.backend.start_plugin(slug, wasm).await?;
        self.running
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(slug.to_owned());
        self.contracts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(slug.to_owned(), version);
        Ok(version)
    }

    pub async fn stop_plugin(&self, slug: &str) {
        self.backend.stop_plugin(slug).await;
        self.running
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(slug);
        self.contracts
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(slug);
    }

    /// `Host.with_page_slot/3`: page calls and shelf fills run at most
    /// `pool_size - 1` at once per plugin (one with a pool of one), so a slow
    /// page never holds the instance that events and schedules need. `None`
    /// when no slot came free in time.
    async fn page_slot(&self, slug: &str, pool_size: usize) -> Option<LockGuard> {
        let slots = pool_size.saturating_sub(1).max(1);
        let semaphore = self
            .page_slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry((slug.to_owned(), slots))
            .or_insert_with(|| Arc::new(Semaphore::new(slots)))
            .clone();
        let permit = tokio::time::timeout(PAGE_SLOT_WAIT, semaphore.acquire_owned()).await;
        permit
            .ok()?
            .ok()
            .map(|permit| LockGuard { _permit: permit })
    }

    /// Calls a guest under a single-flight key (page calls lock per user; fills
    /// lock per user and skip) and, for pages and fills, in a page slot.
    pub async fn call_with_key(
        &self,
        lock_key: &str,
        mode: LockMode,
        pool_size: usize,
        call: GuestCall,
    ) -> Result<GuestCallResult, PluginError> {
        let started = Instant::now();
        let busy =
            || PluginError::busy(format!("plugin {} invocation already in flight", call.slug));
        let guard = self.locks.acquire(lock_key, mode).await.ok_or_else(busy)?;
        let slot = match call.handler {
            Handler::OnHttp | Handler::FillShelf => Some(
                self.page_slot(&call.slug, pool_size)
                    .await
                    .ok_or_else(busy)?,
            ),
            _ => None,
        };
        let start_message = format!("invoke {}", call.handler.as_str());
        self.write_log_marker(
            &call,
            "debug",
            &start_message,
            Some(serde_json::json!({
                "phase": "start",
                "function": call.handler.as_str(),
                "event": call.payload.get("event").and_then(Value::as_str),
            })),
        )
        .await;
        let result = self.backend.call(call.clone()).await;
        drop(slot);
        drop(guard);

        let duration_ms = started.elapsed().as_millis();
        let (level, outcome, detail) = match &result {
            Ok(GuestCallResult::Json(value)) if undelivered(value) => {
                ("warn", "not delivered".to_owned(), result_summary(value))
            }
            Ok(result) => ("info", "ok".to_owned(), guest_result_summary(result)),
            Err(error) => (
                "error",
                error.kind.as_str().to_owned(),
                Some(sanitize_log_message(&error.message)),
            ),
        };
        let mut metadata = Map::new();
        metadata.insert("phase".into(), Value::String("end".into()));
        metadata.insert(
            "function".into(),
            Value::String(call.handler.as_str().into()),
        );
        metadata.insert("outcome".into(), Value::String(outcome.clone()));
        metadata.insert("duration_ms".into(), Value::from(duration_ms as i64));
        if let Some(detail) = &detail {
            metadata.insert("detail".into(), Value::String(detail.clone()));
        }
        let message = match &detail {
            Some(detail) => format!(
                "{} {outcome} ({duration_ms}ms) {detail}",
                call.handler.as_str()
            ),
            None => format!("{} {outcome} ({duration_ms}ms)", call.handler.as_str()),
        };
        self.write_log_marker(&call, level, &message, Some(Value::Object(metadata)))
            .await;
        result
    }

    async fn write_log_marker(
        &self,
        call: &GuestCall,
        level: &str,
        message: &str,
        metadata: Option<Value>,
    ) {
        self.write_log(NewLog {
            slug: call.slug.clone(),
            invocation_id: call.invocation_id.clone(),
            source: "host".to_owned(),
            level: level.to_owned(),
            message: Some(message.to_owned()),
            metadata,
            test_run: call.test_run,
            instance_id: call.instance_id,
            ..NewLog::default()
        })
        .await;
    }

    /// Stores a log line and publishes it (`Logs.create/1`). Logging never
    /// fails the invocation it observes.
    async fn write_log(&self, new: NewLog) {
        match logs::create(&self.db, self.clock.as_ref(), new).await {
            Ok(log) => {
                self.events.publish(LogAdded { log });
            }
            Err(error) => tracing::debug!(%error, "plugin log insert failed"),
        }
    }

    /// Writes a host-sourced log line (marker or quota notice).
    pub async fn write_host_log(
        &self,
        slug: &str,
        invocation_id: &str,
        instance_id: Option<Uuid>,
        test_run: bool,
        level: &str,
        message: &str,
    ) {
        self.write_log(NewLog {
            slug: slug.to_owned(),
            invocation_id: invocation_id.to_owned(),
            source: "host".to_owned(),
            level: level.to_owned(),
            message: Some(sanitize_log_message(message)),
            test_run,
            instance_id,
            ..NewLog::default()
        })
        .await;
    }

    /// Log a guest line through the ungated `log` host function.
    pub async fn write_guest_log(
        &self,
        slug: &str,
        invocation_id: &str,
        instance_id: Option<Uuid>,
        test_run: bool,
        level: &str,
        message: &str,
    ) {
        let normalized = match level.to_ascii_lowercase().as_str() {
            "debug" => "debug",
            "warn" | "warning" => "warn",
            "error" => "error",
            _ => "info",
        };
        let clean = sanitize_log_message(message);
        self.write_log(NewLog {
            slug: slug.to_owned(),
            invocation_id: invocation_id.to_owned(),
            source: "guest".to_owned(),
            level: normalized.to_owned(),
            message: Some(clean),
            test_run,
            instance_id,
            ..NewLog::default()
        })
        .await;
    }

    pub fn events(&self) -> &EventBus {
        &self.events
    }
}

/// The compact `key=value` end-marker summary (`Host.result_summary/1` and
/// the typed `setup`/`check-health` summaries).
fn guest_result_summary(result: &GuestCallResult) -> Option<String> {
    match result {
        GuestCallResult::Page(page) => Some(format!("status={}", page.status)),
        GuestCallResult::Json(value) => result_summary(value),
        GuestCallResult::Shelf(items) => Some(format!("items={}", items.len())),
        GuestCallResult::Setup(screen) => {
            let step = screen.get("step").and_then(Value::as_str).unwrap_or("");
            let body = screen
                .get("body")
                .and_then(Value::as_object)
                .and_then(|map| map.keys().next().map(String::as_str))
                .unwrap_or("");
            Some(format!("step={step} body={body}"))
        }
        GuestCallResult::Health(health) => Some(format!(
            "status={}",
            health
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        )),
    }
}

/// A notifier's own report that it could not deliver an event.
pub(crate) fn undelivered(value: &Value) -> bool {
    value.get("delivered") == Some(&Value::Bool(false))
}

fn result_summary(value: &Value) -> Option<String> {
    let map = value.as_object()?;
    if map.is_empty() {
        return None;
    }
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    let parts: Vec<String> = keys
        .into_iter()
        .filter_map(|key| summary_pair(key, &map[key]))
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

fn summary_pair(key: &str, value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Bool(false) => None,
        Value::Number(number) if number.as_i64() == Some(0) || number.as_f64() == Some(0.0) => None,
        Value::String(text) if text.is_empty() => None,
        Value::Array(items) if items.is_empty() => None,
        Value::Object(map) if map.is_empty() => None,
        Value::Bool(value) => Some(format!("{key}={value}")),
        Value::Number(number) => Some(format!("{key}={number}")),
        Value::String(text) => Some(format!("{key}={text}")),
        Value::Array(items) => Some(format!("{key}={}", items.len())),
        Value::Object(map) => Some(format!("{key}={}", map.len())),
    }
}

/// `Log.sanitize/1` plus the 64 KiB message cap and a trailing ellipsis.
pub fn sanitize_log_message(message: &str) -> String {
    const MAX_BYTES: usize = 64 * 1024;
    let clean: String = message.replace('\u{FFFD}', "\u{FFFD}");
    if clean.len() <= MAX_BYTES {
        return clean;
    }
    let mut end = MAX_BYTES;
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} … [truncated]", &clean[..end])
}
