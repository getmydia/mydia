//! SSRF-resistant outbound HTTP gate (`Mydia.Plugins.Net.Gate`).
//!
//! Every plugin egress goes through [`request`]: parse the URL, enforce an
//! exact hostname allowlist or approved endpoint, resolve, validate and pin
//! the address and never follow redirects (all from `mydia_net::gate`), and
//! cap the body. Requests go through mydia-net's `other` egress category, so
//! the configured `proxy.*` rules apply and a `proxy.target = vpn` request is
//! refused with `ProxyUnavailable` while the VPN gate is down. Each call
//! publishes a `plugin.http_request` activity record.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use mydia_config::Config;
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_net::gate::{self, AddressPolicy, GateError, Target, public_ip};
use mydia_net::{Client, Egress, Method as NetMethod, NetError};
use serde_json::{Value, json};

use crate::error::{PluginError, PluginErrorType};

const DEFAULT_TIMEOUT_MS: u64 = 5_000;
const DEFAULT_MAX_BYTES: usize = 1_048_576;

/// An operator-approved `scheme://host:port` endpoint of an instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl Endpoint {
    pub fn from_url(url: &str) -> Option<Self> {
        let parsed = url::Url::parse(url).ok()?;
        let scheme = parsed.scheme().to_ascii_lowercase();
        if !matches!(scheme.as_str(), "http" | "https") {
            return None;
        }
        let host = parsed.host_str()?.to_ascii_lowercase();
        if host.is_empty() {
            return None;
        }
        let port = parsed.port_or_known_default()?;
        Some(Self { scheme, host, port })
    }

    pub fn label(&self) -> String {
        format!("{}://{}:{}", self.scheme, self.host, self.port)
    }

    /// True when the endpoint's host is a private/loopback IP literal or
    /// `localhost` (the admin UI's warning badge).
    pub fn is_private(&self) -> bool {
        let host = self
            .host
            .trim_matches(|c| c == '[' || c == ']')
            .to_ascii_lowercase();
        if host == "localhost" {
            return true;
        }
        host.parse::<IpAddr>().is_ok_and(|ip| !public_ip(ip))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditMode {
    Full,
    Redacted,
    Off,
}

/// Host-side gate options. A guest can never set these.
#[derive(Debug, Clone)]
pub struct GateOptions {
    pub allowed_hosts: Vec<String>,
    pub approved_endpoints: Vec<Endpoint>,
    pub slug: Option<String>,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub max_bytes: usize,
    pub timeout_ms: u64,
    /// Test seam only: skips the private-range check (Elixir `:allow_private`).
    pub allow_private: bool,
    pub audit: AuditMode,
}

impl Default for GateOptions {
    fn default() -> Self {
        Self {
            allowed_hosts: Vec::new(),
            approved_endpoints: Vec::new(),
            slug: None,
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            max_bytes: DEFAULT_MAX_BYTES,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            allow_private: false,
            audit: AuditMode::Full,
        }
    }
}

/// A gated response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Performs a gated request to `url`.
pub async fn request(
    url: &str,
    opts: &GateOptions,
    events: Option<&EventBus>,
    config: &Config,
) -> Result<GateResponse, PluginError> {
    let started = Instant::now();
    let outcome = perform(url, opts, config).await;
    let duration_ms = started.elapsed().as_millis();
    if let Some(events) = events {
        audit(events, url, &outcome, duration_ms, opts);
    }
    outcome
}

async fn perform(
    url: &str,
    opts: &GateOptions,
    config: &Config,
) -> Result<GateResponse, PluginError> {
    let parsed = gate::parse_url(url).map_err(map_gate_error)?;
    let host = parsed
        .host_str()
        .ok_or_else(|| PluginError::new(PluginErrorType::InvalidUrl, "missing host"))?;

    let approved = approved_endpoint(&parsed, &opts.approved_endpoints);
    if !approved {
        check_allowlist(host, &opts.allowed_hosts)?;
    }

    // Plugin egress is the `other` category. A request the proxy cannot carry
    // (the VPN target while the VPN gate is down) is refused before any DNS
    // lookup or connection, like Elixir's `Gate.choose_resolver/2`.
    let gateway = Client::for_category(Egress::Other, config);
    gateway.check_url(parsed.as_str()).map_err(map_net_error)?;

    let policy = if opts.allow_private {
        AddressPolicy::Any
    } else if approved {
        AddressPolicy::Approved
    } else {
        AddressPolicy::PublicOnly
    };
    let target = gate::resolve(&parsed, policy)
        .await
        .map_err(map_gate_error)?;

    // An approved endpoint pinned to a private address goes direct (the proxy
    // cannot reach the operator's LAN, or treats loopback as its own), as
    // `Mydia.Net.ProxyAdapter` does.
    let net = if public_ip(target.addr.ip()) {
        gateway
    } else {
        Client::direct()
    };
    perform_request(&target, opts, &net).await
}

fn map_gate_error(error: GateError) -> PluginError {
    let (kind, message) = match error {
        GateError::InvalidUrl(message) => (PluginErrorType::InvalidUrl, message),
        GateError::Blocked(message) => (PluginErrorType::Blocked, message),
        GateError::Unresolvable(message) => (PluginErrorType::NetworkError, message),
    };
    PluginError::new(kind, message)
}

fn approved_endpoint(parsed: &url::Url, endpoints: &[Endpoint]) -> bool {
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let port = parsed.port_or_known_default();
    let scheme = parsed.scheme();
    endpoints.iter().any(|ep| {
        ep.scheme.eq_ignore_ascii_case(scheme)
            && ep.host.eq_ignore_ascii_case(&host)
            && Some(ep.port) == port
    })
}

fn check_allowlist(host: &str, allowed: &[String]) -> Result<(), PluginError> {
    let host_down = host.to_ascii_lowercase();
    if allowed.iter().any(|h| h.eq_ignore_ascii_case(&host_down)) {
        Ok(())
    } else {
        Err(PluginError::capability_denied(format!(
            "host {host} is not on the plugin's net:http allowlist"
        )))
    }
}

fn normalize_method(method: &str) -> Result<NetMethod, PluginError> {
    let down = method.trim().to_ascii_lowercase();
    let parsed = match down.as_str() {
        "get" => NetMethod::Get,
        "head" => NetMethod::Head,
        "post" => NetMethod::Post,
        "put" => NetMethod::Put,
        "patch" => NetMethod::Patch,
        "delete" => NetMethod::Delete,
        "options" => NetMethod::Options,
        "trace" => NetMethod::Trace,
        "connect" => NetMethod::Connect,
        _ => {
            return Err(PluginError::invalid_request(format!(
                "unsupported HTTP method: {method}"
            )));
        }
    };
    Ok(parsed)
}

async fn perform_request(
    target: &Target,
    opts: &GateOptions,
    net: &Client,
) -> Result<GateResponse, PluginError> {
    let method = normalize_method(&opts.method)?;
    let mut request = target
        .request(method, Duration::from_millis(opts.timeout_ms))
        .max_bytes(opts.max_bytes);
    // Host goes after the caller's headers, the order plugins' requests have
    // always had on the wire.
    let host_header = std::mem::take(&mut request.headers);
    for (name, value) in &opts.headers {
        reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| PluginError::invalid_request(format!("invalid header name {name}")))?;
        reqwest::header::HeaderValue::from_str(value).map_err(|_| {
            PluginError::invalid_request(format!("invalid header value for {name}"))
        })?;
        request = request.header(name.clone(), value.clone());
    }
    request.headers.extend(host_header);
    if let Some(body) = &opts.body {
        request = request.raw_body(body.clone(), None);
    }

    let timeout = Duration::from_millis(opts.timeout_ms);
    let future = async {
        let reply = net.raw(request).await.map_err(map_net_error)?;
        Ok(GateResponse {
            status: reply.status,
            headers: reply.headers,
            body: reply.body,
        })
    };

    match tokio::time::timeout(timeout, future).await {
        Ok(result) => result,
        Err(_) => Err(PluginError::new(
            PluginErrorType::Timeout,
            format!("request timed out after {}ms", opts.timeout_ms),
        )),
    }
}

