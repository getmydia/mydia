//! REST under `/api/v1/plugins`.
//!
//! Admin routes manage installed plugins, sources, instances, setup and logs.
//! Signed-in users have the Integrations/connect flow, plugin pages, page
//! write confirmations, the write journal and shelves. Every handler is thin:
//! it resolves auth, calls [`PluginsService`] (or a sibling module's function)
//! and maps the result to JSON.

#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies query/path types"
)]

use std::collections::HashSet;

use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use mydia_accounts::Accounts;
use mydia_core::auth::Principal;
use mydia_http::auth::{AdminUser, CurrentUser};
use mydia_http::{ApiError, AppState};
use mydia_jobs::Jobs;
use mydia_library::Library;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::account_links;
use crate::configs::{self, ConfigRecord, Origin};
use crate::connections;
use crate::device_flow::{self, Codes, DeviceFlowOptions, PollResult};
use crate::error::PluginError;
use crate::frame_token;
use crate::hooks::ProviderKey;
use crate::index;
use crate::instances::{self, InstanceChanges, InstanceRecord, RemoteAccount};
use crate::journal;
use crate::logs;
use crate::manifest;
use crate::media_servers::{InstanceHealthView, MediaServerInstanceView, MediaServersView};
use crate::needs_setup;
use crate::net_gate::Endpoint;
use crate::page::{PendingRecord, UndoError};
use crate::service::{Activation, PluginsService};
use crate::setup::{SetupEntryStep, SetupScreenView, SetupSessionView};
use crate::shelves::{self, ShelfItemRecord, ShelfView};
use crate::sources::{self, SourceChanges, SourceRecord};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list_installed))
        .route("/store", get(browse_store))
        .route("/sources", get(list_sources).post(add_source))
        .route("/sources/preview", post(preview_source))
        .route("/sources/{id}", delete(remove_source))
        .route("/install", post(install_entry))
        .route("/sideload", post(install_sideload))
        .route("/pages", get(list_pages))
        .route("/media-servers", get(list_media_servers))
        .route("/connectable", get(list_connectable))
        .route("/grants", get(list_grants))
        .route("/grants/{id}", delete(revoke_grant))
        .route("/account-links", get(list_account_links))
        .route("/integrations/{slug}/connect", post(connect_start))
        .route("/integrations/{slug}/poll", post(connect_poll))
        .route("/integrations/{slug}", delete(disconnect))
        .route("/shelves", get(list_shelves))
        .route("/shelves/items/{id}/rate", post(rate_shelf_item))
        .route("/shelves/items/{id}/added", post(record_shelf_added))
        .route("/shelves/items/{id}/undo-rating", post(undo_shelf_rating))
        .route("/{slug}", get(get_installed).delete(remove_plugin))
        .route("/{slug}/approve", post(approve_plugin))
        .route("/{slug}/revoke", post(revoke_plugin))
        .route("/{slug}/enabled", patch(set_enabled))
        .route("/{slug}/settings", patch(update_settings))
        .route("/{slug}/ceilings", put(put_ceilings))
        .route("/{slug}/logs", get(list_logs))
        .route("/{slug}/requests", get(list_requests))
        .route("/{slug}/test", post(test_invoke))
        .route(
            "/{slug}/instances",
            get(list_instances).post(create_instance),
        )
        .route(
            "/{slug}/instances/{id}",
            patch(update_instance).delete(delete_instance),
        )
        .route(
            "/{slug}/instances/{id}/endpoints",
            put(update_endpoints).delete(remove_endpoint),
        )
        .route("/{slug}/instances/{id}/sync", post(sync_instance))
        .route("/{slug}/instances/{id}/health", post(check_health))
        .route("/{slug}/instances/{id}/links", get(list_instance_links))
        .route("/{slug}/setup/start", post(setup_start))
        .route("/{slug}/setup/{session_id}/advance", post(setup_advance))
        .route("/{slug}/setup/{session_id}/poll", post(setup_poll))
        .route("/{slug}/setup/{session_id}/cancel", post(setup_cancel))
        .route("/{slug}/page-session", post(page_session))
        .route(
            "/{slug}/page-session/{session_id}/token",
            post(refresh_frame_token),
        )
        .route("/{slug}/pending", post(get_pending))
        .route("/{slug}/pending/confirm", post(confirm_pending))
        .route("/{slug}/pending/deny", post(deny_pending))
        .route("/{slug}/journal", get(list_journal))
        .route("/{slug}/journal/{id}/undo", post(undo_journal_entry))
        .route(
            "/{slug}/journal/batches/{batch_id}/undo",
            post(undo_journal_batch),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_installed,
        browse_store,
        list_sources,
        add_source,
        preview_source,
        remove_source,
        install_entry,
        install_sideload,
        list_pages,
        list_connectable,
        list_grants,
        revoke_grant,
        list_account_links,
        connect_start,
        connect_poll,
        disconnect,
        list_shelves,
        rate_shelf_item,
        record_shelf_added,
        undo_shelf_rating,
        get_installed,
        remove_plugin,
        approve_plugin,
        revoke_plugin,
        set_enabled,
        update_settings,
        put_ceilings,
        list_logs,
        list_requests,
        test_invoke,
        list_instances,
        create_instance,
        update_instance,
        delete_instance,
        update_endpoints,
        remove_endpoint,
        sync_instance,
        list_media_servers,
        check_health,
        list_instance_links,
        setup_start,
        setup_advance,
        setup_poll,
        setup_cancel,
        page_session,
        refresh_frame_token,
        get_pending,
        confirm_pending,
        deny_pending,
        list_journal,
        undo_journal_entry,
        undo_journal_batch
    ),
    components(schemas(
        PluginConfigView,
        PluginInstanceView,
        PluginSourceView,
        PluginLogView,
        PluginRequestView,
        PluginStoreView,
        PluginStoreItem,
        PluginPageLinkView,
        PluginConnectableView,
        PluginGrantView,
        PluginAccountLinkView,
        PluginFrameTokenView,
        PluginPendingWriteView,
        PluginConfirmResult,
        PluginJournalEntryView,
        PluginShelfView,
        PluginShelfItemView,
        PluginMessageView,
        MediaServersView,
        MediaServerInstanceView,
        InstanceHealthView,
        SetupSessionView,
        SetupScreenView
    )),
    tags((name = "plugins", description = "WASM plugins, instances, integrations, pages and shelves"))
)]
pub(crate) struct Doc;

// ── Schemas ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginShelfFailures)]
pub struct ShelfFailureView {
    pub failing: u64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginConfig)]
pub struct PluginConfigView {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    /// One line saying what the plugin does.
    pub summary: Option<String>,
    /// A `hero-*` icon name.
    pub icon: Option<String>,
    /// What it adds: `page`, `shelf`, `notifications`, `account_sync`, `media_server`.
    pub adds: Vec<String>,
    /// On, but missing a setting or a server it cannot work without.
    pub needs_setup: bool,
    pub enabled: bool,
    pub priority: i32,
    pub source_url: Option<String>,
    pub plugin_source_id: Option<String>,
    pub origin: String,
    pub source_name: Option<String>,
    pub removable: bool,
    pub capabilities: Value,
    pub granted_capabilities: Value,
    pub ungranted_capabilities: Value,
    pub needs_reapproval: bool,
    pub pending_approval: bool,
    pub multi_instance: bool,
    pub category: Option<String>,
    pub setup: bool,
    pub instances: Vec<PluginInstanceView>,
    pub shelf_failures: ShelfFailureView,
    pub network_hosts: Vec<String>,
    pub has_settings: bool,
    /// Without the values of `secret` settings.
    pub settings: Value,
    pub role_ceilings: Value,
    pub settings_schema: Vec<Value>,
    /// Setting keys the environment or config file declares: read-only here,
    /// and dropped from a settings save.
    pub env_keys: Vec<String>,
    /// The newer version the plugin's catalog offers, if any.
    pub available_update: Option<String>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginInstance)]
