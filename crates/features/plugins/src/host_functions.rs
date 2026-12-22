//! Host functions exposed to component guests (`Mydia.Plugins.HostFunctions`)
//! at the service boundary. The WIT marshalling layer maps typed records to
//! and from the JSON shapes used here.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, SubsecRound as _, Utc};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::account_links;
use crate::configs;
use crate::connections;
use crate::endpoints;
use crate::error::{PluginError, PluginErrorType};
use crate::hooks::ExternalIds;
use crate::instances::{self, InstanceRecord, RemoteAccount};
use crate::kv;
use crate::manifest;
use crate::net_gate::{self, AuditMode, GateOptions};
use crate::plugin::Plugin;
use crate::runtime::Handler;
use crate::service::PluginsService;

const DATA_LIST_PAGE_CAP: usize = 200;
const LOG_LINE_CAP: usize = 1_000;
const PAGE_HTTP_MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROPOSED_ACCOUNTS: usize = 500;

/// Per-invocation context carried through every host function call.
#[derive(Debug, Clone)]
pub struct HostContext {
    pub slug: String,
    pub instance_id: Option<Uuid>,
    pub invocation_id: String,
    pub test_run: bool,
    pub handler: Handler,
    pub acting_user_id: Option<Uuid>,
    pub role: Option<String>,
    pub session_id: Option<String>,
    pub log_lines: Arc<AtomicUsize>,
    pub quota_logged: Arc<AtomicBool>,
}

impl HostContext {
    pub fn new(
        slug: &str,
        instance_id: Option<Uuid>,
        handler: Handler,
        invocation_id: &str,
    ) -> Self {
        Self {
            slug: slug.to_owned(),
            instance_id,
            invocation_id: invocation_id.to_owned(),
            test_run: false,
            handler,
            acting_user_id: None,
            role: None,
            session_id: None,
            log_lines: Arc::new(AtomicUsize::new(0)),
            quota_logged: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn with_user(mut self, user_id: Uuid, role: &str, session_id: &str) -> Self {
        self.acting_user_id = Some(user_id);
        self.role = Some(role.to_owned());
        self.session_id = Some(session_id.to_owned());
        self
    }
}

/// Reads `option<T>` from a JSON value (`null` -> None).
fn opt_str(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

fn require_string(map: &Map<String, Value>, key: &str) -> Result<String, PluginError> {
    map.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| PluginError::invalid_request(format!("missing or invalid {key}")))
}

fn require_uuid(map: &Map<String, Value>, key: &str) -> Result<Uuid, PluginError> {
    let text = require_string(map, key)?;
    Uuid::parse_str(&text).map_err(|_| PluginError::invalid_request(format!("invalid {key}")))
}

impl PluginsService {
    pub async fn host_plugin(&self, slug: &str) -> Result<Plugin, PluginError> {
        self.registry.lookup(slug)
    }

    async fn fetch_link_db(
        &self,
        instance: &InstanceRecord,
        link_id: &str,
        roles: Option<&[&str]>,
    ) -> Result<account_links::LinkRecord, PluginError> {
        let Ok(id) = Uuid::parse_str(link_id) else {
            return Err(PluginError::not_found(format!(
                "link {link_id} not found for {}",
                instance.plugin_slug
            )));
        };
        let link = account_links::get_in_instance(&self.db, instance.id, id).await?;
        match link {
            Some(link) if roles.is_none_or(|roles| roles.contains(&link.role.as_str())) => Ok(link),
            _ => Err(PluginError::not_found(format!(
                "link {link_id} not found for {}",
                instance.plugin_slug
            ))),
        }
    }

    fn manifest_map_for_config(config: Option<&configs::ConfigRecord>) -> Option<&Value> {
        config.and_then(|c| c.manifest.as_ref())
    }

    fn require_capability(&self, plugin: &Plugin, class: &str) -> Result<(), PluginError> {
        if plugin.granted(class) {
            Ok(())
        } else {
            Err(denial(
                plugin,
                &format!("capability {class}"),
                plugin.capabilities.contains_key(class),
            ))
        }
    }

    fn require_scoped(
        &self,
        plugin: &Plugin,
        class: &str,
        value: &str,
        label: &str,
    ) -> Result<(), PluginError> {
        if plugin.granted_scoped(class, value) {
            Ok(())
        } else {
            let declared = plugin
                .capabilities
                .get(class)
                .and_then(Value::as_array)
                .is_some_and(|items| items.iter().any(|v| v.as_str() == Some(value)));
            Err(denial(plugin, label, declared))
        }
    }

    fn require_data_namespace(&self, plugin: &Plugin, namespace: &str) -> Result<(), PluginError> {
        self.require_scoped(
            plugin,
            "data:read",
            namespace,
            &format!("data:read namespace {namespace}"),
        )
    }

    fn require_surface(&self, plugin: &Plugin, surface: &str) -> Result<(), PluginError> {
        self.require_scoped(
            plugin,
            "surfaces:write",
            surface,
            &format!("surfaces:write {surface}"),
        )
    }

    pub async fn host_instance(
        &self,
        ctx: &HostContext,
    ) -> Result<Option<InstanceRecord>, PluginError> {
        match ctx.instance_id {
            Some(id) => instances::get(&self.db, id).await,
            None => Ok(None),
        }
    }

    async fn legacy_plugin_and_instance(
        &self,
        ctx: &HostContext,
    ) -> Result<(Plugin, InstanceRecord), PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        let instance = match self.host_instance(ctx).await? {
            Some(instance) => instance,
            None => instances::default_instance(&self.db, &ctx.slug)
                .await?
                .ok_or_else(|| PluginError::not_found("no plugin instance for this invocation"))?,
        };
        Ok((plugin, instance))
    }

    async fn plugin_and_instance(
        &self,
        ctx: &HostContext,
    ) -> Result<(Plugin, InstanceRecord), PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        let instance = self
            .host_instance(ctx)
            .await?
            .ok_or_else(|| PluginError::not_found("no plugin instance for this invocation"))?;
        Ok((plugin, instance))
    }

