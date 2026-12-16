//! The `vpn` feature slice. See `AGENTS.md` for what it owns.

mod api;
mod error;
pub mod service;
pub mod settings;

pub use error::VpnError;
pub use service::{VpnConnectivityTest, VpnRestartResult, VpnService, VpnStatus};

use std::sync::Arc;

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use utoipa::OpenApi as _;

/// The `vpn` slice, mounted at `/api/v1/vpn`.
#[derive(Debug, Default, Clone, Copy)]
pub struct VpnFeature;

impl Feature for VpnFeature {
    fn name(&self) -> &'static str {
        "vpn"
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
        services.insert(Arc::new(VpnService::new(ctx.config.clone())))
    }
}
