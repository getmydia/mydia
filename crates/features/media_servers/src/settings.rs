//! Runtime (environment/YAML) media servers and the config schema casts
//! (`Mydia.Config.Loader.load_media_servers_env/0`,
//! `Mydia.Config.Schema.media_server_changeset/2`,
//! `Mydia.Settings.RuntimeConfig.get_runtime_media_servers/0`).
//!
//! Elixir's `media_servers` list is configured by `MEDIA_SERVER_<N>_*`
//! variables and the `media_servers:` YAML list. It is not a scalar settings
//! key, so this slice registers no [`mydia_config::SettingDef`]; the entries
//! are merged into the listing the way `library_paths` are.

use std::collections::BTreeMap;

use mydia_config::{Config, ConfigError, ConfigValidator};
use serde_json::{Map, Value};
use url::Url;

use crate::config::ServerConfig;

/// The id prefix of a media server declared in the environment or YAML
/// (`RuntimeConfig.build_runtime_id(:media_server, name)`).
pub const RUNTIME_ID_PREFIX: &str = "runtime::media_server::";

/// Whether `id` names a runtime (env/YAML) media server.
pub fn is_runtime_id(id: &str) -> bool {
    id.starts_with("runtime::")
}

/// The synthetic id of a runtime media server named `name`.
pub fn runtime_id(name: &str) -> String {
    format!("{RUNTIME_ID_PREFIX}{name}")
}

/// The name encoded in a runtime media server id, if it is one.
pub fn runtime_name(id: &str) -> Option<&str> {
    id.strip_prefix(RUNTIME_ID_PREFIX)
}

/// One raw media server declared in the environment or YAML, before the
/// schema casts (`DeclaredMediaServer` is the shared parse of
/// `media_servers:` and `MEDIA_SERVER_<N>_*`; `plugins` reads it to translate
/// deprecated `type: plex` entries into Plex plugin instances).
#[derive(Debug, Clone, PartialEq)]
pub struct DeclaredMediaServer {
    pub name: Option<String>,
    pub server_type: Option<String>,
    pub enabled: Option<bool>,
    pub url: Option<String>,
    pub token: Option<String>,
    /// Where the entry came from, for warnings: `"YAML"` or `"the environment"`.
    pub origin: &'static str,
}

/// One schema field and the changeset message it failed with.
type MediaServerFieldError = (&'static str, String);

impl DeclaredMediaServer {
    /// Casts and validates one declared entry like
    /// `Mydia.Config.Schema.media_server_changeset/2`: name, type and url
    /// required, and type must be `jellyfin` (Elixir's only native provider).
    /// Collects every field error.
    fn cast(self) -> Result<ServerConfig, Vec<MediaServerFieldError>> {
        let mut errors = Vec::new();
        let name = if let Some(name) = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            Some(name.to_owned())
        } else {
            errors.push(("name", "can't be blank".to_owned()));
            None
        };
        let server_type = match self
            .server_type
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            Some(kind) if SERVER_TYPES.contains(&kind) => Some(kind.to_owned()),
            Some(_) => {
                errors.push(("type", "is invalid".to_owned()));
                None
            }
            None => {
                errors.push(("type", "can't be blank".to_owned()));
                None
            }
        };
        let url = if addressable(self.url.as_deref()) {
            self.url.as_deref().map(|v| v.trim().to_owned())
        } else {
            errors.push(("url", "can't be blank".to_owned()));
            None
        };
        let (Some(name), Some(server_type), Some(url)) = (name, server_type, url) else {
            return Err(errors);
        };
        Ok(ServerConfig {
            id: runtime_id(&name),
            name,
            server_type,
            enabled: self.enabled.unwrap_or(true),
            url: Some(url),
            token: self.token.filter(|v| !v.is_empty()),
            connection_settings: Value::Object(Map::new()),
            machine_identifier: None,
            connections: Vec::new(),
            server_access_token: None,
            last_auth_error: None,
            last_auth_error_at: None,
            connections_refreshed_at: None,
            updated_by_id: None,
            inserted_at: None,
            updated_at: None,
            read_only: true,
        })
    }
}

/// Whether a media server config can talk to its server: Elixir's
/// `Client.Jellyfin` calls `String.trim_trailing(config.url, "/")`, which
/// raises on nil, so a native server always needs an addressable url.
pub fn addressable(url: Option<&str>) -> bool {
    url.is_some_and(|v| !v.trim().is_empty())
}

/// `Schema` accepts only `jellyfin` for native media servers.
pub const SERVER_TYPES: &[&str] = &["jellyfin"];

/// Whether the configured type is supported, and a URL with a host parses.
pub fn valid_url(url: &str) -> bool {
    Url::parse(url).is_ok()
}

/// Every declared media server entry before schema casts, YAML entries in
/// file order followed by env entries, as Elixir merges the two layers
/// (`load_media_servers_env/0`, `deep_merge/2`). Exposed for the `plugins`
/// slice, which translates deprecated `type: plex` entries into Plex
/// plugin instances.
pub fn declared_servers(config: &Config) -> Vec<DeclaredMediaServer> {
    yaml_entries(config)
        .into_iter()
        .chain(env_entries(config))
        .collect()
}

/// The media servers declared by the YAML file and the environment, in that
/// order (Elixir appends env entries to the YAML list), after the schema
/// casts. Deprecated Plex entries are omitted: Elixir translates them into
/// Plex plugin instances and removes them from the media servers list before
/// validating the schema.
pub fn runtime_servers(config: &Config) -> Result<Vec<ServerConfig>, ConfigError> {
    declared_runtime_servers(config)
}