pub struct PluginInstanceView {
    pub id: String,
    pub plugin_slug: String,
    pub name: String,
    pub enabled: bool,
    /// Without the values of `secret` settings.
    pub settings: Value,
    pub approved_endpoints: Vec<Value>,
    pub remote_accounts: Vec<RemoteAccount>,
    pub last_scheduled_at: Option<DateTime<Utc>>,
    pub schedule_failures: i32,
    pub runtime_key: Option<String>,
    pub source: String,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl PluginInstanceView {
    /// `manifest` is the plugin's, which names the settings to leave out.
    fn from_record(record: &InstanceRecord, manifest: Option<&Value>) -> Self {
        Self {
            id: record.id.to_string(),
            plugin_slug: record.plugin_slug.clone(),
            name: record.name.clone(),
            enabled: record.enabled,
            settings: Value::Object(configs::public_settings(manifest, &record.settings)),
            approved_endpoints: record
                .approved_endpoints
                .iter()
                .map(|e| json!({"scheme": e.scheme, "host": e.host, "port": e.port}))
                .collect(),
            remote_accounts: record.remote_accounts.clone(),
            last_scheduled_at: record.last_scheduled_at,
            schedule_failures: record.schedule_failures,
            runtime_key: record.runtime_key.clone(),
            source: if record.is_runtime() { "runtime" } else { "db" }.to_owned(),
            inserted_at: record.inserted_at,
            updated_at: record.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginSource)]
pub struct PluginSourceView {
    pub id: Option<String>,
    pub url: String,
    pub name: Option<String>,
    pub public_key: Option<String>,
    pub key_id: Option<String>,
    pub official: bool,
    pub declared: bool,
    pub enabled: bool,
    pub last_error: Option<String>,
    pub last_fetched_at: Option<DateTime<Utc>>,
    pub plugin_count: Option<i32>,
    pub removable: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginLog)]
pub struct PluginLogView {
    pub id: String,
    pub slug: String,
    pub invocation_id: String,
    pub source: String,
    pub level: String,
    pub message: Option<String>,
    pub metadata: Value,
    pub test_run: bool,
    pub instance_id: Option<String>,
    pub inserted_at: DateTime<Utc>,
}

impl From<logs::LogRecord> for PluginLogView {
    fn from(log: logs::LogRecord) -> Self {
        Self {
            id: log.id.to_string(),
            slug: log.slug,
            invocation_id: log.invocation_id,
            source: log.source,
            level: log.level,
            message: log.message,
            metadata: log.metadata,
            test_run: log.test_run,
            instance_id: log.instance_id.map(|u| u.to_string()),
            inserted_at: log.inserted_at,
        }
    }
}

/// One gated outbound request (`net_row/1`).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginRequest)]
pub struct PluginRequestView {
    pub id: String,
    pub inserted_at: DateTime<Utc>,
    /// `info`, `warning` or `error`.
    pub severity: String,
    pub method: Option<String>,
    pub url: Option<String>,
    pub host: Option<String>,
    pub status: Option<i64>,
    pub bytes: Option<i64>,
    pub duration_ms: Option<i64>,
    /// `ok`, or why the request failed or was refused.
    pub outcome: Option<String>,
}

impl From<mydia_system::ActivityView> for PluginRequestView {
    fn from(event: mydia_system::ActivityView) -> Self {
        let text = |key: &str| {
            event
                .metadata
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let number = |key: &str| event.metadata.get(key).and_then(Value::as_i64);
        Self {
            method: text("method"),
            url: text("url"),
            host: text("host"),
            status: number("status"),
            bytes: number("bytes"),
            duration_ms: number("duration_ms"),
            outcome: text("outcome"),
            id: event.id.to_string(),
            inserted_at: event.inserted_at,
            severity: event.severity,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginStoreItem)]
pub struct PluginStoreItem {
    pub slug: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    /// One line saying what the plugin does.
    pub summary: Option<String>,
    /// A `hero-*` icon name.
    pub icon: Option<String>,
    /// What it adds, named as in `PluginConfig`.
    pub adds: Vec<String>,
    pub author: Option<String>,
    pub package_url: String,
    pub integrity: String,
    pub source_url: Option<String>,
    pub source_id: Option<String>,
    pub source_name: Option<String>,
    pub manifest: Value,
    pub state: String,
    pub installed_version: Option<String>,
    pub installed_from: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginStore)]
pub struct PluginStoreView {
    pub catalog: Vec<PluginStoreItem>,
    pub status: String,
    pub error: Option<String>,
    pub source_count: usize,
    pub failed_count: usize,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginPageLink)]
pub struct PluginPageLinkView {
    pub slug: String,
    pub title: String,
    pub icon: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginConnectable)]
pub struct PluginConnectableView {
    pub slug: String,
    pub name: String,
    pub client_id: Option<String>,
    pub allowed_hosts: Vec<String>,
    pub connection: Option<PluginAccountLinkView>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginGrant)]
pub struct PluginGrantView {
    pub id: String,
    pub plugin_slug: String,
    pub surface: String,
    pub scope: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginAccountLink)]
pub struct PluginAccountLinkView {
    pub id: String,
    pub instance_id: String,
    /// Set in the signed-in user's own list.
    pub instance_name: Option<String>,
    pub plugin_slug: String,
    /// Set in the signed-in user's own list.
    pub plugin_name: Option<String>,
    pub user_id: Option<String>,
    pub role: String,
    pub source: String,
    pub status: String,
    pub external_user_id: Option<String>,
    pub external_username: Option<String>,
    pub last_error: Option<String>,
}

