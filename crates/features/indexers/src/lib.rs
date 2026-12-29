//! The `indexers` feature slice. See `AGENTS.md` for what it owns.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::clone_on_copy,
    clippy::collapsible_if,
    clippy::collapsible_str_replace,
    clippy::doc_markdown,
    clippy::format_push_string,
    clippy::if_same_then_else,
    clippy::items_after_statements,
    clippy::map_unwrap_or,
    clippy::match_same_arms,
    clippy::needless_continue,
    clippy::needless_pass_by_value,
    clippy::nonminimal_bool,
    clippy::ref_option,
    clippy::redundant_closure,
    clippy::redundant_closure_for_method_calls,
    clippy::similar_names,
    clippy::struct_excessive_bools,
    clippy::type_complexity,
    clippy::unnecessary_sort_by,
    clippy::unnecessary_to_owned,
    reason = "ported Elixir data shapes and arithmetic use explicit conversions; keeping the port readable"
)]

pub mod adapters;
pub mod admin;
mod api;
pub mod backoff;
pub mod cardigann;
pub mod category;
pub mod configs;
pub mod definitions;
pub mod download;
pub mod entities;
pub mod error;
pub mod grab_delay;
pub mod health;
pub mod hooks;
pub mod jobs;
pub mod login_flow;
pub mod manual;
mod metrics;
pub mod model;
pub mod profile_limits;
pub mod ranking;
pub mod release_identity;
pub mod release_validator;
pub mod search_events;
pub mod selection;
pub mod service;
pub mod settings;
pub mod sightings;
pub mod stats;
pub mod upgrade_hooks;

pub use error::IndexerError;
pub use hooks::{
    AutoGrabError, DownloadGrab, GrabError, GrabTarget, ManualSearchDownloads, ReleaseBlacklist,
    TrackerGrabCounts, TrackerGrabRecency, UpgradeFinalize,
};
pub use model::{
    BlockingDownload, ManualGrabInput, ManualGrabOutcome, ManualSearchContext, PriorAttempt,
    SearchResult, TrackerTerms,
};
pub use service::{
    IndexerConfigInput, IndexerConfigView, IndexersService, SearchAllOptions, SearchAllResult,
    TrackerRuleInput, TrackerRuleView,
};

use std::sync::Arc;

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use utoipa::OpenApi as _;

/// The `indexers` slice, mounted at `/api/v1/indexers`.
#[derive(Debug, Default, Clone, Copy)]
pub struct IndexersFeature;

impl Feature for IndexersFeature {
    fn name(&self) -> &'static str {
        "indexers"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn legacy_routes(&self) -> Router<AppState> {
        api::trailing_slash_routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn config_validators(&self) -> Vec<mydia_config::ConfigValidator> {
        configs::config_validators()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let service = Arc::new(IndexersService::new(
            ctx.db.clone(),
            ctx.config.clone(),
            ctx.clock.clone(),
            ctx.events.clone(),
        ));
        services.insert::<dyn mydia_system::hooks::IndexerHealthSource>(service.clone())?;
        services.insert::<dyn mydia_system::hooks::IndexerMetricsSource>(service.clone())?;
        let backoffs: Arc<dyn mydia_library::hooks::UpgradeBackoffs> =
            Arc::new(upgrade_hooks::IndexersUpgradeBackoffs::new(ctx.db.clone()));
        services.insert(backoffs)?;
        let upgrade_jobs: Arc<dyn mydia_library::hooks::UpgradeJobFactory> =
            Arc::new(upgrade_hooks::IndexersUpgradeJobs);
        services.insert(upgrade_jobs)?;
        services.insert(service)
    }

    fn start(&self, state: &AppState) {
        if let Some(service) = state.services.get::<IndexersService>() {
            service.cardigann_engines().start();
            service.spawn_health_scheduler();
        }
    }

    fn stop(&self, state: &AppState) -> BoxedFuture {
        if let Some(service) = state.services.get::<IndexersService>() {
            service.stop_health_scheduler();
            service.cardigann_engines().stop();
        }
        Box::pin(async {})
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn mydia_jobs::Worker>> {
        jobs::workers(state)
    }

    fn cron(&self) -> Vec<mydia_jobs::CronEntry> {
        jobs::cron()
    }
}
