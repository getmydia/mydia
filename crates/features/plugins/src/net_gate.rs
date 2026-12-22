//! SSRF-resistant outbound HTTP gate (`Mydia.Plugins.Net.Gate`).
//!
//! Every plugin egress goes through [`request`]: parse and reject numeric/
//! userinfo URLs, enforce an exact hostname allowlist or approved endpoint,
//! resolve and validate every address (private/loopback/link-local/CGNAT/
//! ULA/multicast/reserved), pin the connection to the validated IP (mydia-net
//! `resolve` override keeps TLS SNI + Host), never follow redirects, and cap
//! the body. Requests go through mydia-net's `other` egress category, so the
//! configured `proxy.*` rules apply and a `proxy.target = vpn` request is
//! refused with `ProxyUnavailable` while the VPN gate is down. Each call
//! publishes a `plugin.http_request` activity record.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use mydia_config::Config;
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_net::{Client, Egress, Method as NetMethod, NetError, RawRequest};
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
    let parsed = parse_url(url)?;
    let host = parsed
        .host_str()
        .ok_or_else(|| invalid_url("missing host"))?
        .to_owned();
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| invalid_url("missing port"))?;

    let approved = approved_endpoint(&parsed, &opts.approved_endpoints);
    if !approved {
        check_allowlist(&host, &opts.allowed_hosts)?;
    }

    // Plugin egress is the `other` category. A request the proxy cannot carry
    // (the VPN target while the VPN gate is down) is refused before any DNS
    // lookup or connection, like Elixir's `Gate.choose_resolver/2`.
    let gateway = Client::for_category(Egress::Other, config);
    gateway.check_url(parsed.as_str()).map_err(map_net_error)?;

    let addrs = resolve(&host, port).await?;
    let ip = validate_resolved(&addrs, opts.allow_private, approved)?;

    // An approved endpoint pinned to a private address goes direct (the proxy
    // cannot reach the operator's LAN, or treats loopback as its own), as
    // `Mydia.Net.ProxyAdapter` does.
    let net = if public_ip(ip) {
        gateway
    } else {
        Client::direct()
    };
    perform_request(&parsed, &host, port, ip, opts, &net).await
}

fn invalid_url(message: &str) -> PluginError {
    PluginError::new(PluginErrorType::InvalidUrl, message)
}

fn parse_url(url: &str) -> Result<url::Url, PluginError> {
    let parsed = url::Url::parse(url).map_err(|_| invalid_url("malformed URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(invalid_url("scheme must be http or https"));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(invalid_url("missing host"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid_url("userinfo in URL is not allowed"));
    }
    // `url` normalizes WHATWG integer/hex IPv4 hosts ("2130706433",
    // "0x7f000001") into dotted quad form, so inspect the host as written.
    let raw_host = raw_authority_host(url);
    if raw_host.starts_with("0x")
        || raw_host.starts_with("0X")
        || (!raw_host.is_empty() && raw_host.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(invalid_url(&format!("ambiguous numeric host: {raw_host}")));
    }
    Ok(parsed)
}

/// The host exactly as written in the authority part of `url`.
fn raw_authority_host(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return String::new();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    if let Some(rest) = host_port.strip_prefix('[') {
        return rest.split(']').next().unwrap_or_default().to_owned();
    }
    host_port
        .split_once(':')
        .map_or(host_port, |(host, _)| host)
        .to_owned()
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

async fn resolve(host: &str, port: u16) -> Result<Vec<IpAddr>, PluginError> {
    let trimmed = host.trim_matches(|c| c == '[' || c == ']');
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    match tokio::net::lookup_host((host, port)).await {
        Ok(addrs) => {
            let ips: Vec<IpAddr> = addrs.map(|a| a.ip()).collect();
            if ips.is_empty() {
                Err(PluginError::new(
                    PluginErrorType::NetworkError,
                    format!("no addresses for {host}"),
                ))
            } else {
                Ok(ips)
            }
        }
        Err(error) => Err(PluginError::new(
            PluginErrorType::NetworkError,
            format!("could not resolve {host}: {error}"),
        )),
    }
}

/// Validates every resolved address (deny-if-any-private) and returns the
/// IP to pin the connection to.
pub fn validate_resolved(
    ips: &[IpAddr],
    allow_private: bool,
    approved_endpoint: bool,
) -> Result<IpAddr, PluginError> {
    let Some(first) = ips.first().copied() else {
        return Err(PluginError::new(
            PluginErrorType::NetworkError,
            "no addresses",
        ));
    };
    if allow_private {
        return Ok(first);
    }
    if approved_endpoint {
        if let Some(blocked) = ips.iter().find(|ip| never_approvable(**ip)) {
            return Err(PluginError::new(
                PluginErrorType::Blocked,
                format!("destination resolves to an address that cannot be approved: {blocked}"),
            ));
        }
        return Ok(first);
    }
    if let Some(blocked) = ips.iter().find(|ip| !public_ip(**ip)) {
        return Err(PluginError::new(
            PluginErrorType::Blocked,
            format!("destination resolves to a private/blocked IP: {blocked}"),
        ));
    }
    Ok(first)
}

/// Addresses no operator approval can make reachable: link-local (cloud
/// metadata), `0.0.0.0/8`, `::`, multicast and reserved.
pub fn never_approvable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            octets[0] == 0 || octets[0] >= 224 || (octets[0] == 169 && octets[1] == 254)
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            if segs == [0, 0, 0, 0, 0, 0, 0, 0] {
                return true;
            }
            if let Some(v4) = embedded_v4(v6) {
                return never_approvable(IpAddr::V4(v4));
            }
            (segs[0] & 0xFFC0) == 0xFE80 || (segs[0] & 0xFF00) == 0xFF00
        }
    }
}