impl From<account_links::LinkRecord> for PluginAccountLinkView {
    fn from(link: account_links::LinkRecord) -> Self {
        Self {
            id: link.id.to_string(),
            instance_id: link.instance_id.to_string(),
            instance_name: None,
            plugin_slug: link.plugin_slug,
            plugin_name: None,
            user_id: link.user_id.map(|u| u.to_string()),
            role: link.role,
            source: link.source,
            status: link.status,
            external_user_id: link.external_user_id,
            external_username: link.external_username,
            last_error: link.last_error,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginPendingWrite)]
pub struct PluginPendingWriteView {
    pub id: String,
    pub plugin_slug: String,
    pub session_id: String,
    pub op: String,
    pub surface: String,
    pub args: Value,
    pub description: String,
    pub expires_at: DateTime<Utc>,
    pub inserted_at: DateTime<Utc>,
}

impl From<PendingRecord> for PluginPendingWriteView {
    fn from(row: PendingRecord) -> Self {
        Self {
            id: row.id.to_string(),
            plugin_slug: row.plugin_slug,
            session_id: row.session_id,
            op: row.op,
            surface: row.surface,
            args: row.args,
            description: row.description,
            expires_at: row.expires_at,
            inserted_at: row.inserted_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginConfirmResult)]
pub struct PluginConfirmResult {
    pub id: String,
    pub ok: bool,
    pub result: Value,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginJournalEntry)]
pub struct PluginJournalEntryView {
    pub id: String,
    pub plugin_slug: String,
    pub op: String,
    pub surface: String,
    pub args: Value,
    pub result: Value,
    pub inverse: Option<Value>,
    pub description: String,
    pub batch_id: String,
    pub status: String,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<journal::JournalRecord> for PluginJournalEntryView {
    fn from(entry: journal::JournalRecord) -> Self {
        Self {
            id: entry.id.to_string(),
            plugin_slug: entry.plugin_slug,
            op: entry.op,
            surface: entry.surface,
            args: entry.args,
            result: entry.result,
            inverse: entry.inverse,
            description: entry.description,
            batch_id: entry.batch_id,
            status: entry.status,
            inserted_at: entry.inserted_at,
            updated_at: entry.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginShelfItem)]
pub struct PluginShelfItemView {
    pub id: String,
    pub position: i32,
    pub media_type: String,
    pub provider: String,
    pub provider_id: i32,
    pub reason: Option<String>,
    pub title: String,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    /// The user added this title from the shelf.
    pub added: bool,
    /// The library item with this provider id and type, if any.
    pub library_item_id: Option<Uuid>,
    /// Whether that library item is monitored.
    pub library_monitored: Option<bool>,
}

impl PluginShelfItemView {
    fn new(item: &ShelfItemRecord, added: &HashSet<ProviderKey>) -> Self {
        Self {
            id: item.id.to_string(),
            position: item.position,
            media_type: item.media_type.clone(),
            provider: item.provider.clone(),
            provider_id: item.provider_id,
            reason: item.reason.clone(),
            title: item.title.clone(),
            year: item.year,
            poster_path: item.poster_path.clone(),
            added: added.contains(&item.provider_key()),
            library_item_id: None,
            library_monitored: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginShelf)]
pub struct PluginShelfView {
    pub slug: String,
    pub key: String,
    pub title: String,
    pub placement: String,
    pub scope: String,
    pub ttl_seconds: i64,
    pub stale: bool,
    pub filled_at: Option<DateTime<Utc>>,
    pub stale_at: Option<DateTime<Utc>>,
    pub items: Vec<PluginShelfItemView>,
    pub added: Vec<Value>,
}

impl From<ShelfView> for PluginShelfView {
    fn from(view: ShelfView) -> Self {
        Self {
            slug: view.declared.slug,
            key: view.declared.key,
            title: view.declared.title,
            placement: view.declared.placement,
            scope: view.declared.scope,
            ttl_seconds: view.declared.ttl_seconds,
            stale: view.stale,
            filled_at: view.shelf.filled_at,
            stale_at: view.shelf.stale_at,
            items: view
                .items
                .iter()
                .map(|item| PluginShelfItemView::new(item, &view.added))
                .collect(),
            added: view
                .added
                .into_iter()
                .map(|k| {
                    json!({"media_type": k.media_type, "provider": k.provider, "provider_id": k.provider_id})
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginMessage)]
pub struct PluginMessageView {
    pub message: String,
}

fn service(state: &AppState) -> PluginsService {
    PluginsService::from_state(state)
}

async fn manifest_of(state: &AppState, slug: &str) -> Result<Option<Value>, PluginError> {
    Ok(configs::get_by_slug(&state.db, slug)
        .await?
        .and_then(|config| config.manifest))
}

async fn instance_view(
    state: &AppState,
    record: &InstanceRecord,
) -> Result<Json<PluginInstanceView>, ApiError> {
    let manifest = manifest_of(state, &record.plugin_slug).await?;
    Ok(Json(PluginInstanceView::from_record(
        record,
        manifest.as_ref(),
    )))
}

fn parse_instance_id(id: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(id).map_err(|_| ApiError::not_found("instance not found"))
}

fn parse_session_id(id: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(id).map_err(|_| ApiError::not_found("setup session not found"))
}

fn manifest_flag(manifest: Option<&Value>, key: &str) -> bool {
    manifest
        .and_then(|m| m.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The granted `net:http` hosts, else the ones the manifest asks for.
fn network_hosts(granted: &Map<String, Value>, capabilities: &Value) -> Vec<String> {
    granted
        .get("net:http")
        .and_then(Value::as_array)
        .or_else(|| capabilities.get("net:http").and_then(Value::as_array))
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// What the lists show of a manifest besides its name and description.
struct Presentation {
    summary: Option<String>,
    icon: Option<String>,
    adds: Vec<String>,
}

impl Presentation {
    fn of(manifest: Option<&Value>) -> Self {
        let manifest = manifest.unwrap_or(&Value::Null);
        Self {
            summary: manifest
                .get("summary")
                .and_then(Value::as_str)
                .map(str::to_owned),
            icon: manifest::display_icon(manifest).map(str::to_owned),
            adds: manifest::adds(manifest)
                .into_iter()
                .map(str::to_owned)
                .collect(),
        }
    }
}

async fn config_view(
    service: &PluginsService,
    config: &ConfigRecord,
) -> Result<PluginConfigView, PluginError> {
    let manifest_map = config.manifest.as_ref();
    let capabilities = manifest_map
        .and_then(|m| m.get("capabilities"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let settings_schema = manifest_map
        .and_then(|m| m.get("settings_schema"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let multi_instance = manifest_flag(manifest_map, "multi_instance");
    let category = manifest_map
        .and_then(|m| m.get("category"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let setup = manifest_flag(manifest_map, "setup");
    let description = manifest_map
        .and_then(|m| m.get("description"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let settings = service.settings();
    let origin = Origin::of(config, &settings.index_url);
    let rows = sources::list_sources(&service.db).await.unwrap_or_default();
    let source_name = match &origin {
        Origin::Source(id) => index::source_name_for(&rows, *id),
        _ => None,
    };
    let instances = if multi_instance {
        instances::list(&service.db, &config.slug)
            .await?
            .into_iter()
            .map(|i| PluginInstanceView::from_record(&i, manifest_map))
            .collect()
    } else {
        Vec::new()
    };
    let failures = shelves::failure_summary(&service.db, &config.slug).await?;
    let granted = config.granted_capabilities.clone();
    let ungranted = PluginsService::ungranted_capabilities(config);
    let network_hosts = network_hosts(&granted, &capabilities);
    let page_writes =
        capabilities.get("surfaces:write").is_some() && capabilities.get("surfaces:page").is_some();
    let has_settings = (!settings_schema.is_empty() && !multi_instance) || page_writes;
    let pending_approval = capabilities.as_object().is_some_and(|m| !m.is_empty())
        && config.granted_capabilities.is_empty();
    let presentation = Presentation::of(manifest_map);
    let needs_setup = config.enabled
        && !pending_approval
        && manifest_map
            .is_some_and(|m| needs_setup::needs_setup(m, &config.settings, instances.len()));
    Ok(PluginConfigView {
        id: config.id.to_string(),
        slug: config.slug.clone(),
        name: config.name.clone(),
        version: config.version.clone(),
        description,
        summary: presentation.summary,
        icon: presentation.icon,
        adds: presentation.adds,
        needs_setup,
        enabled: config.enabled,
        priority: config.priority,
        source_url: config.source_url.clone(),
        plugin_source_id: config.plugin_source_id.map(|u| u.to_string()),
        origin: origin.as_str().to_owned(),
        source_name,
        removable: origin != Origin::Bundled,
        capabilities,
        granted_capabilities: Value::Object(granted),
        ungranted_capabilities: Value::Object(ungranted.clone()),
        needs_reapproval: PluginsService::needs_reapproval(config),
        pending_approval,
        multi_instance,
        category,
        setup,
        instances,
        shelf_failures: ShelfFailureView {
            failing: failures.failing,
            last_error: failures.last_error,
        },
        network_hosts,
        has_settings,
        settings: Value::Object(configs::public_settings(manifest_map, &config.settings)),
        role_ceilings: Value::Object(config.role_ceilings.clone()),
        settings_schema,
        env_keys: service.declared_setting_keys(config).await,
        available_update: service.available_update(config).await?,
        inserted_at: config.inserted_at,
        updated_at: config.updated_at,
    })
}

fn source_view(record: &SourceRecord) -> PluginSourceView {
    PluginSourceView {
        id: Some(record.id.to_string()),
        url: record.url.clone(),
        name: record.name.clone(),
        public_key: Some(record.public_key.clone()),
        key_id: Some(record.key_id.clone()),
        official: false,
        declared: record.declared,
        enabled: record.enabled,
        last_error: record.last_error.clone(),
        last_fetched_at: record.last_fetched_at,
        plugin_count: record.plugin_count,
        removable: !record.declared,
    }
}

fn undo_error(error: UndoError) -> ApiError {
    match error {
        UndoError::NotFound => ApiError::not_found("journal entry not found"),
        UndoError::Conflict => ApiError::new(
            mydia_core::error::ErrorKind::Conflict,
            "conflict",
            "That changed since, so it was left as it is.",
        ),
        UndoError::Irreversible => ApiError::new(
            mydia_core::error::ErrorKind::Invalid,
            "irreversible",
            "That change can no longer be undone.",
        ),
        UndoError::AlreadyUndone => ApiError::new(
            mydia_core::error::ErrorKind::Conflict,
            "already_undone",
            "That was already undone.",
        ),
        UndoError::Other(err) => ApiError::from(err),
    }
}

// ── Admin: installed plugins ──────────────────────────────────────────────

#[utoipa::path(
    get,
    path = "",
    operation_id = "plugins_list_installed",
    tag = "plugins",
    responses((status = 200, description = "Installed plugins", body = Vec<PluginConfigView>))
)]
async fn list_installed(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<PluginConfigView>>, ApiError> {
    let svc = service(&state);
    let configs = svc.list_configs().await?;
    let mut out = Vec::with_capacity(configs.len());
    for config in &configs {
        out.push(config_view(&svc, config).await?);
    }
    Ok(Json(out))
}

#[utoipa::path(
    get,
    path = "/{slug}",
    operation_id = "plugins_get_installed",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    responses((status = 200, description = "Installed plugin", body = PluginConfigView))
)]
async fn get_installed(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<PluginConfigView>, ApiError> {
    let svc = service(&state);
    let config = svc.fetch_config(&slug).await?;
    Ok(Json(config_view(&svc, &config).await?))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginEnabledInput)]
struct EnabledInput {
    enabled: bool,
}

#[utoipa::path(
    patch,
    path = "/{slug}/enabled",
    operation_id = "plugins_set_enabled",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    request_body = EnabledInput,
    responses((status = 200, description = "Updated plugin", body = PluginConfigView))
)]
async fn set_enabled(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(input): Json<EnabledInput>,
) -> Result<Json<PluginConfigView>, ApiError> {
    let svc = service(&state);
    svc.set_enabled(&slug, input.enabled).await?;
    let config = svc.fetch_config(&slug).await?;
    Ok(Json(config_view(&svc, &config).await?))
}

#[utoipa::path(
    post,
    path = "/{slug}/approve",
    operation_id = "plugins_approve_plugin",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    responses((status = 200, description = "Approved plugin", body = PluginConfigView))
)]
async fn approve_plugin(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<PluginConfigView>, ApiError> {
    let svc = service(&state);
    svc.approve(&slug).await?;
    let config = svc.fetch_config(&slug).await?;
    Ok(Json(config_view(&svc, &config).await?))
}

#[utoipa::path(
    post,
    path = "/{slug}/revoke",
    operation_id = "plugins_revoke_plugin",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    responses((status = 200, description = "Revoked", body = PluginMessageView))
)]
async fn revoke_plugin(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<PluginMessageView>, ApiError> {
    service(&state).revoke(&slug).await?;
    Ok(Json(PluginMessageView {
        message: "revoked".into(),
    }))
}

#[utoipa::path(
    delete,
    path = "/{slug}",
    operation_id = "plugins_remove_plugin",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    responses((status = 200, description = "Removed", body = PluginMessageView))
)]
async fn remove_plugin(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<PluginMessageView>, ApiError> {
    service(&state).remove(&slug).await?;
    Ok(Json(PluginMessageView {
        message: "removed".into(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginSettingsInput)]
struct SettingsInput {
    settings: Map<String, Value>,
}

#[utoipa::path(
    patch,
    path = "/{slug}/settings",
    operation_id = "plugins_update_settings",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    request_body = SettingsInput,
    responses((status = 200, description = "Updated plugin", body = PluginConfigView))
)]
async fn update_settings(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(input): Json<SettingsInput>,
) -> Result<Json<PluginConfigView>, ApiError> {
    let svc = service(&state);
    let config = svc.fetch_config(&slug).await?;
    let mut settings = input.settings;
    for key in svc.declared_setting_keys(&config).await {
        settings.remove(&key);
    }
    svc.update_settings(&slug, settings).await?;
    let config = svc.fetch_config(&slug).await?;
    Ok(Json(config_view(&svc, &config).await?))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginCeilingsInput)]
struct CeilingsInput {
    ceilings: Map<String, Value>,
}

#[utoipa::path(
    put,
    path = "/{slug}/ceilings",
    operation_id = "plugins_put_ceilings",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    request_body = CeilingsInput,
    responses((status = 200, description = "Updated plugin", body = PluginConfigView))
)]
async fn put_ceilings(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(input): Json<CeilingsInput>,
) -> Result<Json<PluginConfigView>, ApiError> {
    let svc = service(&state);
    svc.put_ceilings(&slug, &input.ceilings).await?;
    let config = svc.fetch_config(&slug).await?;
    Ok(Json(config_view(&svc, &config).await?))
}

// ── Admin: store / sources / install ──────────────────────────────────────

#[utoipa::path(
    get,
    path = "/store",
    operation_id = "plugins_browse_store",
    tag = "plugins",
    responses((status = 200, description = "Catalog browse result", body = PluginStoreView))
)]
async fn browse_store(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<PluginStoreView>, ApiError> {
    let svc = service(&state);
    let result = svc.browse().await;
    Ok(Json(PluginStoreView {
        catalog: result
            .catalog
            .into_iter()
            .map(|item| {
                let manifest = item.entry.manifest.to_map();
                let presentation = Presentation::of(Some(&manifest));
                PluginStoreItem {
                    slug: item.entry.slug.clone(),
                    name: item.entry.name.clone(),
                    version: item.entry.version.clone(),
                    description: item.entry.description.clone(),
                    summary: presentation.summary,
                    icon: presentation.icon,
                    adds: presentation.adds,
                    author: item.entry.author.clone(),
                    package_url: item.entry.package_url.clone(),
                    integrity: item.entry.integrity.clone(),
                    source_url: item.entry.source_url.clone(),
                    source_id: item.entry.source_id.map(|u| u.to_string()),
                    source_name: item.entry.source_name.clone(),
                    manifest,
                    state: item.state.as_str().to_owned(),
                    installed_version: item.installed_version,
                    installed_from: item.installed_from,
                }
            })
            .collect(),
        status: result.status.to_owned(),
        error: result.error,
        source_count: result.source_count,
        failed_count: result.failed_count,
    }))
}

#[utoipa::path(
    get,
    path = "/sources",
    operation_id = "plugins_list_sources",
    tag = "plugins",
    responses((status = 200, description = "Plugin sources", body = Vec<PluginSourceView>))
)]
async fn list_sources(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<PluginSourceView>>, ApiError> {
    let svc = service(&state);
    let settings = svc.settings();
    let mut sources_out = Vec::new();
    if let Some(official) = index::official_source(&settings) {
        sources_out.push(PluginSourceView {
            id: None,
            url: official.url,
            name: Some("Mydia plugin index".to_owned()),
            public_key: None,
            key_id: Some(crate::signature::fingerprint(&official.public_key)),
            official: true,
            declared: false,
            enabled: true,
            last_error: None,
            last_fetched_at: None,
            plugin_count: None,
            removable: false,
        });
    }
    for row in svc.list_sources().await? {
        sources_out.push(source_view(&row));
    }
    Ok(Json(sources_out))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginSourceInput)]
struct SourceInput {
    url: String,
    #[serde(default)]
    name: Option<String>,
    public_key: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

#[utoipa::path(
    post,
    path = "/sources",
    operation_id = "plugins_add_source",
    tag = "plugins",
    request_body = SourceInput,
    responses((status = 200, description = "Added source", body = PluginSourceView))
)]
async fn add_source(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(input): Json<SourceInput>,
) -> Result<Json<PluginSourceView>, ApiError> {
    let svc = service(&state);
    let record = svc
        .add_source(
            SourceChanges {
                url: Some(input.url),
                name: input.name,
                public_key: input.public_key,
                enabled: input.enabled,
            },
            false,
        )
        .await?;
    Ok(Json(source_view(&record)))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginSourcePreviewInput)]
struct SourcePreviewInput {
    url: String,
}

#[utoipa::path(
    post,
    path = "/sources/preview",
    operation_id = "plugins_preview_source",
    tag = "plugins",
    request_body = SourcePreviewInput,
    responses((status = 200, description = "Source preview", body = Value))
)]
async fn preview_source(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(input): Json<SourcePreviewInput>,
) -> Result<Json<Value>, ApiError> {
    let svc = service(&state);
    let preview = svc.preview_source(&input.url).await?;
    Ok(Json(json!({
        "url": preview.url,
        "name": preview.name,
        "public_key": preview.public_key,
        "fingerprint": preview.fingerprint,
        "plugin_count": preview.plugin_count,
    })))
}

#[utoipa::path(
    delete,
    path = "/sources/{id}",
    operation_id = "plugins_remove_source",
    tag = "plugins",
    params(("id" = String, Path, description = "Source id")),
    responses((status = 200, description = "Removed", body = PluginMessageView))
)]
async fn remove_source(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PluginMessageView>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| ApiError::not_found("plugin source not found"))?;
    service(&state).remove_source(id).await?;
    Ok(Json(PluginMessageView {
        message: "removed".into(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginInstallInput)]
struct InstallInput {
    package_url: String,
    integrity: String,
    manifest: Value,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    source_id: Option<String>,
    #[serde(default)]
    source_name: Option<String>,
    #[serde(default)]
    grants: Option<Map<String, Value>>,
}

#[utoipa::path(
    post,
    path = "/install",
    operation_id = "plugins_install_entry",
    tag = "plugins",
    request_body = InstallInput,
    responses((status = 200, description = "Installed plugin", body = Value))
)]
async fn install_entry(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(input): Json<InstallInput>,
) -> Result<Json<Value>, ApiError> {
    let svc = service(&state);
    let manifest = crate::manifest::Manifest::parse(&input.manifest)?;
    let source_id = match input.source_id.as_deref() {
        Some(id) => Some(Uuid::parse_str(id).map_err(|_| {
            ApiError::new(
                mydia_core::error::ErrorKind::Invalid,
                "invalid",
                "invalid source_id",
            )
        })?),
        None => None,
    };
    let entry = index::Entry {
        slug: manifest.slug.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        description: manifest.description.clone(),
        author: manifest.author.clone(),
        package_url: input.package_url,
        integrity: input.integrity,
        manifest,
        source_url: input.source_url,
        source_id,
        source_name: input.source_name,
    };
    let outcome = svc.install_entry(&entry, input.grants).await?;
    Ok(Json(activation_json(outcome)))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginSideloadInput)]
