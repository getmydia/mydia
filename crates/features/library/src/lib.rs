//! The `library` feature slice. See `AGENTS.md` for what it owns.

pub mod add;
pub mod add_defaults;
pub mod age_column;
pub mod analysis;
mod api;
pub mod api_items;
pub mod auto_search;
pub mod browse;
pub mod calendar;
pub mod candidate_ids;
pub mod database_health_check;
pub mod delete;
pub mod detail;
pub mod download_imports;
pub mod duplicates;
pub mod edits;
mod edl_sidecars;
pub mod entities;
mod episode_links;
pub mod export;
pub mod files;
pub mod filter;
pub mod fix_match;
pub mod franchise;
mod fs_identity;
pub mod graphql;
pub mod health_hooks;
pub mod home;
pub mod hooks;
pub mod ics;
pub mod imports;
pub mod item_actions;
pub mod item_settings;
mod items;
mod jobs;
mod legacy;
pub mod library_path_sync;
mod library_status;
pub mod listing;
pub mod maintenance;
pub mod match_candidates;
pub mod match_media;
pub(crate) mod metadata_changes;
mod metrics;
pub mod minimum_availability;
mod new_episodes;
pub mod nfo;
pub mod pages;
pub mod player_switch;
mod posix;
pub mod posters;
mod quality_hooks;
mod ranking;
pub mod rescan;
pub mod scan;
pub mod scope;
pub mod search;
pub mod season_order;
pub mod segments;
mod service;
pub mod settings;
pub mod show_files;
mod sidecar_reconcile;
pub mod storage;
pub mod storage_summary;
pub mod subtitle_subject;
#[cfg(feature = "test-support")]
pub mod test_support;
pub mod trash;
pub mod trending;
mod trickplay;
pub mod upgrades;
pub mod watch;

pub use download_imports::{RematchDestination, library_type_compatible};
pub use edits::ItemUpdated;
pub use files::{FileRef, PlayableFile, StreamInfo, StreamKind};
pub use items::poster_url;
pub use library_path_sync::RelativePathStats;
pub use library_status::LibraryStatus;
pub use mydia_config::GeneratedMediaBase;
pub use nfo::{NfoEpisode, NfoFile, NfoLibraryPath, NfoMediaItem};
pub use pages::{LibraryItemPageRow, MediaItemPageRow};
pub use service::{Library, LibraryError};
pub use trending::TrendingError;
pub use trickplay::{FileTitle, GeneratedMediaUpdate, Trickplay};

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::{AppState, Feature};
use std::sync::Arc;
use utoipa::OpenApi as _;

/// The `library` slice, mounted at `/api/v1/library`: the listing, counts,
/// detail, edit, calendar and home routes, the Elixir `/api/v1/media/{id}`,
/// the iCal feed at `/calendar/feed/{token}`, and its setting definitions.
#[derive(Debug, Default, Clone, Copy)]
pub struct LibraryFeature;

