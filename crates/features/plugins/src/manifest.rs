//! Plugin manifest format and capability taxonomy (`Mydia.Plugins.Manifest`,
//! `Manifest.SettingsSchema`, `Manifest.EventField`).

use serde_json::{Map, Value};

use crate::error::PluginError;

/// The v1 event catalog (`events:subscribe` values).
pub const EVENT_CATALOG: &[&str] = &[
    "media_item.added",
    "media_item.updated",
    "media_item.removed",
    "media_file.imported",
    "download.completed",
    "download.failed",
    "playback.started",
    "playback.progressed",
    "playback.paused",
    "playback.finished",
    "playback.unwatched",
    "media_request.created",
    "media_request.approved",
    "media_request.rejected",
];

pub const KNOWN_CLASSES: &[&str] = &[
    "events:subscribe",
    "net:http",
    "data:read",
    "data:search",
    "surfaces:write",
    "surfaces:page",
    "state:kv",
    "users:connections",
    "schedule:interval",
    "surfaces:shelf",
];

pub const AVAILABLE_CLASSES: &[&str] = &[
    "events:subscribe",
    "net:http",
    "data:read",
    "data:search",
    "state:kv",
    "users:connections",
    "schedule:interval",
    "surfaces:write",
    "surfaces:page",
    "surfaces:shelf",
];

pub const WRITE_SURFACES: &[&str] = &[
    "playback:watched",
    "collections:favorite",
    "media:add",
    "collections:write",
];

pub const DATA_NAMESPACES: &[&str] = &[
    "media_item",
    "playback_progress",
    "library_item",
    "media_request",
    "download",
    "collection",
    "watch_history",
];

pub const PAGE_ICONS: &[&str] = &[
    "hero-sparkles",
    "hero-bookmark",
    "hero-book-open",
    "hero-chat-bubble-left-right",
    "hero-film",
    "hero-tv",
    "hero-star",
    "hero-heart",
    "hero-bolt",
    "hero-fire",
    "hero-globe-alt",
    "hero-beaker",
    "hero-puzzle-piece",
    "hero-rectangle-stack",
    "hero-queue-list",
    "hero-list-bullet",
    "hero-clipboard-document-list",
    "hero-chart-bar",
    "hero-magnifying-glass",
    "hero-light-bulb",
    "hero-cpu-chip",
    "hero-wrench-screwdriver",
    "hero-cog-6-tooth",
    "hero-folder",
    "hero-tag",
];

/// Icons a plugin may use for itself besides the page icons.
const EXTRA_ICONS: &[&str] = &["hero-bell", "hero-arrow-path", "hero-server-stack"];

pub const SHELF_PLACEMENTS: &[&str] = &["home"];
pub const SHELF_SCOPES: &[&str] = &["user"];
pub const MIN_SCHEDULE_INTERVAL: i64 = 5;
const SHELF_TITLE_MAX: usize = 40;
const SHELF_TTL_MIN: i64 = 3_600;
const SHELF_TTL_MAX: i64 = 2_592_000;
const MAX_SHELVES: usize = 4;
const PAGE_TITLE_MAX: usize = 40;
const SUMMARY_MAX: usize = 100;

const CONNECTION_TYPES: &[&str] = &["oauth_device", "none"];
const CONNECTION_METHODS: &[&str] = &["GET", "POST"];
const DEFAULT_AUTH_HEADER: &str = "Authorization: Bearer {token}";
const CATEGORIES: &[&str] = &["media_server"];
const SETTING_TYPES: &[&str] = &["string", "url", "secret", "enum", "text", "events"];

/// A validated plugin manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub slug: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    /// One short line saying what the plugin does.
    pub summary: Option<String>,
    /// Absent when the manifest names an icon this server does not know.
    pub icon: Option<String>,
    pub author: Option<String>,
    pub entrypoint: String,
    pub events: Vec<String>,
    pub capabilities: Map<String, Value>,
    pub settings_schema: Vec<Value>,
    pub connection: Option<Value>,
    pub schedule: Option<Value>,
    pub page: Option<Value>,
    pub shelves: Vec<Value>,
    pub min_host_version: Option<String>,
    pub multi_instance: bool,
    pub category: Option<String>,
    pub setup: bool,
}

/// The single `events` settings field of a manifest (`Manifest.EventField`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventField {
    pub key: String,
    pub default: Option<Vec<String>>,
}

impl Manifest {
    /// Parses a manifest from a JSON string.
    pub fn parse_str(json: &str) -> Result<Self, PluginError> {
        let value: Value = serde_json::from_str(json)
            .map_err(|_| PluginError::invalid_manifest("manifest is not valid JSON"))?;
        if !value.is_object() {
            return Err(PluginError::invalid_manifest(
                "manifest must be a JSON object",
            ));
        }
        Self::parse(&value)
    }

