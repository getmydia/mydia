//! The `metadata` feature slice. See `AGENTS.md` for what it owns.

pub mod add;
mod api;
mod cache;
pub mod content_rating;
pub mod entities;
mod episode_fetch;
mod error;
mod hooks_impl;
mod ignores;
pub mod image_url;
mod item_actions;
pub mod jobs;
mod language;
pub mod lookup;
pub mod matcher;
pub mod nfo;
mod options;
mod posters;
pub mod regional_sources;
mod related;
mod relay;
pub mod release_match;
pub mod remote_filter;
mod service;
pub mod settings;
mod title_match;
mod tvdb;
mod types;

use std::sync::Arc;

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use mydia_jobs::{CronEntry, Worker};
use mydia_library::Library;
use mydia_library::hooks::{CuratedLists, MediaNfoWriter, MetadataLookup, Recommendations};
use mydia_library::scan::CandidateMatcher;
use utoipa::OpenApi as _;

pub use add::{ResolveError, ResolveOptions, ResolvedAttrs, resolve_attrs};
pub use api::{DiscoverCategory, DiscoverItem, DiscoverPage, IgnoredTitle};
pub use error::MetadataError;
pub use ignores::IgnoreKey;
pub use matcher::{
    AUTO_ACCEPT_THRESHOLD, BatchMatcher, IngestDecision, MatchError, MatchResult, MatchType,
    MetadataCandidateMatcher, MetadataMatcher, ParsedPathInfo, decide_ingest, parse_candidate_path,
};
pub use options::{
    DiscoverOptions, FetchOptions, ImageOptions, SearchOptions, SeasonOptions, SeasonOrder,
};
pub use release_match::{ReleaseMatch, ReleaseMatchOutcome};
pub use remote_filter::{RemoteSignals, classify as classify_category};
pub use service::{Metadata, OrderingEpisode, default_append_to_response};
pub use types::{
    CastMember, Collection, CollectionPart, CrewMember, CuratedList, EpisodeData, ExternalIds,
    Genre, ImageData, ImagesResponse, MediaKind, MediaMetadata, Person, PersonCredit, PersonPage,
    PersonSearchResult, Provider, RecommendationPools, Ref, ResultsPage, SCHEMA_VERSION,
    SearchResult, SeasonData, SeasonInfo, Video, WatchProvider,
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
            .merge(item_actions::routes())
            .merge(posters::routes())
            .merge(episode_fetch::routes())
            .merge(related::routes())
            .merge(release_match::routes())
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        let mut doc = api::Doc::openapi();
        doc.merge(item_actions::Doc::openapi());
        doc.merge(posters::Doc::openapi());
        doc.merge(episode_fetch::Doc::openapi());
        doc.merge(related::Doc::openapi());
        doc.merge(release_match::Doc::openapi());
        doc
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let metadata = Metadata::new(ctx.db.clone(), ctx.clock.clone(), ctx.config.clone());
        let library = Library::new(ctx.db.clone(), ctx.clock.clone(), ctx.events.clone());
        let lookup: Arc<dyn MetadataLookup> = Arc::new(lookup::MetadataLookupImpl::new(
            metadata.clone(),
            library.clone(),
        ));
        let library = library.with_metadata_lookup(lookup.clone());
        let lists: Arc<dyn CuratedLists> = Arc::new(metadata.clone());
        let recommendations: Arc<dyn Recommendations> = Arc::new(metadata.clone());
        let nfo_writer: Arc<dyn MediaNfoWriter> = Arc::new(metadata.clone());
        let matcher: Arc<dyn CandidateMatcher> =
            Arc::new(MetadataCandidateMatcher::new(metadata.clone(), library));
        services.insert(lists)?;
        services.insert(recommendations)?;
        services.insert(lookup)?;
        services.insert(nfo_writer)?;
        services.insert(matcher)?;
        services.insert(Arc::new(metadata))
    }

    fn after_start(&self, state: &AppState) -> BoxedFuture {
        let state = state.clone();
        Box::pin(async move { jobs::enqueue_boot_jobs(&state).await })
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn Worker>> {
        jobs::workers(state)
    }

    fn cron(&self) -> Vec<CronEntry> {
        jobs::cron()
    }
}
