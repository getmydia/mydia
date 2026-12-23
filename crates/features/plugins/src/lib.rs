//! The `plugins` feature slice. See `AGENTS.md` for what it owns.
//!
//! Backend for the WASM plugin platform: manifest validation, the capability
//! model, installed-plugin lifecycle, instances, KV store, logs, grants and
//! journal, shelves, account links/connections/device flow, setup wizard,
//! SSRF-gated egress, minisign-signed catalogs, the page app routes and the
//! plugin workers. See `PARITY.toml` for the exact remaining gaps.

#![allow(
    clippy::assigning_clones,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::collapsible_if,
    clippy::default_trait_access,
    clippy::doc_markdown,
    clippy::format_collect,
    clippy::items_after_statements,
    clippy::large_enum_variant,
    clippy::manual_let_else,
    clippy::manual_map,
    clippy::map_unwrap_or,
    clippy::match_same_arms,
    clippy::needless_pass_by_value,
    clippy::no_effect_replace,
    clippy::nonminimal_bool,
    clippy::redundant_closure,
    clippy::redundant_closure_for_method_calls,
    clippy::return_self_not_must_use,
    clippy::similar_names,
    clippy::single_match,
    clippy::single_match_else,
    clippy::struct_excessive_bools,
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::type_complexity,
    clippy::uninlined_format_args,
    clippy::unused_async,
    clippy::unused_self,
    clippy::used_underscore_binding,
    clippy::len_zero,
    reason = "ported Elixir shapes and modular service helpers"
)]

pub mod account_links;
pub mod accounts_hooks;
pub mod api;
pub mod capabilities;
pub mod configs;
pub mod connections;
pub mod device_flow;
pub mod endpoints;
pub mod entities;
pub mod error;
pub mod event_selection;
pub mod events;
pub mod frame_token;
pub mod grants;
pub mod health;
pub mod hooks;
pub mod host_functions;
pub mod index;
pub mod instances;
pub mod jobs;
pub mod journal;
pub mod kv;
pub mod logs;
pub mod manifest;
pub mod media_servers;
pub mod net_gate;
pub mod page;
pub mod page_api;
pub mod plugin;
pub mod registry;
pub mod renamed;
pub mod runtime;
pub mod runtime_config;
pub mod service;
pub mod settings;
pub mod setup;
pub mod shelves;
pub mod signature;
pub mod sources;
pub mod wasm_runtime;

pub use error::{PluginError, PluginErrorType};
pub use hooks::PlatformHooks;
pub use plugin::Plugin;
pub use runtime::{GuestRuntime, PageResponse};
pub use service::{Activation, PluginsService};
pub use wasm_runtime::WasmtimeRuntime;

use std::sync::Arc;

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use utoipa::OpenApi as _;

/// The `plugins` slice, mounted at `/api/v1/plugins` with browser routes
/// under `/plugins/{slug}/app`.
#[derive(Debug, Default, Clone, Copy)]
pub struct PluginsFeature;

fn build_service(
    ctx: &ProvideCtx,
    backend: Option<Arc<dyn GuestRuntime>>,
    hooks: Option<Arc<dyn PlatformHooks>>,
) -> Arc<PluginsService> {
    let hooks = hooks.unwrap_or_else(|| {
        Arc::new(hooks::DefaultHooks::new(
            ctx.db.clone(),
            ctx.clock.clone(),
            ctx.events.clone(),
            ctx.config.clone(),
        ))
    });
    let backend = backend.unwrap_or_else(|| WasmtimeRuntime::new());
    let service = Arc::new(PluginsService::new(
        ctx.db.clone(),
        ctx.config.clone(),
        ctx.events.clone(),
        ctx.clock.clone(),
        hooks,
        backend,
    ));
    service.bind_backend();
    service
}

impl Feature for PluginsFeature {
    fn name(&self) -> &'static str {
        "plugins"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    fn browser_routes(&self) -> Router<AppState> {
        page_api::routes()
    }

    fn migrations(&self) -> Vec<mydia_db::Migration> {
        renamed::migrations()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        services.insert::<dyn mydia_accounts::hooks::PluginUserData>(Arc::new(
            accounts_hooks::AccountsHooks::new(ctx.db.clone(), ctx.events.clone()),
        ))?;
        let service = build_service(ctx, None, None);
        services.insert(service)
    }

    fn start(&self, state: &AppState) {
        if let Some(service) = state.services.get::<PluginsService>() {
            service.start_dispatcher();
            service.spawn_instance_health_scheduler();
        }
    }

    fn after_start(&self, state: &AppState) -> BoxedFuture {
        let state = state.clone();
        Box::pin(async move {
            if let Some(service) = state.services.get::<PluginsService>() {
                service.register_plugins().await;
            }
        })
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn mydia_jobs::Worker>> {
        jobs::workers(state)
    }

    fn cron(&self) -> Vec<mydia_jobs::CronEntry> {
        jobs::cron()
    }

    fn stop(&self, state: &AppState) -> BoxedFuture {
        if let Some(service) = state.services.get::<PluginsService>() {
            service.stop_dispatcher();
            service.stop_instance_health_scheduler();
        }
        Box::pin(async {})
    }
}

/// A `plugins` feature with an injected guest runtime and/or platform hooks,
/// for tests and future engine wiring. The server registers the default
/// [`PluginsFeature`].
pub struct ConfiguredPluginsFeature {
    runtime: Arc<dyn GuestRuntime>,
    hooks: Option<Arc<dyn PlatformHooks>>,
}

impl std::fmt::Debug for ConfiguredPluginsFeature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfiguredPluginsFeature")
            .finish_non_exhaustive()
    }
}

impl ConfiguredPluginsFeature {
    pub fn new(runtime: Arc<dyn GuestRuntime>) -> Self {
        Self {
            runtime,
            hooks: None,
        }
    }

    #[must_use]
    pub fn with_hooks(mut self, hooks: Arc<dyn PlatformHooks>) -> Self {
        self.hooks = Some(hooks);
        self
    }
}

impl Feature for ConfiguredPluginsFeature {
    fn name(&self) -> &'static str {
        "plugins"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    fn browser_routes(&self) -> Router<AppState> {
        page_api::routes()
    }

    fn migrations(&self) -> Vec<mydia_db::Migration> {
        renamed::migrations()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        services.insert::<dyn mydia_accounts::hooks::PluginUserData>(Arc::new(
            accounts_hooks::AccountsHooks::new(ctx.db.clone(), ctx.events.clone()),
        ))?;
        let service = build_service(ctx, Some(self.runtime.clone()), self.hooks.clone());
        services.insert(service)
    }

    fn start(&self, state: &AppState) {
        if let Some(service) = state.services.get::<PluginsService>() {
            service.start_dispatcher();
            service.spawn_instance_health_scheduler();
        }
    }

    fn after_start(&self, state: &AppState) -> BoxedFuture {
        let state = state.clone();
        Box::pin(async move {
            if let Some(service) = state.services.get::<PluginsService>() {
                service.register_plugins().await;
            }
        })
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn mydia_jobs::Worker>> {
        jobs::workers(state)
    }

    fn cron(&self) -> Vec<mydia_jobs::CronEntry> {
        jobs::cron()
    }

    fn stop(&self, state: &AppState) -> BoxedFuture {
        if let Some(service) = state.services.get::<PluginsService>() {
            service.stop_dispatcher();
            service.stop_instance_health_scheduler();
        }
        Box::pin(async {})
    }
}