    /// Parses and validates a manifest from a decoded JSON value/map.
    pub fn parse(value: &Value) -> Result<Self, PluginError> {
        let map = value
            .as_object()
            .ok_or_else(|| PluginError::invalid_manifest("manifest must be a JSON object"))?;
        validate_required(map)?;
        let capabilities = match map.get("capabilities") {
            None => Map::new(),
            Some(Value::Object(caps)) => caps.clone(),
            Some(_) => {
                return Err(PluginError::invalid_manifest(
                    "capabilities must be an object",
                ));
            }
        };
        validate_capabilities(&capabilities)?;
        let page = map.get("page").cloned();
        validate_page(page.as_ref(), &capabilities)?;
        let shelves = validate_shelves(map.get("shelves"), &capabilities)?;
        let settings_schema = validate_settings_schema(map.get("settings_schema"))?;
        let multi_instance = validate_flag(map, "multi_instance")?;
        let subscribed = string_list(capabilities.get("events:subscribe"));
        validate_event_field(&settings_schema, &subscribed, multi_instance)?;
        let connection = validate_connection(map.get("connection"), &capabilities)?;
        validate_schedule(map.get("schedule"), &capabilities)?;
        validate_min_host_version(map.get("min_host_version"))?;
        let setup = validate_flag(map, "setup")?;
        let category = validate_category(map.get("category"))?;

        let description = map
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let summary = validate_summary(map.get("summary"))?;
        let icon = known_icon(map.get("icon")).map(str::to_owned);
        let author = map.get("author").and_then(Value::as_str).map(str::to_owned);
        let entrypoint = map
            .get("entrypoint")
            .and_then(Value::as_str)
            .unwrap_or("handle")
            .to_owned();
        Ok(Self {
            slug: crate::renamed::current_slug(
                map.get("slug").and_then(Value::as_str).unwrap_or_default(),
            )
            .to_owned(),
            name: map
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            version: map
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            description,
            summary,
            icon,
            author,
            entrypoint,
            events: subscribed,
            capabilities,
            settings_schema,
            connection,
            schedule: map.get("schedule").cloned(),
            page,
            shelves,
            min_host_version: map
                .get("min_host_version")
                .and_then(Value::as_str)
                .map(str::to_owned),
            multi_instance,
            category,
            setup,
        })
    }

    /// The stored manifest map (`Mydia.Plugins.manifest_to_map/1`): every
    /// field `Manifest.parse/1` reads.
    pub fn to_map(&self) -> Value {
        let mut map = Map::new();
        map.insert("slug".into(), Value::String(self.slug.clone()));
        map.insert("name".into(), Value::String(self.name.clone()));
        map.insert("version".into(), Value::String(self.version.clone()));
        map.insert(
            "description".into(),
            self.description.clone().map_or(Value::Null, Value::String),
        );
        map.insert(
            "summary".into(),
            self.summary.clone().map_or(Value::Null, Value::String),
        );
        map.insert(
            "icon".into(),
            self.icon.clone().map_or(Value::Null, Value::String),
        );
        map.insert(
            "author".into(),
            self.author.clone().map_or(Value::Null, Value::String),
        );
        map.insert("entrypoint".into(), Value::String(self.entrypoint.clone()));
        map.insert(
            "capabilities".into(),
            Value::Object(self.capabilities.clone()),
        );
        map.insert(
            "settings_schema".into(),
            Value::Array(self.settings_schema.clone()),
        );
        map.insert(
            "connection".into(),
            self.connection.clone().unwrap_or(Value::Null),
        );
        map.insert(
            "schedule".into(),
            self.schedule.clone().unwrap_or(Value::Null),
        );
        map.insert("page".into(), self.page.clone().unwrap_or(Value::Null));
        map.insert("shelves".into(), Value::Array(self.shelves.clone()));
        map.insert(
            "min_host_version".into(),
            self.min_host_version
                .clone()
                .map_or(Value::Null, Value::String),
        );
        map.insert("multi_instance".into(), Value::Bool(self.multi_instance));
        map.insert(
            "category".into(),
            self.category.clone().map_or(Value::Null, Value::String),
        );
        map.insert("setup".into(), Value::Bool(self.setup));
        Value::Object(map)
    }

    /// The `events` settings field this manifest declares, if any.
    pub fn event_field(&self) -> Option<EventField> {
        event_field(&self.settings_schema)
    }

    /// The header a host-attached token is sent in (`name`, `value_template`).
    pub fn auth_header(&self) -> (String, String) {
        auth_header(self.connection.as_ref())
    }

    /// True when the manifest declares a host-run OAuth device flow.
    pub fn device_flow(&self) -> bool {
        self.connection
            .as_ref()
            .and_then(|c| c.get("type"))
            .and_then(Value::as_str)
            == Some("oauth_device")
    }

    /// Host-granting field keys (`url` fields with `grants_host: true`).
    pub fn host_granting_keys(&self) -> Vec<String> {
        host_granting_keys(&self.settings_schema)
    }

    /// Setting keys whose host may resolve to a private address.
    pub fn private_host_keys(&self) -> Vec<String> {
        private_host_keys(&self.settings_schema)
    }
}