fn declared_runtime_servers(config: &Config) -> Result<Vec<ServerConfig>, ConfigError> {
    let mut errors = Vec::new();
    let mut out = yaml_servers(config, &mut errors);
    out.extend(env_servers(config, &mut errors));
    if errors.is_empty() {
        Ok(out)
    } else {
        Err(declared_media_server_error(&errors))
    }
}

fn declared_media_server_error(errors: &[String]) -> ConfigError {
    ConfigError::Section {
        section: "media_servers".to_owned(),
        message: errors.join("; "),
    }
}

/// Validates the YAML `media_servers:` list and `MEDIA_SERVER_<N>_*`
/// declarations like `Mydia.Config.Schema.media_server_changeset/2`, refusing
/// config load on the changeset errors.
pub fn validate_declared_media_servers(config: &Config) -> Result<(), ConfigError> {
    declared_runtime_servers(config).map(|_| ())
}

/// The configuration validators this slice contributes to boot and config
/// reload.
pub fn config_validators() -> Vec<ConfigValidator> {
    vec![validate_declared_media_servers]
}

fn yaml_entries(config: &Config) -> Vec<DeclaredMediaServer> {
    let Some(Value::Array(items)) = config.yaml_raw("media_servers") else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| match item {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .map(|map| parse_yaml_server(&map))
        .collect()
}

fn parse_yaml_server(map: &Map<String, Value>) -> DeclaredMediaServer {
    let get = |key: &str| {
        map.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    };
    let string = |key: &str| match get(key) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    DeclaredMediaServer {
        name: string("name"),
        server_type: string("type"),
        enabled: match get("enabled") {
            Some(Value::Bool(b)) => Some(*b),
            Some(Value::String(s)) => parse_bool(s),
            _ => None,
        },
        url: string("url"),
        token: string("token"),
        origin: "YAML",
    }
}

/// `media_servers:` YAML entries, run through the same schema cast.
fn yaml_servers(config: &Config, errors: &mut Vec<String>) -> Vec<ServerConfig> {
    let Some(Value::Array(items)) = config.yaml_raw("media_servers") else {
        return Vec::new();
    };
    let source = format!("YAML file {}", config.config_file().display());
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let entry_key = format!("media_servers[{index}]");
        let Value::Object(map) = item else {
            errors.push(format!("`{entry_key}` in {source}: must be a map"));
            continue;
        };
        let entry = parse_yaml_server(map);
        if entry.server_type.as_deref() == Some("plex") {
            continue;
        }
        match entry.cast() {
            Ok(server) => out.push(server),
            Err(field_errors) => {
                for (field, message) in field_errors {
                    errors.push(format!("`{entry_key}.{field}` in {source}: {message}"));
                }
            }
        }
    }
    out
}

/// `MEDIA_SERVER_<N>_NAME`, `_TYPE`, `_ENABLED`, `_URL`, `_TOKEN`. Only
/// indices carrying a `_NAME` variable are read, as
/// `Loader.load_media_servers_env/0`.
fn env_entries(config: &Config) -> Vec<DeclaredMediaServer> {
    let env = config.env_with_prefix("MEDIA_SERVER_");
    env_indices(&env)
        .iter()
        .map(|index| parse_env_server(&env, index))
        .collect()
}

fn env_indices(env: &BTreeMap<String, String>) -> Vec<String> {
    let mut indices: Vec<String> = env
        .keys()
        .filter_map(|k| k.strip_prefix("MEDIA_SERVER_"))
        .filter_map(|rest| rest.strip_suffix("_NAME"))
        .map(str::to_owned)
        .collect();
    indices.sort_unstable();
    indices.dedup();
    indices
}

fn parse_env_server(env: &BTreeMap<String, String>, index: &str) -> DeclaredMediaServer {
    let var = |suffix: &str| {
        env.get(&format!("MEDIA_SERVER_{index}_{suffix}"))
            .filter(|v| !v.is_empty())
            .cloned()
    };
    DeclaredMediaServer {
        name: var("NAME"),
        server_type: var("TYPE"),
        enabled: var("ENABLED").and_then(|v| parse_bool(&v)),
        url: var("URL"),
        token: var("TOKEN"),
        origin: "the environment",
    }
}

fn env_server_key(index: &str, field: &str) -> String {
    format!("MEDIA_SERVER_{index}_{}", field.to_ascii_uppercase())
}

/// `MEDIA_SERVER_<N>_*` declarations, run through the same schema cast.
fn env_servers(config: &Config, errors: &mut Vec<String>) -> Vec<ServerConfig> {
    let env = config.env_with_prefix("MEDIA_SERVER_");
    let source = "the environment";
    let mut out = Vec::new();
    for index in env_indices(&env) {
        let entry = parse_env_server(&env, &index);
        if entry.server_type.as_deref() == Some("plex") {
            continue;
        }
        match entry.cast() {
            Ok(server) => out.push(server),
            Err(field_errors) => {
                for (field, message) in field_errors {
                    errors.push(format!(
                        "`{}` in {source}: {message}",
                        env_server_key(&index, field)
                    ));
                }
            }
        }
    }
    out
}

/// `Loader.parse_boolean/1`.
fn parse_bool(raw: &str) -> Option<bool> {
    match raw {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}