fn map_net_error(error: NetError) -> PluginError {
    match error {
        NetError::ProxyUnavailable => {
            let message = mydia_net::vpn::blocking_message().unwrap_or_else(|| error.to_string());
            PluginError::new(PluginErrorType::NetworkError, message)
        }
        NetError::TooLarge(max_bytes) => PluginError::new(
            PluginErrorType::TooLarge,
            format!("response exceeded {max_bytes} bytes"),
        ),
        NetError::Request(message)
            if message.to_ascii_lowercase().contains("timed out")
                || message.to_ascii_lowercase().contains("timeout") =>
        {
            PluginError::new(PluginErrorType::Timeout, "connection or receive timed out")
        }
        NetError::Request(message) => PluginError::new(
            PluginErrorType::NetworkError,
            format!("request failed: {message}"),
        ),
        other => PluginError::new(PluginErrorType::NetworkError, other.to_string()),
    }
}

fn redact_url(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(mut parsed) => {
            parsed.set_query(None);
            parsed.set_fragment(None);
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            parsed.to_string()
        }
        Err(_) => "[unparseable url]".to_owned(),
    }
}

/// The activity type of a gated request; the feed hides it.
pub const HTTP_REQUEST: &str = "plugin.http_request";

fn audit(
    events: &EventBus,
    url: &str,
    outcome: &Result<GateResponse, PluginError>,
    duration_ms: u128,
    opts: &GateOptions,
) {
    if opts.audit == AuditMode::Off {
        return;
    }
    let slug = opts.slug.as_deref().unwrap_or("unknown");
    let audited_url = if opts.audit == AuditMode::Redacted {
        redact_url(url)
    } else {
        url.to_owned()
    };
    let (status, severity, bytes, outcome_label) = match outcome {
        Ok(response) => (
            Some(response.status),
            Severity::Info,
            response.body.len(),
            "ok".to_owned(),
        ),
        Err(error) => (None, Severity::Warning, 0, error.kind.as_str().to_owned()),
    };
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned));
    events.publish(ActivityRecord {
        category: "plugin".to_owned(),
        kind: HTTP_REQUEST.to_owned(),
        actor_type: Some("system".to_owned()),
        actor_id: Some(slug.to_owned()),
        resource_type: None,
        resource_id: None,
        severity,
        metadata: json!({
            "slug": slug,
            "method": opts.method.to_ascii_uppercase(),
            "url": audited_url,
            "host": host,
            "status": status,
            "bytes": bytes,
            "duration_ms": i64::try_from(duration_ms).unwrap_or(i64::MAX),
            "outcome": outcome_label,
        }),
    });
}

/// Keep the `Value` import used for tests/future audit metadata.
pub fn metadata_value(
    slug: &str,
    url: &str,
    method: &str,
    status: Option<u16>,
    bytes: usize,
) -> Value {
    json!({
        "slug": slug,
        "method": method.to_ascii_uppercase(),
        "url": url,
        "status": status,
        "bytes": bytes,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;

    #[test]
    fn allowlist_is_exact_and_case_insensitive() {
        let allowed = vec!["Discord.com".to_owned()];
        assert!(check_allowlist("discord.com", &allowed).is_ok());
        assert!(check_allowlist("cdn.discord.com", &allowed).is_err());
        assert!(check_allowlist("evil.test", &allowed).is_err());
    }

    #[test]
    fn approved_endpoint_matches_scheme_host_port() {
        let ep = Endpoint::from_url("http://media.lan:32400/web").unwrap();
        assert_eq!(ep.label(), "http://media.lan:32400");
        let parsed = gate::parse_url("http://media.lan:32400/status").unwrap();
        assert!(approved_endpoint(&parsed, std::slice::from_ref(&ep)));
        let other = gate::parse_url("http://media.lan:32401/status").unwrap();
        assert!(!approved_endpoint(&other, &[ep]));
    }
}
