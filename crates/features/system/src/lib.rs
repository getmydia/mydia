//! The `system` feature slice. See `AGENTS.md` for what it owns.

pub mod activity;
mod api;
mod browser;
pub mod entities;
pub mod recorder;
mod service;
pub mod settings;
pub mod status;
pub mod visibility;

pub use activity::{
    ActivityCategory, ActivityCreated, ActivityPage, ActivityQuery, ActivityView, DatePreset,
};
pub use service::{System, SystemError};

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::{AppState, Feature};
use utoipa::OpenApi as _;

/// The `system` slice, mounted at `/api/v1/system`: the activity feed and
/// status routes, `/health` and `/admin`, the activity recorder, and its
/// setting definitions.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemFeature;

impl Feature for SystemFeature {
    fn name(&self) -> &'static str {
        "system"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    /// `GET /health` and `GET /admin`.
    fn browser_routes(&self) -> Router<AppState> {
        browser::routes()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    /// Starts the uptime clock and the activity recorder.
    fn start(&self, state: &AppState) {
        status::mark_started();
        recorder::spawn(state.db.clone(), state.events.clone(), state.clock.clone());
    }
}
