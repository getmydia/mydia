//! The `subtitles` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod candidate;
pub mod chain;
pub mod delivery;
pub mod entities;
pub mod error;
pub mod format;
pub mod graphql;
pub mod health;
mod hooks_impl;
pub mod image_track;
pub mod jobs;
pub mod offset;
pub mod provider_configs;
pub mod providers;
mod providers_api;
pub mod resync;
pub mod scoring;
pub mod search;
mod session;
pub mod sidecars;
pub mod track_settings;
pub mod tracks;

use std::sync::Arc;

use axum::Router;
use mydia_core::clock::{Clock, SystemClock};
use mydia_db::Db;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use mydia_jobs::Jobs;
use mydia_library::hooks::SubtitleTracks;
use utoipa::OpenApi as _;

pub use error::SubtitlesError;
pub use image_track::ImageTrackState;
pub use tracks::{Track, TrackId};

/// The `subtitles` service: track listing and delivery.
#[derive(Clone)]
pub struct Subtitles {
    db: Db,
    clock: Arc<dyn Clock>,
    jobs: Option<Jobs>,
}

impl std::fmt::Debug for Subtitles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subtitles").finish_non_exhaustive()
    }
}

impl Subtitles {
    /// A service on the system clock.
    pub fn new(db: Db) -> Self {
        Self {
            db,
            clock: Arc::new(SystemClock),
            jobs: None,
        }
    }

    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Enqueues `Mydia.Jobs.SubtitleResync` after a subtitle is adopted or
    /// downloaded. Without one those enqueues are skipped (Elixir logs and
    /// swallows when no Oban instance runs).
    #[must_use]
    pub fn with_jobs(mut self, jobs: Jobs) -> Self {
        self.jobs = Some(jobs);
        self
    }

    pub fn from_state(state: &AppState) -> Self {
        Self::new(state.db.clone())
            .with_clock(state.clock.clone())
            .with_jobs_opt(state.services.get::<Jobs>().map(|jobs| (*jobs).clone()))
    }

    fn with_jobs_opt(mut self, jobs: Option<Jobs>) -> Self {
        self.jobs = jobs;
        self
    }
}

/// The `subtitles` slice, mounted at `/api/v1/subtitles` (the provider
/// configurations). Legacy routes: `/api/player/v1/subtitles/...`. Provides
/// the library's [`SubtitleTracks`] hook. [`search::SubtitleSearch`] reads
/// the provider base URLs ([`providers::Endpoints`]) and circuit breaker
/// ([`health::Health`]) from the services when a test registers them, else
/// the real URLs and the process-wide breaker.
#[derive(Debug, Default, Clone, Copy)]
pub struct SubtitlesFeature;

impl Feature for SubtitlesFeature {
    fn name(&self) -> &'static str {
        "subtitles"
    }

    fn routes(&self) -> Router<AppState> {
        providers_api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        providers_api::Doc::openapi()
    }

    fn legacy_routes(&self) -> Router<AppState> {
        api::legacy_routes()
    }

    fn legacy_openapi(&self) -> utoipa::openapi::OpenApi {
        api::LegacyDoc::openapi()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let jobs = Jobs::new(ctx.db.clone(), ctx.clock.clone());
        services.insert::<dyn SubtitleTracks>(Arc::new(
            Subtitles::new(ctx.db.clone())
                .with_clock(ctx.clock.clone())
                .with_jobs(jobs),
        ))
    }

    /// Spawns the sweep that evicts bitmap-track copies nobody has touched
    /// for seven days.
    fn start(&self, _state: &AppState) {
        image_track::spawn_sweep();
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn mydia_jobs::Worker>> {
        jobs::workers(state)
    }
}
