//! The `downloads` feature slice. See `AGENTS.md` for what it owns.
#![allow(
    clippy::assigning_clones,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::match_same_arms,
    clippy::struct_excessive_bools,
    reason = "protocol payloads carry wire floats/ints bounded to media sizes and progress               percentages; explicit state maps and Elixir DTO/validation shapes are clearer               listed in full"
)]

mod activity;
mod activity_summary;
mod api;
pub mod blacklist;
pub mod built_in;
mod client_adoption;
pub mod client_configs;
mod client_paths;
pub mod client_removal;
pub mod clients;
pub mod directories;
pub mod disk_guard;
mod early_import;
pub mod entities;
mod error;
pub mod events;
pub mod external_policy;
mod file_preview;
pub mod file_selection;
pub mod grab;
mod grab_counts;
mod grab_recency;
pub mod health;
pub mod history;
mod import_history;
mod import_jobs;
pub mod importer;
mod item_downloads;
pub mod jobs;
pub mod manual_search;
pub mod match_files;
mod matching_api;
mod metadata_key;
mod metrics;
pub mod model;
mod observed_seed_time;
mod observed_upload;
pub mod path_mapping;
pub mod priority;
pub mod queue;
pub mod release_intake;
pub mod rematch;
pub mod removal;
pub mod search_hooks;
pub mod seedbox;
mod seeding_goal;
pub mod seeding_limits;
mod service;
pub mod settings;
mod stalls;
mod titles;
mod torrent_fetch;
pub mod torrent_files;
pub mod torrent_matcher;
mod torrent_removal;
pub mod unmatched;
pub mod untracked;
mod upgrade;
mod upgraded_imports;
pub mod wanted_files;

pub use activity::{DownloadsActivity, Occupied};
pub use client_configs::RUNTIME_CLIENT_PREFIX;
pub use error::DownloadsError;
pub use events::{
    DownloadCompleted, DownloadFailed, DownloadGrabCompleted, DownloadGrabDuplicate,
    DownloadGrabFailed, DownloadImported, DownloadStarted, DownloadUpdated, UnmatchedScanUpdated,
};
pub use grab::{DownloadsGrab, InitiateDownloadOptions, SeasonPack};
pub use grab_counts::DownloadsTrackerGrabCounts;
pub use grab_recency::DownloadsTrackerGrabRecency;
pub use importer::DownloadsImporter;
pub use manual_search::DownloadsManualSearch;
pub use path_mapping::RUNTIME_PATH_MAPPING_PREFIX;
pub use rematch::RematchOutcome;
pub use service::Downloads;
pub use torrent_fetch::PreparedInput;
pub use torrent_removal::DownloadsTorrentRemoval;
pub use upgrade::DownloadsUpgradeHooks;

use std::sync::Arc;

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use mydia_jobs::{CronEntry, Worker};
use mydia_library::hooks::{DownloadActivity, DownloadImporter, TorrentRemoval};
use utoipa::OpenApi as _;

/// The `downloads` slice, mounted at `/api/v1/downloads`.
#[derive(Debug, Default, Clone, Copy)]
pub struct DownloadsFeature;

