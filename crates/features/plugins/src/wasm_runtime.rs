//! Wasmtime-backed component-model host for plugins (`Mydia.Plugins.Host`).
//!
//! Guests are WebAssembly components built against the canonical
//! `mydia:plugin@1.x` WIT contract in `crates/shared/mydia_plugin_sdk/wit/plugin.wit`.
//! The host links its imports and calls its exports dynamically so every
//! contract minor (`1.0.0` through `1.8.0`) is served by the same code:
//!
//! * host imports are defined under `mydia:plugin/host@1.8.0` with dynamic
//!   funcs; wasmtime's semver-compatible name lookup satisfies older guests'
//!   `host@1.x.0` imports, and extra functions are allowed by width subtyping.
//! * the guest's exports are addressed by the detected contract version's
//!   interface name (`mydia:plugin/handler@1.x.0`, `mydia:plugin/page@1.x.0`).
//! * each invocation gets a fresh `Store` and component instance, a memory
//!   limiter ([`MemoryBudget`]), a locked-down WASI preview 2 context (no stdio,
//!   env, preopens, or HTTP), and wall-clock timeout enforced with epoch
//!   interruption and an outer async timeout.
//!
//! Host function closures adapt the dynamic `wasmtime::component::Val`
//! values to the JSON shapes the `PluginsService::host_*` methods already
//! implement and back.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use mydia_cardigann_engine::ticker::{Ticker, Ticking};
use serde_json::{Map, Value, json};
use wasmtime::component::types::ComponentFunc;
use wasmtime::component::{Component, ResourceTable, Type, Val};
use wasmtime::{Config, Engine, ResourceLimiter, Store, UpdateDeadline};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::error::{PluginError, PluginErrorType};
use crate::host_functions::HostContext;
use crate::page::WriteOutcome;
use crate::runtime::{
    ContractVersion, GuestCall, GuestCallResult, GuestRuntime, Handler, PageResponse,
};
use crate::service::PluginsService;

const HOST_NAMESPACE: &str = "mydia:plugin/host@1.8.0";

const HOST_FUNCTIONS: &[&str] = &[
    "http-request",
    "data-read",
    "log",
    "kv-get",
    "kv-set",
    "kv-delete",
    "data-list",
    "ensure-watched",
    "set-watch-state",
    "connections-list",
    "connection-request",
    "ensure-favorite",
    "search",
    "media-add",
    "collection-create",
    "collection-update",
    "collection-add-items",
    "collection-remove-items",
    "mark-watched-state",
    "add-favorite",
    "links-list",
    "link-request",
    "propose-accounts",
    "set-link-token",
    "set-link-status",
    "kv-list",
    "kv-set-many",
    "report-sync-run",
];

/// The wasmtime component host. One engine and linker are shared by every
/// plugin; each invocation instantiates a fresh instance and store.
pub struct WasmtimeRuntime {
    engine: Engine,
    linker: wasmtime::component::Linker<HostState>,
    plugins: RwLock<HashMap<String, RunningPlugin>>,
    service: OnceLock<Weak<PluginsService>>,
    pools: Mutex<HashMap<String, Arc<tokio::sync::Semaphore>>>,
    ticker: Ticker,
}

struct RunningPlugin {
    component: Component,
    contract: ContractVersion,
}

struct HostState {
    service: Option<Arc<PluginsService>>,
    ctx: HostContext,
    with_origin: bool,
    wasi: WasiCtx,
    table: ResourceTable,
    memory: MemoryBudget,
    /// The epoch clock runs while a store, and so guest code, can.
    _ticking: Ticking,
}

/// The memory one call may use, over all its memories and tables together:
/// `StoreLimits` would allow each of them the whole limit.
struct MemoryBudget {
    left: usize,
}

impl MemoryBudget {
    fn grant(&mut self, bytes: usize) -> bool {
        match self.left.checked_sub(bytes) {
            Some(left) => {
                self.left = left;
                true
            }
            None => false,
        }
    }
}

impl ResourceLimiter for MemoryBudget {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        // wasmtime refuses growth past the declared maximum only after this,
        // so a request it will refuse must not be charged.
        if maximum.is_some_and(|max| desired > max) {
            return Ok(false);
        }
        Ok(self.grant(desired.saturating_sub(current)))
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if maximum.is_some_and(|max| desired > max) {
            return Ok(false);
        }
        let elements = desired.saturating_sub(current);
        Ok(self.grant(elements.saturating_mul(size_of::<usize>())))
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl HostState {
    fn snapshot(&self) -> (Option<Arc<PluginsService>>, HostContext, bool) {
        (self.service.clone(), self.ctx.clone(), self.with_origin)
    }
}

impl WasmtimeRuntime {
    /// Builds the component host with its locked-down defaults.
    #[expect(
        clippy::expect_used,
        reason = "static wasmtime configuration, WASI bindings and host imports are valid"
    )]
    pub fn new() -> Arc<Self> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.epoch_interruption(true);
        config.consume_fuel(true);
        let engine = Engine::new(&config).expect("wasmtime engine configuration is valid");
        let mut linker = wasmtime::component::Linker::<HostState>::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)
            .expect("wasmtime-wasi preview 2 bindings link cleanly");
        define_host_imports(&mut linker).expect("dynamic host imports define cleanly");
        let ticked = engine.clone();
        let ticker = Ticker::start(move || ticked.increment_epoch())
            .expect("the epoch clock's thread starts");
        Arc::new(Self {
            engine,
            linker,
            plugins: RwLock::new(HashMap::new()),
            service: OnceLock::new(),
            pools: Mutex::new(HashMap::new()),
            ticker,
        })
    }

    fn running_plugin(&self, slug: &str) -> Option<(Component, ContractVersion)> {
        let plugins = self
            .plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plugins.get(slug).map(|p| (p.component.clone(), p.contract))
    }
}