struct SideloadInput {
    manifest: Value,
    #[serde(default)]
    wasm_base64: Option<String>,
    #[serde(default)]
    approve: bool,
    #[serde(default)]
    source_url: Option<String>,
}

#[utoipa::path(
    post,
    path = "/sideload",
    operation_id = "plugins_install_sideload",
    tag = "plugins",
    request_body = SideloadInput,
    responses((status = 200, description = "Installed plugin", body = Value))
)]
async fn install_sideload(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(input): Json<SideloadInput>,
) -> Result<Json<Value>, ApiError> {
    let svc = service(&state);
    let wasm = match input.wasm_base64 {
        Some(encoded) => {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD
                .decode(encoded.trim())
                .map_err(|_| {
                    ApiError::new(
                        mydia_core::error::ErrorKind::Invalid,
                        "invalid",
                        "wasm_base64 is not valid base64",
                    )
                })?
        }
        None => Vec::new(),
    };
    let outcome = svc
        .install_sideload(input.manifest, wasm, input.approve, input.source_url)
        .await?;
    Ok(Json(activation_json(outcome)))
}

pub fn activation_json(outcome: Activation) -> Value {
    match outcome {
        Activation::Active(plugin) => json!({
            "status": "active",
            "slug": plugin.slug,
            "name": plugin.name,
            "version": plugin.version,
        }),
        Activation::Inactive => json!({"status": "inactive"}),
        Activation::Disabled => json!({"status": "disabled"}),
    }
}

