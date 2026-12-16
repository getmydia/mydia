//! Effective egress endpoints of a plugin instance
//! (`Mydia.Plugins.Endpoints`).

use serde_json::Value;

use crate::instances::InstanceRecord;
use crate::net_gate::Endpoint;
use crate::plugin::Plugin;

/// The instance's approved endpoints plus those its host-granting settings
/// imply.
pub fn effective(
    _plugin: &Plugin,
    instance: Option<&InstanceRecord>,
    manifest_map: Option<&Value>,
) -> Vec<Endpoint> {
    let Some(instance) = instance else {
        return Vec::new();
    };
    let mut out = instance.approved_endpoints.clone();
    if let Some(manifest) = manifest_map {
        let schema = manifest
            .get("settings_schema")
            .and_then(Value::as_array)
            .map(|items| items.as_slice())
            .unwrap_or(&[]);
        for key in crate::manifest::host_granting_keys(schema) {
            if let Some(url) = instance.settings.get(&key).and_then(Value::as_str)
                && let Some(endpoint) = Endpoint::from_url(url)
                && !out.contains(&endpoint)
            {
                out.push(endpoint);
            }
        }
    }
    out
}

/// Gate options for an instance-scoped request: granted hosts plus effective
/// endpoints.
pub fn gate_opts(
    plugin: &Plugin,
    instance: Option<&InstanceRecord>,
    manifest_map: Option<&Value>,
) -> (Vec<String>, Vec<Endpoint>) {
    (
        plugin.granted_http_hosts(),
        effective(plugin, instance, manifest_map),
    )
}

/// Parses an operator-typed URL into an endpoint (`Setup.endpoint_from_url/1`).
pub fn endpoint_from_url(url: &str) -> Option<Endpoint> {
    let parsed = url::Url::parse(url.trim()).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let port = parsed.port_or_known_default()?;
    Some(Endpoint {
        scheme,
        host,
        port,
    })
}

/// Renders an endpoint label (`Instance.endpoint_label/1`).
pub fn label(endpoint: &Endpoint) -> String {
    endpoint.label()
}