#[async_trait]
impl GuestRuntime for WasmtimeRuntime {
    async fn validate_component(&self, wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        Component::new(&self.engine, wasm)
            .map_err(|error| PluginError::new(PluginErrorType::CompileFailed, error.to_string()))?;
        Ok(ContractVersion::detect(wasm))
    }

    async fn start_plugin(&self, slug: &str, wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        let contract = ContractVersion::detect(wasm);
        let component = Component::new(&self.engine, wasm)
            .map_err(|error| PluginError::new(PluginErrorType::CompileFailed, error.to_string()))?;
        self.plugins
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                slug.to_owned(),
                RunningPlugin {
                    component,
                    contract,
                },
            );
        Ok(contract)
    }

    async fn stop_plugin(&self, slug: &str) {
        self.plugins
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(slug);
    }

    fn running(&self, slug: &str) -> bool {
        self.running_plugin(slug).is_some()
    }

    fn contract_version(&self, slug: &str) -> Option<ContractVersion> {
        self.running_plugin(slug).map(|(_, contract)| contract)
    }

    fn bind_service(&self, service: Weak<PluginsService>) {
        let _ = self.service.set(service);
    }

    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    async fn call(&self, call: GuestCall) -> Result<GuestCallResult, PluginError> {
        let Some((component, contract)) = self.running_plugin(&call.slug) else {
            return Err(PluginError::not_found(format!(
                "plugin {} is not running",
                call.slug
            )));
        };
        let service = self.service.get().and_then(Weak::upgrade);

        // Bound concurrent guest instances per plugin by `plugins.pool_size`
        // (Elixir's NimblePool checkout; a call waits for a slot up to the
        // invocation deadline).
        let pool_size = service
            .as_ref()
            .map_or(4, |service| service.settings().pool_size)
            .max(1);
        let pool_size = usize::try_from(pool_size).unwrap_or(usize::MAX);
        let pool_key = format!("{}:{pool_size}", call.slug);
        let semaphore = {
            let mut pools = self
                .pools
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pools
                .entry(pool_key)
                .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(pool_size)))
                .clone()
        };
        let checkout = Duration::from_millis(call.timeout_ms.max(1).saturating_add(1_000));
        let _pool_slot = match tokio::time::timeout(checkout, semaphore.acquire_owned()).await {
            Ok(Ok(permit)) => permit,
            _ => {
                return Err(PluginError::new(
                    PluginErrorType::Timeout,
                    format!("plugin {} timed out after {}ms", call.slug, call.timeout_ms),
                ));
            }
        };

        let ctx = HostContext::new(
            &call.slug,
            call.instance_id,
            call.handler,
            &call.invocation_id,
        );
        let mut ctx = ctx;
        ctx.test_run = call.test_run;
        ctx.acting_user_id = call.acting_user_id;
        ctx.role = call.role.clone();
        ctx.session_id = call.session_id.clone();

        let memory_limit = usize::try_from(call.memory_limit_bytes).unwrap_or(usize::MAX);
        let state = HostState {
            service,
            ctx,
            with_origin: contract >= ContractVersion::V15,
            wasi: WasiCtxBuilder::new().build(),
            table: ResourceTable::new(),
            memory: MemoryBudget { left: memory_limit },
            _ticking: self.ticker.call(),
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|state: &mut HostState| &mut state.memory);

        let timeout = Duration::from_millis(call.timeout_ms.max(1));
        let deadline = Instant::now() + timeout;
        store.set_epoch_deadline(1);
        // A guest that never calls the host yields here, so it holds neither the
        // worker thread nor a shutdown. Tokio's yield, not wasmtime's `Yield`:
        // that one is polled again many times before the runtime looks at timers
        // and sockets.
        store.epoch_deadline_callback(move |_state| {
            if Instant::now() >= deadline {
                Ok(UpdateDeadline::Interrupt)
            } else {
                Ok(UpdateDeadline::YieldCustom(
                    1,
                    Box::pin(tokio::task::yield_now()),
                ))
            }
        });
        let fuel = if call.fuel_enabled {
            u64::try_from(call.fuel_limit).unwrap_or(0)
        } else {
            u64::MAX
        };
        store.set_fuel(fuel).map_err(|error| {
            PluginError::new(PluginErrorType::InstantiateFailed, error.to_string())
        })?;

        let start = Instant::now();
        let instance = tokio::time::timeout(
            timeout,
            self.linker.instantiate_async(&mut store, &component),
        )
        .await
        .map_err(|_| {
            PluginError::new(
                PluginErrorType::Timeout,
                format!("plugin {} timed out after {}ms", call.slug, call.timeout_ms),
            )
        })?
        .map_err(|error| PluginError::new(PluginErrorType::InstantiateFailed, error.to_string()))?;

        let func = guest_function(&component, &instance, &mut store, contract, call.handler)?;
        let param_json = build_param_json(call.handler, &call);
        let param_types: Vec<(String, Type)> = func
            .ty(&store)
            .params()
            .map(|(name, ty)| (name.to_owned(), ty))
            .collect();
        let args = match param_types.as_slice() {
            [] => Vec::new(),
            [(_, ty)] => vec![json_to_val(ty, &param_json).map_err(|message| {
                PluginError::invalid_request(format!("could not marshal guest argument: {message}"))
            })?],
            _ => {
                let object = param_json.as_object().cloned().unwrap_or_default();
                let mut vals = Vec::with_capacity(param_types.len());
                for (name, ty) in &param_types {
                    let value = object.get(name).cloned().unwrap_or(Value::Null);
                    vals.push(json_to_val(ty, &value).map_err(|message| {
                        PluginError::invalid_request(format!(
                            "could not marshal guest argument {name}: {message}"
                        ))
                    })?);
                }
                vals
            }
        };
        let result_count = func.ty(&store).results().len();
        let mut results = vec![Val::Bool(false); result_count];
        let call_result = tokio::time::timeout(
            timeout.saturating_sub(start.elapsed()),
            func.call_async(&mut store, &args, &mut results),
        )
        .await;
        let call_result = match call_result {
            Ok(result) => result,
            Err(_) => {
                return Err(PluginError::new(
                    PluginErrorType::Timeout,
                    format!("invocation timed out after {}ms", call.timeout_ms),
                ));
            }
        };
        if let Err(error) = call_result {
            if Instant::now() >= deadline {
                return Err(PluginError::new(
                    PluginErrorType::Timeout,
                    format!("invocation timed out after {}ms", call.timeout_ms),
                ));
            }
            return Err(PluginError::new(
                PluginErrorType::Trap,
                crate::runtime::sanitize_log_message(&error.to_string()),
            ));
        }
        decode_guest_result(call.handler, results.pop())
    }
}

