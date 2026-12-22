//! The `vpn` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod config;
mod error;
pub mod form;
pub mod gate;
pub mod gluetun;
pub mod health;
pub mod leak_check;
pub mod manager;
pub mod preflight;
pub mod providers;
pub mod proxy_form;
pub mod service;
pub mod settings;
pub mod settings_file;
pub mod status;
pub mod tile;
pub mod validation;

pub use config::VpnConfig;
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
        status::publish_on(ctx.events.clone());
        services.insert::<dyn mydia_system::hooks::VpnHealthSource>(Arc::new(health::VpnHealth))?;
        services.insert(Arc::new(VpnService::new(ctx.config.clone())))
    }

    /// Starts the built-in VPN manager: writes the settings file for the
    /// container entrypoint and runs the gate while the VPN is enabled.
    fn after_start(&self, state: &AppState) -> mydia_http::BoxedFuture {
        if let Some(service) = VpnService::from_state(state) {
            service.start_manager(state.events.clone(), None);
        }
        Box::pin(async {})
    }

    fn stop(&self, state: &AppState) -> mydia_http::BoxedFuture {
        if let Some(service) = VpnService::from_state(state) {
            service.stop_manager();
        }
        Box::pin(async {})
    }
}