impl Feature for LibraryFeature {
    fn name(&self) -> &'static str {
        "library"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
            .merge(storage::api::routes())
            .merge(trash::api::routes())
            .merge(imports::api::routes())
            .merge(imports::find_file::api::routes())
            .merge(item_actions::api::routes())
            .merge(posters::api::routes())
    }

    fn migrations(&self) -> Vec<mydia_db::Migration> {
        let mut migrations = age_column::migrations();
        migrations.extend(candidate_ids::migrations());
        migrations.extend(imports::run_files::migrations());
        migrations
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        let mut doc = api::Doc::openapi();
        doc.merge(storage::api::Doc::openapi());
        doc.merge(trash::api::Doc::openapi());
        doc.merge(duplicates::api::Doc::openapi());
        doc.merge(imports::api::Doc::openapi());
        doc.merge(imports::find_file::api::Doc::openapi());
        doc.merge(item_actions::api::Doc::openapi());
        doc.merge(posters::api::Doc::openapi());
        doc
    }

    fn legacy_routes(&self) -> Router<AppState> {
        legacy::routes()
    }

    /// `GET /calendar/feed/{token}`, the iCal feed.
    fn browser_routes(&self) -> Router<AppState> {
        api::browser_routes()
    }

    fn legacy_openapi(&self) -> utoipa::openapi::OpenApi {
        legacy::Doc::openapi()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn config_validators(&self) -> Vec<mydia_config::ConfigValidator> {
        storage::backends::config_validators()
    }

    /// Provides the hooks other slices look up in the library: the `quality`
    /// slice's profile-usage backstop, the files its guide reads, and the
    /// duplicate ranker's quality-profile scorer.
    fn provide(
        &self,
        ctx: &mydia_http::ProvideCtx,
        services: &mut mydia_http::services::ServicesBuilder,
    ) -> Result<(), String> {
        use std::sync::Arc;
        let usage: Arc<dyn mydia_quality::QualityProfileUsage> =
            Arc::new(quality_hooks::LibraryQualityUsage);
        services.insert(usage)?;
        let guide: Arc<dyn mydia_quality::hooks::QualityLibrary> =
            Arc::new(quality_hooks::GuideLibrary { db: ctx.db.clone() });
        services.insert(guide)?;
        let quality = Arc::new(mydia_quality::QualityService::new(
            ctx.db.clone(),
            ctx.config.clone(),
            ctx.events.clone(),
            ctx.clock.clone(),
        ));
        let directory: Arc<dyn mydia_quality::QualityDirectory> = quality;
        let scorer: Arc<dyn duplicates::ProfileScorer> =
            Arc::new(quality_hooks::QualityProfileScorer { directory });
        services.insert(scorer)?;
        let roots = Arc::new(health_hooks::LibraryRootHealth::new());
        services.insert::<dyn mydia_system::hooks::LibraryRootHealthSource>(roots.clone())?;
        services.insert(roots)?;
        services.insert::<dyn mydia_system::hooks::LibraryMetricsSource>(Arc::new(
            metrics::LibraryGauges {
                db: ctx.db.clone(),
                clock: ctx.clock.clone(),
            },
        ))
    }

    /// Wires the local-root probe with this slice's library (`LibraryFeature::
    /// provide` registered it before the services froze).
    fn start(&self, state: &AppState) {
        if let Some(roots) = state.services.get::<health_hooks::LibraryRootHealth>() {
            roots.configure(Library::from_state(state));
        }
    }

    /// Elixir enqueues the one-shot `HdrBackfill`, `MonitoringRepair`, and
    /// `ShowFileRepair` jobs at boot.
    fn after_start(&self, state: &AppState) -> mydia_http::BoxedFuture {
        let state = state.clone();
        Box::pin(async move {
            analysis::enqueue_hdr_backfill(&state).await;
            maintenance::enqueue_monitoring_repair(&state).await;
            maintenance::enqueue_show_file_repair(&state).await;
            let lib = Library::from_state(&state);
            if let Err(error) = lib.reconcile_interrupted_runs().await {
                tracing::error!(%error, "Could not reconcile interrupted import runs");
            }
            if let Err(error) = lib.requeue_stranded_drains().await {
                tracing::error!(%error, "Could not requeue stranded import drains");
            }
            // `Library.StartupSync.sync_all/0`'s second step: populate
            // `library_path_id`/`relative_path` on legacy media files once the
            // settings slice has synced the config's library paths into rows.
            match lib.count_files_needing_fix().await {
                Ok(0) => {}
                Ok(count) => {
                    tracing::info!(
                        files = count,
                        "[StartupSync] Populating media file relative paths"
                    );
                    match lib.populate_relative_paths().await {
                        Ok(report) => {
                            tracing::info!(
                                updated = report.updated,
                                orphaned = report.orphaned,
                                failed = report.failed,
                                "[StartupSync] Populated relative paths"
                            );
                        }
                        Err(error) => {
                            tracing::error!(%error, "[StartupSync] Failed populating relative paths");
                        }
                    }
                }
                Err(error) => tracing::error!(%error, "[StartupSync] Failed counting media files"),
            }
            // `Mydia.Library.DatabaseHealthCheck.run/0`, after `StartupSync` as
            // in `Application.start`.
            let jobs = state.services.get::<mydia_jobs::Jobs>();
            lib.run_database_health_check(jobs.as_deref()).await;
        })
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn mydia_jobs::Worker>> {
        jobs::workers(state)
    }

    fn cron(&self) -> Vec<mydia_jobs::CronEntry> {
        jobs::cron()
    }
}
