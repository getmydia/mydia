//! The `metadata` feature slice. See `AGENTS.md` for what it owns.

mod api;
mod cache;
pub mod entities;
mod error;
mod hooks_impl;
mod ignores;
pub mod image_url;
mod language;
mod options;
mod relay;
mod service;
pub mod settings;
mod tvdb;
mod types;

use std::sync::Arc;

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use mydia_library::hooks::CuratedLists;
use utoipa::OpenApi as _;

pub use api::{DiscoverCategory, DiscoverItem, DiscoverPage, IgnoredTitle};
pub use error::MetadataError;
pub use ignores::IgnoreKey;
pub use options::{
    DiscoverOptions, FetchOptions, ImageOptions, SearchOptions, SeasonOptions, SeasonOrder,
};
pub use service::{Metadata, OrderingEpisode, default_append_to_response};
pub use types::{
    CastMember, Collection, CollectionPart, CrewMember, CuratedList, EpisodeData, ExternalIds,
    Genre, ImageData, ImagesResponse, MediaKind, MediaMetadata, Provider, RecommendationPools, Ref,
    ResultsPage, SCHEMA_VERSION, SearchResult, SeasonData, SeasonInfo, Video, WatchProvider,
};

/// The `metadata` slice, mounted at `/api/v1/metadata`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MetadataFeature;

impl Feature for MetadataFeature {
    fn name(&self) -> &'static str {
        "metadata"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let metadata = Metadata::new(ctx.db.clone(), ctx.clock.clone(), ctx.config.clone());
        let lists: Arc<dyn CuratedLists> = Arc::new(metadata.clone());
        services.insert(lists)?;
        services.insert(Arc::new(metadata))
    }
}