// ── Admin: logs / test ────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct LogsQuery {
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

#[utoipa::path(
    get,
    path = "/{slug}/logs",
    operation_id = "plugins_list_logs",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("level" = Option<String>, Query, description = "Minimum level"),
        ("query" = Option<String>, Query, description = "Message substring"),
        ("limit" = Option<usize>, Query, description = "Max rows")
    ),
    responses((status = 200, description = "Log rows", body = Vec<PluginLogView>))
)]
async fn list_logs(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(query): Query<LogsQuery>,
) -> Result<Json<Vec<PluginLogView>>, ApiError> {
    let level = query.level.as_deref();
    let limit = query.limit.unwrap_or(200).min(1000);
    let rows = logs::recent(&state.db, &slug, level, query.query.as_deref(), limit).await?;
    Ok(Json(rows.into_iter().map(PluginLogView::from).collect()))
}

#[utoipa::path(
    get,
    path = "/{slug}/requests",
    operation_id = "plugins_list_requests",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    responses((
        status = 200,
        description = "The newest 200 outbound requests, newest first",
        body = Vec<PluginRequestView>
    ))
)]
async fn list_requests(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<Vec<PluginRequestView>>, ApiError> {
    let rows = service(&state).network_requests(&slug, 200).await?;
    Ok(Json(
        rows.into_iter().map(PluginRequestView::from).collect(),
    ))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginTestInput)]
struct TestInput {
    event: String,
}

#[utoipa::path(
    post,
    path = "/{slug}/test",
    operation_id = "plugins_test_invoke",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    request_body = TestInput,
    responses((status = 200, description = "Dispatched", body = PluginMessageView))
)]
async fn test_invoke(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(input): Json<TestInput>,
) -> Result<Json<PluginMessageView>, ApiError> {
    service(&state).test_invoke(&slug, &input.event).await?;
    Ok(Json(PluginMessageView {
        message: "dispatched".into(),
    }))
}

// ── Admin: instances / setup ──────────────────────────────────────────────

#[utoipa::path(
    get,
    path = "/{slug}/instances",
    operation_id = "plugins_list_instances",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    responses((status = 200, description = "Plugin instances", body = Vec<PluginInstanceView>))
)]
async fn list_instances(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<Vec<PluginInstanceView>>, ApiError> {
    let rows = instances::list(&state.db, &slug).await?;
    let manifest = manifest_of(&state, &slug).await?;
    Ok(Json(
        rows.iter()
            .map(|row| PluginInstanceView::from_record(row, manifest.as_ref()))
            .collect(),
    ))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginInstanceInput)]
struct InstanceInput {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    settings: Option<Map<String, Value>>,
    #[serde(default)]
    approved_endpoints: Option<Vec<Value>>,
    #[serde(default)]
    remote_accounts: Option<Vec<RemoteAccount>>,
}

fn parse_endpoint_inputs(values: &[Value]) -> Result<Vec<Endpoint>, ApiError> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        let map = value.as_object().ok_or_else(|| {
            PluginError::invalid_request("endpoint must be an object {scheme, host, port}")
        })?;
        let scheme = map
            .get("scheme")
            .and_then(Value::as_str)
            .ok_or_else(|| PluginError::invalid_request("endpoint requires scheme"))?;
        let host = map
            .get("host")
            .and_then(Value::as_str)
            .ok_or_else(|| PluginError::invalid_request("endpoint requires host"))?;
        let port = map.get("port").cloned().unwrap_or(Value::Null);
        out.push(instances::normalize_endpoint_input(scheme, host, &port)?);
    }
    Ok(out)
}

#[utoipa::path(
    post,
    path = "/{slug}/instances",
    operation_id = "plugins_create_instance",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    request_body = InstanceInput,
    responses((status = 200, description = "Created instance", body = PluginInstanceView))
)]
async fn create_instance(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(input): Json<InstanceInput>,
) -> Result<Json<PluginInstanceView>, ApiError> {
    let endpoints = match &input.approved_endpoints {
        Some(values) => parse_endpoint_inputs(values)?,
        None => Vec::new(),
    };
    let record = instances::create(
        &state.db,
        &slug,
        InstanceChanges {
            name: input.name,
            enabled: input.enabled,
            settings: input.settings,
            approved_endpoints: Some(endpoints),
            remote_accounts: input.remote_accounts,
            ..InstanceChanges::default()
        },
    )
    .await?;
    instance_view(&state, &record).await
}

#[utoipa::path(
    patch,
    path = "/{slug}/instances/{id}",
    operation_id = "plugins_update_instance",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("id" = String, Path, description = "Instance id")
    ),
    request_body = InstanceInput,
    responses((status = 200, description = "Updated instance", body = PluginInstanceView))
)]
async fn update_instance(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((slug, id)): Path<(String, String)>,
    Json(input): Json<InstanceInput>,
) -> Result<Json<PluginInstanceView>, ApiError> {
    let existing = service(&state)
        .editable_instance(&slug, parse_instance_id(&id)?)
        .await?;
    // The API never shows secret values, so a client that writes back what it
    // read must not drop them.
    let settings = match input.settings {
        Some(mut settings) => {
            if let Some(manifest) = manifest_of(&state, &slug).await? {
                for key in configs::secret_keys(&manifest) {
                    if let (false, Some(value)) =
                        (settings.contains_key(key), existing.settings.get(key))
                    {
                        settings.insert(key.to_owned(), value.clone());
                    }
                }
            }
            Some(settings)
        }
        None => None,
    };
    let endpoints = match &input.approved_endpoints {
        Some(values) => Some(parse_endpoint_inputs(values)?),
        None => None,
    };
    let record = instances::update(
        &state.db,
        &existing,
        InstanceChanges {
            name: input.name,
            enabled: input.enabled,
            settings,
            approved_endpoints: endpoints,
            remote_accounts: input.remote_accounts,
            ..InstanceChanges::default()
        },
    )
    .await?;
    instance_view(&state, &record).await
}

#[utoipa::path(
    delete,
    path = "/{slug}/instances/{id}",
    operation_id = "plugins_delete_instance",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("id" = String, Path, description = "Instance id")
    ),
    responses((status = 200, description = "Deleted", body = PluginMessageView))
)]
async fn delete_instance(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((slug, id)): Path<(String, String)>,
) -> Result<Json<PluginMessageView>, ApiError> {
    let existing = service(&state)
        .editable_instance(&slug, parse_instance_id(&id)?)
        .await?;
    instances::delete(&state.db, &existing).await?;
    Ok(Json(PluginMessageView {
        message: "deleted".into(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginEndpointsInput)]
struct EndpointsInput {
    endpoints: Vec<Value>,
    #[serde(default)]
    replace: bool,
}

#[utoipa::path(
    put,
    path = "/{slug}/instances/{id}/endpoints",
    operation_id = "plugins_update_endpoints",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("id" = String, Path, description = "Instance id")
    ),
    request_body = EndpointsInput,
    responses((status = 200, description = "Updated instance", body = PluginInstanceView))
)]
async fn update_endpoints(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((slug, id)): Path<(String, String)>,
    Json(input): Json<EndpointsInput>,
) -> Result<Json<PluginInstanceView>, ApiError> {
    let existing = service(&state)
        .editable_instance(&slug, parse_instance_id(&id)?)
        .await?;
    let endpoints = parse_endpoint_inputs(&input.endpoints)?;
    let record = if input.replace {
        instances::replace_endpoints(&state.db, &existing, endpoints).await?
    } else {
        instances::approve_endpoints(&state.db, &existing, endpoints).await?
    };
    instance_view(&state, &record).await
}

