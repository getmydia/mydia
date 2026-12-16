//! The `collections` feature slice. See `AGENTS.md` for what it owns.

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
pub mod smart_space;

use std::sync::Arc;

use mydia_http::services::ServicesBuilder;
use mydia_http::{Feature, ProvideCtx};
use mydia_library::Library;
use mydia_library::hooks::{FavoriteState, SearchExtras, SectionExclusions};

pub use service::{CollectionView, Collections, CollectionsError};

/// The `collections` slice, mounted at `/api/v1/collections`. No routes yet;
/// it serves the player GraphQL fields and the library's favorite and search
/// hooks.
#[derive(Debug, Default, Clone, Copy)]
pub struct CollectionsFeature;

impl Feature for CollectionsFeature {
    fn name(&self) -> &'static str {
        "collections"
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let library = Library::new(ctx.db.clone(), ctx.clock.clone(), ctx.events.clone());
        let collections = Collections::new(ctx.db.clone(), ctx.clock.clone(), library);
        let favorites: Arc<dyn FavoriteState> = Arc::new(hooks_impl::Hooks(collections.clone()));
        let search: Arc<dyn SearchExtras> = Arc::new(hooks_impl::Hooks(collections.clone()));
        let sections: Arc<dyn SectionExclusions> = Arc::new(sections::Exclusions(collections));
        services.insert(favorites)?;
        services.insert(search)?;
        services.insert(sections)
    }
}
