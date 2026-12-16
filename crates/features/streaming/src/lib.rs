//! The `streaming` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;
pub mod graphql;
pub mod player_switch;
pub mod player_web;
pub mod settings;

use mydia_config::SettingDef;
use mydia_http::Feature;

/// The `streaming` slice, mounted at `/api/v1/streaming`. Browser routes: the Flutter web
/// player at `/player`; `settings()` registers its setting definitions.
#[derive(Debug, Default, Clone, Copy)]
pub struct StreamingFeature;

impl Feature for StreamingFeature {
    fn name(&self) -> &'static str {
        "streaming"
    }

    fn browser_routes(&self) -> axum::Router<mydia_http::AppState> {
        player_web::routes()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }
}