#[utoipa::path(
    post,
    path = "/{slug}/instances/{id}/health",
    operation_id = "plugins_check_instance_health",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("id" = String, Path, description = "Instance id")
    ),
    responses((status = 200, description = "Health", body = InstanceHealthView))
)]
async fn check_health(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((slug, id)): Path<(String, String)>,
) -> Result<Json<InstanceHealthView>, ApiError> {
    let id = parse_instance_id(&id)?;
    instances::get_in_slug(&state.db, &slug, id)
        .await?
        .ok_or_else(|| ApiError::not_found("instance not found"))?;
    let result = service(&state).check_instance_health(id, true).await?;
    Ok(Json(result.into()))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct EndpointQuery {
    scheme: String,
    host: String,
    port: u16,
}

#[utoipa::path(
    delete,
    path = "/{slug}/instances/{id}/endpoints",
    operation_id = "plugins_remove_endpoint",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("id" = String, Path, description = "Instance id"),
        EndpointQuery
    ),
    responses((status = 200, description = "Updated instance", body = PluginInstanceView))
)]
async fn remove_endpoint(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((slug, id)): Path<(String, String)>,
    Query(query): Query<EndpointQuery>,
) -> Result<Json<PluginInstanceView>, ApiError> {
    let endpoint =
        instances::normalize_endpoint_input(&query.scheme, &query.host, &json!(query.port))?;
    let record = service(&state)
        .remove_instance_endpoint(&slug, parse_instance_id(&id)?, &endpoint)
        .await?;
    instance_view(&state, &record).await
}

#[utoipa::path(
    post,
    path = "/{slug}/instances/{id}/sync",
    operation_id = "plugins_sync_instance",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("id" = String, Path, description = "Instance id")
    ),
    responses((status = 200, description = "Started", body = PluginMessageView))
)]
async fn sync_instance(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((slug, id)): Path<(String, String)>,
) -> Result<Json<PluginMessageView>, ApiError> {
    service(&state)
        .start_instance_sync(&slug, parse_instance_id(&id)?)
        .await?;
    Ok(Json(PluginMessageView {
        message: "started".into(),
    }))
}

#[utoipa::path(
    get,
    path = "/media-servers",
    operation_id = "plugins_list_media_servers",
    tag = "plugins",
    responses((status = 200, description = "Media server plugins", body = MediaServersView))
)]
async fn list_media_servers(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<MediaServersView>, ApiError> {
    Ok(Json(service(&state).media_servers().await?))
}

#[utoipa::path(
    get,
    path = "/{slug}/instances/{id}/links",
    operation_id = "plugins_list_instance_links",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("id" = String, Path, description = "Instance id")
    ),
    responses((status = 200, description = "Account links", body = Vec<PluginAccountLinkView>))
)]
async fn list_instance_links(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((slug, id)): Path<(String, String)>,
) -> Result<Json<Vec<PluginAccountLinkView>>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| ApiError::not_found("instance not found"))?;
    let _ = instances::get_in_slug(&state.db, &slug, id)
        .await?
        .ok_or_else(|| ApiError::not_found("instance not found"))?;
    let links = account_links::list(&state.db, id).await?;
    Ok(Json(
        links.into_iter().map(PluginAccountLinkView::from).collect(),
    ))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginSetupStartInput)]
struct SetupStartInput {
    /// Without it setup starts a new instance.
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    step: SetupEntryStep,
}

#[utoipa::path(
    post,
    path = "/{slug}/setup/start",
    operation_id = "plugins_setup_start",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    request_body = SetupStartInput,
    responses((status = 200, description = "Setup session", body = SetupSessionView))
)]
async fn setup_start(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(input): Json<SetupStartInput>,
) -> Result<Json<SetupSessionView>, ApiError> {
    let instance_id = input
        .instance_id
        .as_deref()
        .map(parse_instance_id)
        .transpose()?;
    let session = service(&state)
        .setup_start(&slug, instance_id, input.name, input.step)
        .await?;
    Ok(Json(session))
}

#[utoipa::path(
    post,
    path = "/{slug}/setup/{session_id}/advance",
    operation_id = "plugins_setup_advance",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("session_id" = String, Path, description = "Setup session id")
    ),
    request_body = Value,
    responses((status = 200, description = "Setup session", body = SetupSessionView))
)]
async fn setup_advance(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((slug, session_id)): Path<(String, String)>,
    Json(input): Json<Value>,
) -> Result<Json<SetupSessionView>, ApiError> {
    let map = input.as_object().cloned().unwrap_or_default();
    let session = service(&state)
        .setup_advance(&slug, parse_session_id(&session_id)?, map)
        .await?;
    Ok(Json(session))
}

#[utoipa::path(
    post,
    path = "/{slug}/setup/{session_id}/poll",
    operation_id = "plugins_setup_poll",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("session_id" = String, Path, description = "Setup session id")
    ),
    responses((status = 200, description = "Setup session", body = SetupSessionView))
)]
async fn setup_poll(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((slug, session_id)): Path<(String, String)>,
) -> Result<Json<SetupSessionView>, ApiError> {
    let session = service(&state)
        .setup_poll(&slug, parse_session_id(&session_id)?)
        .await?;
    Ok(Json(session))
}

#[utoipa::path(
    post,
    path = "/{slug}/setup/{session_id}/cancel",
    operation_id = "plugins_setup_cancel",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("session_id" = String, Path, description = "Setup session id")
    ),
    responses((status = 200, description = "Cancelled", body = PluginMessageView))
)]
async fn setup_cancel(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path((slug, session_id)): Path<(String, String)>,
) -> Result<Json<PluginMessageView>, ApiError> {
    service(&state)
        .setup_cancel(&slug, parse_session_id(&session_id)?)
        .await?;
    Ok(Json(PluginMessageView {
        message: "cancelled".into(),
    }))
}

// ── User: pages / integrations / grants ───────────────────────────────────

#[utoipa::path(
    get,
    path = "/pages",
    operation_id = "plugins_list_pages",
    tag = "plugins",
    responses((status = 200, description = "Plugin pages", body = Vec<PluginPageLinkView>))
)]
async fn list_pages(
    _user: CurrentUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<PluginPageLinkView>>, ApiError> {
    let svc = service(&state);
    let mut pages: Vec<PluginPageLinkView> = svc
        .registry()
        .list()
        .into_iter()
        .filter(|p| p.enabled && p.granted("surfaces:page"))
        .filter_map(|p| {
            let (title, icon) = p.page_meta()?;
            Some(PluginPageLinkView {
                slug: p.slug,
                title,
                icon,
            })
        })
        .collect();
    pages.sort_by(|a, b| a.title.cmp(&b.title));
    Ok(Json(pages))
}

#[utoipa::path(
    get,
    path = "/connectable",
    operation_id = "plugins_list_connectable",
    tag = "plugins",
    responses((status = 200, description = "Connectable plugins", body = Vec<PluginConnectableView>))
)]
async fn list_connectable(
    CurrentUser(user): CurrentUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<PluginConnectableView>>, ApiError> {
    let mut out = Vec::new();
    for connectable in connections::list_connectable(&state.db).await? {
        let connection = connections::get(&state.db, &connectable.slug, user.user_id)
            .await?
            .map(PluginAccountLinkView::from);
        out.push(PluginConnectableView {
            slug: connectable.slug,
            name: connectable.name,
            client_id: connectable.client_id,
            allowed_hosts: connectable.allowed_hosts,
            connection,
        });
    }
    Ok(Json(out))
}

#[utoipa::path(
    post,
    path = "/integrations/{slug}/connect",
    operation_id = "plugins_connect_start",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    responses((status = 200, description = "Device code", body = Value))
)]
async fn connect_start(
    _user: CurrentUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let Some(connectable) = connections::list_connectable(&state.db)
        .await?
        .into_iter()
        .find(|c| c.slug == slug)
    else {
        return Err(ApiError::not_found("plugin is not connectable"));
    };
    let opts = DeviceFlowOptions::default();
    let code = device_flow::request_code(
        &connectable.descriptor,
        connectable.client_id.as_deref(),
        &connectable.allowed_hosts,
        &slug,
        &opts,
        Some(&state.events),
        &state.config.current(),
    )
    .await?;
    Ok(Json(json!({
        "user_code": code.user_code,
        "device_code": code.device_code,
        "verification_url": code.verification_url,
        "interval_ms": code.interval_ms,
        "expires_in_s": code.expires_in_s,
    })))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginConnectPollInput)]
struct ConnectPollInput {
    user_code: String,
    #[serde(default)]
    device_code: Option<String>,
}

#[utoipa::path(
    post,
    path = "/integrations/{slug}/poll",
    operation_id = "plugins_connect_poll",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    request_body = ConnectPollInput,
    responses((status = 200, description = "Poll result", body = Value))
)]
async fn connect_poll(
    CurrentUser(user): CurrentUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(input): Json<ConnectPollInput>,
) -> Result<Json<Value>, ApiError> {
    let Some(connectable) = connections::list_connectable(&state.db)
        .await?
        .into_iter()
        .find(|c| c.slug == slug)
    else {
        return Err(ApiError::not_found("plugin is not connectable"));
    };
    let opts = DeviceFlowOptions::default();
    let codes = Codes {
        user_code: Some(input.user_code),
        device_code: input.device_code,
    };
    let svc = service(&state);
    let result = device_flow::poll(
        &connectable.descriptor,
        &codes,
        connectable.client_id.as_deref(),
        &connectable.allowed_hosts,
        &slug,
        &opts,
        Some(&state.events),
        &state.config.current(),
    )
    .await;
    match result {
        PollResult::Ok {
            access_token,
            external_user_id,
        } => {
            let attrs = account_links::UserLinkAttrs {
                access_token: Some(access_token),
                external_user_id,
                status: Some("active".to_owned()),
                ..account_links::UserLinkAttrs::default()
            };
            connections::connect(&state.db, state.clock.as_ref(), &slug, user.user_id, attrs)
                .await?;
            Ok(Json(json!({"status": "connected"})))
        }
        PollResult::Pending => Ok(Json(json!({"status": "pending"}))),
        PollResult::SlowDown => Ok(Json(json!({"status": "slow_down"}))),
        PollResult::Expired => Ok(Json(json!({"status": "expired"}))),
        PollResult::Denied => Ok(Json(json!({"status": "denied"}))),
        PollResult::Failed(error) => {
            let _ = svc;
            Ok(Json(json!({"status": "error", "error": error})))
        }
    }
}