/// Host-granting field keys of a raw `settings_schema` list.
pub fn host_granting_keys(schema: &[Value]) -> Vec<String> {
    schema
        .iter()
        .filter(|f| {
            f.get("type").and_then(Value::as_str) == Some("url")
                && f.get("grants_host").and_then(Value::as_bool) == Some(true)
        })
        .filter_map(|f| f.get("key").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

/// `allow_private` host-granting field keys of a raw `settings_schema` list.
pub fn private_host_keys(schema: &[Value]) -> Vec<String> {
    schema
        .iter()
        .filter(|f| {
            f.get("type").and_then(Value::as_str) == Some("url")
                && f.get("grants_host").and_then(Value::as_bool) == Some(true)
                && f.get("allow_private").and_then(Value::as_bool) == Some(true)
        })
        .filter_map(|f| f.get("key").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

/// The `events` field of a settings schema.
pub fn event_field(schema: &[Value]) -> Option<EventField> {
    let field = schema
        .iter()
        .find(|f| f.get("type").and_then(Value::as_str) == Some("events"))?;
    let key = field.get("key").and_then(Value::as_str)?.to_owned();
    let default = field.get("default").and_then(Value::as_array).map(|items| {
        items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    });
    Some(EventField { key, default })
}

/// The auth header `(name, template)` from a manifest's `connection` map.
pub fn auth_header(connection: Option<&Value>) -> (String, String) {
    let header = connection
        .and_then(|c| c.get("auth_header"))
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_AUTH_HEADER);
    let (name, value) = header
        .split_once(':')
        .unwrap_or(("Authorization", "Bearer {token}"));
    (name.trim().to_owned(), value.trim().to_owned())
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn blank(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        _ => false,
    }
}

fn validate_required(map: &Map<String, Value>) -> Result<(), PluginError> {
    let missing: Vec<&str> = ["slug", "name", "version"]
        .into_iter()
        .filter(|key| blank(map.get(*key)))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(PluginError::invalid_manifest(format!(
            "missing required fields: {}",
            missing.join(", ")
        )))
    }
}

fn validate_capabilities(caps: &Map<String, Value>) -> Result<(), PluginError> {
    if caps.is_empty() {
        return Err(PluginError::invalid_manifest(
            "a plugin must declare at least one capability",
        ));
    }
    let classes: Vec<&String> = caps.keys().collect();
    if let Some(unknown) = classes
        .iter()
        .find(|c| !KNOWN_CLASSES.contains(&c.as_str()))
    {
        return Err(PluginError::invalid_manifest(format!(
            "unknown capability class: {unknown}"
        )));
    }
    if let Some(reserved) = classes
        .iter()
        .find(|c| !AVAILABLE_CLASSES.contains(&c.as_str()))
    {
        return Err(PluginError::capability_unavailable(format!(
            "capability not available in this version: {reserved}"
        )));
    }
    if !classes.iter().any(|c| {
        matches!(
            c.as_str(),
            "events:subscribe" | "surfaces:page" | "surfaces:shelf"
        )
    }) {
        return Err(PluginError::invalid_manifest(
            "a plugin must declare events:subscribe, surfaces:page or surfaces:shelf",
        ));
    }
    validate_events(caps.get("events:subscribe"))?;
    validate_http_hosts(caps.get("net:http"))?;
    validate_data_namespaces(caps.get("data:read"))?;
    validate_surfaces(caps.get("surfaces:write"))?;
    Ok(())
}

fn validate_events(events: Option<&Value>) -> Result<(), PluginError> {
    match events {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Array(items)) if items.is_empty() => Err(PluginError::invalid_manifest(
            "events:subscribe must not be empty",
        )),
        Some(Value::Array(items)) => {
            for item in items {
                let Some(name) = item.as_str() else {
                    return Err(PluginError::invalid_manifest(
                        "events:subscribe must be a list",
                    ));
                };
                if !EVENT_CATALOG.contains(&name) {
                    return Err(PluginError::invalid_manifest(format!(
                        "event not in v1 catalog: {name}"
                    )));
                }
            }
            Ok(())
        }
        Some(_) => Err(PluginError::invalid_manifest(
            "events:subscribe must be a list",
        )),
    }
}

fn validate_http_hosts(hosts: Option<&Value>) -> Result<(), PluginError> {
    match hosts {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Array(items)) => {
            for item in items {
                let Some(host) = item.as_str() else {
                    return Err(PluginError::invalid_manifest(format!(
                        "net:http hostname is blank: {item}"
                    )));
                };
                if host.trim().is_empty() {
                    return Err(PluginError::invalid_manifest(format!(
                        "net:http hostname is blank: {item}"
                    )));
                }
                if host.contains('*') {
                    return Err(PluginError::invalid_manifest(format!(
                        "net:http hostname must be exact, no wildcards: {host}"
                    )));
                }
                if host != host.trim() {
                    return Err(PluginError::invalid_manifest(format!(
                        "net:http hostname must not have leading/trailing whitespace: {item}"
                    )));
                }
                if host.contains([':', '/', '@', ' ']) {
                    return Err(PluginError::invalid_manifest(format!(
                        "net:http must be a bare hostname (no scheme, port, path, or userinfo): {host}"
                    )));
                }
            }
            Ok(())
        }
        Some(_) => Err(PluginError::invalid_manifest(
            "net:http must be a list of hostnames",
        )),
    }
}

fn validate_data_namespaces(namespaces: Option<&Value>) -> Result<(), PluginError> {
    match namespaces {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Array(items)) if items.is_empty() => {
            Err(PluginError::invalid_manifest("data:read must not be empty"))
        }
        Some(Value::Array(items)) => {
            for item in items {
                let Some(ns) = item.as_str() else {
                    return Err(PluginError::invalid_manifest(
                        "data:read must be a list of namespaces",
                    ));
                };
                if !DATA_NAMESPACES.contains(&ns) {
                    return Err(PluginError::invalid_manifest(format!(
                        "data:read namespace not in v1 catalog: {ns}"
                    )));
                }
            }
            Ok(())
        }
        Some(_) => Err(PluginError::invalid_manifest(
            "data:read must be a list of namespaces",
        )),
    }
}

fn validate_surfaces(surfaces: Option<&Value>) -> Result<(), PluginError> {
    match surfaces {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Array(items)) if items.is_empty() => Err(PluginError::invalid_manifest(
            "surfaces:write must not be empty",
        )),
        Some(Value::Array(items)) => {
            for item in items {
                let Some(surface) = item.as_str() else {
                    return Err(PluginError::invalid_manifest(
                        "surfaces:write must be a list of surfaces",
                    ));
                };
                if !WRITE_SURFACES.contains(&surface) {
                    return Err(PluginError::invalid_manifest(format!(
                        "unknown surfaces:write surface: {surface}"
                    )));
                }
            }
            Ok(())
        }
        Some(_) => Err(PluginError::invalid_manifest(
            "surfaces:write must be a list of surfaces",
        )),
    }
}

