//! The `media_servers` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod client;
pub mod config;
pub mod entities;
pub mod error;
pub mod health;
pub mod jobs;
pub mod links;
pub mod notifier;
pub mod service;
pub mod settings;
pub mod sync_runs;
pub mod watch_sync;

use std::sync::Arc;

use axum::Router;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use utoipa::OpenApi as _;

pub use client::Jellyfin;
pub use config::{MediaServerConfigInput, MediaServerConfigView, ServerConfig};
pub use error::{ClientError, MediaServersError};
pub use health::{HealthView, MediaServersHealth};
pub use links::{
    LinkEntry, LinkInput, LinkUpdateInput, RemoteAccount, RemoteAccountView, SeedResult,
    UpsertOptions, UserLinkView,
};
pub use service::MediaServers;
pub use sync_runs::{RecordRunInput, SyncRunFilter, SyncRunView};
pub use watch_sync::provider::{
    ExternalIds, MappingKind, Provider, RemoteMapping, RemoteState, UserScope,
};
pub use watch_sync::reconciler::{Decision, Side, merge_remotes, resolve};
pub use watch_sync::{
    EngineOptions, JellyfinProvider, RefreshMode, SyncCounts, SyncDirection, WatchSyncEngine,
    WatchSyncError,
};

/// The `media_servers` slice, mounted at `/api/v1/media-servers`. Provides the
/// [`MediaServersHealth`] cache; `start` runs its 5-minute checker, `workers`
/// and `cron` register `MediaServerLinkSeed`, `MediaServerWatchedSync` (every
/// 30 minutes, `all_enabled`) and `SyncRunCleanup` (daily at 04:00).
#[derive(Debug, Default, Clone, Copy)]
pub struct MediaServersFeature;

impl Feature for MediaServersFeature {
    fn name(&self) -> &'static str {
        "media-servers"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn config_validators(&self) -> Vec<mydia_config::ConfigValidator> {
        settings::config_validators()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let health = MediaServersHealth::new(
            ctx.db.clone(),
            ctx.config.clone(),
            ctx.events.clone(),
            ctx.clock.clone(),
        );
        services.insert(Arc::new(health))?;
        let jobs = Arc::new(mydia_jobs::Jobs::new(ctx.db.clone(), ctx.clock.clone()));
        let servers = MediaServers::new(
            ctx.db.clone(),
            ctx.config.clone(),
            ctx.events.clone(),
            ctx.clock.clone(),
            jobs,
        );
        services.insert::<dyn mydia_library::hooks::MediaServerNotifier>(notifier::native_notifier(
            servers,
        ))
    }

    fn start(&self, state: &AppState) {
        if let Some(health) = state.services.get::<MediaServersHealth>() {
            health.spawn_scheduler();
        }
    }

    fn stop(&self, state: &AppState) -> BoxedFuture {
        if let Some(health) = state.services.get::<MediaServersHealth>() {
            health.stop();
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