fn guest_function(
    component: &Component,
    instance: &wasmtime::component::Instance,
    store: &mut Store<HostState>,
    contract: ContractVersion,
    handler: Handler,
) -> Result<wasmtime::component::Func, PluginError> {
    let version = contract.as_str();
    let (interface, function) = match handler {
        Handler::OnHttp => (format!("mydia:plugin/page@{version}"), "on-http"),
        Handler::OnEvent => (format!("mydia:plugin/handler@{version}"), "on-event"),
        Handler::OnSchedule => (format!("mydia:plugin/handler@{version}"), "on-schedule"),
        Handler::Setup => (format!("mydia:plugin/handler@{version}"), "setup"),
        Handler::CheckHealth => (format!("mydia:plugin/handler@{version}"), "check-health"),
        Handler::FillShelf => (format!("mydia:plugin/handler@{version}"), "fill-shelf"),
    };
    let Some(interface_index) = component.get_export_index(None, interface.as_str()) else {
        return Err(PluginError::unsupported(format!(
            "plugin does not export {interface} for {}",
            handler.as_str()
        )));
    };
    let Some(func_index) = component.get_export_index(Some(&interface_index), function) else {
        return Err(PluginError::unsupported(format!(
            "plugin does not export {interface}/{function}"
        )));
    };
    instance.get_func(&mut *store, func_index).ok_or_else(|| {
        PluginError::unsupported(format!("{interface}/{function} is not a function"))
    })
}

fn build_param_json(handler: Handler, call: &GuestCall) -> Value {
    let payload = &call.payload;
    let get_str = |key: &str| payload.get(key).and_then(Value::as_str);
    let opt_str = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .map_or(Value::Null, |s| Value::String(s.to_owned()))
    };
    let config_json = |key: &str| {
        let config = payload.get(key).cloned().unwrap_or_else(|| json!({}));
        Value::String(config.to_string())
    };
    match handler {
        Handler::OnEvent => {
            let metadata = event_metadata(payload);
            json!({
                "event": get_str("event").unwrap_or_default(),
                "category": opt_str("category"),
                "severity": opt_str("severity"),
                "actor-type": opt_str("actor_type"),
                "actor-id": opt_str("actor_id"),
                "resource-type": opt_str("resource_type"),
                "resource-id": opt_str("resource_id"),
                "metadata-json": metadata.to_string(),
            })
        }
        Handler::OnSchedule => json!({
            "slug": payload.get("slug").and_then(Value::as_str).unwrap_or(&call.slug),
            "now": payload.get("now").and_then(Value::as_i64).unwrap_or_default(),
            "config-json": config_json("config"),
        }),
        Handler::Setup => json!({
            "step": get_str("step").unwrap_or("start"),
            "input-json": get_str("input_json").unwrap_or("{}"),
            "state-json": get_str("state_json").unwrap_or("{}"),
            "config-json": config_json("config"),
        }),
        Handler::CheckHealth => json!({}),
        Handler::OnHttp => {
            let headers = http_header_pairs(payload);
            json!({
                "method": get_str("method").unwrap_or("GET"),
                "path": get_str("path").unwrap_or("/"),
                "query": get_str("query").unwrap_or(""),
                "headers": headers,
                "body": payload.get("body").and_then(Value::as_str).map_or(Value::Null, |s| Value::String(s.to_owned())),
                "user-id": call.acting_user_id.map_or_else(String::new, |id| id.to_string()),
                "role": call.role.clone().unwrap_or_default(),
                "session-id": call.session_id.clone().unwrap_or_default(),
                "config-json": config_json("config"),
            })
        }
        Handler::FillShelf => {
            let exclude = payload
                .get("exclude")
                .and_then(Value::as_array)
                .map(|items| items.iter().map(media_ref_json).collect::<Vec<_>>())
                .unwrap_or_default();
            let feedback = payload
                .get("feedback")
                .and_then(Value::as_array)
                .map(|items| items.iter().map(feedback_json).collect::<Vec<_>>())
                .unwrap_or_default();
            let subject = payload
                .get("subject")
                .filter(|value| !value.is_null())
                .map(media_ref_json)
                .unwrap_or(Value::Null);
            json!({
                "shelf": get_str("shelf").unwrap_or_default(),
                "user-id": call.acting_user_id.map(|id| Value::String(id.to_string())).unwrap_or(Value::Null),
                "subject": subject,
                "exclude": exclude,
                "feedback": feedback,
                "limit": payload.get("limit").and_then(Value::as_u64).unwrap_or(0),
                "now": payload.get("now").and_then(Value::as_i64).unwrap_or_default(),
                "config-json": config_json("config"),
            })
        }
    }
}

