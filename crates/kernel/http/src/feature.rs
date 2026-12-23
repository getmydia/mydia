use std::sync::Arc;

use axum::Router;
use mydia_config::{ConfigHandle, SettingDef};
use mydia_core::clock::Clock;
use mydia_db::{Db, Migration};
use mydia_events::EventBus;
use utoipa::openapi::OpenApi;

use crate::AppState;
use crate::services::ServicesBuilder;

/// The future returned by [`Feature::after_start`].
pub type BoxedFuture = std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// What a feature may use while providing services, before `AppState` exists.
#[derive(Clone)]
pub struct ProvideCtx {
    pub db: Db,
    pub events: EventBus,
    pub clock: Arc<dyn Clock>,
    pub config: ConfigHandle,
}

/// A vertical slice mounted by the server.
///
/// Boot calls the hooks in this order, each across all features in
/// registration order: `migrations`, `settings`, `provide`, `start`,
/// `after_start`, then `workers` and `cron` (the job engine starts with
/// them), then the router is assembled from `routes`, `legacy_routes` and
/// `browser_routes`. After shutdown the job engine stops, then `stop` runs
/// in reverse order.
pub trait Feature: Send + Sync {
    /// Slice name; routes are nested under `/api/v1/{name}`.
    fn name(&self) -> &'static str;

    /// Routes relative to `/api/v1/{name}`.
    fn routes(&self) -> Router<AppState> {
        Router::new()
    }

    /// `OpenAPI` paths relative to `/api/v1/{name}`; the kernel adds the prefix.
    fn openapi(&self) -> OpenApi {
        OpenApi::default()
    }

    /// Elixir API routes outside `/api/v1/{name}`, written with full absolute
    /// paths (`/api/v1/...`). They take precedence over the API 404.
    fn legacy_routes(&self) -> Router<AppState> {
        Router::new()
    }

    /// `OpenAPI` paths for [`Feature::legacy_routes`], merged unprefixed.
    fn legacy_openapi(&self) -> OpenApi {
        OpenApi::default()
    }

    /// Non-API routes merged at `/`, ahead of the SPA fallback.
    fn browser_routes(&self) -> Router<AppState> {
        Router::new()
    }

    fn migrations(&self) -> Vec<Migration> {
        vec![]
    }

    /// Settings this slice owns, shown in the admin UI.
    fn settings(&self) -> Vec<SettingDef> {
        vec![]
    }

    /// Whole-configuration checks this slice owns for a declared list no
    /// config section models (Elixir's schema changeset validations for YAML
    /// or env lists). Run by config load and reload; an error aborts boot.
    fn config_validators(&self) -> Vec<mydia_config::ConfigValidator> {
        vec![]
    }

    /// Registers services other slices may look up. An error aborts boot.
    fn provide(&self, _ctx: &ProvideCtx, _services: &mut ServicesBuilder) -> Result<(), String> {
        Ok(())
    }

    /// Spawns background tasks once every service is provided.
    fn start(&self, _state: &AppState) {}

    /// Boot-time work that must finish before the server listens (Elixir
    /// runs these synchronously in `Application.start`). Awaited for each
    /// feature, in order, after every `start`. Failures are the feature's to
    /// log; they do not abort boot.
    fn after_start(&self, _state: &AppState) -> BoxedFuture {
        Box::pin(async {})
    }

    /// Job workers this slice runs (`mydia_jobs::Worker`), built once with
    /// the finished state, after every `after_start` and before any queue
    /// runs. Each worker's `def().name` must be the Elixir module name its
    /// rows carry (`Mydia.Jobs.LibraryScanner`). Enqueue jobs through the
    /// `mydia_jobs::Jobs` in `Services` (`state.services.get::<Jobs>()`).
    fn workers(&self, _state: &AppState) -> Vec<Arc<dyn mydia_jobs::Worker>> {
        vec![]
    }

    /// Crontab entries for this slice's workers (Elixir `config.exs`
    /// `Oban.Plugins.Cron`). Each must name a worker returned by `workers`.
    fn cron(&self) -> Vec<mydia_jobs::CronEntry> {
        vec![]
    }

    /// Shutdown work (Elixir's `terminate/2`), such as storing buffered
    /// rows. The server awaits it for each feature, in reverse registration
    /// order, once it has stopped serving requests.
    fn stop(&self, _state: &AppState) -> BoxedFuture {
        Box::pin(async {})
    }
}
