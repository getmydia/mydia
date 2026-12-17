//! Runtime (environment/YAML) media servers and the config schema casts
//! (`Mydia.Config.Loader.load_media_servers_env/0`,
//! `Mydia.Config.Schema.media_server_changeset/2`,
//! `Mydia.Settings.RuntimeConfig.get_runtime_media_servers/0`).
//!
//! Elixir's `media_servers` list is configured by `MEDIA_SERVER_<N>_*`
//! variables and the `media_servers:` YAML list. It is not a scalar settings
//! key, so this slice registers no [`mydia_config::SettingDef`]; the entries
//! are merged into the listing the way `library_paths` are.

use mydia_config::Config;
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

impl DeclaredMediaServer {
    /// `Schema.media_server_changeset/2`: name, type and url required,
    /// and type must be `jellyfin` (Elixir's only native provider).
    ///
    /// `SIMPLIFIED(media_servers)`: invalid declared YAML/env entries (missing
    /// name/url, unsupported type or unaddressable url) are skipped with a
    /// warning instead of refusing boot as Elixir's changeset does.
    fn cast(self) -> Option<ServerConfig> {
        let name = self.name.filter(|v| !v.trim().is_empty());
        let r#type = self.server_type.filter(|v| !v.trim().is_empty());
        let url = self.url.filter(|v| !v.trim().is_empty());
        let (Some(name), Some(r#type), Some(url)) = (name, r#type, url) else {
            // SIMPLIFIED(config:media_servers.name): Elixir refuses to boot on
            // an invalid declared media server; this skips the entry with a
            // warning. A full port fails config loading with the changeset
            // errors.
            tracing::warn!(
                "Ignoring an invalid media server declared in {}",
                self.origin
            );
            return None;
        };
        if r#type != "jellyfin" {
            // SIMPLIFIED(config:media_servers.type): Elixir refuses to boot on
            // a type outside `[:jellyfin]`; this skips the entry.
            tracing::warn!(
                "Ignoring media server {name:?} from {}: unsupported type {type:?}",
                self.origin
            );
            return None;
        }
        Some(ServerConfig {
            id: runtime_id(&name),
            name,
            server_type: r#type,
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
pub fn runtime_servers(config: &Config) -> Vec<ServerConfig> {
    declared_servers(config)
        .into_iter()
        .filter(|entry| entry.server_type.as_deref() != Some("plex"))
        .filter_map(DeclaredMediaServer::cast)
        .collect()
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
        .map(|map| {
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
        })
        .collect()
}

/// `MEDIA_SERVER_<N>_NAME`, `_TYPE`, `_ENABLED`, `_URL`, `_TOKEN`. Only
/// indices carrying a `_NAME` variable are read, as
/// `Loader.load_media_servers_env/0`.
fn env_entries(config: &Config) -> Vec<DeclaredMediaServer> {
    let env = config.env_with_prefix("MEDIA_SERVER_");
    let mut indices: Vec<&str> = env
        .keys()
        .filter_map(|k| k.strip_prefix("MEDIA_SERVER_"))
        .filter_map(|rest| rest.strip_suffix("_NAME"))
        .collect();
    indices.sort_unstable();
    indices.dedup();
    indices
        .into_iter()
        .map(|index| {
            let var = |suffix: &str| {
                env.get(&format!("MEDIA_SERVER_{index}_{suffix}"))
                    .filter(|v| !v.is_empty())
            };
            DeclaredMediaServer {
                name: var("NAME").cloned(),
                server_type: var("TYPE").cloned(),
                enabled: var("ENABLED").and_then(|v| parse_bool(v)),
                url: var("URL").cloned(),
                token: var("TOKEN").cloned(),
                origin: "the environment",
            }
        })
        .collect()
}

/// `Loader.parse_boolean/1`.
fn parse_bool(raw: &str) -> Option<bool> {
    match raw {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}