#[utoipa::path(
    delete,
    path = "/integrations/{slug}",
    operation_id = "plugins_disconnect",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    responses((status = 200, description = "Disconnected", body = PluginMessageView))
)]
async fn disconnect(
    CurrentUser(user): CurrentUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<PluginMessageView>, ApiError> {
    connections::disconnect(&state.db, &slug, user.user_id).await?;
    Ok(Json(PluginMessageView {
        message: "disconnected".into(),
    }))
}

#[utoipa::path(
    get,
    path = "/grants",
    operation_id = "plugins_list_grants",
    tag = "plugins",
    responses((status = 200, description = "Standing write grants", body = Vec<PluginGrantView>))
)]
async fn list_grants(
    CurrentUser(user): CurrentUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<PluginGrantView>>, ApiError> {
    let rows = crate::grants::list_for_user(&state.db, user.user_id).await?;
    Ok(Json(
        rows.into_iter()
            .map(|g| PluginGrantView {
                id: g.id.to_string(),
                plugin_slug: g.plugin_slug,
                surface: g.surface,
                scope: g.scope,
                created_at: g.inserted_at,
            })
            .collect(),
    ))
}

#[utoipa::path(
    delete,
    path = "/grants/{id}",
    operation_id = "plugins_revoke_grant",
    tag = "plugins",
    params(("id" = String, Path, description = "Grant id")),
    responses((status = 200, description = "Revoked", body = PluginMessageView))
)]
async fn revoke_grant(
    CurrentUser(user): CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PluginMessageView>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| ApiError::not_found("grant not found"))?;
    crate::grants::revoke(&state.db, user.user_id, id).await?;
    Ok(Json(PluginMessageView {
        message: "revoked".into(),
    }))
}

#[utoipa::path(
    get,
    path = "/account-links",
    operation_id = "plugins_list_account_links",
    tag = "plugins",
    responses((status = 200, description = "User account links", body = Vec<PluginAccountLinkView>))
)]
async fn list_account_links(
    CurrentUser(user): CurrentUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<PluginAccountLinkView>>, ApiError> {
    let registry = service(&state).registry().clone();
    let mut views = Vec::new();
    for link in account_links::list_for_user(&state.db, user.user_id).await? {
        if link.role != "user" || link.source == "user_flow" {
            continue;
        }
        let instance = instances::get(&state.db, link.instance_id).await?;
        let plugin = registry.lookup(&link.plugin_slug).ok();
        views.push(PluginAccountLinkView {
            instance_name: instance.map(|instance| instance.name),
            plugin_name: plugin.map(|plugin| plugin.name),
            ..PluginAccountLinkView::from(link)
        });
    }
    Ok(Json(views))
}

// ── User: shelves ─────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct ShelvesQuery {
    #[serde(default)]
    placement: Option<String>,
}

#[utoipa::path(
    get,
    path = "/shelves",
    operation_id = "plugins_list_shelves",
    tag = "plugins",
    params(("placement" = Option<String>, Query, description = "Placement (home)")),
    responses((status = 200, description = "Shelves", body = Vec<PluginShelfView>))
)]
async fn list_shelves(
    CurrentUser(user): CurrentUser,
    State(state): State<AppState>,
    Query(query): Query<ShelvesQuery>,
) -> Result<Json<Vec<PluginShelfView>>, ApiError> {
    let svc = service(&state);
    let placement = query.placement.as_deref().unwrap_or("home");
    let views = svc.shelves_for_user(user.user_id, placement).await?;
    let jobs = state.services.get::<Jobs>().map_or_else(
        || Jobs::new(state.db.clone(), state.clock.clone()),
        |j| (*j).clone(),
    );
    for view in &views {
        if view.stale {
            let _ = shelves::request_fill(&jobs, view.shelf.id).await;
        }
    }
    let mut views: Vec<PluginShelfView> = views.into_iter().map(PluginShelfView::from).collect();
    mark_owned(&state, &user, &mut views).await?;
    Ok(Json(views))
}

/// Links each shelf title the caller has in the library to its item.
async fn mark_owned(
    state: &AppState,
    user: &Principal,
    views: &mut [PluginShelfView],
) -> Result<(), ApiError> {
    let library = Library::from_state(state);
    for kind in ["movie", "tv_show"] {
        let ids = |provider: &str| -> Vec<i64> {
            views
                .iter()
                .flat_map(|view| &view.items)
                .filter(|item| item.media_type == kind && item.provider == provider)
                .map(|item| i64::from(item.provider_id))
                .collect()
        };
        let owned = library
            .library_status(user, kind, &ids("tmdb"), &ids("tvdb"))
            .await?;
        for item in views.iter_mut().flat_map(|view| &mut view.items) {
            if item.media_type != kind {
                continue;
            }
            let id = Some(i64::from(item.provider_id));
            let held = owned.iter().find(|o| match item.provider.as_str() {
                "tmdb" => o.tmdb_id == id,
                "tvdb" => o.tvdb_id == id,
                _ => false,
            });
            item.library_item_id = held.map(|o| o.id);
            item.library_monitored = held.map(|o| o.monitored);
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginShelfRateInput)]
struct ShelfRateInput {
    rating: String,
}

#[utoipa::path(
    post,
    path = "/shelves/items/{id}/rate",
    operation_id = "plugins_rate_shelf_item",
    tag = "plugins",
    params(("id" = String, Path, description = "Shelf item id")),
    request_body = ShelfRateInput,
    responses((status = 200, description = "The rated item, as undo takes it back", body = ShelfItemRecord))
)]
async fn rate_shelf_item(
    CurrentUser(user): CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<ShelfRateInput>,
) -> Result<Json<ShelfItemRecord>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| ApiError::not_found("shelf item not found"))?;
    let item = shelves::rate_item(
        &state.db,
        state.clock.as_ref(),
        user.user_id,
        id,
        &input.rating,
    )
    .await?;
    Ok(Json(item))
}

#[utoipa::path(
    post,
    path = "/shelves/items/{id}/added",
    operation_id = "plugins_record_shelf_added",
    tag = "plugins",
    params(("id" = String, Path, description = "Shelf item id")),
    responses((status = 200, description = "Recorded", body = PluginMessageView))
)]
async fn record_shelf_added(
    CurrentUser(user): CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PluginMessageView>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| ApiError::not_found("shelf item not found"))?;
    shelves::record_added(&state.db, state.clock.as_ref(), user.user_id, id).await?;
    Ok(Json(PluginMessageView {
        message: "recorded".into(),
    }))
}

#[utoipa::path(
    post,
    path = "/shelves/items/{id}/undo-rating",
    operation_id = "plugins_undo_shelf_rating",
    tag = "plugins",
    params(("id" = String, Path, description = "Shelf item id")),
    request_body = ShelfItemRecord,
    responses((status = 200, description = "Restored", body = Value))
)]
async fn undo_shelf_rating(
    CurrentUser(user): CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| ApiError::not_found("shelf item not found"))?;
    let item: ShelfItemRecord = serde_json::from_value(input).map_err(|_| {
        ApiError::new(
            mydia_core::error::ErrorKind::Invalid,
            "invalid",
            "invalid shelf item snapshot",
        )
    })?;
    if item.id != id {
        return Err(ApiError::new(
            mydia_core::error::ErrorKind::Invalid,
            "invalid",
            "shelf item id mismatch",
        ));
    }
    let restored = shelves::undo_rating(
        &state.db,
        &state.events,
        state.clock.as_ref(),
        user.user_id,
        &item,
    )
    .await?;
    Ok(Json(json!({"restored": restored})))
}

// ── User: plugin page session, pending writes, journal ────────────────────

