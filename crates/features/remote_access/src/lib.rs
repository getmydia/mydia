//! The `remote_access` feature slice. See `AGENTS.md` for what it owns.

pub mod acme;
mod api;
mod browser;
pub mod certificates;
pub mod claims;
pub mod config;
pub mod devices;
pub mod direct_urls;
pub mod entities;
pub mod graphql;
pub mod hooks_impl;
pub mod host;
pub mod p2p;
pub mod pairing;
pub mod relays;
pub mod settings;
pub mod tailscale;
pub mod tls;

use std::sync::Arc;

use axum::Router;
use mydia_accounts::hooks::DeviceDirectory;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use mydia_system::hooks::{CertificateHealthSource, InstanceIdentity};
use utoipa::OpenApi as _;

pub use crate::acme::{Acme, AcmeSettings};
pub use crate::certificates::{CertificateError, CertificateInfo, ensure_certificate};
pub use crate::claims::{ClaimCode, ClaimError, Claims};
pub use crate::config::{InstanceConfig, RemoteAccess, RemoteAccessError, RemoteAccessStatus};
pub use crate::devices::{DeviceError, DeviceInfo, Devices};
pub use crate::host::{P2pHandler, P2pHost, Peer};
pub use crate::p2p::RequestHandler;
pub use crate::pairing::{ClaimConsumed, Paired, Pairing, PairingError};
pub use crate::tailscale::Tailscale;

use crate::hooks_impl::{Directory, Identity};

/// The `remote_access` slice, mounted at `/api/v1/remote-access` (devices,
/// claim codes, status and the admin config), plus the `/admin/devices`
/// redirect. Provides the [`RemoteAccess`] service and registers `accounts`'
/// [`DeviceDirectory`] and `system`'s [`InstanceIdentity`] and
/// [`CertificateHealthSource`] ([`Acme`], which the server starts once its
/// HTTPS listener is bound); `start` runs the
/// p2p host while remote access is on (restarting it when a
/// `remote_access.*` setting changes), with [`RequestHandler`] answering
/// peer requests, and sweeps expired claims after 5 s,
/// and `stop` shuts the host down. [`Tailscale`], started by the server with
/// its router, serves the web interface on the user's tailnet.
#[derive(Debug, Default, Clone, Copy)]
pub struct RemoteAccessFeature;

impl Feature for RemoteAccessFeature {
    fn name(&self) -> &'static str {
        "remote-access"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn config_validators(&self) -> Vec<mydia_config::ConfigValidator> {
        vec![settings::validate_relay_urls]
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    fn browser_routes(&self) -> Router<AppState> {
        browser::routes()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let remote = Arc::new(RemoteAccess::new(
            ctx.db.clone(),
            ctx.config.clone(),
            ctx.clock.clone(),
        ));
        services.insert::<dyn DeviceDirectory>(Arc::new(Directory::new(
            ctx.db.clone(),
            ctx.clock.clone(),
            remote.clone(),
        )))?;
        services.insert::<dyn InstanceIdentity>(Arc::new(Identity(remote.clone())))?;
        let acme = Arc::new(Acme::new(&ctx.config.current(), ctx.clock.clone()));
        services.insert::<dyn CertificateHealthSource>(acme.clone())?;
        services.insert(acme)?;
        services.insert(Arc::new(Tailscale::new(
            ctx.config.clone(),
            ctx.clock.clone(),
            ctx.events.clone(),
        )))?;
        services.insert(remote)
    }

    fn start(&self, state: &AppState) {
        if let Some(remote) = state.services.get::<RemoteAccess>() {
            remote
                .host()
                .set_handler(Arc::new(RequestHandler::new(state.clone())));
            remote.spawn_supervisor(&state.events);
        }
        claims::spawn_startup_sweep(state.db.clone(), state.clock.clone());
    }

    fn stop(&self, state: &AppState) -> BoxedFuture {
        if let Some(acme) = state.services.get::<Acme>() {
            acme.stop();
        }
        let remote = state.services.get::<RemoteAccess>();
        let tailscale = state.services.get::<Tailscale>();
        Box::pin(async move {
            if let Some(tailscale) = tailscale {
                tailscale.stop().await;
            }
            if let Some(remote) = remote {
                remote.shutdown().await;
            }
        })
    }
}
