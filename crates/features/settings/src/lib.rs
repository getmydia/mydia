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
mod settings;
mod system_hooks;

pub use error::SettingsError;
pub use general::{ConfigReloaded, InvalidRow, Settings, StoredRow};
pub use library_paths::{
    DefaultKind, LibraryPathInput, LibraryPathOption, LibraryPathView, LibraryPaths,
    LibraryPathsChanged, RUNTIME_ID_PREFIX, library_path_exists,
};
pub use settings::{DEFAULT_LOCALE, LOCALES};

use std::sync::Arc;

use axum::Router;
use mydia_config::SettingDef;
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
        Ok(())
    }
}