#[utoipa::path(
    post,
    path = "/{slug}/page-session",
    operation_id = "plugins_page_session",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    responses((status = 200, description = "Page session", body = Value))
)]
async fn page_session(
    CurrentUser(principal): CurrentUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (title, icon) = page_of(&state, &slug)?;
    let session_id = Uuid::new_v4().to_string();
    let token = mint_frame_token(&state, &slug, principal.user_id, &session_id).await?;
    crate::grants::prune_sessions(&state.db, principal.user_id, &slug, &session_id).await?;
    let choices = crate::grants::allowed_choices(&state.db, &slug, principal.role.as_str()).await?;
    Ok(Json(json!({
        "slug": slug,
        "title": title,
        "icon": icon,
        "session_id": session_id,
        "frame_token": token,
        "frame_url": format!("/plugins/{slug}/app/?frame_token={token}"),
        "choices": choices,
    })))
}

/// The title and icon of a plugin that may show a page.
fn page_of(state: &AppState, slug: &str) -> Result<(String, String), ApiError> {
    let plugin = service(state)
        .registry()
        .lookup(slug)
        .map_err(|_| ApiError::not_found("plugin not found"))?;
    if !plugin.enabled || !plugin.granted("surfaces:page") {
        return Err(ApiError::not_found("plugin page not found"));
    }
    plugin
        .page_meta()
        .ok_or_else(|| ApiError::not_found("plugin page not found"))
}

async fn mint_frame_token(
    state: &AppState,
    slug: &str,
    user_id: Uuid,
    session_id: &str,
) -> Result<String, ApiError> {
    let accounts = Accounts::new(state.db.clone(), state.clock.clone(), state.events.clone());
    let user = accounts
        .get_user(user_id)
        .await
        .map_err(PluginError::from)?
        .ok_or_else(|| {
            ApiError::new(
                mydia_core::error::ErrorKind::Unauthorized,
                "unauthorized",
                "unknown user",
            )
        })?;
    let credential = frame_token::credential(state, user.id)
        .await?
        .ok_or_else(|| PluginError::internal("no frame credential for the user"))?;
    let claims = frame_token::FrameClaims {
        slug: slug.to_owned(),
        user_id: user.id,
        session_id: session_id.to_owned(),
        credential,
    };
    Ok(frame_token::sign_claims(
        &state.config,
        &claims,
        state.clock.now(),
    )?)
}

/// A fresh frame token for an open page.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginFrameToken)]
pub struct PluginFrameTokenView {
    pub frame_token: String,
}

/// Signs a new frame token for an open page session, whose token expires
/// after an hour (`PluginPageLive.Show`'s `:refresh_frame_token`).
#[utoipa::path(
    post,
    path = "/{slug}/page-session/{session_id}/token",
    operation_id = "plugins_refresh_frame_token",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("session_id" = String, Path, description = "Page session id")
    ),
    responses(
        (status = 200, description = "Frame token", body = PluginFrameTokenView),
        (status = 404, description = "The plugin shows no page")
    )
)]
async fn refresh_frame_token(
    CurrentUser(principal): CurrentUser,
    State(state): State<AppState>,
    Path((slug, session_id)): Path<(String, Uuid)>,
) -> Result<Json<PluginFrameTokenView>, ApiError> {
    page_of(&state, &slug)?;
    let frame_token =
        mint_frame_token(&state, &slug, principal.user_id, &session_id.to_string()).await?;
    Ok(Json(PluginFrameTokenView { frame_token }))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginPendingQueryInput)]
struct PendingQueryInput {
    session_id: String,
    #[serde(default)]
    ids: Vec<String>,
}

#[utoipa::path(
    post,
    path = "/{slug}/pending",
    operation_id = "plugins_get_pending",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    request_body = PendingQueryInput,
    responses((status = 200, description = "Pending writes", body = Vec<PluginPendingWriteView>))
)]
async fn get_pending(
    CurrentUser(principal): CurrentUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(input): Json<PendingQueryInput>,
) -> Result<Json<Vec<PluginPendingWriteView>>, ApiError> {
    let ids = parse_ids(&input.ids)?;
    let rows = service(&state)
        .pending(&slug, principal.user_id, &input.session_id, &ids)
        .await?;
    Ok(Json(
        rows.into_iter().map(PluginPendingWriteView::from).collect(),
    ))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginPendingConfirmInput)]
struct PendingConfirmInput {
    session_id: String,
    ids: Vec<String>,
    choice: String,
}

#[utoipa::path(
    post,
    path = "/{slug}/pending/confirm",
    operation_id = "plugins_confirm_pending",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    request_body = PendingConfirmInput,
    responses((status = 200, description = "Results", body = Vec<PluginConfirmResult>))
)]
async fn confirm_pending(
    CurrentUser(principal): CurrentUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(input): Json<PendingConfirmInput>,
) -> Result<Json<Vec<PluginConfirmResult>>, ApiError> {
    let ids = parse_ids(&input.ids)?;
    let results = service(&state)
        .confirm_pending(&slug, &principal, &input.session_id, &ids, &input.choice)
        .await?;
    Ok(Json(
        results
            .into_iter()
            .map(|value| PluginConfirmResult {
                id: value
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                ok: value.get("ok").and_then(Value::as_bool).unwrap_or(false),
                result: value.get("result").cloned().unwrap_or(Value::Null),
                error: value
                    .get("error")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
            .collect(),
    ))
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = PluginPendingDenyInput)]
struct PendingDenyInput {
    session_id: String,
    ids: Vec<String>,
}

#[utoipa::path(
    post,
    path = "/{slug}/pending/deny",
    operation_id = "plugins_deny_pending",
    tag = "plugins",
    params(("slug" = String, Path, description = "Plugin slug")),
    request_body = PendingDenyInput,
    responses((status = 200, description = "Denied", body = PluginMessageView))
)]
async fn deny_pending(
    CurrentUser(principal): CurrentUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(input): Json<PendingDenyInput>,
) -> Result<Json<PluginMessageView>, ApiError> {
    let ids = parse_ids(&input.ids)?;
    service(&state)
        .deny_pending(&slug, principal.user_id, &input.session_id, &ids)
        .await?;
    Ok(Json(PluginMessageView {
        message: "denied".into(),
    }))
}

fn parse_ids(ids: &[String]) -> Result<Vec<Uuid>, ApiError> {
    ids.iter()
        .map(|id| {
            Uuid::parse_str(id).map_err(|_| {
                ApiError::new(
                    mydia_core::error::ErrorKind::Invalid,
                    "invalid",
                    "invalid id",
                )
            })
        })
        .collect()
}

#[derive(Debug, Deserialize)]
struct JournalQuery {
    #[serde(default)]
    limit: Option<usize>,
}

#[utoipa::path(
    get,
    path = "/{slug}/journal",
    operation_id = "plugins_list_journal",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("limit" = Option<usize>, Query, description = "Max entries")
    ),
    responses((status = 200, description = "Journal entries", body = Vec<PluginJournalEntryView>))
)]
async fn list_journal(
    CurrentUser(principal): CurrentUser,
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(query): Query<JournalQuery>,
) -> Result<Json<Vec<PluginJournalEntryView>>, ApiError> {
    let entries = service(&state)
        .journal_list(
            &slug,
            principal.user_id,
            query.limit.unwrap_or(100).min(500),
        )
        .await?;
    Ok(Json(
        entries
            .into_iter()
            .map(PluginJournalEntryView::from)
            .collect(),
    ))
}

#[utoipa::path(
    post,
    path = "/{slug}/journal/{id}/undo",
    operation_id = "plugins_undo_journal_entry",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("id" = String, Path, description = "Journal entry id")
    ),
    responses((status = 200, description = "Undone entry", body = PluginJournalEntryView))
)]
async fn undo_journal_entry(
    CurrentUser(principal): CurrentUser,
    State(state): State<AppState>,
    Path((_slug, id)): Path<(String, String)>,
) -> Result<Json<PluginJournalEntryView>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| ApiError::not_found("journal entry not found"))?;
    let entry = service(&state)
        .journal_undo_entry(&principal, id)
        .await
        .map_err(undo_error)?;
    Ok(Json(PluginJournalEntryView::from(entry)))
}

#[utoipa::path(
    post,
    path = "/{slug}/journal/batches/{batch_id}/undo",
    operation_id = "plugins_undo_journal_batch",
    tag = "plugins",
    params(
        ("slug" = String, Path, description = "Plugin slug"),
        ("batch_id" = String, Path, description = "Batch id")
    ),
    responses((status = 200, description = "Undone batch", body = Vec<PluginJournalEntryView>))
)]
async fn undo_journal_batch(
    CurrentUser(principal): CurrentUser,
    State(state): State<AppState>,
    Path((slug, batch_id)): Path<(String, String)>,
) -> Result<Json<Vec<PluginJournalEntryView>>, ApiError> {
    let entries = service(&state)
        .journal_undo_batch(&principal, &slug, &batch_id)
        .await?;
    Ok(Json(
        entries
            .into_iter()
            .map(PluginJournalEntryView::from)
            .collect(),
    ))
}
