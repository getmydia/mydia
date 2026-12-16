//! The `subtitles` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod delivery;
pub mod entities;
pub mod error;
pub mod format;
pub mod graphql;
mod hooks_impl;
pub mod offset;
pub mod tracks;

use std::sync::Arc;

use axum::Router;
use mydia_db::Db;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use mydia_library::hooks::SubtitleTracks;
use utoipa::OpenApi as _;

pub use error::SubtitlesError;
pub use tracks::{Track, TrackId};

/// The `subtitles` service: track listing and delivery.
#[derive(Debug, Clone)]
pub struct Subtitles {
    db: Db,
}

impl Subtitles {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub fn from_state(state: &AppState) -> Self {
        Self::new(state.db.clone())
    }
}

/// The `subtitles` slice, mounted at `/api/v1/subtitles` (no routes there).
/// Legacy routes: `/api/player/v1/subtitles/...`. Provides the library's
/// [`SubtitleTracks`] hook.
#[derive(Debug, Default, Clone, Copy)]
pub struct SubtitlesFeature;

impl Feature for SubtitlesFeature {
    fn name(&self) -> &'static str {
        "subtitles"
    }

    fn legacy_routes(&self) -> Router<AppState> {
        api::legacy_routes()
    }

    fn legacy_openapi(&self) -> utoipa::openapi::OpenApi {
        api::LegacyDoc::openapi()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        services.insert::<dyn SubtitleTracks>(Arc::new(Subtitles::new(ctx.db.clone())))
    }
}