    // ── log (ungated) ─────────────────────────────────────────────────────

    pub async fn host_log(&self, ctx: &HostContext, level: &str, message: &str) {
        let count = ctx.log_lines.fetch_add(1, Ordering::SeqCst) + 1;
        if count <= LOG_LINE_CAP {
            self.runtime
                .write_guest_log(
                    &ctx.slug,
                    &ctx.invocation_id,
                    ctx.instance_id,
                    ctx.test_run,
                    level,
                    message,
                )
                .await;
        } else if count == LOG_LINE_CAP + 1 {
            let message =
                format!("log limit reached ({LOG_LINE_CAP} lines) — further guest lines dropped");
            let instance_id = ctx.instance_id;
            self.runtime
                .write_host_log(
                    &ctx.slug,
                    &ctx.invocation_id,
                    instance_id,
                    ctx.test_run,
                    "warn",
                    &message,
                )
                .await;
        }
    }

    // ── http-request / link-request ───────────────────────────────────────

    async fn http_gate(
        &self,
        plugin: &Plugin,
        instance: Option<&InstanceRecord>,
        url: &str,
        method: &str,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
        page_budget: bool,
    ) -> Result<Value, PluginError> {
        let host = url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned));
        if let Some(host) = host.as_deref() {
            let declared = plugin
                .capabilities
                .get("net:http")
                .and_then(Value::as_array)
                .is_some_and(|list| {
                    list.iter()
                        .any(|h| h.as_str().is_some_and(|h| h.eq_ignore_ascii_case(host)))
                });
            let granted = plugin
                .granted_http_hosts()
                .iter()
                .any(|h| h.eq_ignore_ascii_case(host));
            if declared && !granted {
                return Err(denial(
                    plugin,
                    &format!("net:http host {}", host.to_ascii_lowercase()),
                    true,
                ));
            }
        }
        let config = configs::get_by_slug(&self.db, &plugin.slug).await?;
        let manifest_map = Self::manifest_map_for_config(config.as_ref());
        let (allowed_hosts, approved_endpoints) =
            endpoints::gate_opts(plugin, instance, manifest_map);
        let settings = self.settings();
        let allow_private = host.as_deref().is_some_and(|host| {
            plugin
                .private_hosts()
                .iter()
                .any(|h| h.eq_ignore_ascii_case(host))
        });
        let gate_opts = GateOptions {
            allowed_hosts,
            approved_endpoints,
            slug: Some(plugin.slug.clone()),
            method: method.to_owned(),
            headers,
            body,
            max_bytes: if page_budget {
                PAGE_HTTP_MAX_BYTES
            } else {
                1_048_576
            },
            timeout_ms: if page_budget {
                u64::try_from(settings.page_http_timeout_ms.max(1)).unwrap_or(5_000)
            } else {
                5_000
            },
            allow_private,
            audit: AuditMode::Full,
        };
        let response =
            net_gate::request(url, &gate_opts, Some(&self.events), &self.config.current()).await?;
        let ok = (200..300).contains(&response.status);
        let mut out = Map::new();
        out.insert("status".into(), Value::from(response.status));
        out.insert("ok".into(), Value::Bool(ok));
        match String::from_utf8(response.body) {
            Ok(text) => {
                out.insert("body".into(), Value::String(text));
                out.insert("body-encoding".into(), Value::Null);
            }
            Err(_) => {
                out.insert("body".into(), Value::Null);
                out.insert("body-encoding".into(), Value::String("binary".into()));
            }
        }
        Ok(Value::Object(out))
    }

    pub async fn host_http_request(
        &self,
        ctx: &HostContext,
        request: Value,
    ) -> Result<Value, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        self.require_capability(&plugin, "net:http")?;
        let map = request
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("outbound request must be an object"))?;
        let url = require_string(map, "url")?;
        let method = map
            .get("method")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .unwrap_or("GET");
        let headers = headers_from_value(map.get("headers"));
        let body = opt_str(map.get("body")).map(String::into_bytes);
        let instance = self.host_instance(ctx).await?;
        let page_budget = matches!(ctx.handler, Handler::OnHttp | Handler::FillShelf);
        self.http_gate(
            &plugin,
            instance.as_ref(),
            &url,
            method,
            headers,
            body,
            page_budget,
        )
        .await
    }

    pub async fn host_connection_request(
        &self,
        ctx: &HostContext,
        connection_id: &str,
        request: Value,
    ) -> Result<Value, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        let instance = match self.host_instance(ctx).await? {
            Some(instance) => instance,
            None => instances::default_instance(&self.db, &ctx.slug)
                .await?
                .ok_or_else(|| PluginError::not_found("no plugin instance for this invocation"))?,
        };
        self.link_request_inner(&plugin, &instance, connection_id, request, Some(&["user"]))
            .await
    }

    pub async fn host_link_request(
        &self,
        ctx: &HostContext,
        link_id: &str,
        request: Value,
    ) -> Result<Value, PluginError> {
        let (plugin, instance) = self.plugin_and_instance(ctx).await?;
        self.link_request_inner(&plugin, &instance, link_id, request, None)
            .await
    }

    async fn link_request_inner(
        &self,
        plugin: &Plugin,
        instance: &InstanceRecord,
        link_id: &str,
        request: Value,
        roles: Option<&[&str]>,
    ) -> Result<Value, PluginError> {
        self.require_capability(plugin, "net:http")?;
        self.require_capability(plugin, "users:connections")?;
        let map = request
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("outbound request must be an object"))?;
        let link = self.fetch_link_db(instance, link_id, roles).await?;
        if link.status == "disabled" {
            return Err(PluginError::capability_denied("link is disabled"));
        }
        let Some(token) = link.access_token.as_deref().filter(|t| !t.is_empty()) else {
            return Err(PluginError::capability_denied("link has no token yet"));
        };
        let url = require_string(map, "url")?;
        let (header, template) = manifest::auth_header(plugin.connection.as_ref());
        let header_name = header.to_ascii_lowercase();
        let _ = plugin;
        let mut headers: Vec<(String, String)> = headers_from_value(map.get("headers"))
            .into_iter()
            .filter(|(k, _)| k.to_ascii_lowercase() != header_name)
            .collect();
        let value = template.replace("{token}", token);
        headers.push((header_name, value));
        let method = map
            .get("method")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .unwrap_or("GET");
        let body = opt_str(map.get("body")).map(String::into_bytes);
        let page_budget = false;
        self.http_gate(
            plugin,
            Some(instance),
            &url,
            method,
            headers,
            body,
            page_budget,
        )
        .await
    }

    // ── data-read / data-list ─────────────────────────────────────────────

    pub async fn host_data_read(
        &self,
        ctx: &HostContext,
        namespace: &str,
        id: &str,
    ) -> Result<Value, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        if namespace != "media_item" {
            return Err(PluginError::invalid_request(format!(
                "unknown data:read resource: {namespace}"
            )));
        }
        self.require_data_namespace(&plugin, "media_item")?;
        let user = self.acting_principal(ctx, true).await?;
        let id = Uuid::parse_str(id)
            .map_err(|_| PluginError::invalid_request("invalid media_item id"))?;
        let item = self
            .hooks
            .media_item_for(user.as_ref(), id)
            .await?
            .ok_or_else(|| PluginError::not_found(format!("media_item {id} not found")))?;
        Ok(media_item_json(&item))
    }

    pub async fn host_data_list(
        &self,
        ctx: &HostContext,
        req: Value,
        with_origin: bool,
    ) -> Result<Value, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        let map = req
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("data-list request must be an object"))?;
        let namespace = map
            .get("namespace")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if namespace == "watch_history" {
            self.require_data_namespace(&plugin, "watch_history")?;
            let user = self.page_user(ctx).await?;
            let since = parse_rfc3339(
                opt_str(map.get("updated-since")).as_deref(),
                "updated-since",
            )?;
            let limit = clamp_history_limit(map.get("limit").and_then(Value::as_u64));
            let rows = self.hooks.watch_history(user.user_id, since, limit).await?;
            let items = rows
                .into_iter()
                .map(|row| json!({"playback-progress": playback_progress_json(&row, with_origin)}))
                .collect::<Vec<_>>();
            return Ok(json!({"items": items, "next-cursor": Value::Null}));
        }
        if matches!(namespace, "media_request" | "download" | "collection") {
            self.require_data_namespace(&plugin, namespace)?;
            let user = self.page_user(ctx).await?;
            let items: Vec<Value> = match namespace {
                "media_request" => self
                    .hooks
                    .list_user_requests(&user)
                    .await?
                    .into_iter()
                    .map(|r| {
                        json!({"media-request": {
                            "id": r.id.to_string(),
                            "title": r.title,
                            "media-type": r.media_type,
                            "status": r.status,
                            "year": r.year,
                            "tmdb-id": r.tmdb_id,
                            "updated-at": r.updated_at.to_rfc3339(),
                        }})
                    })
                    .collect(),
                "download" => self
                    .hooks
                    .list_user_downloads(&user)
                    .await?
                    .into_iter()
                    .map(|d| {
                        json!({"download": {
                            "id": d.id.to_string(),
                            "title": d.title,
                            "status": d.status,
                            "progress": d.progress,
                            "eta-seconds": d.eta_seconds,
                        }})
                    })
                    .collect(),
                _ => self
                    .hooks
                    .list_user_collections(&user)
                    .await?
                    .into_iter()
                    .map(|c| {
                        json!({"collection": {
                            "id": c.id.to_string(),
                            "name": c.name,
                            "kind": c.kind,
                            "item-count": c.item_count,
                            "is-system": c.is_system,
                            "updated-at": c.updated_at.map(|t| t.to_rfc3339()),
                        }})
                    })
                    .collect(),
            };
            return Ok(json!({"items": items, "next-cursor": Value::Null}));
        }
        self.require_data_namespace(&plugin, namespace)?;
        let viewer = self.acting_principal(ctx, true).await?;
        let cursor = decode_list_cursor(opt_str(map.get("cursor")).as_deref())?;
        let since = parse_rfc3339(
            opt_str(map.get("updated-since")).as_deref(),
            "updated-since",
        )?;
        let limit = clamp_list_limit(map.get("limit").and_then(Value::as_u64));
        let fetch_limit = limit + 1;
        let items = match namespace {
            "media_item" => {
                let rows = self
                    .hooks
                    .list_media_items_page(viewer.as_ref(), cursor, since, fetch_limit)
                    .await?;
                let (page, next) = paginate(rows, limit);
                (
                    page.into_iter()
                        .map(|(row, _)| json!({"media-item": media_item_json(&row)}))
                        .collect::<Vec<_>>(),
                    next,
                )
            }
            "library_item" => {
                let rows = self
                    .hooks
                    .list_library_items_page(viewer.as_ref(), cursor, since, fetch_limit)
                    .await?;
                let (page, next) = paginate(rows, limit);
                (
                    page.into_iter()
                        .map(|(row, _)| {
                            json!({"library-item": {
                                "id": row.id.to_string(),
                                "item-type": row.item_type,
                                "title": row.title,
                                "year": row.year,
                                "tmdb-id": row.tmdb_id,
                                "tvdb-id": row.tvdb_id,
                                "imdb-id": row.imdb_id,
                                "owned": row.owned,
                                "updated-at": row.updated_at.to_rfc3339(),
                            }})
                        })
                        .collect::<Vec<_>>(),
                    next,
                )
            }
            "playback_progress" => {
                let user_ids = match viewer.as_ref() {
                    Some(user) => vec![user.user_id],
                    None => connections::connected_user_ids(&self.db, &ctx.slug).await?,
                };
                if user_ids.is_empty() {
                    (Vec::new(), None)
                } else {
                    let rows = self
                        .hooks
                        .list_progress_page(&user_ids, cursor, since, fetch_limit)
                        .await?;
                    let (page, next) = paginate(rows, limit);
                    (
                        page.into_iter()
                            .map(|(row, _)| {
                                json!({"playback-progress": playback_progress_json(&row, with_origin)})
                            })
                            .collect::<Vec<_>>(),
                        next,
                    )
                }
            }
            other => {
                return Err(PluginError::invalid_request(format!(
                    "unknown data-list namespace: {other}"
                )));
            }
        };
        Ok(json!({
            "items": items.0,
            "next-cursor": items.1.map_or(Value::Null, Value::String),
        }))
    }

    // ── KV ────────────────────────────────────────────────────────────────

    pub async fn host_kv_get(
        &self,
        ctx: &HostContext,
        key: &str,
    ) -> Result<Option<String>, PluginError> {
        let (plugin, instance) = self.legacy_plugin_and_instance(ctx).await?;
        self.require_capability(&plugin, "state:kv")?;
        validate_kv_key(key)?;
        kv::get(&self.db, instance.id, key).await
    }

    pub async fn host_kv_set(
        &self,
        ctx: &HostContext,
        key: &str,
        value: &str,
    ) -> Result<bool, PluginError> {
        let (plugin, instance) = self.legacy_plugin_and_instance(ctx).await?;
        self.require_capability(&plugin, "state:kv")?;
        validate_kv_key(key)?;
        let settings = self.settings();
        let result = kv::set(&self.db, &settings, instance.id, key, value).await;
        self.note_quota_denial(ctx, &result).await;
        result.map(|()| true)
    }

    pub async fn host_kv_delete(&self, ctx: &HostContext, key: &str) -> Result<bool, PluginError> {
        let (plugin, instance) = self.legacy_plugin_and_instance(ctx).await?;
        self.require_capability(&plugin, "state:kv")?;
        validate_kv_key(key)?;
        kv::delete(&self.db, instance.id, key).await?;
        Ok(true)
    }

    pub async fn host_kv_list(
        &self,
        ctx: &HostContext,
        prefix: &str,
        cursor: Option<&str>,
    ) -> Result<Value, PluginError> {
        let (plugin, instance) = self.plugin_and_instance(ctx).await?;
        self.require_capability(&plugin, "state:kv")?;
        let page = kv::list(&self.db, instance.id, prefix, cursor).await?;
        let entries: Vec<Value> = page
            .entries
            .into_iter()
            .map(|(key, value)| json!({"key": key, "value": value}))
            .collect();
        Ok(json!({
            "entries": entries,
            "next-cursor": page.next_cursor,
        }))
    }

    pub async fn host_kv_set_many(
        &self,
        ctx: &HostContext,
        entries: Vec<(String, String)>,
    ) -> Result<(), PluginError> {
        let (plugin, instance) = self.plugin_and_instance(ctx).await?;
        self.require_capability(&plugin, "state:kv")?;
        let settings = self.settings();
        let result = kv::set_many(&self.db, &settings, instance.id, entries).await;
        self.note_quota_denial(ctx, &result).await;
        result
    }

    async fn note_quota_denial<T>(&self, ctx: &HostContext, result: &Result<T, PluginError>) {
        if let Err(error) = result
            && error.kind == PluginErrorType::CapabilityDenied
            && error.message.starts_with("store quota exceeded")
            && !ctx.quota_logged.swap(true, Ordering::SeqCst)
        {
            self.runtime
                .write_host_log(
                    &ctx.slug,
                    &ctx.invocation_id,
                    ctx.instance_id,
                    ctx.test_run,
                    "warn",
                    &error.message,
                )
                .await;
        }
    }

    // ── connections / links ───────────────────────────────────────────────

    pub async fn host_connections_list(
        &self,
        ctx: &HostContext,
    ) -> Result<Vec<Value>, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        self.require_capability(&plugin, "users:connections")?;
        let Some(instance) = self
            .host_instance(ctx)
            .await?
            .or(instances::default_instance(&self.db, &ctx.slug).await?)
        else {
            return Ok(Vec::new());
        };
        let links = account_links::list(&self.db, instance.id).await?;
        Ok(links
            .into_iter()
            .filter(|l| l.role == "user" && l.status != "disabled")
            .map(|l| {
                json!({
                    "id": l.id.to_string(),
                    "user-id": l.user_id.map(|u| u.to_string()),
                    "external-user-id": l.external_user_id,
                    "external-username": l.external_username,
                    "status": if l.status == "active" { "connected" } else { "error" },
                })
            })
            .collect())
    }

    pub async fn host_links_list(&self, ctx: &HostContext) -> Result<Vec<Value>, PluginError> {
        let (plugin, instance) = self.plugin_and_instance(ctx).await?;
        self.require_capability(&plugin, "users:connections")?;
        let links = account_links::list(&self.db, instance.id).await?;
        Ok(links
            .into_iter()
            .map(|l| {
                json!({
                    "id": l.id.to_string(),
                    "role": l.role,
                    "user-id": l.user_id.map(|u| u.to_string()),
                    "external-user-id": l.external_user_id,
                    "external-username": l.external_username,
                    "status": l.status,
                })
            })
            .collect())
    }

    pub async fn host_propose_accounts(
        &self,
        ctx: &HostContext,
        accounts: Value,
    ) -> Result<(), PluginError> {
        let (plugin, instance) = self.plugin_and_instance(ctx).await?;
        self.require_capability(&plugin, "users:connections")?;
        let Some(items) = accounts.as_array() else {
            return Err(PluginError::invalid_request(
                "propose-accounts takes a list of accounts",
            ));
        };
        if items.len() > MAX_PROPOSED_ACCOUNTS {
            return Err(PluginError::invalid_request(format!(
                "propose-accounts takes at most {MAX_PROPOSED_ACCOUNTS} accounts"
            )));
        }
        let mut rows = Vec::new();
        for item in items {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let name = item.get("name").and_then(Value::as_str);
            let (Some(id), Some(name)) = (id, name) else {
                return Err(PluginError::invalid_request(
                    "remote-account needs a non-empty id and a name",
                ));
            };
            rows.push(RemoteAccount {
                id: id.to_owned(),
                name: name.chars().take(200).collect(),
                admin: item.get("admin").and_then(Value::as_bool) == Some(true),
            });
        }
        instances::set_remote_accounts(&self.db, &instance, rows).await?;
        Ok(())
    }

    pub async fn host_set_link_token(
        &self,
        ctx: &HostContext,
        link_id: &str,
        token: &str,
    ) -> Result<(), PluginError> {
        let (plugin, instance) = self.plugin_and_instance(ctx).await?;
        self.require_capability(&plugin, "users:connections")?;
        let link = self.fetch_link_db(&instance, link_id, None).await?;
        let _ = plugin;
        if link.status == "disabled" {
            return Err(PluginError::capability_denied("link is disabled"));
        }
        validate_token(token)?;
        account_links::set_token(&self.db, link.id, token).await
    }

    pub async fn host_set_link_status(
        &self,
        ctx: &HostContext,
        link_id: &str,
        status: &str,
        message: Option<&str>,
    ) -> Result<(), PluginError> {
        let (plugin, instance) = self.plugin_and_instance(ctx).await?;
        self.require_capability(&plugin, "users:connections")?;
        let link = self.fetch_link_db(&instance, link_id, None).await?;
        let _ = plugin;
        if link.status == "disabled" {
            return Err(PluginError::capability_denied("link is disabled"));
        }
        let status = match status {
            "active" => "active",
            "error" => "error",
            "disabled" => {
                return Err(PluginError::capability_denied(
                    "a plugin cannot disable a link",
                ));
            }
            other => {
                return Err(PluginError::invalid_request(format!(
                    "unknown link-status {other:?}"
                )));
            }
        };
        account_links::set_status(&self.db, link.id, status, message).await
    }

    // ── watch / favorite write-backs ──────────────────────────────────────

    async fn refuse_in_fill(&self, ctx: &HostContext) -> Result<(), PluginError> {
        if ctx.handler == Handler::FillShelf {
            return Err(PluginError::capability_denied(
                "writes are not available during a shelf fill",
            ));
        }
        Ok(())
    }

    pub async fn host_ensure_watched(
        &self,
        ctx: &HostContext,
        target: Value,
    ) -> Result<Value, PluginError> {
        self.refuse_in_fill(ctx).await?;
        let plugin = self.host_plugin(&ctx.slug).await?;
        self.require_surface(&plugin, "playback:watched")?;
        let map = target
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("watch target must be an object"))?;
        let user_id = require_uuid(map, "user-id")?;
        if !connections::active(&self.db, &plugin.slug, user_id).await? {
            return Err(PluginError::capability_denied(format!(
                "user {user_id} has no active connection to {}",
                plugin.slug
            )));
        }
        let watched_at = parse_watched_at(map.get("watched-at"))?;
        let Some(content) = self.match_content(map).await? else {
            return Ok(json!({"status": "not-found"}));
        };
        let origin = origin_tag(&plugin, ctx.instance_id);
        let status = self
            .hooks
            .ensure_watched(user_id, content, watched_at, &origin)
            .await?;
        Ok(json!({
            "status": match status {
                crate::hooks::WatchWriteStatus::Changed => "changed",
                crate::hooks::WatchWriteStatus::AlreadyWatched => "already-watched",
                crate::hooks::WatchWriteStatus::NotFound => "not-found",
            }
        }))
    }

    pub async fn host_set_watch_state(
        &self,
        ctx: &HostContext,
        target: Value,
    ) -> Result<Value, PluginError> {
        self.refuse_in_fill(ctx).await?;
        let plugin = self.host_plugin(&ctx.slug).await?;
        self.require_surface(&plugin, "playback:watched")?;
        let map = target
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("watch target must be an object"))?;
        let user_id = require_uuid(map, "user-id")?;
        if !connections::active(&self.db, &plugin.slug, user_id).await? {
            return Err(PluginError::capability_denied(format!(
                "user {user_id} has no active connection to {}",
                plugin.slug
            )));
        }
        let watched_at = parse_watched_at(map.get("watched-at"))?;
        let Some(content) = self.match_content(map).await? else {
            return Ok(json!({"status": "not-found"}));
        };
        let origin = origin_tag(&plugin, ctx.instance_id);
        let position = map
            .get("position-seconds")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok());
        let duration = map
            .get("duration-seconds")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok());
        let watched = map.get("watched").and_then(Value::as_bool) == Some(true);
        if position.is_some() {
            self.hooks
                .save_progress(
                    user_id,
                    content,
                    &crate::hooks::ProgressWrite {
                        watched,
                        position_seconds: position,
                        duration_seconds: duration,
                        watched_at,
                        authoritative_watched: true,
                    },
                    &origin,
                )
                .await?;
            return Ok(json!({"status": "changed"}));
        }
        if watched {
            let status = self
                .hooks
                .ensure_watched(user_id, content, watched_at, &origin)
                .await?;
            return Ok(json!({
                "status": match status {
                    crate::hooks::WatchWriteStatus::Changed => "changed",
                    crate::hooks::WatchWriteStatus::AlreadyWatched => "already-watched",
                    crate::hooks::WatchWriteStatus::NotFound => "not-found",
                }
            }));
        }
        match self.hooks.delete_progress(user_id, content, &origin).await {
            Ok(()) => Ok(json!({"status": "changed"})),
            Err(error) if error.kind == PluginErrorType::NotFound => {
                Ok(json!({"status": "already-watched"}))
            }
            Err(error) => Err(error),
        }
    }

    pub async fn host_ensure_favorite(
        &self,
        ctx: &HostContext,
        target: Value,
    ) -> Result<Value, PluginError> {
        self.refuse_in_fill(ctx).await?;
        let plugin = self.host_plugin(&ctx.slug).await?;
        self.require_surface(&plugin, "collections:favorite")?;
        let map = target
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("favorite target must be an object"))?;
        let user_id = require_uuid(map, "user-id")?;
        if !connections::active(&self.db, &plugin.slug, user_id).await? {
            return Err(PluginError::capability_denied(format!(
                "user {user_id} has no active connection to {}",
                plugin.slug
            )));
        }
        let ids = ExternalIds {
            imdb: opt_str(map.get("imdb-id")),
            tmdb: map
                .get("tmdb-id")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            tvdb: map
                .get("tvdb-id")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            ..ExternalIds::default()
        };
        let Some(media_item_id) = self.hooks.media_by_external_ids(&ids, None).await? else {
            return Ok(json!({"status": "not-found"}));
        };
        let principal = self
            .principal_for_user(user_id)
            .await?
            .ok_or_else(|| PluginError::capability_denied("unknown user"))?;
        if self
            .hooks
            .visible_media_item(&principal, media_item_id)
            .await?
            .is_none()
        {
            return Ok(json!({"status": "not-found"}));
        }
        let result = self.hooks.add_favorite(&principal, media_item_id).await?;
        Ok(json!({
            "status": match result {
                crate::hooks::FavoriteResult::Changed => "changed",
                crate::hooks::FavoriteResult::AlreadyFavorited => "already-favorited",
                crate::hooks::FavoriteResult::NotFound => "not-found",
            }
        }))
    }

    pub async fn host_report_sync_run(
        &self,
        ctx: &HostContext,
        report: Value,
    ) -> Result<(), PluginError> {
        let (plugin, instance) = self.plugin_and_instance(ctx).await?;
        let started = parse_sync_run_time(&report, "started-at", "started_at")?;
        let finished = parse_sync_run_time(&report, "finished-at", "finished_at")?;
        let status = match report.get("status").and_then(Value::as_str) {
            Some("ok") => "ok",
            Some("partial") => "partial",
            _ => "error",
        };
        let count = |kebab: &str, snake: &str| -> i64 {
            report
                .get(kebab)
                .or_else(|| report.get(snake))
                .and_then(|value| value.as_i64().or_else(|| value.as_u64().map(|v| v as i64)))
                .unwrap_or(0)
        };
        let error = report
            .get("message")
            .and_then(Value::as_str)
            .map(|message| message.chars().take(500).collect::<String>());
        let servers = mydia_media_servers::MediaServers::new(
            self.db.clone(),
            self.config.clone(),
            self.events.clone(),
            self.clock.clone(),
            Arc::new(self.jobs()),
        );
        servers
            .record_run(mydia_media_servers::RecordRunInput {
                provider: format!("plugin:{}", plugin.slug),
                provider_instance_id: instance.id.to_string(),
                user_id: None,
                direction: Some("bidirectional".to_owned()),
                status: status.to_owned(),
                skip_reason: None,
                started_at: Some(started),
                finished_at: Some(finished),
                counts: Some(json!({
                    "pulled": count("pulled", "pulled"),
                    "pushed": count("pushed", "pushed"),
                    "skipped": count("skipped", "skipped"),
                    "errors": count("errors", "errors"),
                })),
                error,
            })
            .await
            .map_err(|error| match error {
                mydia_media_servers::MediaServersError::Invalid(_) => {
                    PluginError::invalid_request("invalid sync-run report")
                }
                other => PluginError::internal(other.to_string()),
            })?;
        Ok(())
    }

    pub(crate) async fn principal_for_user(
        &self,
        user_id: Uuid,
    ) -> Result<Option<mydia_core::auth::Principal>, PluginError> {
        let accounts =
            mydia_accounts::Accounts::new(self.db.clone(), self.clock.clone(), self.events.clone());
        crate::hooks::principal_for(&accounts, user_id).await
    }

    async fn acting_principal(
        &self,
        ctx: &HostContext,
        allow_system: bool,
    ) -> Result<Option<mydia_core::auth::Principal>, PluginError> {
        if matches!(ctx.handler, Handler::OnHttp | Handler::FillShelf) {
            let user_id = ctx
                .acting_user_id
                .ok_or_else(|| PluginError::capability_denied("this call needs an acting user"))?;
            let principal = self
                .principal_for_user(user_id)
                .await?
                .ok_or_else(|| PluginError::capability_denied("unknown user"))?;
            Ok(Some(principal))
        } else if allow_system {
            Ok(None)
        } else {
            Err(PluginError::capability_denied(
                "this call needs an acting user",
            ))
        }
    }

    async fn page_user(
        &self,
        ctx: &HostContext,
    ) -> Result<mydia_core::auth::Principal, PluginError> {
        if !matches!(ctx.handler, Handler::OnHttp | Handler::FillShelf) {
            return Err(PluginError::capability_denied(
                "this call needs an acting user",
            ));
        }
        let user_id = ctx
            .acting_user_id
            .ok_or_else(|| PluginError::capability_denied("this call needs an acting user"))?;
        self.principal_for_user(user_id)
            .await?
            .ok_or_else(|| PluginError::capability_denied("unknown user"))
    }

    pub(crate) async fn page_only_principal(
        &self,
        ctx: &HostContext,
    ) -> Result<mydia_core::auth::Principal, PluginError> {
        if ctx.handler != Handler::OnHttp {
            return Err(PluginError::capability_denied(
                "page access requires an interactive session",
            ));
        }
        self.page_user(ctx).await
    }

    async fn match_content(
        &self,
        target: &Map<String, Value>,
    ) -> Result<Option<crate::hooks::ContentRef>, PluginError> {
        let ids = ExternalIds {
            imdb: opt_str(target.get("imdb-id")),
            tmdb: target
                .get("tmdb-id")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            tvdb: target
                .get("tvdb-id")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            season: target
                .get("season-number")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            episode: target
                .get("episode-number")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
        };
        let coords = match (ids.season, ids.episode) {
            (Some(season), Some(episode)) => Some((season, episode)),
            _ => None,
        };
        if let Some((season, episode)) = coords {
            let Some(show) = self
                .hooks
                .media_by_external_ids(&ids, Some("tv_show"))
                .await?
            else {
                return Ok(None);
            };
            let Some(ep) = self.hooks.episode_id(show, season, episode).await? else {
                return Ok(None);
            };
            Ok(Some(crate::hooks::ContentRef::Episode(ep)))
        } else {
            let Some(movie) = self
                .hooks
                .media_by_external_ids(&ids, Some("movie"))
                .await?
            else {
                return Ok(None);
            };
            Ok(Some(crate::hooks::ContentRef::Movie(movie)))
        }
    }
}

