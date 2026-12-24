//! The `subtitles` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod candidate;
pub mod chain;
pub mod cues;
pub mod delivery;
pub mod entities;
pub mod error;
pub mod fill;
mod flight;
pub mod format;
pub mod graphql;
pub mod health;
mod hooks_impl;
pub mod image_track;
pub mod jobs;
mod manage;
mod manage_api;
pub mod offset;
pub mod provider_configs;
pub mod providers;
mod providers_api;
pub mod resync;
pub mod scoring;
pub mod search;
mod session;
pub mod sidecars;
pub mod subtitle_hash;
pub mod track_settings;
pub mod tracks;
pub mod uploader;
mod window;

use std::sync::Arc;

use axum::Router;
use mydia_core::clock::{Clock, SystemClock};
use mydia_db::Db;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use mydia_jobs::Jobs;
use mydia_library::hooks::{SubtitleRemoval, SubtitleTracks};
use mydia_library::{Library, PlayableFile};
use utoipa::OpenApi as _;

pub use error::SubtitlesError;
pub use fill::{FillState, FillTuning};
pub use image_track::ImageTrackState;
pub use tracks::{Track, TrackId};

/// The `subtitles` service: track listing and delivery.
#[derive(Clone)]
pub struct Subtitles {
    db: Db,
    clock: Arc<dyn Clock>,
    jobs: Option<Jobs>,
    library: Option<Library>,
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
            library: None,
        }
    }

    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Uses `library` for storage-backed reads, ffmpeg inputs and sidecar
    /// deletion on S3 libraries (Elixir `Mydia.Storage.media_input/1`).
    #[must_use]
    pub fn with_library(mut self, library: Library) -> Self {
        self.library = Some(library);
        self
    }

    /// The storage facade, when a library service is attached.
    pub(crate) fn storage(&self) -> Option<mydia_library::storage::Storage> {
        self.library.as_ref().map(Library::storage)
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
            .with_library(Library::from_state(state))
    }

    fn with_jobs_opt(mut self, jobs: Option<Jobs>) -> Self {
        self.jobs = jobs;
        self
    }

    /// `Delivery.media_input/1`: the ffmpeg/ffprobe input (a local path or a
    /// presigned URL), its mtime and its size. Falls back to `file.local_path`
    /// for a `PlayableFile` built without a library service.
    pub(crate) async fn media_input(
        &self,
        file: &PlayableFile,
    ) -> Result<(String, Option<std::time::SystemTime>, u64), SubtitlesError> {
        let is_s3 = file
            .library_root
            .as_deref()
            .is_some_and(|root| root.starts_with("s3://"));
        if is_s3
            && let Some(library) = &self.library
            && let Ok(source) = library.file_source(file).await
        {
            let input = source
                .input()
                .await
                .map_err(|e| storage_error(e, &source.path))?;
            let entry = source
                .stat()
                .await
                .map_err(|e| storage_error(e, &source.path))?;
            let mtime = std::time::SystemTime::from(entry.mtime);
            return Ok((input, Some(mtime), entry.size));
        }
        let path = file
            .local_path
            .clone()
            .filter(|p| p.is_file())
            .ok_or(SubtitlesError::MediaFileNotFound)?;
        let meta = std::fs::metadata(&path).map_err(|_| SubtitlesError::MediaFileNotFound)?;
        Ok((
            path.to_string_lossy().into_owned(),
            meta.modified().ok(),
            meta.len(),
        ))
    }

    /// Reads a stored path's bytes: a local file or an `s3://` sidecar.
    pub(crate) async fn read_stored_path(&self, path: &str) -> Result<Vec<u8>, SubtitlesError> {
        if path.starts_with("s3://") {
            let storage = self.storage().ok_or(SubtitlesError::FileNotFound)?;
            let source = storage.at(path).await.map_err(|e| storage_error(e, path))?;
            return source.read().await.map_err(|e| storage_error(e, path));
        }
        tokio::fs::read(path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SubtitlesError::FileNotFound
            } else {
                SubtitlesError::Io(e)
            }
        })
    }

    /// Whether a stored path (local or `s3://`) exists.
    pub(crate) async fn stored_path_exists(&self, path: &str) -> bool {
        if path.starts_with("s3://") {
            let Some(storage) = self.storage() else {
                return false;
            };
            return storage.path_exists(path).await;
        }
        tokio::fs::try_exists(path).await.unwrap_or(false)
    }
}

/// Maps a storage failure onto the subtitle error shape.
pub(crate) fn storage_error(
    error: mydia_library::storage::StorageError,
    path: &str,
) -> SubtitlesError {
    if error.is_not_found() {
        SubtitlesError::FileNotFound
    } else {
        tracing::warn!(path, %error, "Storage access failed for subtitle");
        SubtitlesError::NotFound(error.message)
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

    fn migrations(&self) -> Vec<mydia_db::Migration> {
        subtitle_hash::migrations()
    }

    fn routes(&self) -> Router<AppState> {
        providers_api::routes().merge(manage_api::routes())
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        let mut doc = providers_api::Doc::openapi();
        doc.merge(manage_api::Doc::openapi());
        doc
    }

    fn legacy_routes(&self) -> Router<AppState> {
        api::legacy_routes()
    }

    fn legacy_openapi(&self) -> utoipa::openapi::OpenApi {
        api::LegacyDoc::openapi()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let jobs = Jobs::new(ctx.db.clone(), ctx.clock.clone());
        let library = Library::from_parts(
            ctx.db.clone(),
            ctx.clock.clone(),
            ctx.events.clone(),
            &ctx.config,
        );
        let subtitles = Subtitles::new(ctx.db.clone())
            .with_clock(ctx.clock.clone())
            .with_jobs(jobs)
            .with_library(library);
        services.insert::<dyn SubtitleTracks>(Arc::new(subtitles.clone()))?;
        services.insert::<dyn SubtitleRemoval>(Arc::new(subtitles))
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
