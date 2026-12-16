//! The `remote_access` feature slice. See `AGENTS.md` for what it owns.

pub mod config;
pub mod direct_urls;
pub mod entities;
pub mod graphql;
pub mod hooks_impl;
pub mod host;
pub mod relays;
pub mod settings;

use std::sync::Arc;

use mydia_accounts::hooks::DeviceDirectory;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use mydia_system::hooks::InstanceIdentity;

pub use crate::config::{InstanceConfig, RemoteAccess, RemoteAccessError, RemoteAccessStatus};
pub use crate::host::{P2pHandler, P2pHost, Peer};

use crate::hooks_impl::{Devices, Identity};

/// The `remote_access` slice, mounted at `/api/v1/remote-access` (no routes
/// yet). Provides the [`RemoteAccess`] service and registers `accounts`'
/// [`DeviceDirectory`] and `system`'s [`InstanceIdentity`]; `start` runs the
/// p2p host while remote access is on (restarting it when a
/// `remote_access.*` setting changes) and `stop` shuts it down.
#[derive(Debug, Default, Clone, Copy)]
pub struct RemoteAccessFeature;

impl Feature for RemoteAccessFeature {
    fn name(&self) -> &'static str {
        "remote-access"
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
        services.insert::<dyn DeviceDirectory>(Arc::new(Devices::new(
            ctx.db.clone(),
            ctx.clock.clone(),
            remote.clone(),
        )))?;
        services.insert::<dyn InstanceIdentity>(Arc::new(Identity(remote.clone())))?;
        services.insert(remote)
    }

    fn start(&self, state: &AppState) {
        if let Some(remote) = state.services.get::<RemoteAccess>() {
            remote.spawn_supervisor(&state.events);
        }
    }

    fn stop(&self, state: &AppState) -> BoxedFuture {
        let remote = state.services.get::<RemoteAccess>();
        Box::pin(async move {
            if let Some(remote) = remote {
                remote.shutdown().await;
            }
        })
    }
}