fn denial(plugin: &Plugin, what: &str, declared: bool) -> PluginError {
    if declared {
        PluginError::capability_denied(format!(
            "{what} is requested by {} but was never granted — re-approve the plugin under Configuration > Plugins to grant its current capabilities",
            plugin.slug
        ))
    } else {
        PluginError::capability_denied(format!("{what} not granted to {}", plugin.slug))
    }
}

fn validate_kv_key(key: &str) -> Result<(), PluginError> {
    if key.is_empty() {
        Err(PluginError::invalid_request(
            "kv key must be a non-empty string",
        ))
    } else {
        Ok(())
    }
}

fn validate_token(token: &str) -> Result<(), PluginError> {
    if token.is_empty() || token.len() > 4096 {
        return Err(PluginError::invalid_request(
            "token must be a non-empty string of at most 4096 bytes",
        ));
    }
    if token.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f) {
        return Err(PluginError::invalid_request(
            "token must not contain control characters",
        ));
    }
    Ok(())
}

fn parse_sync_run_time(
    report: &Value,
    kebab: &str,
    snake: &str,
) -> Result<DateTime<Utc>, PluginError> {
    let Some(iso) = report
        .get(kebab)
        .or_else(|| report.get(snake))
        .and_then(Value::as_str)
    else {
        return Err(PluginError::invalid_request(format!(
            "{kebab} must be an RFC3339 timestamp"
        )));
    };
    DateTime::parse_from_rfc3339(iso)
        .map(|ts| ts.with_timezone(&Utc).trunc_subsecs(0))
        .map_err(|_| PluginError::invalid_request(format!("{kebab} must be an RFC3339 timestamp")))
}

