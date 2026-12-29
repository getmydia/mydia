//! Runtime plugin configuration: the `plugins` section and the env/YAML
//! declarations for plugin instances, settings and catalogs
//! (`Mydia.Config.Loader`'s `PLUGIN_*` / `PLUGINS_SOURCE_*` readers,
//! `Mydia.Config.Schema.PluginInstanceDecl` / `PluginSettingsDecl` /
//! `PluginSourceDecl`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use mydia_config::{Config, ConfigError, Source};
use mydia_media_servers::settings::{DeclaredMediaServer, declared_servers};
use regex::Regex;
use serde_json::{Map, Value};

use crate::error::PluginError;
use crate::settings;

/// The resolved `plugins.*` runtime values (defaults when unset).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSettings {
    pub fuel_enabled: bool,
    pub fuel_limit: i64,
    pub memory_limit_bytes: i64,
    pub invocation_timeout_ms: i64,
    pub schedule_timeout_ms: i64,
    pub setup_timeout_ms: i64,
    pub pool_size: i64,
    pub store_max_keys: i64,
    pub store_max_bytes: i64,
    pub page_timeout_ms: i64,
    pub page_http_timeout_ms: i64,
    pub index_url: String,
    pub index_public_key: Option<String>,
    pub override_dir: Option<String>,
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self {
            fuel_enabled: false,
            fuel_limit: 10_000_000_000,
            memory_limit_bytes: 67_108_864,
            invocation_timeout_ms: 5_000,
            schedule_timeout_ms: 60_000,
            setup_timeout_ms: 30_000,
            pool_size: 4,
            store_max_keys: 1_000_000,
            store_max_bytes: 268_435_456,
            page_timeout_ms: 120_000,
            page_http_timeout_ms: 90_000,
            index_url: "https://plugins.mydia.dev/index.json".to_owned(),
            index_public_key: None,
            override_dir: None,
        }
    }
}

impl PluginSettings {
    /// Reads the effective `plugins.*` values from a loaded config.
    pub fn from_config(config: &Config) -> Self {
        let default = Self::default();
        let int = |def| {
            config
                .typed(def)
                .and_then(|v| v.as_i64())
                .unwrap_or_else(|| {
                    def.default
                        .and_then(|raw| raw.parse::<i64>().ok())
                        .unwrap_or(0)
                })
        };
        let string = |def| {
            config
                .typed(def)
                .and_then(|v| match v {
                    Value::String(s) => Some(s),
                    _ => None,
                })
                .or_else(|| def.default.map(str::to_owned))
        };
        Self {
            fuel_enabled: config
                .typed(&settings::FUEL_ENABLED)
                .and_then(|v| v.as_bool())
                .unwrap_or(default.fuel_enabled),
            fuel_limit: int(&settings::FUEL_LIMIT),
            memory_limit_bytes: int(&settings::MEMORY_LIMIT_BYTES),
            invocation_timeout_ms: int(&settings::INVOCATION_TIMEOUT_MS),
            schedule_timeout_ms: int(&settings::SCHEDULE_TIMEOUT_MS),
            setup_timeout_ms: int(&settings::SETUP_TIMEOUT_MS),
            pool_size: int(&settings::POOL_SIZE),
            store_max_keys: int(&settings::STORE_MAX_KEYS),
            store_max_bytes: int(&settings::STORE_MAX_BYTES),
            page_timeout_ms: int(&settings::PAGE_TIMEOUT_MS),
            page_http_timeout_ms: int(&settings::PAGE_HTTP_TIMEOUT_MS),
            index_url: string(&settings::INDEX_URL).unwrap_or(default.index_url),
            index_public_key: string(&settings::INDEX_PUBLIC_KEY).filter(|s| !s.trim().is_empty()),
            override_dir: string(&settings::OVERRIDE_DIR).filter(|s| !s.trim().is_empty()),
        }
    }
}

/// One declared plugin instance (`plugin_instances:` / `PLUGIN_<SLUG>_<N>_*`).
#[derive(Debug, Clone, PartialEq)]
pub struct PluginInstanceDecl {
    pub plugin: String,
    pub name: String,
    pub enabled: bool,
    pub settings: Map<String, Value>,
    /// `Some("media_servers")` for entries translated from the deprecated Plex
    /// `MEDIA_SERVER_<N>_*` / `media_servers:` form.
    pub legacy_source: Option<String>,
}

