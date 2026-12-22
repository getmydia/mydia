//! The Media Servers page's plugin side: the instances of `media_server`
//! plugins with their health, last sync run and linked accounts
//! (`AdminMediaServersLive.Index.load_plugin_instances/1`), and the actions an
//! admin takes on one instance.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_media_servers::{MediaServers, SyncRunView};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::account_links;
use crate::error::PluginError;
use crate::health::InstanceHealthResult;
use crate::instances::{self, InstanceRecord};
use crate::net_gate::Endpoint;
use crate::plugin::Plugin;
use crate::service::PluginsService;

const CATEGORY: &str = "media_server";

const READ_ONLY: &str =
    "This server is configured via environment variables and is read-only in the UI.";

/// The plugin part of the Media Servers page.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginMediaServers)]
pub struct MediaServersView {
    /// Plugins the Add server menu offers: enabled, with a setup flow.
    pub plugins: Vec<AddablePluginView>,
    pub instances: Vec<MediaServerInstanceView>,
    /// Names of the Plex servers still declared the deprecated way
    /// (`MEDIA_SERVER_<N>_*` or `media_servers:`).
    pub legacy_declarations: Vec<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginMediaServerOption)]
pub struct AddablePluginView {
    pub slug: String,
    pub name: String,
}

/// One instance of a media server plugin. Carries no settings and no tokens.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginMediaServer)]
pub struct MediaServerInstanceView {
    pub id: Uuid,
    pub name: String,
    pub enabled: bool,
    /// Declared in the environment or config file.
    pub read_only: bool,
    pub plugin_slug: String,
    pub plugin_name: String,
    /// The plugin has setup screens (accounts, reconnect).
    pub setup: bool,
    pub approved_endpoints: Vec<EndpointView>,
    pub health: InstanceHealthView,
    pub last_run: Option<SyncRunView>,
    pub links: Vec<InstanceLinkView>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginEndpoint)]
pub struct EndpointView {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    /// `scheme://host:port`.
    pub label: String,
}

impl From<&Endpoint> for EndpointView {
    fn from(endpoint: &Endpoint) -> Self {
        Self {
            scheme: endpoint.scheme.clone(),
            host: endpoint.host.clone(),
            port: endpoint.port,
            label: endpoint.label(),
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginInstanceHealth)]
pub struct InstanceHealthView {
    /// `ok`, `degraded`, `unauthorized`, `unreachable`, `unknown`, `disabled`
    /// or `unsupported`.
    pub status: String,
    pub message: Option<String>,
    /// What the operator can do about it: `reconnect` or `confirm_endpoints`.
    pub action: Option<String>,
    pub checked_at: Option<DateTime<Utc>>,
}

impl From<InstanceHealthResult> for InstanceHealthView {
    fn from(result: InstanceHealthResult) -> Self {
        Self {
            status: result.status,
            message: result.message,
            action: result.action,
            checked_at: result.checked_at,
        }
    }
}

/// One Mydia user's link to an account on the server.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginInstanceLink)]
pub struct InstanceLinkView {
    pub id: Uuid,
    /// The account's name on the server, else its id there.
    pub name: String,
    /// `active`, `error` or `disabled`.
    pub status: String,
}

impl PluginsService {
    pub(crate) fn sync_history(&self) -> MediaServers {
        MediaServers::new(
            self.db.clone(),
            self.config.clone(),
            self.events.clone(),
            self.clock.clone(),
            Arc::new(self.jobs()),
        )
    }

    /// Every instance of the active `media_server` plugins, database and
    /// declared alike, enabled or not. Reads caches and the database only.
    pub async fn media_servers(&self) -> Result<MediaServersView, PluginError> {
        let mut plugins = self.registry.list();
        plugins.retain(|plugin| plugin.category.as_deref() == Some(CATEGORY));
        plugins.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.slug.cmp(&b.slug)));

        let mut rows = Vec::new();
        for plugin in &plugins {
            let instances = instances::list(&self.db, &plugin.slug).await?;
            let mut health = self.instance_health_status_map(&instances);
            for instance in instances {
                let health = health
                    .remove(&instance.id)
                    .unwrap_or_else(InstanceHealthResult::unknown);
                rows.push(self.media_server_row(plugin, instance, health).await?);
            }
        }
        Ok(MediaServersView {
            plugins: plugins
                .into_iter()
                .filter(|plugin| plugin.enabled && plugin.setup)
                .map(|plugin| AddablePluginView {
                    slug: plugin.slug,
                    name: plugin.name,
                })
                .collect(),
            instances: rows,
            legacy_declarations: self
                .legacy_declarations()
                .into_iter()
                .map(|declaration| declaration.name)
                .collect(),
        })
    }

    async fn media_server_row(
        &self,
        plugin: &Plugin,
        instance: InstanceRecord,
        health: InstanceHealthResult,
    ) -> Result<MediaServerInstanceView, PluginError> {
        let last_run = self
            .sync_history()
            .last_run(&format!("plugin:{}", plugin.slug), &instance.id.to_string())
            .await
            .map_err(|error| PluginError::internal(error.to_string()))?;
        let links = account_links::list(&self.db, instance.id)
            .await?
            .into_iter()
            .filter(|link| link.role == "user")
            .map(|link| InstanceLinkView {
                id: link.id,
                name: link
                    .external_username
                    .or(link.external_user_id)
                    .unwrap_or_default(),
                status: link.status,
            })
            .collect();
        Ok(MediaServerInstanceView {
            id: instance.id,
            enabled: instance.enabled,
            read_only: instance.is_runtime(),
            approved_endpoints: instance
                .approved_endpoints
                .iter()
                .map(EndpointView::from)
                .collect(),
            name: instance.name,
            plugin_slug: plugin.slug.clone(),
            plugin_name: plugin.name.clone(),
            setup: plugin.setup,
            health: health.into(),
            last_run,
            links,
        })
    }

    /// An instance the UI may change. One declared in the environment or the
    /// config file is refused: the next boot would silently undo the change.
    pub(crate) async fn editable_instance(
        &self,
        slug: &str,
        id: Uuid,
    ) -> Result<InstanceRecord, PluginError> {
        let instance = instances::get_in_slug(&self.db, slug, id)
            .await?
            .ok_or_else(|| PluginError::not_found("instance not found"))?;
        if instance.is_runtime() {
            return Err(PluginError::capability_denied(READ_ONLY));
        }
        Ok(instance)
    }

    /// Runs one instance's schedule now, in the background: a run can take up
    /// to a minute. Works for declared instances too.
    pub async fn start_instance_sync(&self, slug: &str, id: Uuid) -> Result<(), PluginError> {
        instances::get_in_slug(&self.db, slug, id)
            .await?
            .ok_or_else(|| PluginError::not_found("instance not found"))?;
        let service = self.clone();
        let slug = slug.to_owned();
        tokio::spawn(async move {
            if let Err(error) = service.invoke_plugin_schedule(&slug, id).await {
                tracing::warn!(%slug, instance = %id, %error, "plugin instance sync failed");
            }
        });
        Ok(())
    }

    /// Withdraws one approved endpoint, named by value so a stale page can
    /// never remove another one. An endpoint no longer approved is a no-op.
    pub async fn remove_instance_endpoint(
        &self,
        slug: &str,
        id: Uuid,
        endpoint: &Endpoint,
    ) -> Result<InstanceRecord, PluginError> {
        let instance = self.editable_instance(slug, id).await?;
        if !instance.approved_endpoints.contains(endpoint) {
            return Ok(instance);
        }
        instances::remove_endpoint(&self.db, &instance, endpoint).await
    }
}
