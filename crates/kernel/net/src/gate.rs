//! SSRF checks for requests whose URL comes from untrusted input (plugin
//! calls, tracker definitions fetched from the internet): reject ambiguous
//! URL forms, validate every resolved address, and pin the connection to the
//! validated one so a second DNS answer cannot redirect it, never following
//! redirects. Callers keep their own allowlists, proxy choice and errors.
//!
//! The pin covers direct connections only: an HTTP proxy is given the host
//! name and resolves it itself, so behind one the address that was checked may
//! not be the address reached. Send a [`Target`] whose address is not public
//! with [`Client::direct`](crate::Client::direct): a proxy cannot reach the
//! operator's network, or takes loopback for its own.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use url::Url;

use crate::raw::{Method, RawRequest};
use crate::tunnel_dns;

/// Which addresses a destination may resolve to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressPolicy {
    /// Every resolved address must be public.
    PublicOnly,
    /// Private and loopback pass; link-local, multicast and reserved do not.
    Approved,
    /// No address check.
    Any,
}

/// Why a destination was refused. Each carries the full message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GateError {
    #[error("{0}")]
    InvalidUrl(String),
    #[error("{0}")]
    Blocked(String),
    #[error("{0}")]
    Unresolvable(String),
}

/// A URL whose destination has been resolved and validated.
#[derive(Debug, Clone)]
pub struct Target {
    pub url: Url,
    /// The URL's host, without brackets for an IPv6 literal.
    pub host: String,
    /// The validated address to connect to.
    pub addr: SocketAddr,
}

impl Target {
    /// Pins the connection to `addr`, turns redirects off and sets the Host
    /// header. Drop any Host header of your own: headers are appended, so the
    /// server would get both.
    ///
    /// A redirect answer names a new destination, which needs its own
    /// [`parse_url`] and [`resolve`].
    pub fn request(&self, method: Method, timeout: Duration) -> RawRequest {
        let mut request = RawRequest::method(method, self.url.as_str(), timeout).no_redirects();
        if self.host.parse::<IpAddr>().is_err() {
            request = request.resolve(self.host.clone(), self.addr);
        }
        // The Host header keeps the original authority even when the
        // connection is pinned to the IP literal.
        if let Some(authority) = self.url.host_str() {
            let host_header = match self.url.port() {
                Some(p) => format!("{authority}:{p}"),
                None => authority.to_owned(),
            };
            if reqwest::header::HeaderValue::from_str(&host_header).is_ok() {
                request = request.header("host", host_header);
            }
        }
        request
    }
}

fn invalid_url(message: &str) -> GateError {
    GateError::InvalidUrl(message.to_owned())
}

/// Parses an `http` or `https` URL, rejecting userinfo and numeric hosts.
pub fn parse_url(url: &str) -> Result<Url, GateError> {
    let parsed = Url::parse(url).map_err(|_| invalid_url("malformed URL"))?;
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

/// Resolves the host of `url`, validates every address against `policy` and
/// returns the one to pin the connection to.
///
/// `url` must come from [`parse_url`]: the scheme, userinfo and numeric host
/// checks happen there, on the text as written, and are not repeated here.
///
/// The name goes to the system resolver, whatever carries the request after:
/// one the built-in VPN carries is still seen by the resolver outside it.
/// [`Client::resolve`](crate::Client::resolve) looks it up through the VPN.
pub async fn resolve(url: &Url, policy: AddressPolicy) -> Result<Target, GateError> {
    resolve_with(url, policy, None).await
}

/// [`resolve`], looking the name up through the built-in VPN when `vpn_proxy`
/// is its proxy.
pub(crate) async fn resolve_with(
    url: &Url,
    policy: AddressPolicy,
    vpn_proxy: Option<&Url>,
) -> Result<Target, GateError> {
    let host = url.host_str().ok_or_else(|| invalid_url("missing host"))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| invalid_url("missing port"))?;
    let addrs = lookup(host, port, vpn_proxy).await?;
    let ip = validate_resolved(&addrs, policy)?;
    Ok(Target {
        url: url.clone(),
        host: host.trim_matches(|c| c == '[' || c == ']').to_owned(),
        addr: SocketAddr::new(ip, port),
    })
}

async fn lookup(host: &str, port: u16, vpn_proxy: Option<&Url>) -> Result<Vec<IpAddr>, GateError> {
    let trimmed = host.trim_matches(|c| c == '[' || c == ']');
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    if let Some(proxy) = vpn_proxy {
        return tunnel_dns::lookup(proxy, host).await;
    }
    match tokio::net::lookup_host((host, port)).await {
        Ok(addrs) => {
            let ips: Vec<IpAddr> = addrs.map(|a| a.ip()).collect();
            if ips.is_empty() {
                Err(GateError::Unresolvable(format!("no addresses for {host}")))
            } else {
                Ok(ips)
            }
        }
        Err(error) => Err(GateError::Unresolvable(format!(
            "could not resolve {host}: {error}"
        ))),
    }
}

/// Validates every resolved address (one refused address refuses them all)
/// and returns the IP to pin the connection to.
pub fn validate_resolved(ips: &[IpAddr], policy: AddressPolicy) -> Result<IpAddr, GateError> {
    let Some(first) = ips.first().copied() else {
        return Err(GateError::Unresolvable("no addresses".to_owned()));
    };
    match policy {
        AddressPolicy::Any => {}
        AddressPolicy::Approved => {
            if let Some(blocked) = ips.iter().find(|ip| never_approvable(**ip)) {
                return Err(GateError::Blocked(format!(
                    "destination resolves to an address that cannot be approved: {blocked}"
                )));
            }
        }
        AddressPolicy::PublicOnly => {
            if let Some(blocked) = ips.iter().find(|ip| !public_ip(**ip)) {
                return Err(GateError::Blocked(format!(
                    "destination resolves to a private/blocked IP: {blocked}"
                )));
            }
        }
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
                // Site-local (deprecated), and the ranges that carry an IPv4
                // address a transition router would unwrap: IPv4-compatible,
                // local-use NAT64, Teredo and 6to4.
                || (segs[0] & 0xFFC0) == 0xFEC0
                || segs[..6] == [0; 6]
                || (segs[0] == 0x0064 && segs[1] == 0xFF9B)
                || (segs[0] == 0x2001 && segs[1] == 0)
                || segs[0] == 0x2002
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
