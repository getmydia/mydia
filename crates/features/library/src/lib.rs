//! The `library` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod entities;
pub mod hooks;
pub mod listing;
pub mod scope;
mod service;
pub mod settings;

pub use service::{Library, LibraryError};

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::{AppState, Feature};
use utoipa::OpenApi as _;

/// The `library` slice, mounted at `/api/v1/library`: the listing and counts
/// routes, and its setting definitions.
#[derive(Debug, Default, Clone, Copy)]
pub struct LibraryFeature;

impl Feature for LibraryFeature {
    fn name(&self) -> &'static str {
        "library"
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
}