/// The icon if this server ships it. An unknown one is dropped, not refused:
/// a store may list a plugin made for a newer server.
fn known_icon(icon: Option<&Value>) -> Option<&str> {
    icon.and_then(Value::as_str)
        .filter(|name| PAGE_ICONS.contains(name) || EXTRA_ICONS.contains(name))
}

/// The icon to show for a plugin: its own, else its page's.
pub fn display_icon(manifest: &Value) -> Option<&str> {
    known_icon(manifest.get("icon"))
        .or_else(|| known_icon(manifest.get("page").and_then(|page| page.get("icon"))))
}

/// What a plugin adds, as fixed names the web UI puts into words.
pub fn adds(manifest: &Value) -> Vec<&'static str> {
    let present = |key: &str| manifest.get(key).is_some_and(|value| !value.is_null());
    let list = |value: Option<&Value>| value.and_then(Value::as_array).cloned().unwrap_or_default();
    let subscribes = !list(
        manifest
            .get("capabilities")
            .and_then(|c| c.get("events:subscribe")),
    )
    .is_empty();
    let webhook = list(manifest.get("settings_schema"))
        .iter()
        .any(|field| field.get("key").and_then(Value::as_str) == Some("webhook_url"));
    let media_server = manifest.get("category").and_then(Value::as_str) == Some("media_server");
    [
        ("page", present("page")),
        ("shelf", !list(manifest.get("shelves")).is_empty()),
        ("notifications", subscribes && webhook),
        // A media server's connection is how it is reached, not a feature of its own.
        ("account_sync", present("connection") && !media_server),
        ("media_server", media_server),
    ]
    .into_iter()
    .filter_map(|(name, has)| has.then_some(name))
    .collect()
}

fn validate_summary(summary: Option<&Value>) -> Result<Option<String>, PluginError> {
    let Some(summary) = summary.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    summary
        .as_str()
        .map(str::trim)
        .filter(|text| {
            !text.is_empty() && text.chars().count() <= SUMMARY_MAX && !text.contains(['\n', '\r'])
        })
        .map(|text| Some(text.to_owned()))
        .ok_or_else(|| {
            PluginError::invalid_manifest(format!(
                "summary must be one line of 1 to {SUMMARY_MAX} characters"
            ))
        })
}

fn validate_page(page: Option<&Value>, caps: &Map<String, Value>) -> Result<(), PluginError> {
    match page {
        None | Some(Value::Null) => {
            if caps.contains_key("surfaces:page") {
                Err(PluginError::invalid_manifest(
                    "surfaces:page requires a page descriptor",
                ))
            } else {
                Ok(())
            }
        }
        Some(Value::Object(map)) => {
            if !caps.contains_key("surfaces:page") {
                return Err(PluginError::invalid_manifest(
                    "a page descriptor requires surfaces:page",
                ));
            }
            let title = map.get("title").and_then(Value::as_str);
            let icon = map.get("icon").and_then(Value::as_str);
            let title_ok =
                title.is_some_and(|t| !t.trim().is_empty() && t.chars().count() <= PAGE_TITLE_MAX);
            if !title_ok {
                return Err(PluginError::invalid_manifest(format!(
                    "page.title must be 1 to {PAGE_TITLE_MAX} characters"
                )));
            }
            if !icon.is_some_and(|i| PAGE_ICONS.contains(&i)) {
                return Err(PluginError::invalid_manifest(format!(
                    "page.icon must be one of: {}",
                    PAGE_ICONS.join(", ")
                )));
            }
            Ok(())
        }
        Some(_) => Err(PluginError::invalid_manifest("page must be an object")),
    }
}

fn validate_shelves(
    shelves: Option<&Value>,
    caps: &Map<String, Value>,
) -> Result<Vec<Value>, PluginError> {
    let empty = matches!(shelves, None | Some(Value::Null))
        || shelves.and_then(Value::as_array).is_some_and(Vec::is_empty);
    if empty {
        if caps.contains_key("surfaces:shelf") {
            return Err(PluginError::invalid_manifest(
                "surfaces:shelf requires a shelves list",
            ));
        }
        return Ok(Vec::new());
    }
    let Some(items) = shelves.and_then(Value::as_array) else {
        return Err(PluginError::invalid_manifest("shelves must be a list"));
    };
    if !caps.contains_key("surfaces:shelf") {
        return Err(PluginError::invalid_manifest(
            "shelves require the surfaces:shelf capability",
        ));
    }
    if items.len() > MAX_SHELVES {
        return Err(PluginError::invalid_manifest(format!(
            "a plugin may declare at most {MAX_SHELVES} shelves"
        )));
    }
    let mut normalized = Vec::with_capacity(items.len());
    let mut keys = std::collections::HashSet::new();
    for shelf in items {
        let value = validate_shelf(shelf)?;
        let key = value
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !keys.insert(key) {
            return Err(PluginError::invalid_manifest(
                "shelves: keys must be unique",
            ));
        }
        normalized.push(value);
    }
    Ok(normalized)
}

fn shelf_error(detail: &str) -> PluginError {
    PluginError::invalid_manifest(format!("shelves: {detail}"))
}

