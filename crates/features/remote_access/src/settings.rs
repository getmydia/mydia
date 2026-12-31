//! Settings the `remote_access` slice owns (`Mydia.Config.Schema.RemoteAccess`,
//! read from the environment by `Mydia.Config.Env.RemoteAccessEnv`). Elixir
//! has no settings-page label for either key, so each is labelled with the
//! key itself, as `Labels.label/1` falls back.

use mydia_config::{Config, ConfigError, SettingDef, SettingKind, Source};
use serde_json::Value;
use url::Url;

/// Whether this server runs its p2p node, accepts pairing and honours media
/// tokens. Only counts while the player is on.
pub const ENABLED: SettingDef = SettingDef::new(
    "remote_access.enabled",
    "remote_access",
    "remote_access.enabled",
    SettingKind::Bool,
)
.env(&["ENABLE_REMOTE_ACCESS"])
.default("true");

/// iroh relays to use instead of mydia's, in preference order. Empty means
/// mydia's list from the metadata relay ([`crate::relays`]).
pub const RELAY_URLS: SettingDef = SettingDef::new(
    "remote_access.relay_urls",
    "remote_access",
    "remote_access.relay_urls",
    SettingKind::List,
)
.env(&["IROH_RELAY_URL"])
.default("");

/// Whether this server joins the user's tailnet as its own node, to open the
/// web interface there (`crate::tailscale`). Works with the player off. No
/// Elixir counterpart.
pub const TAILSCALE_ENABLED: SettingDef = SettingDef::new(
    "tailscale.enabled",
    "general",
    "Tailscale",
    SettingKind::Bool,
)
.env(&["MYDIA_TAILSCALE_ENABLED"])
.default("false");

/// The `tailscale.enabled` setting; off when it cannot be read.
pub fn tailscale_enabled(config: &Config) -> bool {
    config
        .typed(&TAILSCALE_ENABLED)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Where [`tailscale_enabled`]'s value comes from.
pub fn tailscale_enabled_source(config: &Config) -> Source {
    config.resolve_def(&TAILSCALE_ENABLED).source
}

/// Every setting this slice registers.
pub fn defs() -> Vec<SettingDef> {
    vec![ENABLED, RELAY_URLS, TAILSCALE_ENABLED]
}

/// `Schema.RemoteAccess.relay_url?/1`: an `https` URL with a host. The one
/// rule the config, the fetched relay list and its cache all apply.
pub fn relay_url_ok(url: &str) -> bool {
    Url::parse(url)
        .is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some_and(|h| !h.is_empty()))
}

/// The `remote_access.enabled` setting. A value from `ENABLE_REMOTE_ACCESS`
/// that is not a boolean turns remote access off (Elixir refuses to boot
/// rather than fall back to the default, which is on); an unusable stored
/// row is skipped, as Elixir skips it.
pub fn enabled(config: &Config) -> bool {
    let resolved = config.resolve_def(&ENABLED);
    match resolved.value {
        Some(Value::Bool(on)) => on,
        Some(other) if resolved.source == Source::Env => {
            tracing::error!("ENABLE_REMOTE_ACCESS={other} is not a boolean; remote access is off");
            false
        }
        _ => config
            .typed(&ENABLED)
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
    }
}

/// The layered `remote_access.relay_urls`. An entry that is not an `https`
/// URL is an error when it comes from `IROH_RELAY_URL` or the YAML file
/// (Elixir refuses to boot on it); a stored row holding one is skipped
/// with a warning, which leaves the list empty.
pub fn relay_urls(config: &Config) -> Result<Vec<String>, String> {
    let resolved = config.resolve_def(&RELAY_URLS);
    let texts = match &resolved.value {
        None | Some(Value::Null | Value::String(_)) => true,
        Some(Value::Array(items)) => items.iter().all(|item| item.is_string() || item.is_null()),
        Some(_) => false,
    };
    if !texts && resolved.source != Source::Database {
        return Err("remote_access.relay_urls must be a list of https URLs".to_owned());
    }
    let urls = list_of(resolved.value.as_ref());
    // The host alone: a URL can hold a password, and this ends up in the log.
    let bad: Vec<String> = urls
        .iter()
        .filter(|url| !relay_url_ok(url))
        .map(|url| {
            Url::parse(url)
                .ok()
                .and_then(|url| {
                    url.host_str()
                        .map(|host| format!("{}://{host}", url.scheme()))
                })
                .unwrap_or_else(|| "(not a URL)".to_owned())
        })
        .collect();
    if bad.is_empty() {
        return Ok(urls);
    }
    let message = format!(
        "remote_access.relay_urls must be https URLs: {}",
        bad.join(", ")
    );
    if resolved.source == Source::Database {
        tracing::warn!("Ignoring unusable config_settings row: {message}");
        Ok(Vec::new())
    } else {
        Err(message)
    }
}

/// Refuses a declared relay that is not an `https` URL at config load.
pub fn validate_relay_urls(config: &Config) -> Result<(), ConfigError> {
    relay_urls(config)
        .map(|_| ())
        .map_err(|message| ConfigError::Section {
            section: "remote_access".to_owned(),
            message: format!("{message} (IROH_RELAY_URL or the YAML file)"),
        })
}

/// The layered `remote_access.relay_urls` as configured, unchecked
/// (`Mydia.Player.RemoteAccess.relay_urls/0`), with where it comes from.
pub fn configured_relay_urls(config: &Config) -> (Vec<String>, Source) {
    let resolved = config.resolve_def(&RELAY_URLS);
    (list_of(resolved.value.as_ref()), resolved.source)
}

/// Where `remote_access.enabled` comes from.
pub fn enabled_source(config: &Config) -> Source {
    config.resolve_def(&ENABLED).source
}

fn list_of(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect(),
        Some(Value::String(one)) if !one.trim().is_empty() => vec![one.trim().to_owned()],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod defaults_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn defaults_are_elixirs() {
        let defaults: Vec<_> = defs().iter().map(SettingDef::default_value).collect();
        assert_eq!(
            defaults,
            [Some(json!(true)), Some(json!([])), Some(json!(false))]
        );
    }
}