fn origin_tag(plugin: &Plugin, instance_id: Option<Uuid>) -> String {
    match instance_id {
        Some(id) => format!("plugin:{}:{id}", plugin.slug),
        None => format!("plugin:{}", plugin.slug),
    }
}

fn headers_from_value(value: Option<&Value>) -> Vec<(String, String)> {
    match value {
        Some(Value::Object(map)) => map
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                let pair = item.as_array()?;
                if pair.len() != 2 {
                    return None;
                }
                Some((pair[0].as_str()?.to_owned(), pair[1].as_str()?.to_owned()))
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn media_item_json(item: &crate::hooks::MediaItemProjection) -> Value {
    json!({
        "id": item.id.to_string(),
        "item-type": item.item_type,
        "title": item.title,
        "original-title": item.original_title,
        "year": item.year,
        "tmdb-id": item.tmdb_id,
        "tvdb-id": item.tvdb_id,
        "imdb-id": item.imdb_id,
        "overview": item.overview,
        "tagline": item.tagline,
        "runtime": item.runtime,
        "genres": item.genres,
        "poster-path": item.poster_path,
        "backdrop-path": item.backdrop_path,
        "rating": item.rating,
    })
}

fn playback_progress_json(row: &crate::hooks::PlaybackProgressRow, with_origin: bool) -> Value {
    let mut map = Map::new();
    map.insert("user-id".into(), Value::String(row.user_id.to_string()));
    map.insert("item-type".into(), Value::String(row.item_type.clone()));
    map.insert(
        "media-item-id".into(),
        row.media_item_id
            .map_or(Value::Null, |u| Value::String(u.to_string())),
    );
    map.insert(
        "episode-id".into(),
        row.episode_id
            .map_or(Value::Null, |u| Value::String(u.to_string())),
    );
    map.insert("tmdb-id".into(), json!(row.tmdb_id));
    map.insert("tvdb-id".into(), json!(row.tvdb_id));
    map.insert("imdb-id".into(), json!(row.imdb_id));
    map.insert("season-number".into(), json!(row.season_number));
    map.insert("episode-number".into(), json!(row.episode_number));
    map.insert("watched".into(), Value::Bool(row.watched));
    map.insert("position-seconds".into(), json!(row.position_seconds));
    map.insert("duration-seconds".into(), json!(row.duration_seconds));
    map.insert(
        "last-watched-at".into(),
        row.last_watched_at
            .map_or(Value::Null, |t| Value::String(t.to_rfc3339())),
    );
    map.insert(
        "updated-at".into(),
        Value::String(row.updated_at.to_rfc3339()),
    );
    if with_origin {
        map.insert("origin".into(), json!(row.origin));
    }
    Value::Object(map)
}

fn clamp_list_limit(n: Option<u64>) -> usize {
    n.filter(|n| *n > 0)
        .map_or(DATA_LIST_PAGE_CAP, |n| (n as usize).min(DATA_LIST_PAGE_CAP))
}

fn clamp_history_limit(n: Option<u64>) -> usize {
    n.filter(|n| *n > 0).map_or(20, |n| (n as usize).min(50))
}

fn paginate<T>(
    rows: Vec<(T, crate::hooks::PageCursor)>,
    limit: usize,
) -> (Vec<(T, crate::hooks::PageCursor)>, Option<String>) {
    if rows.len() > limit {
        let mut page = rows;
        page.truncate(limit);
        let next = page.last().map(|(_, cursor)| encode_list_cursor(cursor));
        (page, next)
    } else {
        (rows, None)
    }
}

fn encode_list_cursor(cursor: &crate::hooks::PageCursor) -> String {
    URL_SAFE_NO_PAD.encode(format!("{}|{}", cursor.updated_at.to_rfc3339(), cursor.id))
}

fn decode_list_cursor(
    encoded: Option<&str>,
) -> Result<Option<crate::hooks::PageCursor>, PluginError> {
    let Some(encoded) = encoded.filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| PluginError::invalid_request("invalid data-list cursor"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| PluginError::invalid_request("invalid data-list cursor"))?;
    let (iso, id) = text
        .split_once('|')
        .ok_or_else(|| PluginError::invalid_request("invalid data-list cursor"))?;
    let updated_at = DateTime::parse_from_rfc3339(iso)
        .map_err(|_| PluginError::invalid_request("invalid data-list cursor"))?
        .with_timezone(&Utc);
    let id = Uuid::parse_str(id)
        .map_err(|_| PluginError::invalid_request("invalid data-list cursor"))?;
    Ok(Some(crate::hooks::PageCursor { updated_at, id }))
}

/// `parse_watched_at/1`: absent or null is `None`; anything else must be an
/// RFC3339 timestamp, truncated to whole seconds as Elixir's
/// `DateTime.truncate(ts, :second)`.
fn parse_watched_at(value: Option<&Value>) -> Result<Option<DateTime<Utc>>, PluginError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(iso)) => DateTime::parse_from_rfc3339(iso)
            .map(|t| Some(t.with_timezone(&Utc).trunc_subsecs(0)))
            .map_err(|_| PluginError::invalid_request("watched-at must be an RFC3339 timestamp")),
        Some(_) => Err(PluginError::invalid_request(
            "watched-at must be an RFC3339 timestamp",
        )),
    }
}