/// The event payload without the fields the guest gets as their own parameters.
fn event_metadata(payload: &Value) -> Value {
    match payload {
        Value::Object(map) => {
            let mut dropped = map.clone();
            for key in [
                "event",
                "category",
                "severity",
                "actor_type",
                "actor_id",
                "resource_type",
                "resource_id",
            ] {
                dropped.remove(key);
            }
            Value::Object(dropped)
        }
        other => other.clone(),
    }
}

fn http_header_pairs(payload: &Value) -> Vec<Value> {
    payload
        .get("headers")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let pair = item.as_array()?;
                    if pair.len() != 2 {
                        return None;
                    }
                    Some(json!([pair[0].as_str()?, pair[1].as_str()?]))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn media_ref_json(value: &Value) -> Value {
    let get = |snake: &str, kebab: &str| {
        value
            .get(snake)
            .or_else(|| value.get(kebab))
            .cloned()
            .unwrap_or(Value::Null)
    };
    json!({
        "media-type": get("media_type", "media-type"),
        "tmdb-id": get("tmdb_id", "tmdb-id"),
        "tvdb-id": get("tvdb_id", "tvdb-id"),
        "imdb-id": get("imdb_id", "imdb-id"),
    })
}

fn feedback_json(value: &Value) -> Value {
    let get = |key: &str| value.get(key).cloned().unwrap_or(Value::Null);
    let item = value.get("item").map(media_ref_json).unwrap_or(Value::Null);
    let via = match value.get("via").and_then(Value::as_str) {
        Some(via) if !via.is_empty() => Value::String(via.to_owned()),
        _ => Value::Null,
    };
    json!({
        "item": item,
        "title": get("title"),
        "year": get("year"),
        "rating": get("rating"),
        "via": via,
    })
}

fn decode_guest_result(
    handler: Handler,
    value: Option<Val>,
) -> Result<GuestCallResult, PluginError> {
    let value = value.ok_or_else(|| PluginError::invalid_output("guest returned no result"))?;
    let ok = match value {
        Val::Result(Ok(payload)) => payload.map(|boxed| *boxed),
        Val::Result(Err(payload)) => {
            let message = match payload.map(|boxed| *boxed) {
                Some(Val::String(message)) => crate::runtime::sanitize_log_message(&message),
                _ => "guest returned an error".to_owned(),
            };
            return Err(PluginError::new(PluginErrorType::GuestError, message));
        }
        other => {
            return Err(PluginError::invalid_output(format!(
                "guest result is not a result value: {other:?}"
            )));
        }
    };
    match handler {
        Handler::OnEvent | Handler::OnSchedule => {
            let text = match ok {
                Some(Val::String(text)) => text,
                other => {
                    return Err(PluginError::invalid_output(format!(
                        "guest result is not a string: {other:?}"
                    )));
                }
            };
            decode_result_json(&text)
        }
        Handler::OnHttp => {
            let Some(Val::Record(fields)) = ok else {
                return Err(PluginError::invalid_output("page response is malformed"));
            };
            let mut status = None;
            let mut headers = Vec::new();
            let mut body = None;
            for (name, value) in fields {
                match (name.as_str(), value) {
                    ("status", Val::U16(status_u16)) => status = Some(status_u16),
                    ("status", Val::U32(status_u32)) => {
                        status = u16::try_from(status_u32).ok();
                    }
                    ("headers", Val::List(pairs)) => {
                        for pair in pairs {
                            if let Val::Tuple(parts) = pair
                                && parts.len() == 2
                            {
                                if let (Some(Val::String(k)), Some(Val::String(v))) =
                                    (parts.first().cloned(), parts.get(1).cloned())
                                {
                                    headers.push((k, v));
                                }
                            }
                        }
                    }
                    ("body", Val::String(text)) => body = Some(text),
                    _ => {}
                }
            }
            match (status, body) {
                (Some(status), Some(body)) => Ok(GuestCallResult::Page(PageResponse {
                    status,
                    headers,
                    body,
                })),
                _ => Err(PluginError::invalid_output("page response is malformed")),
            }
        }
        Handler::Setup => {
            let screen = ok
                .map(|v| val_to_json_snake(&v))
                .unwrap_or_else(|| json!({}));
            Ok(GuestCallResult::Setup(screen))
        }
        Handler::CheckHealth => {
            let health = ok
                .map(|v| val_to_json_snake(&v))
                .unwrap_or_else(|| json!({}));
            Ok(GuestCallResult::Health(health))
        }
        Handler::FillShelf => match ok {
            Some(Val::List(items)) => {
                let items = items.iter().map(val_to_json_snake).collect();
                Ok(GuestCallResult::Shelf(items))
            }
            _ => Err(PluginError::invalid_output(
                "fill-shelf did not return a list of shelf items",
            )),
        },
    }
}

fn decode_result_json(text: &str) -> Result<GuestCallResult, PluginError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(GuestCallResult::Json(json!({})));
    }
    let decoded: Value = serde_json::from_str(trimmed)
        .map_err(|_| PluginError::invalid_output("guest result is not valid JSON"))?;
    if !decoded.is_object() {
        return Err(PluginError::invalid_output(
            "guest result is not a JSON object",
        ));
    }
    Ok(GuestCallResult::Json(decoded))
}

