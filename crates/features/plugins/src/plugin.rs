//! Runtime descriptor for an installed plugin (`Mydia.Plugins.Plugin`) and
//! effective capability grant computation (`Mydia.Plugins.effective_grants/2`).

use serde_json::{Map, Value};

use crate::capabilities::{Capabilities, covered, ungranted};
use crate::manifest::{self, EventField, Manifest};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Delivery {
    #[default]
    Inline,
    Durable,
}

impl Delivery {
    pub fn parse(value: &str) -> Self {
        if value == "durable" {
            Self::Durable
        } else {
            Self::Inline
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inline => "inline",
            Self::Durable => "durable",
        }
    }
}

/// How a descriptor is built from a manifest and persisted grant.
#[derive(Debug, Clone, Default)]
pub struct DescriptorOptions {
    pub granted_capabilities: Capabilities,
    pub enabled: bool,
    pub source: Option<String>,
    pub delivery: Delivery,
}

/// A runtime plugin descriptor.
#[derive(Debug, Clone, PartialEq)]
pub struct Plugin {
    pub slug: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub author: Option<String>,
    pub entrypoint: String,
    pub events: Vec<String>,
    pub capabilities: Capabilities,
    pub granted_capabilities: Capabilities,
    pub enabled: bool,
    pub source: Option<String>,
    pub delivery: Delivery,
    pub multi_instance: bool,
    pub category: Option<String>,
    pub setup: bool,
    pub connection: Option<Value>,
    pub page: Option<Value>,
    pub shelves: Vec<Value>,
    pub event_selection: Option<EventField>,
}

impl Plugin {
    /// Builds a descriptor from a validated manifest. Grants start empty
    /// (deny-by-default) unless passed in `opts`.
    pub fn from_manifest(manifest: &Manifest, opts: DescriptorOptions) -> Self {
        Self {
            slug: manifest.slug.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            author: manifest.author.clone(),
            entrypoint: manifest.entrypoint.clone(),
            events: manifest.events.clone(),
            capabilities: manifest.capabilities.clone(),
            granted_capabilities: opts.granted_capabilities,
            enabled: opts.enabled,
            source: opts.source,
            delivery: opts.delivery,
            multi_instance: manifest.multi_instance,
            category: manifest.category.clone(),
            setup: manifest.setup,
            connection: manifest.connection.clone(),
            page: manifest.page.clone(),
            shelves: manifest.shelves.clone(),
            event_selection: manifest.event_field(),
        }
    }

    /// Granted `net:http` hosts.
    pub fn granted_http_hosts(&self) -> Vec<String> {
        string_values(self.granted_capabilities.get("net:http"))
    }

    /// Granted `net:private` hosts (from `allow_private` settings).
    pub fn private_hosts(&self) -> Vec<String> {
        string_values(self.granted_capabilities.get("net:private"))
    }

    /// True when `class` is present in the grant.
    pub fn granted(&self, class: &str) -> bool {
        self.granted_capabilities.contains_key(class)
    }

    /// True when `value` is in the granted list of `class`.
    pub fn granted_scoped(&self, class: &str, value: &str) -> bool {
        string_values(self.granted_capabilities.get(class))
            .iter()
            .any(|v| v == value)
    }

    /// The capabilities the stored manifest requests beyond the grant.
    pub fn ungranted_capabilities(&self) -> Capabilities {
        ungranted(&self.capabilities, &self.granted_capabilities)
    }

    /// True when the plugin holds a non-empty grant and the manifest now asks
    /// for more (`needs_reapproval?/1`).
    pub fn needs_reapproval(&self) -> bool {
        !self.granted_capabilities.is_empty()
            && !covered(&self.capabilities, &self.granted_capabilities)
    }

    /// The plugin page descriptor's `(title, icon)` when it has one.
    pub fn page_meta(&self) -> Option<(String, String)> {
        let page = self.page.as_ref()?.as_object()?;
        let title = page.get("title")?.as_str()?.to_owned();
        let icon = page.get("icon")?.as_str()?.to_owned();
        Some((title, icon))
    }
}

