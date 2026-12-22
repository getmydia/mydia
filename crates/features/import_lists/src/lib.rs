//! The `import_lists` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod domain;
pub mod entities;
mod error;
pub mod hook;
pub mod jobs;
pub mod provider;
pub mod service;
pub mod settings;

use std::sync::Arc;

use axum::Router;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use utoipa::OpenApi as _;

pub use error::ImportListsError;
pub use hook::TmdbImportListAddHook;
pub use jobs::{
    AutoAddJobOptions, IMPORT_LIST_AUTO_ADD, IMPORT_LIST_SCHEDULER, IMPORT_LIST_SYNC,
    SyncJobOptions, enqueue_auto_add, enqueue_scheduler, enqueue_sync,
};
pub use service::{
    AddPendingStats, CreateFromPresetInput, CreateImportListInput, ImportListAddContext,
    ImportListAddHook, ImportListAddOutcome, ImportListItemCounts, ImportListItemView,
    ImportListSyncCompleted, ImportListView, ImportListsService, PresetView, SyncStats,
    TestConnectionInput, TestConnectionResult, UpdateImportListInput, UpsertOutcome,
};

/// The `import_lists` slice, mounted at `/api/v1/import-lists`: admin REST
/// routes, the TMDB library add hook, and the scheduler/sync/auto-add workers.
#[derive(Debug, Default, Clone, Copy)]
pub struct ImportListsFeature;

impl Feature for ImportListsFeature {
    fn name(&self) -> &'static str {
        "import-lists"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let hook: Arc<dyn ImportListAddHook> = Arc::new(TmdbImportListAddHook::new(
            ctx.db.clone(),
            ctx.clock.clone(),
            ctx.config.clone(),
            ctx.events.clone(),
        ));
        services.insert(hook)
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn mydia_jobs::Worker>> {
        jobs::workers(state)
    }

    fn cron(&self) -> Vec<mydia_jobs::CronEntry> {
        jobs::cron()
    }
}
