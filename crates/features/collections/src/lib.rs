//! The `collections` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod entities;
mod favorites;
pub mod fields;
pub mod graphql;
mod hooks_impl;
mod inspect;
pub mod manage;
pub mod presets;
pub mod rules;
pub mod rules_form;
pub mod sections;
mod service;
pub mod settings;
pub mod smart_space;
mod smart_space_api;

use std::sync::Arc;

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::AppState;
use mydia_http::services::ServicesBuilder;
use mydia_http::{Feature, ProvideCtx};
use mydia_library::Library;
use mydia_library::hooks::{EpisodeKeeps, FavoriteState, SearchExtras, SectionExclusions};
use utoipa::OpenApi as _;

pub use service::{CollectionView, Collections, CollectionsError, PlayableItem};

/// The `collections` slice, mounted at `/api/v1/collections`: collections,
/// smart collections and sidebar sections, the player GraphQL fields and the
/// library's favorite, search and section-exclusion hooks.
#[derive(Debug, Default, Clone, Copy)]
pub struct CollectionsFeature;

impl Feature for CollectionsFeature {
    fn name(&self) -> &'static str {
        "collections"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        let mut doc = api::Doc::openapi();
        doc.merge(smart_space_api::Doc::openapi());
        doc
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let library = Library::new(ctx.db.clone(), ctx.clock.clone(), ctx.events.clone());
        let collections = Collections::new(ctx.db.clone(), ctx.clock.clone(), library);
        let favorites: Arc<dyn FavoriteState> = Arc::new(hooks_impl::Hooks(collections.clone()));
        let search: Arc<dyn SearchExtras> = Arc::new(hooks_impl::Hooks(collections.clone()));
        let keeps: Arc<dyn EpisodeKeeps> = Arc::new(hooks_impl::Hooks(collections.clone()));
        let sections: Arc<dyn SectionExclusions> = Arc::new(sections::Exclusions(collections));
        services.insert(favorites)?;
        services.insert(search)?;
        services.insert(keeps)?;
        services.insert(sections)
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn mydia_jobs::Worker>> {
        smart_space::jobs::workers(state)
    }

    fn cron(&self) -> Vec<mydia_jobs::CronEntry> {
        smart_space::jobs::cron()
    }
}