fn validate_shelf(shelf: &Value) -> Result<Value, PluginError> {
    let Some(map) = shelf.as_object() else {
        return Err(shelf_error("each entry must be an object"));
    };
    let key = map
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let key_ok = {
        let mut chars = key.chars();
        match chars.next() {
            Some(first) if first.is_ascii_lowercase() => {
                key.chars().count() >= 1
                    && key.chars().count() <= 32
                    && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            }
            _ => false,
        }
    };
    if !key_ok {
        return Err(shelf_error(
            "key must be 1 to 32 lowercase letters, digits or underscores",
        ));
    }
    let title = map.get("title").and_then(Value::as_str).unwrap_or_default();
    if title.trim().is_empty() || title.chars().count() > SHELF_TITLE_MAX {
        return Err(shelf_error(&format!(
            "title must be 1 to {SHELF_TITLE_MAX} characters"
        )));
    }
    let placement = map
        .get("placement")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !SHELF_PLACEMENTS.contains(&placement) {
        return Err(shelf_error(&format!(
            "placement must be one of: {}",
            SHELF_PLACEMENTS.join(", ")
        )));
    }
    let scope = map.get("scope").and_then(Value::as_str).unwrap_or_default();
    if !SHELF_SCOPES.contains(&scope) {
        return Err(shelf_error(&format!(
            "scope must be one of: {}",
            SHELF_SCOPES.join(", ")
        )));
    }
    let ttl = map.get("ttl_seconds").and_then(Value::as_i64);
    if !matches!(ttl, Some(t) if (SHELF_TTL_MIN..=SHELF_TTL_MAX).contains(&t)) {
        return Err(shelf_error(&format!(
            "ttl_seconds must be an integer from {SHELF_TTL_MIN} to {SHELF_TTL_MAX}"
        )));
    }
    let refresh_on: Vec<String> = match map.get("refresh_on") {
        None => Vec::new(),
        Some(Value::Array(items)) => {
            let mut out = Vec::new();
            for item in items {
                let Some(event) = item.as_str() else {
                    return Err(shelf_error(
                        "refresh_on must list events from the v1 catalog",
                    ));
                };
                if !EVENT_CATALOG.contains(&event) {
                    return Err(shelf_error(
                        "refresh_on must list events from the v1 catalog",
                    ));
                }
                out.push(event.to_owned());
            }
            out
        }
        Some(_) => {
            return Err(shelf_error(
                "refresh_on must list events from the v1 catalog",
            ));
        }
    };
    let mut out = Map::new();
    out.insert("key".into(), Value::String(key));
    out.insert("title".into(), Value::String(title.to_owned()));
    out.insert("placement".into(), Value::String(placement.to_owned()));
    out.insert("scope".into(), Value::String(scope.to_owned()));
    out.insert("ttl_seconds".into(), Value::from(ttl.unwrap_or_default()));
    out.insert(
        "refresh_on".into(),
        Value::Array(refresh_on.into_iter().map(Value::String).collect()),
    );
    Ok(Value::Object(out))
}

fn validate_settings_schema(schema: Option<&Value>) -> Result<Vec<Value>, PluginError> {
    let list = match schema {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items.clone(),
        Some(_) => {
            return Err(PluginError::invalid_manifest(
                "settings_schema must be a list",
            ));
        }
    };
    let mut keys = std::collections::HashSet::new();
    for field in &list {
        let Some(map) = field.as_object() else {
            return Err(PluginError::invalid_manifest(
                "settings_schema field must be an object",
            ));
        };
        let key = map.get("key").and_then(Value::as_str);
        let field_type = map.get("type").and_then(Value::as_str);
        if key.is_none_or(|k| k.trim().is_empty()) {
            return Err(PluginError::invalid_manifest(
                "settings_schema field key is blank",
            ));
        }
        let key = key.unwrap_or_default();
        if !field_type.is_some_and(|t| SETTING_TYPES.contains(&t)) {
            return Err(PluginError::invalid_manifest(format!(
                "settings_schema field {key} has unknown type: {}",
                field_type.unwrap_or("null")
            )));
        }
        let field_type = field_type.unwrap_or_default();
        if map.get("grants_host").and_then(Value::as_bool) == Some(true) && field_type != "url" {
            return Err(PluginError::invalid_manifest(format!(
                "grants_host is only allowed on url fields: {key}"
            )));
        }
        if map.get("allow_private").and_then(Value::as_bool) == Some(true)
            && !(field_type == "url"
                && map.get("grants_host").and_then(Value::as_bool) == Some(true))
        {
            return Err(PluginError::invalid_manifest(format!(
                "allow_private is only allowed on url fields with grants_host: {key}"
            )));
        }
        if field_type == "enum" {
            let ok = map
                .get("options")
                .and_then(Value::as_array)
                .is_some_and(|opts| {
                    !opts.is_empty()
                        && opts
                            .iter()
                            .all(|o| o.as_str().is_some_and(|s| !s.trim().is_empty()))
                });
            if !ok {
                return Err(PluginError::invalid_manifest(format!(
                    "enum setting {key} must declare a non-empty options list"
                )));
            }
        }
        if let Some(visible) = map.get("visible_when").filter(|v| !v.is_null()) {
            validate_visible_when(key, visible)?;
        }
        if let Some(hint) = map.get("hint").filter(|v| !v.is_null()) {
            if !hint.as_str().is_some_and(|s| !s.trim().is_empty()) {
                return Err(PluginError::invalid_manifest(format!(
                    "hint on {key} must be a non-empty string"
                )));
            }
        }
        if field_type == "events" {
            let default_ok = match map.get("default") {
                None | Some(Value::Null) => true,
                Some(Value::Array(items)) => items.iter().all(Value::is_string),
                Some(_) => false,
            };
            if !default_ok {
                return Err(PluginError::invalid_manifest(format!(
                    "default on events setting {key} must be a list of event names"
                )));
            }
        }
        if !keys.insert(key.to_owned()) {
            return Err(PluginError::invalid_manifest(
                "settings_schema keys must be unique",
            ));
        }
    }
    validate_visible_when_references(&list, &keys)?;
    Ok(list)
}