// ── Dynamic value conversion ─────────────────────────────────────────────

/// Converts a WIT `Val` into JSON, keeping WIT field/case names (kebab-case).
fn val_to_json(value: &Val) -> Value {
    match value {
        Val::Bool(value) => Value::Bool(*value),
        Val::S8(value) => json!(value),
        Val::U8(value) => json!(value),
        Val::S16(value) => json!(value),
        Val::U16(value) => json!(value),
        Val::S32(value) => json!(value),
        Val::U32(value) => json!(value),
        Val::S64(value) => json!(value),
        Val::U64(value) => json!(value),
        Val::Float32(value) => json!(value),
        Val::Float64(value) => json!(value),
        Val::Char(value) => Value::String(value.to_string()),
        Val::String(value) => Value::String(value.clone()),
        Val::List(values) => Value::Array(values.iter().map(val_to_json).collect()),
        Val::Map(entries) => Value::Object(
            entries
                .iter()
                .map(|(k, v)| (scalar_key(k), val_to_json(v)))
                .collect(),
        ),
        Val::Record(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, value)| (name.clone(), val_to_json(value)))
                .collect(),
        ),
        Val::Tuple(values) => Value::Array(values.iter().map(val_to_json).collect()),
        Val::Variant(name, payload) => {
            let mut map = Map::new();
            map.insert(
                name.clone(),
                payload
                    .as_deref()
                    .map_or(Value::Null, |value| val_to_json(value)),
            );
            Value::Object(map)
        }
        Val::Enum(name) => Value::String(name.clone()),
        Val::Option(value) => value.as_deref().map_or(Value::Null, val_to_json),
        Val::Result(Ok(value)) => value.as_deref().map_or(Value::Null, val_to_json),
        Val::Result(Err(value)) => value.as_deref().map_or(Value::Null, val_to_json),
        Val::Flags(names) => Value::Array(names.iter().cloned().map(Value::String).collect()),
        Val::FixedLengthList(values) => Value::Array(values.iter().map(val_to_json).collect()),
        Val::Resource(_) | Val::Future(_) | Val::Stream(_) | Val::ErrorContext(_) => Value::Null,
    }
}

fn scalar_key(value: &Val) -> String {
    match value {
        Val::String(s) => s.clone(),
        Val::Enum(s) => s.clone(),
        other => format!("{other:?}"),
    }
}

fn snake(name: &str) -> String {
    name.replace('-', "_")
}

/// Converts a WIT `Val` into JSON with snake_case field, variant and enum
/// names, matching the normalized shape the setup/health/shelf services read.
fn val_to_json_snake(value: &Val) -> Value {
    match value {
        Val::List(values) => Value::Array(values.iter().map(val_to_json_snake).collect()),
        Val::Record(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, value)| (snake(name), val_to_json_snake(value)))
                .collect(),
        ),
        Val::Tuple(values) => Value::Array(values.iter().map(val_to_json_snake).collect()),
        Val::Variant(name, payload) => {
            let mut map = Map::new();
            map.insert(
                snake(name),
                payload.as_deref().map_or(Value::Null, val_to_json_snake),
            );
            Value::Object(map)
        }
        Val::Enum(name) => Value::String(snake(name)),
        Val::Option(value) => value.as_deref().map_or(Value::Null, val_to_json_snake),
        Val::Result(Ok(value)) => value.as_deref().map_or(Value::Null, val_to_json_snake),
        Val::Result(Err(value)) => value.as_deref().map_or(Value::Null, val_to_json_snake),
        other => val_to_json(other),
    }
}