/// One declared installed-plugin settings entry (`plugin_settings:` /
/// `PLUGIN_<N>_SLUG` + `PLUGIN_<N>_SETTINGS`).
#[derive(Debug, Clone, PartialEq)]
pub struct PluginSettingsDecl {
    pub slug: String,
    pub settings: Map<String, Value>,
}

/// One declared plugin catalog (`plugin_sources:` / `PLUGINS_SOURCE_<N>_*`).
#[derive(Debug, Clone, PartialEq)]
pub struct PluginSourceDecl {
    pub url: String,
    pub public_key: String,
}

/// Everything the plugin declarations contribute to the runtime config.
#[derive(Debug, Clone, Default)]
pub struct PluginsRuntime {
    pub plugin_instances: Vec<PluginInstanceDecl>,
    pub plugin_settings: Vec<PluginSettingsDecl>,
    pub plugin_sources: Vec<PluginSourceDecl>,
    pub warnings: Vec<String>,
}

const INSTANCE_ENV_RE: &str = r"^PLUGIN_([A-Z][A-Z0-9_]*?)_(\d+)_([A-Z][A-Z0-9_]*)$";
const SETTINGS_SLUG_RE: &str = r"^PLUGIN_(\d+)_SLUG$";
const SOURCE_ENV_RE: &str = r"^PLUGINS_SOURCE_(\d+)_(URL|PUBLIC_KEY)$";
const REMOVED_INSTALL_ENV_RE: &str =
    r"^PLUGIN_\d+_(NAME|VERSION|ENABLED|PRIORITY|SOURCE_URL|INTEGRITY_HASH|GRANTED_CAPABILITIES)$";

/// `legacy_source` of plugin instances translated from deprecated Plex
/// `MEDIA_SERVER_<N>_*` / `media_servers:` declarations.
pub const LEGACY_SOURCE_MEDIA_SERVERS: &str = "media_servers";

/// The legacy-Plex deprecation is logged once per boot (Elixir keeps the
/// `{Loader, :warned, :legacy_plex}` tag in `:persistent_term`).
static LEGACY_PLEX_WARNED: AtomicBool = AtomicBool::new(false);

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

