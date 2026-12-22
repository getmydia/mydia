//! The `settings` feature slice. See `AGENTS.md` for what it owns.

mod api;
mod browser;
mod config_api;
mod directory;
pub mod entities;
mod error;
mod general;
mod library_paths;
mod library_paths_api;
mod quality_hooks;
mod settings;
mod system_hooks;

pub use error::SettingsError;
pub use general::{ConfigReloaded, InvalidRow, Settings, StoredRow};
pub use library_paths::{
    DefaultKind, LibraryPathInput, LibraryPathOption, LibraryPathSyncStats, LibraryPathView,
    LibraryPaths, LibraryPathsChanged, MOVIE_LIBRARY_TYPES, RUNTIME_ID_PREFIX,
    SERIES_LIBRARY_TYPES, library_path_exists, library_path_exists_as_type,
};

/// The `LibraryPathDirectory` hook over [`LibraryPaths`] for a slice that
/// builds its own `Library` before `Services` freeze (plugins, import lists).
#[must_use]
pub fn library_path_directory(
    db: mydia_db::Db,
    config: ConfigHandle,
    events: mydia_events::EventBus,
    clock: Arc<dyn mydia_core::clock::Clock>,
) -> Arc<dyn LibraryPathDirectory> {
    Arc::new(directory::Directory(LibraryPaths::new(
        db, config, events, clock,
    )))
}
pub use settings::{DEFAULT_LOCALE, LOCALES};

use std::sync::Arc;

use axum::Router;
use mydia_config::{ConfigHandle, SettingDef};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use mydia_library::hooks::LibraryPathDirectory;
use utoipa::OpenApi as _;

/// The `settings` slice, mounted at `/api/v1/settings`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SettingsFeature;

impl Feature for SettingsFeature {
    fn name(&self) -> &'static str {
        "settings"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes().merge(library_paths_api::routes())
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        let mut doc = api::Doc::openapi();
        doc.merge(library_paths_api::Doc::openapi());
        doc
    }

    fn legacy_routes(&self) -> Router<AppState> {
        config_api::routes()
    }

    fn legacy_openapi(&self) -> utoipa::openapi::OpenApi {
        config_api::Doc::openapi()
    }

    fn browser_routes(&self) -> Router<AppState> {
        browser::routes()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let paths = LibraryPaths::new(
            ctx.db.clone(),
            ctx.config.clone(),
            ctx.events.clone(),
            ctx.clock.clone(),
        );
        let directory: Arc<dyn LibraryPathDirectory> = Arc::new(directory::Directory(paths));
        services.insert(directory)?;
        let store: Arc<dyn mydia_system::hooks::InstallIdStore> =
            Arc::new(system_hooks::InstallIdStoreHook::new(
                ctx.db.clone(),
                ctx.config.clone(),
                ctx.events.clone(),
                ctx.clock.clone(),
            ));
        services.insert(store)?;
        let default_profile: Arc<dyn mydia_quality::hooks::DefaultProfileSetting> =
            Arc::new(quality_hooks::DefaultProfileSettingHook::new(
                ctx.db.clone(),
                ctx.config.clone(),
                ctx.events.clone(),
                ctx.clock.clone(),
            ));
        services.insert(default_profile)?;
        Ok(())
    }

    /// `Application.start` runs `Mydia.Library.StartupSync.sync_all/0`, which
    /// syncs the config's runtime library paths into rows before the library
    /// scans; this is its first step (`LibraryPathSync.sync_from_runtime_config/0`).
    fn after_start(&self, state: &AppState) -> mydia_http::BoxedFuture {
        let state = state.clone();
        Box::pin(async move {
            match LibraryPaths::from_state(&state)
                .sync_from_runtime_config()
                .await
            {
                Ok(counts) => {
                    if counts.synced > 0 {
                        tracing::info!(
                            synced = counts.synced,
                            "[StartupSync] Synced runtime library paths to database"
                        );
                    }
                    if counts.disabled > 0 {
                        tracing::info!(
                            disabled = counts.disabled,
                            "[StartupSync] Disabled library paths removed from env config"
                        );
                    }
                }
                Err(error) => {
                    tracing::error!(%error, "[StartupSync] Failed: could not sync library paths");
                }
            }
        })
    }
}