/// Converts JSON into a WIT `Val` of the expected type.
#[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
fn json_to_val(ty: &Type, value: &Value) -> Result<Val, String> {
    Ok(match ty {
        Type::Bool => Val::Bool(
            value
                .as_bool()
                .ok_or_else(|| "expected boolean".to_owned())?,
        ),
        Type::S8 => Val::S8(int_value(value)? as i8),
        Type::U8 => Val::U8(int_value(value)? as u8),
        Type::S16 => Val::S16(int_value(value)? as i16),
        Type::U16 => Val::U16(int_value(value)? as u16),
        Type::S32 => Val::S32(int_value(value)? as i32),
        Type::U32 => Val::U32(int_value(value)? as u32),
        Type::S64 => Val::S64(int_value(value)?),
        Type::U64 => Val::U64(
            value
                .as_u64()
                .ok_or_else(|| "expected unsigned integer".to_owned())?,
        ),
        Type::Float32 => {
            Val::Float32(value.as_f64().ok_or_else(|| "expected number".to_owned())? as f32)
        }
        Type::Float64 => Val::Float64(value.as_f64().ok_or_else(|| "expected number".to_owned())?),
        Type::Char => {
            let text = value.as_str().ok_or_else(|| "expected char".to_owned())?;
            Val::Char(
                text.chars()
                    .next()
                    .ok_or_else(|| "expected one-character string".to_owned())?,
            )
        }
        Type::String => Val::String(
            value
                .as_str()
                .ok_or_else(|| "expected string".to_owned())?
                .to_owned(),
        ),
        Type::List(list) => {
            let items = value
                .as_array()
                .ok_or_else(|| "expected array".to_owned())?;
            let element = list.ty();
            Val::List(
                items
                    .iter()
                    .map(|item| json_to_val(&element, item))
                    .collect::<Result<Vec<_>, _>>()?,
            )
        }
        Type::FixedLengthList(list) => {
            let items = value
                .as_array()
                .ok_or_else(|| "expected array".to_owned())?;
            let element = list.ty();
            Val::FixedLengthList(
                items
                    .iter()
                    .map(|item| json_to_val(&element, item))
                    .collect::<Result<Vec<_>, _>>()?,
            )
        }
        Type::Map(map) => {
            let object = value
                .as_object()
                .ok_or_else(|| "expected object".to_owned())?;
            let key_ty = map.key();
            let value_ty = map.value();
            Val::Map(
                object
                    .iter()
                    .map(|(k, v)| {
                        Ok((
                            json_to_val(&key_ty, &Value::String(k.clone()))?,
                            json_to_val(&value_ty, v)?,
                        ))
                    })
                    .collect::<Result<Vec<_>, String>>()?,
            )
        }
        Type::Record(record) => {
            let object = value
                .as_object()
                .ok_or_else(|| "expected object for record".to_owned())?;
            let mut fields = Vec::new();
            for field in record.fields() {
                let raw = object.get(field.name).cloned().unwrap_or(Value::Null);
                fields.push((field.name.to_owned(), json_to_val(&field.ty, &raw)?));
            }
            Val::Record(fields)
        }
        Type::Tuple(tuple) => {
            let items = value
                .as_array()
                .ok_or_else(|| "expected array for tuple".to_owned())?;
            let types: Vec<Type> = tuple.types().collect();
            if types.len() != items.len() {
                return Err(format!(
                    "expected tuple of {} elements, got {}",
                    types.len(),
                    items.len()
                ));
            }
            Val::Tuple(
                types
                    .iter()
                    .zip(items)
                    .map(|(ty, item)| json_to_val(ty, item))
                    .collect::<Result<Vec<_>, _>>()?,
            )
        }
        Type::Variant(variant) => {
            let (name, payload) = match value {
                Value::Object(map) if map.len() == 1 => {
                    let Some((name, payload)) = map.iter().next() else {
                        return Err("expected variant object".to_owned());
                    };
                    (name.clone(), Some(payload))
                }
                Value::String(name) => (name.clone(), None),
                _ => return Err("expected variant object".to_owned()),
            };
            let case = variant
                .cases()
                .find(|case| case.name == name)
                .ok_or_else(|| format!("unknown variant case {name}"))?;
            let payload = match (case.ty, payload) {
                (Some(ty), Some(payload)) => Some(Box::new(json_to_val(&ty, payload)?)),
                (None, _) => None,
                (Some(_), None) => return Err(format!("variant case {name} needs a payload")),
            };
            Val::Variant(name, payload)
        }
        Type::Enum(enumeration) => {
            let name = value
                .as_str()
                .ok_or_else(|| "expected enum string".to_owned())?;
            if !enumeration.names().any(|case| case == name) {
                return Err(format!("unknown enum case {name}"));
            }
            Val::Enum(name.to_owned())
        }
        Type::Option(option) => {
            if value.is_null() {
                Val::Option(None)
            } else {
                let inner = option.ty();
                Val::Option(Some(Box::new(json_to_val(&inner, value)?)))
            }
        }
        Type::Result(result) => match value {
            Value::Object(map) if map.len() == 1 => {
                let Some((tag, payload)) = map.iter().next() else {
                    return Err("expected result object".to_owned());
                };
                match tag.as_str() {
                    "ok" => {
                        let payload = match result.ok() {
                            Some(ty) => Some(Box::new(json_to_val(&ty, payload)?)),
                            None => None,
                        };
                        Val::Result(Ok(payload))
                    }
                    "err" => {
                        let payload = match result.err() {
                            Some(ty) => Some(Box::new(json_to_val(&ty, payload)?)),
                            None => None,
                        };
                        Val::Result(Err(payload))
                    }
                    _ => return Err("expected ok or err key".to_owned()),
                }
            }
            _ => return Err("expected result object".to_owned()),
        },
        Type::Flags(flags) => {
            let items = value
                .as_array()
                .ok_or_else(|| "expected flags array".to_owned())?;
            let mut names = Vec::new();
            for item in items {
                let name = item
                    .as_str()
                    .ok_or_else(|| "expected flag name".to_owned())?;
                if flags.names().any(|flag| flag == name) {
                    names.push(name.to_owned());
                }
            }
            Val::Flags(names)
        }
        Type::Own(_) | Type::Borrow(_) | Type::Future(_) | Type::Stream(_) | Type::ErrorContext => {
            return Err("resource types are not supported by plugin host functions".to_owned());
        }
    })
}