fn parse_json_object(raw: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn string_map(value: &Value) -> Option<Map<String, Value>> {
    value
        .as_object()
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// Refuses unusable plugin declarations at config load, as Elixir does: a
/// plugin source without a key or over plain http, and an index URL whose key
/// is missing or malformed (`PluginsChangeset`).
pub fn validate_declarations(config: &Config) -> Result<(), ConfigError> {
    let refuse = |message: String| ConfigError::Section {
        section: "plugins".to_owned(),
        message,
    };
    load_declared(config).map_err(|error| refuse(error.to_string()))?;
    let declared = |def| {
        let resolved = config.resolve_def(def);
        matches!(resolved.source, Source::Env | Source::Yaml)
    };
    let text = |def| {
        config
            .resolve_def(def)
            .value
            .and_then(|value| value.as_str().map(|s| s.trim().to_owned()))
            .filter(|value| !value.is_empty())
    };
    match text(&settings::INDEX_PUBLIC_KEY) {
        Some(key) if declared(&settings::INDEX_PUBLIC_KEY) => {
            crate::signature::parse_public_key(&key)
                .map(|_| ())
                .map_err(|_| {
                    refuse("`plugins.index_public_key` is not a minisign public key".to_owned())
                })
        }
        None if declared(&settings::INDEX_URL)
            && text(&settings::INDEX_URL)
                .is_some_and(|url| settings::INDEX_URL.default != Some(url.as_str())) =>
        {
            Err(refuse(
                "`plugins.index_public_key` is required when `plugins.index_url` is overridden"
                    .to_owned(),
            ))
        }
        _ => Ok(()),
    }
}

/// Reads every plugin declaration from `config` (YAML then env, env appending
/// after YAML, as `Loader.load/1`).
#[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
pub fn load_declared(config: &Config) -> Result<PluginsRuntime, PluginError> {
    let mut out = PluginsRuntime::default();
    let env = config.env_with_prefix("PLUGIN_");
    let sources_env = config.env_with_prefix("PLUGINS_SOURCE_");

    // YAML plugin_settings
    if let Some(raw) = config.yaml_raw("plugin_settings") {
        if let Some(list) = raw.as_array() {
            for entry in list {
                let slug = entry
                    .get("slug")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        PluginError::invalid_config("plugin_settings entry requires a slug")
                    })?;
                let settings = entry
                    .get("settings")
                    .and_then(string_map)
                    .unwrap_or_default();
                out.plugin_settings.push(PluginSettingsDecl {
                    slug: slug.to_owned(),
                    settings,
                });
            }
        } else {
            return Err(PluginError::invalid_config(
                "plugin_settings must be a list",
            ));
        }
    }

    // YAML plugin_instances
    if let Some(raw) = config.yaml_raw("plugin_instances") {
        let list = raw
            .as_array()
            .ok_or_else(|| PluginError::invalid_config("plugin_instances must be a list"))?;
        for entry in list {
            let plugin = entry.get("plugin").and_then(Value::as_str).ok_or_else(|| {
                PluginError::invalid_config("plugin_instances entry requires plugin")
            })?;
            let name = entry.get("name").and_then(Value::as_str).ok_or_else(|| {
                PluginError::invalid_config("plugin_instances entry requires name")
            })?;
            validate_instance_slug(plugin)?;
            let settings = entry
                .get("settings")
                .and_then(string_map)
                .unwrap_or_default();
            let enabled = entry
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            out.plugin_instances.push(PluginInstanceDecl {
                plugin: plugin.to_owned(),
                name: name.to_owned(),
                enabled,
                settings,
                legacy_source: entry
                    .get("legacy_source")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        }
    }

    // YAML plugin_sources
    if let Some(raw) = config.yaml_raw("plugin_sources") {
        let list = raw
            .as_array()
            .ok_or_else(|| PluginError::invalid_config("plugin_sources must be a list"))?;
        for entry in list {
            let url = entry
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| PluginError::invalid_config("plugin_sources entry requires url"))?;
            let public_key = entry
                .get("public_key")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    PluginError::invalid_config("plugin_sources entry requires public_key")
                })?;
            validate_source_decl(url, public_key)?;
            out.plugin_sources.push(PluginSourceDecl {
                url: url.trim().to_owned(),
                public_key: public_key.trim().to_owned(),
            });
        }
    }

    // Env plugin_instances: PLUGIN_<SLUG>_<N>_<KEY>
    let instance_re =
        Regex::new(INSTANCE_ENV_RE).map_err(|e| PluginError::internal(e.to_string()))?;
    let mut instances: BTreeMap<(String, u32), Map<String, Value>> = BTreeMap::new();
    let mut instance_fields: BTreeMap<(String, u32), Vec<(String, String)>> = BTreeMap::new();
    for (key, value) in &env {
        if let Some(caps) = instance_re.captures(key) {
            let slug = caps[1].to_ascii_lowercase();
            let index: u32 = caps[2].parse().unwrap_or(0);
            let field = caps[3].to_owned();
            instance_fields
                .entry((slug, index))
                .or_default()
                .push((field, value.clone()));
        }
    }
    for ((slug, index), fields) in instance_fields {
        let mut name = format!("{slug}-{index}");
        let mut enabled = true;
        let mut settings_map = Map::new();
        for (field, value) in fields {
            match field.as_str() {
                "NAME" => {
                    if !value.is_empty() {
                        name = value;
                    }
                }
                "ENABLED" => {
                    if let Some(parsed) = parse_bool(&value) {
                        enabled = parsed;
                    }
                }
                other => {
                    settings_map.insert(other.to_ascii_lowercase(), Value::String(value));
                }
            }
        }
        validate_instance_slug(&slug)?;
        instances.insert((slug.clone(), index), {
            let mut entry = Map::new();
            entry.insert("name".to_owned(), Value::String(name));
            entry.insert("enabled".to_owned(), Value::Bool(enabled));
            entry.insert("settings".to_owned(), Value::Object(settings_map));
            let _ = instances;
            entry
        });
    }
    for ((slug, _index), entry) in instances {
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let enabled = entry
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let settings = entry
            .get("settings")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        out.plugin_instances.push(PluginInstanceDecl {
            plugin: slug,
            name,
            enabled,
            settings,
            legacy_source: None,
        });
    }

    // Deprecated MEDIA_SERVER_<N>_* / media_servers: Plex entries become plex
    // plugin instances, appended after the declared instances, as
    // `Loader.translate_legacy_plex_media_servers/1`.
    translate_legacy_plex_media_servers(config, &mut out)?;

    // Env plugin_settings: PLUGIN_<N>_SLUG + PLUGIN_<N>_SETTINGS
    let slug_re = Regex::new(SETTINGS_SLUG_RE).map_err(|e| PluginError::internal(e.to_string()))?;
    let removed_re =
        Regex::new(REMOVED_INSTALL_ENV_RE).map_err(|e| PluginError::internal(e.to_string()))?;
    let removed: Vec<&String> = env.keys().filter(|k| removed_re.is_match(k)).collect();
    if !removed.is_empty() {
        let mut names: Vec<&str> = removed.iter().map(|s| s.as_str()).collect();
        names.sort_unstable();
        out.warnings.push(format!(
            "Ignoring {}: PLUGIN_<N>_* now only sets an installed plugin's settings",
            names.join(", ")
        ));
    }
    let mut indices: Vec<(u32, String)> = Vec::new();
    for key in env.keys() {
        if let Some(caps) = slug_re.captures(key) {
            if let Ok(index) = caps[1].parse::<u32>() {
                indices.push((index, key.clone()));
            }
        }
    }
    indices.sort_by_key(|(i, _)| *i);
    for (index, _key) in indices {
        let slug = env
            .get(&format!("PLUGIN_{index}_SLUG"))
            .cloned()
            .unwrap_or_default();
        let raw = env
            .get(&format!("PLUGIN_{index}_SETTINGS"))
            .cloned()
            .unwrap_or_default();
        if slug.is_empty() || raw.is_empty() {
            continue;
        }
        match parse_json_object(&raw) {
            Some(settings) => out.plugin_settings.push(PluginSettingsDecl { slug, settings }),
            None => out.warnings.push(format!(
                "PLUGIN_{index}_SETTINGS is not a JSON object; ignoring the settings declared for {slug}"
            )),
        }
    }

    // Env plugin_sources: PLUGINS_SOURCE_<N>_URL / _PUBLIC_KEY
    let source_re = Regex::new(SOURCE_ENV_RE).map_err(|e| PluginError::internal(e.to_string()))?;
    let mut sources: BTreeMap<u32, (Option<String>, Option<String>)> = BTreeMap::new();
    for (key, value) in &sources_env {
        if let Some(caps) = source_re.captures(key) {
            let Ok(index) = caps[1].parse::<u32>() else {
                continue;
            };
            let entry = sources.entry(index).or_default();
            match &caps[2] {
                "URL" => entry.0 = Some(value.clone()),
                _ => entry.1 = Some(value.clone()),
            }
        }
    }
    for (_index, (url, key)) in sources {
        let url = url.unwrap_or_default();
        let key = key.unwrap_or_default();
        validate_source_decl(&url, &key)?;
        out.plugin_sources.push(PluginSourceDecl {
            url: url.trim().to_owned(),
            public_key: key.trim().to_owned(),
        });
    }

    // Deprecated MEDIA_SERVER_<N>_* plex entries become plex plugin instances.
    // The config schema's own media_servers section is owned by `media_servers`;
    // the loader's translation is applied by the caller when it has them.
    Ok(out)
}

