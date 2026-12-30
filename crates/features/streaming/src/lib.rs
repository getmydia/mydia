//! The `streaming` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod candidates;
pub mod codec_string;
pub mod compat;
mod dashboard;
pub mod direct;
pub mod downloads;
pub mod entities;
pub mod error;
pub mod graphql;
pub mod hls;
pub mod hooks_impl;
mod metrics;
pub mod playback;
pub mod player_switch;
pub mod player_web;
pub mod prefs;
pub mod profile;
pub mod remux;
pub mod settings;
pub mod stream_link;
pub mod thumbnail_generation;
mod thumbnails;

use std::sync::Arc;

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use utoipa::OpenApi as _;

use mydia_library::hooks::{MediaPreferences, WatchState};
use mydia_system::hooks::StreamingMetricsSource;

use crate::direct::DirectSessions;
use crate::downloads::TranscodeJobs;
use crate::hls::hwaccel::{HwAccel, ProbeConfig, SystemRunner, spawn_tool_watcher};
use crate::hls::manager::HlsManager;
use crate::hooks_impl::StreamingHooks;
use crate::metrics::StreamingMetrics;
use crate::playback::Playback;
use crate::prefs::Preferences;

pub use crate::downloads::DownloadJobUpdated;
pub use crate::error::StreamingError;
pub use crate::hls::manager::{SessionEnded, SessionStarted, SessionUpdated};

/// The `streaming` slice, mounted at `/api/v1/streaming` (`POST /stream-link`).
/// Legacy routes: the Elixir `/api/v1/stream/...`, `/api/v1/hls/...`,
/// `/api/v1/playback/...` and `/api/v1/download/...` routes. Browser routes: the Flutter web player at
/// `/player` and stream links at `/stream/{token}/{filename}`. Registers the library's `WatchState` and `MediaPreferences`
/// hooks ([`StreamingHooks`]). Provides the [`DirectSessions`] tracker and
/// runs its reaper, the [`HwAccel`] service, whose hardware and tonemap
/// probe `start` spawns and re-runs when media tools change, and the [`HlsManager`] (reaper and the
/// restriction-change watcher in `start`, boot
/// cleanup in `after_start`, every session ended in `stop`) and the
/// [`TranscodeJobs`] manager (interrupted jobs marked failed in
/// `after_start`, every transcode stopped in `stop`); `settings()`
/// registers its setting definitions.
#[derive(Debug, Default, Clone, Copy)]
pub struct StreamingFeature;

impl Feature for StreamingFeature {
    fn name(&self) -> &'static str {
        "streaming"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
            .merge(dashboard::routes())
            .merge(downloads::transcodes::routes())
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        let mut doc = api::Doc::openapi();
        doc.merge(dashboard::Doc::openapi());
        doc.merge(downloads::transcodes::Doc::openapi());
        doc
    }

    fn legacy_routes(&self) -> Router<AppState> {
        api::legacy_routes()
            .merge(hls::api::routes())
            .merge(playback::api::routes())
            .merge(downloads::api::routes())
            .merge(thumbnails::routes())
    }

    fn legacy_openapi(&self) -> utoipa::openapi::OpenApi {
        let mut doc = api::LegacyDoc::openapi();
        doc.merge(hls::api::Doc::openapi());
        doc.merge(playback::api::Doc::openapi());
        doc.merge(downloads::api::Doc::openapi());
        doc.merge(thumbnails::Doc::openapi());
        doc
    }

    fn browser_routes(&self) -> Router<AppState> {
        player_web::routes().merge(api::browser_routes())
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let hooks = Arc::new(StreamingHooks {
            playback: Playback::new(ctx.db.clone(), ctx.events.clone(), ctx.clock.clone()),
            prefs: Preferences::new(
                ctx.db.clone(),
                ctx.config.clone(),
                ctx.clock.clone(),
                ctx.events.clone(),
            ),
        });
        services.insert::<dyn WatchState>(hooks.clone())?;
        services.insert::<dyn MediaPreferences>(hooks)?;
        let direct = Arc::new(DirectSessions::new(ctx.db.clone(), ctx.clock.clone()));
        services.insert(direct.clone())?;
        let hwaccel = HwAccel::new();
        services.insert(Arc::new(hwaccel.clone()))?;
        services.insert(Arc::new(
            TranscodeJobs::new(ctx.db.clone(), ctx.events.clone(), ctx.clock.clone())
                .with_hwaccel(hwaccel.clone()),
        ))?;
        let hls = Arc::new(
            HlsManager::new(
                ctx.db.clone(),
                ctx.events.clone(),
                ctx.config.clone(),
                ctx.clock.clone(),
            )
            .with_hwaccel(hwaccel),
        );
        services.insert(hls.clone())?;
        services.insert::<dyn StreamingMetricsSource>(Arc::new(StreamingMetrics { hls, direct }))
    }

    fn start(&self, state: &AppState) {
        if let Some(sessions) = state.services.get::<DirectSessions>() {
            sessions.spawn_reaper();
        }
        // Only the player transcodes, so with it off nothing asks for the probe.
        if player_switch::enabled()
            && let Some(hwaccel) = state.services.get::<HwAccel>()
        {
            hwaccel.spawn_probe(ProbeConfig::from_config(&state.config.current()));
            spawn_tool_watcher(
                &state.events,
                state.config.clone(),
                (*hwaccel).clone(),
                Arc::new(SystemRunner),
            );
        }
        if let Some(hls) = state.services.get::<HlsManager>() {
            hls.spawn_reaper();
            hls::access::spawn_watcher(state, &hls);
        }
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn mydia_jobs::Worker>> {
        vec![Arc::new(thumbnail_generation::ThumbnailGeneration::new(
            state.clone(),
        ))]
    }

    fn after_start(&self, state: &AppState) -> BoxedFuture {
        let hls = state.services.get::<HlsManager>();
        let downloads = state.services.get::<TranscodeJobs>();
        Box::pin(async move {
            if let Some(hls) = hls {
                hls.boot_cleanup().await;
            }
            if let Some(downloads) = downloads {
                downloads.boot().await;
            }
        })
    }

    fn stop(&self, state: &AppState) -> BoxedFuture {
        let sessions = state.services.get::<DirectSessions>();
        let hls = state.services.get::<HlsManager>();
        let downloads = state.services.get::<TranscodeJobs>();
        Box::pin(async move {
            if let Some(downloads) = downloads {
                downloads.stop_all().await;
            }
            if let Some(hls) = hls {
                hls.stop_all().await;
            }
            if let Some(sessions) = sessions {
                sessions.stop_all().await;
            }
        })
    }
}