fn int_value(value: &Value) -> Result<i64, String> {
    value.as_i64().ok_or_else(|| "expected integer".to_owned())
}

// ── Host imports ─────────────────────────────────────────────────────────

fn define_host_imports(
    linker: &mut wasmtime::component::Linker<HostState>,
) -> wasmtime::Result<()> {
    let mut instance = linker.instance(HOST_NAMESPACE)?;
    for name in HOST_FUNCTIONS {
        let function = *name;
        instance.func_new_async(
            function,
            move |store: wasmtime::StoreContextMut<'_, HostState>,
                  ty: ComponentFunc,
                  params: &[Val],
                  results: &mut [Val]| {
                let args: Vec<Value> = params.iter().map(val_to_json).collect();
                let (service, ctx, with_origin) = store.data().snapshot();
                let future: Box<dyn Future<Output = wasmtime::Result<()>> + Send> =
                    Box::new(async move {
                        let outcome = match service {
                            Some(service) => {
                                dispatch_host(function, service, &ctx, args, with_origin).await
                            }
                            None => Err(PluginError::internal("plugin host service is not bound")),
                        };
                        write_host_result(&ty, outcome, results);
                        Ok(())
                    });
                future
            },
        )?;
    }
    Ok(())
}

#[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
async fn dispatch_host(
    function: &str,
    service: Arc<PluginsService>,
    ctx: &HostContext,
    args: Vec<Value>,
    with_origin: bool,
) -> Result<Option<Value>, PluginError> {
    let string_arg = |index: usize| -> Result<String, PluginError> {
        args.get(index)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                PluginError::invalid_request(format!("missing string arg {index} for {function}"))
            })
    };
    let optional_string = |index: usize| -> Option<String> {
        args.get(index).and_then(Value::as_str).map(str::to_owned)
    };
    let object_arg = |index: usize| -> Result<Value, PluginError> {
        args.get(index).cloned().ok_or_else(|| {
            PluginError::invalid_request(format!("missing arg {index} for {function}"))
        })
    };
    match function {
        "http-request" => {
            let request = object_arg(0)?;
            service.host_http_request(ctx, request).await.map(Some)
        }
        "data-read" => {
            let request = object_arg(0)?;
            let namespace = request
                .get("namespace")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let id = request
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let item = service.host_data_read(ctx, namespace, id).await?;
            Ok(Some(json!({"media-item": item})))
        }
        "log" => {
            let level = string_arg(0)?;
            let message = string_arg(1)?;
            service.host_log(ctx, &level, &message).await;
            Ok(None)
        }
        "kv-get" => {
            let key = string_arg(0)?;
            service
                .host_kv_get(ctx, &key)
                .await
                .map(|value| Some(json!(value)))
        }
        "kv-set" => {
            let key = string_arg(0)?;
            let value = string_arg(1)?;
            service
                .host_kv_set(ctx, &key, &value)
                .await
                .map(|ok| Some(json!(ok)))
        }
        "kv-delete" => {
            let key = string_arg(0)?;
            service
                .host_kv_delete(ctx, &key)
                .await
                .map(|ok| Some(json!(ok)))
        }
        "data-list" => {
            let request = object_arg(0)?;
            service
                .host_data_list(ctx, request, with_origin)
                .await
                .map(Some)
        }
        "ensure-watched" => {
            let target = object_arg(0)?;
            service.host_ensure_watched(ctx, target).await.map(Some)
        }
        "set-watch-state" => {
            let target = object_arg(0)?;
            service.host_set_watch_state(ctx, target).await.map(Some)
        }
        "connections-list" => {
            let connections = service.host_connections_list(ctx).await?;
            Ok(Some(Value::Array(connections)))
        }
        "connection-request" => {
            let connection_id = string_arg(0)?;
            let request = object_arg(1)?;
            service
                .host_connection_request(ctx, &connection_id, request)
                .await
                .map(Some)
        }
        "ensure-favorite" => {
            let target = object_arg(0)?;
            service.host_ensure_favorite(ctx, target).await.map(Some)
        }
        "search" => {
            let request = object_arg(0)?;
            service.page_search(ctx, request).await.map(Some)
        }
        "media-add" => {
            let target = object_arg(0)?;
            service
                .page_media_add(ctx, target)
                .await
                .map(|outcome| Some(write_outcome_json(outcome)))
        }
        "collection-create" => {
            let attrs = object_arg(0)?;
            service
                .page_collection_create(ctx, attrs)
                .await
                .map(|outcome| Some(write_outcome_json(outcome)))
        }
        "collection-update" => {
            let id = string_arg(0)?;
            let attrs = object_arg(1)?;
            service
                .page_collection_update(ctx, &id, attrs)
                .await
                .map(|outcome| Some(write_outcome_json(outcome)))
        }
        "collection-add-items" => {
            let id = string_arg(0)?;
            let ids = args
                .get(1)
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            service
                .page_collection_add_items(ctx, &id, ids)
                .await
                .map(|outcome| Some(write_outcome_json(outcome)))
        }
        "collection-remove-items" => {
            let id = string_arg(0)?;
            let ids = args
                .get(1)
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            service
                .page_collection_remove_items(ctx, &id, ids)
                .await
                .map(|outcome| Some(write_outcome_json(outcome)))
        }
        "mark-watched-state" => {
            let target = object_arg(0)?;
            service
                .page_mark_watched_state(ctx, target)
                .await
                .map(|outcome| Some(write_outcome_json(outcome)))
        }
        "add-favorite" => {
            let target = object_arg(0)?;
            service
                .page_add_favorite(ctx, target)
                .await
                .map(|outcome| Some(write_outcome_json(outcome)))
        }
        "links-list" => {
            let links = service.host_links_list(ctx).await?;
            Ok(Some(Value::Array(links)))
        }
        "link-request" => {
            let link_id = string_arg(0)?;
            let request = object_arg(1)?;
            service
                .host_link_request(ctx, &link_id, request)
                .await
                .map(Some)
        }
        "propose-accounts" => {
            let accounts = object_arg(0)?;
            service.host_propose_accounts(ctx, accounts).await?;
            Ok(None)
        }
        "set-link-token" => {
            let link_id = string_arg(0)?;
            let token = string_arg(1)?;
            service.host_set_link_token(ctx, &link_id, &token).await?;
            Ok(None)
        }
        "set-link-status" => {
            let link_id = string_arg(0)?;
            let status = string_arg(1)?;
            let message = optional_string(2);
            service
                .host_set_link_status(ctx, &link_id, &status, message.as_deref())
                .await?;
            Ok(None)
        }
        "kv-list" => {
            let prefix = string_arg(0)?;
            let cursor = optional_string(1);
            service
                .host_kv_list(ctx, &prefix, cursor.as_deref())
                .await
                .map(Some)
        }
        "kv-set-many" => {
            let entries = args
                .first()
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            Some((
                                item.get("key")?.as_str()?.to_owned(),
                                item.get("value")?.as_str()?.to_owned(),
                            ))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            service.host_kv_set_many(ctx, entries).await?;
            Ok(None)
        }
        "report-sync-run" => {
            let report = object_arg(0)?;
            service.host_report_sync_run(ctx, report).await?;
            Ok(None)
        }
        other => Err(PluginError::invalid_request(format!(
            "unknown host function {other}"
        ))),
    }
}