/// `Loader.translate_legacy_plex_media_servers/1`: deprecated
/// `MEDIA_SERVER_<N>_*` / `media_servers:` entries of `type: plex` become
/// `plex` plugin instances with `legacy_source: "media_servers"`, appended
/// after the declared `plugin_instances`.
fn translate_legacy_plex_media_servers(
    config: &Config,
    out: &mut PluginsRuntime,
) -> Result<(), PluginError> {
    let plex: Vec<DeclaredMediaServer> = declared_servers(config)
        .into_iter()
        .filter(|server| server.server_type.as_deref() == Some("plex"))
        .collect();
    if plex.is_empty() {
        return Ok(());
    }
    warn_legacy_plex_once(&plex);
    for server in plex {
        let name = server
            .name
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(|| PluginError::invalid_config("plex media server requires a name"))?;
        let mut settings = Map::new();
        if let Some(url) = server.url.filter(|url| !url.is_empty()) {
            settings.insert("url".to_owned(), Value::String(url));
        }
        if let Some(token) = server.token.filter(|token| !token.is_empty()) {
            settings.insert("token".to_owned(), Value::String(token));
        }
        validate_instance_slug("plex")?;
        out.plugin_instances.push(PluginInstanceDecl {
            plugin: "plex".to_owned(),
            name,
            enabled: server.enabled != Some(false),
            settings,
            legacy_source: Some(LEGACY_SOURCE_MEDIA_SERVERS.to_owned()),
        });
    }
    Ok(())
}