fn validate_visible_when(key: &str, visible: &Value) -> Result<(), PluginError> {
    let Some(obj) = visible.as_object().filter(|m| !m.is_empty()) else {
        return Err(PluginError::invalid_manifest(format!(
            "visible_when on {key} must be an object mapping a setting key to a string or list of strings"
        )));
    };
    for (k, v) in obj {
        let ok = k.as_str().len() > 0
            && match v {
                Value::String(_) => true,
                Value::Array(items) => !items.is_empty() && items.iter().all(Value::is_string),
                _ => false,
            };
        if !ok {
            return Err(PluginError::invalid_manifest(format!(
                "visible_when on {key} must be an object mapping a setting key to a string or list of strings"
            )));
        }
    }
    Ok(())
}

/// `visible_when` references must name a sibling field.
fn validate_visible_when_references(
    fields: &[Value],
    keys: &std::collections::HashSet<String>,
) -> Result<(), PluginError> {
    for field in fields {
        if let Some(obj) = field.get("visible_when").and_then(Value::as_object) {
            for k in obj.keys() {
                if !keys.contains(k) {
                    return Err(PluginError::invalid_manifest(format!(
                        "visible_when references unknown setting key: {k}"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn validate_event_field(
    schema: &[Value],
    events: &[String],
    multi_instance: bool,
) -> Result<(), PluginError> {
    let fields: Vec<&Value> = schema
        .iter()
        .filter(|f| f.get("type").and_then(Value::as_str) == Some("events"))
        .collect();
    if fields.is_empty() {
        return Ok(());
    }
    if fields.len() > 1 {
        return Err(PluginError::invalid_manifest(
            "settings_schema may declare at most one events field",
        ));
    }
    if multi_instance {
        return Err(PluginError::invalid_manifest(
            "an events field is not allowed on a multi_instance plugin",
        ));
    }
    let field = fields[0];
    let key = field.get("key").and_then(Value::as_str).unwrap_or_default();
    let default = string_list(field.get("default"));
    let extra: Vec<&String> = default.iter().filter(|e| !events.contains(e)).collect();
    if !extra.is_empty() {
        let joined = extra
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(PluginError::invalid_manifest(format!(
            "default on events setting {key} names events the plugin does not subscribe to: {joined}"
        )));
    }
    Ok(())
}

fn validate_flag(map: &Map<String, Value>, key: &str) -> Result<bool, PluginError> {
    match map.get(key) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(other) => Err(PluginError::invalid_manifest(format!(
            "{key} must be true or false, got: {other}"
        ))),
    }
}

fn validate_category(category: Option<&Value>) -> Result<Option<String>, PluginError> {
    match category {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if CATEGORIES.contains(&s.as_str()) => Ok(Some(s.clone())),
        Some(other) => Err(PluginError::invalid_manifest(format!(
            "category must be one of {}, got: {other}",
            CATEGORIES.join(", ")
        ))),
    }
}

fn validate_connection(
    connection: Option<&Value>,
    caps: &Map<String, Value>,
) -> Result<Option<Value>, PluginError> {
    let Some(connection) = connection.filter(|c| !c.is_null()) else {
        return Ok(None);
    };
    let Some(map) = connection.as_object() else {
        return Err(PluginError::invalid_manifest(
            "connection must be an object",
        ));
    };
    let conn_type = map.get("type").and_then(Value::as_str);
    if !conn_type.is_some_and(|t| CONNECTION_TYPES.contains(&t)) {
        return Err(PluginError::invalid_manifest(format!(
            "connection.type must be one of {}, got: {}",
            CONNECTION_TYPES.join(", "),
            conn_type.unwrap_or("null")
        )));
    }
    let hosts = string_list(caps.get("net:http"));
    if conn_type == Some("oauth_device") {
        validate_connection_url(map, "code_url", &hosts, true)?;
        validate_connection_url(map, "poll_url", &hosts, true)?;
        validate_connection_url(map, "verification_url", &hosts, false)?;
    }
    let auth_header = connection_auth_header(map.get("auth_header"))?;
    let method = match map.get("method") {
        None => "GET",
        Some(Value::String(s)) if CONNECTION_METHODS.contains(&s.as_str()) => s.as_str(),
        Some(other) => {
            return Err(PluginError::invalid_manifest(format!(
                "connection.method must be GET or POST, got: {other}"
            )));
        }
    };
    let headers = match map.get("headers") {
        None => Map::new(),
        Some(Value::Object(headers)) => {
            let valid = headers.iter().all(|(k, v)| {
                !k.is_empty()
                    && k.bytes().all(|b| {
                        b.is_ascii_alphanumeric()
                            || matches!(
                                b,
                                b'!' | b'#'
                                    | b'$'
                                    | b'%'
                                    | b'&'
                                    | b'\''
                                    | b'*'
                                    | b'+'
                                    | b'-'
                                    | b'.'
                                    | b'^'
                                    | b'_'
                                    | b'`'
                                    | b'|'
                                    | b'~'
                            )
                    })
                    && v.is_string()
            });
            if !valid {
                return Err(PluginError::invalid_manifest(
                    "connection.headers must map header names to strings",
                ));
            }
            headers.clone()
        }
        Some(_) => {
            return Err(PluginError::invalid_manifest(
                "connection.headers must be an object",
            ));
        }
    };
    let mut out = map.clone();
    out.insert("auth_header".into(), Value::String(auth_header));
    out.insert("method".into(), Value::String(method.to_owned()));
    out.insert("headers".into(), Value::Object(headers));
    Ok(Some(Value::Object(out)))
}

fn connection_auth_header(auth_header: Option<&Value>) -> Result<String, PluginError> {
    match auth_header {
        None => Ok(DEFAULT_AUTH_HEADER.to_owned()),
        Some(Value::String(text)) => {
            let valid = text.split_once(':').is_some_and(|(name, value)| {
                let name = name.trim();
                let value = value.trim();
                !name.is_empty()
                    && name.bytes().all(|b| {
                        b.is_ascii_alphanumeric()
                            || matches!(
                                b,
                                b'!' | b'#'
                                    | b'$'
                                    | b'%'
                                    | b'&'
                                    | b'\''
                                    | b'*'
                                    | b'+'
                                    | b'-'
                                    | b'.'
                                    | b'^'
                                    | b'_'
                                    | b'`'
                                    | b'|'
                                    | b'~'
                            )
                    })
                    && value.contains("{token}")
            });
            if !valid {
                return Err(PluginError::invalid_manifest(format!(
                    "connection.auth_header must look like \"Header-Name: ... {{token}} ...\", got: {text:?}"
                )));
            }
            let (name, value) = text.split_once(':').unwrap_or_default();
            Ok(format!("{}: {}", name.trim(), value.trim()))
        }
        Some(other) => Err(PluginError::invalid_manifest(format!(
            "connection.auth_header must be a string, got: {other}"
        ))),
    }
}

fn validate_connection_url(
    conn: &Map<String, Value>,
    key: &str,
    hosts: &[String],
    required: bool,
) -> Result<(), PluginError> {
    match conn.get(key) {
        None | Some(Value::Null) => {
            if required {
                Err(PluginError::invalid_manifest(format!(
                    "connection.{key} is required"
                )))
            } else {
                Ok(())
            }
        }
        Some(Value::String(url)) => {
            let host = url::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned));
            match host {
                None => Err(PluginError::invalid_manifest(format!(
                    "connection.{key} is not a valid URL: {url}"
                ))),
                Some(host) if hosts.contains(&host) => Ok(()),
                Some(host) => Err(PluginError::invalid_manifest(format!(
                    "connection.{key} host {host} must be declared in net:http"
                ))),
            }
        }
        Some(_) => Err(PluginError::invalid_manifest(format!(
            "connection.{key} must be a string URL"
        ))),
    }
}

fn validate_schedule(
    schedule: Option<&Value>,
    caps: &Map<String, Value>,
) -> Result<(), PluginError> {
    let Some(schedule) = schedule.filter(|s| !s.is_null()) else {
        return Ok(());
    };
    let Some(map) = schedule.as_object() else {
        return Err(PluginError::invalid_manifest("schedule must be an object"));
    };
    if !caps.contains_key("schedule:interval") {
        return Err(PluginError::invalid_manifest(
            "a plugin with a schedule must declare the schedule:interval capability",
        ));
    }
    match map.get("interval_minutes") {
        Some(Value::Number(n)) if n.as_i64().is_some_and(|n| n >= MIN_SCHEDULE_INTERVAL) => Ok(()),
        Some(Value::Number(n)) if n.as_i64().is_some() => {
            Err(PluginError::invalid_manifest(format!(
                "schedule.interval_minutes must be at least {MIN_SCHEDULE_INTERVAL}, got: {}",
                n.as_i64().unwrap_or_default()
            )))
        }
        _ => Err(PluginError::invalid_manifest(
            "schedule.interval_minutes must be an integer",
        )),
    }
}

fn validate_min_host_version(value: Option<&Value>) -> Result<(), PluginError> {
    match value {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(text)) => {
            if is_semver(text) {
                Ok(())
            } else {
                Err(PluginError::invalid_manifest(format!(
                    "min_host_version must be a semantic version: {text}"
                )))
            }
        }
        Some(_) => Err(PluginError::invalid_manifest(
            "min_host_version must be a string",
        )),
    }
}

/// Elixir `Version.parse/1`: `major.minor.patch` with optional `-pre` and
/// `+build`, three numeric parts.
pub fn is_semver(text: &str) -> bool {
    let (core, rest) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (text, None),
    };
    let core = core.split_once('+').map_or(core, |(c, _)| c);
    let build = match text.split_once('+') {
        Some((_, b)) => Some(b),
        None => None,
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || !parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let non_empty = |s: &str| !s.is_empty() && !s.contains('/');
    if let Some(pre) = rest {
        let pre = pre.split('+').next().unwrap_or(pre);
        if !non_empty(pre) {
            return false;
        }
    }
    build.is_none_or(non_empty)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;
    use serde_json::json;

    fn valid() -> Value {
        json!({
            "slug": "webhook-notifier",
            "name": "Webhook Notifier",
            "version": "1.0.0",
            "description": "Posts events to a webhook",
            "author": "Mydia",
            "capabilities": {
                "events:subscribe": ["media_item.added", "download.completed"],
                "net:http": ["discord.com"]
            }
        })
    }

    #[test]
    fn parses_valid_manifest() {
        let m = Manifest::parse(&valid()).unwrap();
        assert_eq!(m.slug, "webhook-notifier");
        assert_eq!(m.entrypoint, "handle");
        assert_eq!(m.events, ["media_item.added", "download.completed"]);
        assert_eq!(m.capabilities["net:http"], json!(["discord.com"]));
    }

    #[test]
    fn icon_and_summary_survive_the_stored_map() {
        let mut map = valid();
        map["icon"] = json!("hero-bell");
        map["summary"] = json!("Posts events");
        let manifest = Manifest::parse(&map).unwrap();
        assert_eq!(manifest.icon.as_deref(), Some("hero-bell"));
        assert_eq!(manifest.summary.as_deref(), Some("Posts events"));
        let stored = Manifest::parse(&manifest.to_map()).unwrap();
        assert_eq!(stored.icon, manifest.icon);
        assert_eq!(stored.summary, manifest.summary);
    }

    #[test]
    fn unknown_icon_is_ignored() {
        for icon in [json!("hero-rocket-launch"), json!(5), Value::Null] {
            let mut map = valid();
            map["icon"] = icon;
            assert_eq!(Manifest::parse(&map).unwrap().icon, None);
        }
    }

    #[test]
    fn summary_is_one_short_line() {
        let mut map = valid();
        map["summary"] = json!("é".repeat(100));
        assert!(Manifest::parse(&map).is_ok());
        for bad in [json!("a".repeat(101)), json!(" "), json!("a\nb"), json!(5)] {
            map["summary"] = bad;
            let message = Manifest::parse(&map).unwrap_err().message;
            assert!(
                message.contains("summary must be one line of 1 to 100 characters"),
                "{message}"
            );
        }
    }

    #[test]
    fn display_icon_falls_back_to_the_page() {
        let page = json!({"title": "Page", "icon": "hero-film"});
        assert_eq!(
            display_icon(&json!({"icon": "hero-bell", "page": page})),
            Some("hero-bell")
        );
        assert_eq!(
            display_icon(&json!({"icon": "hero-rocket-launch", "page": page})),
            Some("hero-film")
        );
        assert_eq!(display_icon(&json!({"page": null})), None);
    }

    #[test]
    fn adds_follow_the_manifest() {
        let of = |text: &str| adds(&serde_json::from_str(text).unwrap());
        assert_eq!(
            of(include_str!(
                "../../../../plugins-extra/assistant/manifest.json"
            )),
            ["page", "shelf"]
        );
        assert_eq!(
            of(include_str!("../bundled/webhook_notifier.json")),
            ["notifications"]
        );
        assert_eq!(
            of(include_str!("../bundled/simkl_sync.json")),
            ["account_sync"]
        );
        assert_eq!(of(include_str!("../bundled/plex.json")), ["media_server"]);
        assert!(adds(&valid()).is_empty());
    }

    #[test]
    fn rejects_missing_fields_and_bad_capabilities() {
        let mut map = valid();
        map.as_object_mut().unwrap().remove("version");
        assert!(
            Manifest::parse(&map)
                .unwrap_err()
                .message
                .contains("version")
        );

        let mut map = valid();
        *map.get_mut("capabilities").unwrap() =
            json!({"events:subscribe": ["media_item.exploded"]});
        assert!(
            Manifest::parse(&map)
                .unwrap_err()
                .message
                .contains("media_item.exploded")
        );

        let mut map = valid();
        *map.get_mut("capabilities").unwrap() = json!({"net:http": ["discord.com"]});
        assert!(Manifest::parse(&map).is_err());

        let mut map = valid();
        *map.get_mut("capabilities").unwrap() = json!({});
        assert!(Manifest::parse(&map).is_err());
    }

    #[test]
    fn validates_net_http_hosts() {
        for host in [
            "*.discord.com",
            "discord.com:443",
            "https://discord.com/api",
            " discord.com ",
        ] {
            let mut map = valid();
            *map.get_mut("capabilities").unwrap() = json!({
                "events:subscribe": ["media_item.added"],
                "net:http": [host]
            });
            assert!(Manifest::parse(&map).is_err(), "{host}");
        }
    }

    #[test]
    fn validates_schema_and_event_field() {
        let mut map = valid();
        map.as_object_mut().unwrap().insert(
            "settings_schema".into(),
            json!([{"key": "dup", "type": "string"}, {"key": "dup", "type": "url"}]),
        );
        assert!(
            Manifest::parse(&map)
                .unwrap_err()
                .message
                .contains("unique")
        );

        let map = json!({
            "slug": "t", "name": "T", "version": "1.0.0",
            "capabilities": {"events:subscribe": ["media_item.added"]},
            "settings_schema": [{"key": "events", "type": "events", "default": ["download.completed"]}]
        });
        assert!(
            Manifest::parse(&map)
                .unwrap_err()
                .message
                .contains("does not subscribe")
        );
    }

    #[test]
    fn connection_descriptor_validation() {
        let conn = json!({
            "type": "oauth_device",
            "code_url": "https://api.simkl.com/oauth/pin?client_id={client_id}",
            "poll_url": "https://api.simkl.com/oauth/pin/{user_code}?client_id={client_id}",
            "verification_url": "https://simkl.com/pin"
        });
        let map = json!({
            "slug": "simkl", "name": "Simkl", "version": "1.0.0",
            "capabilities": {
                "events:subscribe": ["media_item.added"],
                "net:http": ["api.simkl.com", "simkl.com"],
                "users:connections": []
            },
            "connection": conn
        });
        let parsed = Manifest::parse(&map).unwrap();
        let normalized = parsed.connection.unwrap();
        assert_eq!(
            normalized["auth_header"],
            json!("Authorization: Bearer {token}")
        );
        assert_eq!(normalized["method"], json!("GET"));

        let mut bad = map;
        bad.get_mut("connection").unwrap()["code_url"] = json!("https://evil.test/pin");
        assert!(Manifest::parse(&bad).is_err());
    }

    #[test]
    fn shelf_and_page_validation() {
        let map = json!({
            "slug": "s", "name": "S", "version": "1.0.0",
            "capabilities": {"surfaces:shelf": [], "surfaces:page": []},
            "page": {"title": "Shelf", "icon": "hero-sparkles"},
            "shelves": [{
                "key": "for_you", "title": "For you", "placement": "home",
                "scope": "user", "ttl_seconds": 3600, "refresh_on": ["playback.finished"]
            }]
        });
        let m = Manifest::parse(&map).unwrap();
        assert_eq!(m.shelves.len(), 1);
        assert!(m.to_map().get("shelves").is_some());
    }

    #[test]
    fn semver_validation() {
        assert!(is_semver("1.2.0"));
        assert!(is_semver("0.16.0-beta.1"));
        assert!(!is_semver("v1"));
        assert!(!is_semver("1.2"));
    }
}
