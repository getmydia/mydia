//! The `streaming` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod candidates;
pub mod codec_string;
pub mod compat;
pub mod direct;
pub mod entities;
pub mod graphql;
pub mod hls;
pub mod player_switch;
pub mod player_web;
pub mod profile;
pub mod remux;
pub mod settings;
pub mod stream_link;

use std::sync::Arc;

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use utoipa::OpenApi as _;

use crate::direct::DirectSessions;
use crate::hls::hwaccel::{HwAccel, ProbeConfig};

/// The `streaming` slice, mounted at `/api/v1/streaming` (`POST /stream-link`).
/// Legacy routes: the Elixir `/api/v1/stream/...` routes. Browser routes: the
/// Flutter web player at `/player` and stream links at
/// `/stream/{token}/{filename}`. Provides the [`DirectSessions`] tracker and
/// runs its reaper, and the [`HwAccel`] service, whose hardware and tonemap
/// probe `start` spawns; `settings()` registers its setting definitions.
#[derive(Debug, Default, Clone, Copy)]
pub struct StreamingFeature;

impl Feature for StreamingFeature {
    fn name(&self) -> &'static str {
        "streaming"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    fn legacy_routes(&self) -> Router<AppState> {
        api::legacy_routes()
    }

    fn legacy_openapi(&self) -> utoipa::openapi::OpenApi {
        api::LegacyDoc::openapi()
    }

    fn browser_routes(&self) -> Router<AppState> {
        player_web::routes().merge(api::browser_routes())
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        services.insert(Arc::new(DirectSessions::new(
            ctx.db.clone(),
            ctx.clock.clone(),
        )))?;
        services.insert(Arc::new(HwAccel::new()))
    }

    fn start(&self, state: &AppState) {
        if let Some(sessions) = state.services.get::<DirectSessions>() {
            sessions.spawn_reaper();
        }
        if let Some(hwaccel) = state.services.get::<HwAccel>() {
            hwaccel.spawn_probe(ProbeConfig::from_config(&state.config.current()));
        }
    }

    fn stop(&self, state: &AppState) -> BoxedFuture {
        let sessions = state.services.get::<DirectSessions>();
        Box::pin(async move {
            if let Some(sessions) = sessions {
                sessions.stop_all().await;
            }
        })
    }
}