fn string_values(value: Option<&Value>) -> Vec<String> {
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

/// The effective grant for a manifest map and operator settings
/// (`Mydia.Plugins.effective_grants/2`): the declared set with `net:http`
/// replaced by its static hosts union the hosts of host-granting settings,
/// plus derived `net:private` hosts.
pub fn effective_grants(manifest_map: &Value, settings: &Map<String, Value>) -> Capabilities {
    let Some(object) = manifest_map.as_object() else {
        return Map::new();
    };
    let declared = object
        .get("capabilities")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut granted = declared;
    let static_hosts = string_values(
        manifest_map
            .get("capabilities")
            .and_then(|c| c.get("net:http")),
    );
    if granted.contains_key("net:http") {
        let derived = derived_hosts(manifest_map, settings);
        let mut hosts = static_hosts;
        for host in derived {
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        granted.insert(
            "net:http".into(),
            Value::Array(hosts.into_iter().map(Value::String).collect()),
        );
        let private = derived_private_hosts(manifest_map, settings);
        if private.is_empty() {
            granted.remove("net:private");
        } else {
            granted.insert(
                "net:private".into(),
                Value::Array(private.into_iter().map(Value::String).collect()),
            );
        }
    }
    granted
}

/// Recomputes the `net:http` grant for a settings change: previously granted
/// hosts minus the old setting-derived hosts, plus the new derived hosts.
/// Never widens beyond what was granted; returns `granted` untouched when
/// `net:http` was not approved.
pub fn recompute_http_grant(
    manifest_map: &Value,
    old_settings: &Map<String, Value>,
    new_settings: &Map<String, Value>,
    granted: &Capabilities,
) -> Capabilities {
    let Some(current) = granted.get("net:http") else {
        return granted.clone();
    };
    let hosts = string_values(Some(current));
    let static_hosts = string_values(
        manifest_map
            .get("capabilities")
            .and_then(|c| c.get("net:http")),
    );
    let old_derived = derived_hosts(manifest_map, old_settings);
    let stale: Vec<String> = old_derived
        .into_iter()
        .filter(|h| !static_hosts.contains(h))
        .collect();
    let mut kept: Vec<String> = hosts.into_iter().filter(|h| !stale.contains(h)).collect();
    for host in derived_hosts(manifest_map, new_settings) {
        if !kept.contains(&host) {
            kept.push(host);
        }
    }
    let mut out = granted.clone();
    out.insert(
        "net:http".into(),
        Value::Array(kept.into_iter().map(Value::String).collect()),
    );
    let private = derived_private_hosts(manifest_map, new_settings);
    if private.is_empty() {
        out.remove("net:private");
    } else {
        out.insert(
            "net:private".into(),
            Value::Array(private.into_iter().map(Value::String).collect()),
        );
    }
    out
}

fn schema_of(manifest_map: &Value) -> Vec<Value> {
    manifest_map
        .get("settings_schema")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn derived_hosts(manifest_map: &Value, settings: &Map<String, Value>) -> Vec<String> {
    if manifest_map.get("multi_instance").and_then(Value::as_bool) == Some(true) {
        return Vec::new();
    }
    let schema = schema_of(manifest_map);
    let mut out = Vec::new();
    for key in manifest::host_granting_keys(&schema) {
        if let Some(host) = settings
            .get(&key)
            .and_then(Value::as_str)
            .and_then(url_host)
            && !out.contains(&host)
        {
            out.push(host);
        }
    }
    out
}

fn derived_private_hosts(manifest_map: &Value, settings: &Map<String, Value>) -> Vec<String> {
    let schema = schema_of(manifest_map);
    let mut out = Vec::new();
    for key in manifest::private_host_keys(&schema) {
        if let Some(host) = settings
            .get(&key)
            .and_then(Value::as_str)
            .and_then(url_host)
            && !out.contains(&host)
        {
            out.push(host);
        }
    }
    out
}

fn url_host(value: &str) -> Option<String> {
    url::Url::parse(value)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .filter(|h| !h.is_empty())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;
    use serde_json::json;

    #[test]
    fn effective_grants_replaces_net_http_with_static_and_setting_hosts() {
        let manifest = json!({
            "multi_instance": false,
            "capabilities": {
                "events:subscribe": ["media_item.added"],
                "net:http": ["static.test"]
            },
            "settings_schema": [
                {"key": "base_url", "type": "url", "grants_host": true, "allow_private": true}
            ]
        });
        let settings = Map::from_iter([("base_url".into(), json!("http://media.lan:8080"))]);
        let grants = effective_grants(&manifest, &settings);
        assert_eq!(grants["net:http"], json!(["static.test", "media.lan"]));
        assert_eq!(grants["net:private"], json!(["media.lan"]));
    }

    #[test]
    fn multi_instance_plugin_level_settings_do_not_widen_net_http() {
        let manifest = json!({
            "multi_instance": true,
            "capabilities": {"events:subscribe": ["media_item.added"], "net:http": ["api.test"]},
            "settings_schema": [{"key": "base_url", "type": "url", "grants_host": true}]
        });
        let settings = Map::from_iter([("base_url".into(), json!("https://evil.test"))]);
        let grants = effective_grants(&manifest, &settings);
        assert_eq!(grants["net:http"], json!(["api.test"]));
    }

    #[test]
    fn recompute_grant_drops_old_host_keeps_static_and_does_not_widen_unapproved() {
        let manifest = json!({
            "capabilities": {"events:subscribe": ["media_item.added"], "net:http": ["static.test"]},
            "settings_schema": [{"key": "base_url", "type": "url", "grants_host": true}]
        });
        let old = Map::from_iter([("base_url".into(), json!("https://one.test"))]);
        let new = Map::from_iter([("base_url".into(), json!("https://two.test"))]);
        let granted = Map::from_iter([(
            "net:http".into(),
            json!(["static.test", "one.test", "approved.test"]),
        )]);
        let updated = recompute_http_grant(&manifest, &old, &new, &granted);
        assert_eq!(
            updated["net:http"],
            json!(["static.test", "approved.test", "two.test"])
        );
        // Unapproved plugin keeps an empty grant.
        let empty = recompute_http_grant(&manifest, &old, &new, &Map::new());
        assert!(empty.is_empty());
    }

    #[test]
    fn descriptor_denies_by_default_and_reports_needs_reapproval() {
        let manifest = Manifest::parse(&json!({
            "slug": "p", "name": "P", "version": "1.0.0",
            "capabilities": {
                "events:subscribe": ["media_item.added"],
                "net:http": ["a.test"]
            }
        }))
        .unwrap();
        let plugin = Plugin::from_manifest(&manifest, DescriptorOptions::default());
        assert!(!plugin.granted("net:http"));
        assert!(plugin.granted_http_hosts().is_empty());
        assert!(!plugin.needs_reapproval());

        let generated = Manifest::parse(&json!({
            "slug": "p", "name": "P", "version": "1.0.0",
            "capabilities": {
                "events:subscribe": ["media_item.added"],
                "net:http": ["a.test", "b.test"]
            }
        }))
        .unwrap();
        let plugin = Plugin::from_manifest(
            &generated,
            DescriptorOptions {
                granted_capabilities: Map::from_iter([
                    ("events:subscribe".into(), json!(["media_item.added"])),
                    ("net:http".into(), json!(["a.test"])),
                ]),
                enabled: true,
                ..DescriptorOptions::default()
            },
        );
        assert!(plugin.needs_reapproval());
        assert_eq!(
            plugin.ungranted_capabilities()["net:http"],
            json!(["b.test"])
        );
    }
}