fn parse_rfc3339(value: Option<&str>, field: &str) -> Result<Option<DateTime<Utc>>, PluginError> {
    match value.filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(iso) => DateTime::parse_from_rfc3339(iso)
            .map(|t| Some(t.with_timezone(&Utc)))
            .map_err(|_| {
                PluginError::invalid_request(format!("{field} must be an RFC3339 timestamp"))
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_watched_at_accepts_rfc3339_and_rejects_malformed_values() {
        assert_eq!(parse_watched_at(None).unwrap(), None);
        assert_eq!(parse_watched_at(Some(&Value::Null)).unwrap(), None);
        let parsed = parse_watched_at(Some(&json!("2024-01-02T03:04:05.987Z")))
            .unwrap()
            .unwrap();
        assert_eq!(
            parsed,
            DateTime::<Utc>::from_timestamp(1_704_164_645, 0).unwrap(),
            "truncated to whole seconds"
        );
        for bad in [
            json!("not a date"),
            json!(""),
            json!(123),
            json!(true),
            json!("2024-13-40T00:00:00Z"),
        ] {
            let err = parse_watched_at(Some(&bad)).unwrap_err();
            assert_eq!(err.kind, PluginErrorType::InvalidRequest, "{bad}");
            assert_eq!(err.message, "watched-at must be an RFC3339 timestamp");
        }
    }
}