/// Elixir's `warn_legacy_plex_once/1` message, logged on the first load of a
/// boot only.
fn legacy_plex_deprecation(servers: &[DeclaredMediaServer]) -> String {
    let names: Vec<String> = servers
        .iter()
        .map(|server| server.name.clone().unwrap_or_default())
        .collect();
    format!(
        "Plex media servers configured through MEDIA_SERVER_<N>_* or `media_servers:` ({}) now run as the Plex plugin. Rename them to PLUGIN_PLEX_<N>_NAME, PLUGIN_PLEX_<N>_URL and PLUGIN_PLEX_<N>_TOKEN, or a `plugin_instances:` entry with `plugin: plex`. The old form will be removed in a later release.",
        names.join(", ")
    )
}

fn warn_legacy_plex_once(servers: &[DeclaredMediaServer]) {
    if !LEGACY_PLEX_WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!("{}", legacy_plex_deprecation(servers));
    }
}

/// `PluginInstanceDecl` validation: slug `^[a-z][a-z0-9_]*$` and a name.
pub fn validate_instance_slug(slug: &str) -> Result<(), PluginError> {
    let valid = {
        let mut chars = slug.chars();
        match chars.next() {
            Some(first) if first.is_ascii_lowercase() => {
                chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            }
            _ => false,
        }
    };
    if valid {
        Ok(())
    } else {
        Err(PluginError::invalid_config(format!(
            "plugin instance plugin `{slug}` must be a plugin slug (lowercase letters, digits, underscores)"
        )))
    }
}

/// Declared catalog validation: https URL and a parseable minisign key.
pub fn validate_source_decl(url: &str, public_key: &str) -> Result<(), PluginError> {
    let url = url.trim();
    let parsed = url::Url::parse(url)
        .map_err(|_| PluginError::invalid_config(format!("plugin source URL is invalid: {url}")))?;
    if parsed.scheme() != "https" {
        return Err(PluginError::invalid_config(format!(
            "plugin source URL must be https: {url}"
        )));
    }
    if public_key.trim().is_empty() {
        return Err(PluginError::invalid_config(
            "plugin source requires a public_key",
        ));
    }
    crate::signature::parse_public_key(public_key).map_err(|e| {
        PluginError::invalid_config(format!(
            "plugin source public_key is invalid: {}",
            e.message
        ))
    })?;
    Ok(())
}

/// `Plugins.validate_url_settings/2`: every declared `url` field must be
/// blank or an absolute http(s) URL with a host.
pub fn validate_url_settings(
    schema: &[Value],
    settings: &Map<String, Value>,
) -> Result<(), String> {
    for field in schema {
        if field.get("type").and_then(Value::as_str) != Some("url") {
            continue;
        }
        let key = field.get("key").and_then(Value::as_str).unwrap_or_default();
        let Some(value) = settings.get(key) else {
            continue;
        };
        if value.is_null() || value.as_str() == Some("") {
            continue;
        }
        let valid = value.as_str().is_some_and(absolute_http_url);
        if !valid {
            let label = field
                .get("label")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(key);
            return Err(format!("{label} must be a full URL including https://"));
        }
    }
    Ok(())
}

pub fn absolute_http_url(value: &str) -> bool {
    match url::Url::parse(value) {
        Ok(parsed) => {
            matches!(parsed.scheme(), "http" | "https")
                && parsed.host_str().is_some_and(|h| !h.is_empty())
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;

    #[test]
    fn instance_slug_validation_matches_elixir() {
        assert!(validate_instance_slug("plex").is_ok());
        assert!(validate_instance_slug("simkl_sync").is_ok());
        assert!(validate_instance_slug("Bad Slug").is_err());
        assert!(validate_instance_slug("1bad").is_err());
        assert!(validate_instance_slug("bad-slug").is_err());
    }

    #[test]
    fn url_settings_validation() {
        let schema = vec![serde_json::json!({
            "key": "base_url", "type": "url", "label": "Server URL"
        })];
        let mut settings = Map::new();
        assert!(validate_url_settings(&schema, &settings).is_ok());
        settings.insert("base_url".into(), Value::String(String::new()));
        assert!(validate_url_settings(&schema, &settings).is_ok());
        settings.insert("base_url".into(), Value::String("http://x.lan:8080".into()));
        assert!(validate_url_settings(&schema, &settings).is_ok());
        settings.insert(
            "base_url".into(),
            Value::String("ntfy.example.com/x".into()),
        );
        assert_eq!(
            validate_url_settings(&schema, &settings),
            Err("Server URL must be a full URL including https://".to_owned())
        );
    }
}