impl Feature for DownloadsFeature {
    fn name(&self) -> &'static str {
        "downloads"
    }

    fn migrations(&self) -> Vec<mydia_db::Migration> {
        upgraded_imports::migrations()
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
            .merge(matching_api::routes())
            .merge(item_downloads::routes())
    }

    /// Phoenix ignores a trailing slash and the generated SPA client asks for
    /// `/api/v1/downloads/`, but axum's nest of `/` answers only
    /// `/api/v1/downloads`.
    fn legacy_routes(&self) -> Router<AppState> {
        api::legacy_routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
            .merge_from(matching_api::Doc::openapi())
            .merge_from(item_downloads::Doc::openapi())
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn config_validators(&self) -> Vec<mydia_config::ConfigValidator> {
        let mut validators = client_configs::config_validators();
        validators.extend(path_mapping::config_validators());
        validators
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let activity: Arc<dyn DownloadActivity> = Arc::new(DownloadsActivity::new(ctx.db.clone()));
        services.insert(activity)?;
        let downloads = Arc::new(
            Downloads::new(
                ctx.db.clone(),
                ctx.config.clone(),
                ctx.clock.clone(),
                ctx.events.clone(),
            )
            .with_debrid_startup_jitter(std::time::Duration::from_secs(30)),
        );
        let importer: Arc<dyn DownloadImporter> =
            Arc::new(DownloadsImporter::new((*downloads).clone()));
        services.insert(importer)?;
        let torrent_removal: Arc<dyn TorrentRemoval> = Arc::new(DownloadsTorrentRemoval::new(
            ctx.db.clone(),
            ctx.clock.clone(),
        ));
        services.insert(torrent_removal)?;
        let grab: Arc<dyn mydia_indexers::hooks::DownloadGrab> =
            Arc::new(DownloadsGrab::new((*downloads).clone()));
        services.insert(grab)?;
        let blacklist: Arc<dyn mydia_indexers::hooks::ReleaseBlacklist> = Arc::new(
            search_hooks::DownloadsReleaseBlacklist::new((*downloads).clone()),
        );
        services.insert(blacklist)?;
        let grab_counts: Arc<dyn mydia_indexers::hooks::TrackerGrabCounts> = Arc::new(
            DownloadsTrackerGrabCounts::new(ctx.db.clone(), ctx.clock.clone()),
        );
        services.insert(grab_counts)?;
        let grab_recency: Arc<dyn mydia_indexers::hooks::TrackerGrabRecency> =
            Arc::new(DownloadsTrackerGrabRecency::new(ctx.db.clone()));
        services.insert(grab_recency)?;
        let manual_search: Arc<dyn mydia_indexers::hooks::ManualSearchDownloads> =
            Arc::new(DownloadsManualSearch::new((*downloads).clone()));
        services.insert(manual_search)?;
        let upgrade: Arc<dyn mydia_library::hooks::UpgradeDownloads> =
            Arc::new(DownloadsUpgradeHooks::new((*downloads).clone()));
        services.insert(upgrade)?;
        services
            .insert::<dyn mydia_system::hooks::DownloadClientHealthSource>(downloads.clone())?;
        services.insert::<dyn mydia_system::hooks::BuiltInHealthSource>(downloads.clone())?;
        services.insert::<dyn mydia_system::hooks::DownloadMetricsSource>(downloads.clone())?;
        services.insert(downloads)
    }

    fn start(&self, state: &AppState) {
        if let Some(downloads) = state.services.get::<Downloads>() {
            downloads.configure_library_paths(
                state
                    .services
                    .get::<dyn mydia_library::hooks::LibraryPathDirectory>(),
            );
            downloads.configure_indexers(state.services.get::<mydia_indexers::IndexersService>());
            downloads.spawn_health_scheduler();
        }
    }

    fn after_start(&self, state: &AppState) -> BoxedFuture {
        let state = state.clone();
        Box::pin(async move {
            // Before the job engine: the download monitor treats a client
            // that is not listed as removed.
            Downloads::from_state(&state)
                .start_built_in(built_in::engine::EngineOptions::default())
                .await;
            jobs::enqueue_once(&state).await;
        })
    }

    /// Stops the background client health checks and the built-in torrent
    /// client, waiting for rqbit to exit.
    fn stop(&self, state: &AppState) -> BoxedFuture {
        let downloads = state.services.get::<Downloads>();
        Box::pin(async move {
            if let Some(downloads) = downloads {
                downloads.stop_health_scheduler();
                downloads.stop_built_in().await;
            }
        })
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn Worker>> {
        jobs::workers(state)
    }

    fn cron(&self) -> Vec<CronEntry> {
        jobs::cron()
    }
}