fn write_outcome_json(outcome: WriteOutcome) -> Value {
    outcome.to_json()
}

fn host_error_result(
    result_ty: &wasmtime::component::types::ResultType,
    error: &PluginError,
) -> Val {
    let (tag, message) = error.host_error();
    let variant = Val::Variant(tag.to_owned(), Some(Box::new(Val::String(message))));
    let err = Some(Box::new(variant));
    let _ = result_ty;
    Val::Result(Err(err))
}

fn write_host_result(
    ty: &ComponentFunc,
    outcome: Result<Option<Value>, PluginError>,
    results: &mut [Val],
) {
    if results.is_empty() {
        return;
    }
    let Some(result_ty) = ty.results().next() else {
        return;
    };
    let value = match &result_ty {
        Type::Result(result) => match outcome {
            Ok(Some(json)) => match result.ok() {
                Some(ok_ty) => match json_to_val(&ok_ty, &json) {
                    Ok(value) => Val::Result(Ok(Some(Box::new(value)))),
                    Err(message) => host_error_result(result, &PluginError::internal(message)),
                },
                None => Val::Result(Ok(None)),
            },
            Ok(None) if result.ok().is_none() => Val::Result(Ok(None)),
            Ok(None) => host_error_result(
                result,
                &PluginError::internal("host function returned no value"),
            ),
            Err(error) => host_error_result(result, &error),
        },
        _ => host_error_result_default(&result_ty),
    };
    results[0] = value;
}

/// Kept for future result shapes; produces a host-error result when the
/// declared type is not a `result`.
fn host_error_result_default(_ty: &Type) -> Val {
    Val::Result(Err(Some(Box::new(Val::Variant(
        "internal".to_owned(),
        Some(Box::new(Val::String(
            "unexpected host function result type".to_owned(),
        ))),
    )))))
}

#[cfg(test)]
mod memory_budget_tests {
    use super::{MemoryBudget, ResourceLimiter as _};

    #[test]
    fn every_memory_and_table_of_a_call_shares_one_limit() {
        let mut budget = MemoryBudget { left: 100 };
        assert!(budget.memory_growing(0, 60, None).unwrap());
        // A second memory, which `StoreLimits` would give its own 100.
        assert!(!budget.memory_growing(0, 60, None).unwrap());
        assert!(budget.memory_growing(60, 90, None).unwrap());
        assert!(!budget.table_growing(0, 2, None).unwrap());
        assert!(budget.table_growing(0, 1, None).unwrap());
    }

    #[test]
    fn growth_past_the_declared_maximum_is_not_charged() {
        let mut budget = MemoryBudget { left: 100 };
        assert!(!budget.memory_growing(10, 90, Some(80)).unwrap());
        assert!(!budget.table_growing(0, 5, Some(4)).unwrap());
        assert_eq!(budget.left, 100);
        assert!(budget.memory_growing(10, 80, Some(80)).unwrap());
        assert_eq!(budget.left, 30);
    }
}