/// True when `ip` is a public unicast address; IPv4-mapped and NAT64 IPv6
/// addresses validate their embedded IPv4.
pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_ipv4(v4),
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            if segs == [0, 0, 0, 0, 0, 0, 0, 0] || segs == [0, 0, 0, 0, 0, 0, 0, 1] {
                return false;
            }
            if let Some(v4) = embedded_v4(v6) {
                return public_ipv4(v4);
            }
            if (segs[0] & 0xFE00) == 0xFC00
                || (segs[0] & 0xFFC0) == 0xFE80
                || (segs[0] & 0xFF00) == 0xFF00
                || (segs[0] == 0x2001 && segs[1] == 0x0DB8)
            {
                return false;
            }
            true
        }
    }
}

fn public_ipv4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    !(o[0] == 0
        || o[0] == 10
        || o[0] == 127
        || (o[0] == 169 && o[1] == 254)
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 192 && o[1] == 0)
        || (o[0] == 100 && (64..=127).contains(&o[1]))
        || (o[0] == 198 && (18..=19).contains(&o[1]))
        || o[0] >= 224)
}

/// The IPv4 embedded in an IPv4-mapped (`::ffff:a.b.c.d`) or NAT64
/// (`64:ff9b::/96`) address.
fn embedded_v4(v6: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = v6.segments();
    if s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0xFFFF {
        return Some(Ipv4Addr::new(
            (s[6] >> 8) as u8,
            (s[6] & 0xFF) as u8,
            (s[7] >> 8) as u8,
            (s[7] & 0xFF) as u8,
        ));
    }
    if s[0] == 0x0064 && s[1] == 0xFF9B && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0 {
        return Some(Ipv4Addr::new(
            (s[6] >> 8) as u8,
            (s[6] & 0xFF) as u8,
            (s[7] >> 8) as u8,
            (s[7] & 0xFF) as u8,
        ));
    }
    None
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
    parsed: &url::Url,
    host: &str,
    port: u16,
    ip: IpAddr,
    opts: &GateOptions,
    net: &Client,
) -> Result<GateResponse, PluginError> {
    let method = normalize_method(&opts.method)?;
    let addr = SocketAddr::new(ip, port);
    let host_trimmed = host.trim_matches(|c| c == '[' || c == ']');
    let mut request = RawRequest::method(
        method,
        parsed.as_str(),
        Duration::from_millis(opts.timeout_ms),
    )
    .no_redirects()
    .max_bytes(opts.max_bytes);
    if host_trimmed.parse::<IpAddr>().is_err() {
        request = request.resolve(host_trimmed, addr);
    }
    for (name, value) in &opts.headers {
        reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| PluginError::invalid_request(format!("invalid header name {name}")))?;
        reqwest::header::HeaderValue::from_str(value).map_err(|_| {
            PluginError::invalid_request(format!("invalid header value for {name}"))
        })?;
        request = request.header(name.clone(), value.clone());
    }
    // The Host header keeps the original authority even when the connection
    // is pinned to the IP literal.
    if let Some(authority) = parsed.host_str() {
        let host_header = match parsed.port() {
            Some(p) => format!("{authority}:{p}"),
            None => authority.to_owned(),
        };
        if reqwest::header::HeaderValue::from_str(&host_header).is_ok() {
            request = request.header("host", host_header);
        }
    }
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
    fn public_and_private_ip_classification_matches_elixir() {
        for ip in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111"] {
            assert!(public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "240.0.0.1",
            "::1",
            "::",
            "fc00::1",
            "fe80::1",
            "::ffff:169.254.169.254",
            "64:ff9b::a9fe:a9fe",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        assert!(never_approvable("169.254.169.254".parse().unwrap()));
        assert!(!never_approvable("127.0.0.1".parse().unwrap()));
    }

    #[test]
    fn parse_url_rejects_unsafe_forms() {
        assert!(parse_url("ftp://example.com").is_err());
        assert!(parse_url("https://user:pass@example.com/").is_err());
        assert!(parse_url("http://2130706433/").is_err());
        assert!(parse_url("http://0x7f000001/").is_err());
        assert!(parse_url("https://example.com/a").is_ok());
    }

    #[test]
    fn allowlist_is_exact_and_case_insensitive() {
        let allowed = vec!["Discord.com".to_owned()];
        assert!(check_allowlist("discord.com", &allowed).is_ok());
        assert!(check_allowlist("cdn.discord.com", &allowed).is_err());
        assert!(check_allowlist("evil.test", &allowed).is_err());
    }

    #[test]
    fn validate_resolved_blocks_any_private_answer() {
        let public: IpAddr = "8.8.8.8".parse().unwrap();
        let private: IpAddr = "10.0.0.5".parse().unwrap();
        assert_eq!(validate_resolved(&[public], false, false).unwrap(), public);
        assert!(validate_resolved(&[public, private], false, false).is_err());
        assert_eq!(validate_resolved(&[private], false, true).unwrap(), private);
        assert!(validate_resolved(&["169.254.169.254".parse().unwrap()], false, true).is_err());
        assert_eq!(validate_resolved(&[private], true, false).unwrap(), private);
    }

    #[test]
    fn approved_endpoint_matches_scheme_host_port() {
        let ep = Endpoint::from_url("http://media.lan:32400/web").unwrap();
        assert_eq!(ep.label(), "http://media.lan:32400");
        let parsed = parse_url("http://media.lan:32400/status").unwrap();
        assert!(approved_endpoint(&parsed, std::slice::from_ref(&ep)));
        let other = parse_url("http://media.lan:32401/status").unwrap();
        assert!(!approved_endpoint(&other, &[ep]));
    }
}
