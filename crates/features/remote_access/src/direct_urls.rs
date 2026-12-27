//! This instance's direct addresses (`Mydia.RemoteAccess.DirectUrls`): the
//! LAN and public IPv4 addresses, as sslip.io URLs for players. The public one
//! also goes into the p2p node address.

use std::collections::HashSet;
use std::net::Ipv4Addr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mydia_config::{Config, ServerConfig};
use mydia_net::Client;

/// Public IP lookup services, tried in order (all `:direct` in Elixir).
const IP_SERVICES: &[&str] = &[
    "https://api.ipify.org",
    "https://ifconfig.me/ip",
    "https://icanhazip.com",
];
const IP_TIMEOUT: Duration = Duration::from_secs(3);
const IP_CACHE_TTL: Duration = Duration::from_mins(5);

/// The public IP found last, and when.
static PUBLIC_IP: Mutex<Option<(Ipv4Addr, Instant)>> = Mutex::new(None);

/// The `:direct_urls` application config (`config/runtime.exs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectUrlSettings {
    /// `PORT` (`server.port`).
    pub http_port: u16,
    /// `HTTPS_PORT`, 4443 when unset.
    pub https_port: u16,
    /// `PUBLIC_IP_ENABLED`: off only for `false` or `0`.
    pub public_ip_enabled: bool,
    /// `EXTERNAL_URL`.
    pub external_url: Option<String>,
    /// `ADDITIONAL_DIRECT_URLS`, comma-separated.
    pub additional: Vec<String>,
}

impl DirectUrlSettings {
    pub fn from_config(config: &Config) -> Self {
        let env = |name: &str| config.env_with_prefix(name).get(name).cloned();
        Self {
            http_port: config.section::<ServerConfig>().map_or(4000, |s| s.port),
            https_port: env("HTTPS_PORT")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(4443),
            public_ip_enabled: !matches!(env("PUBLIC_IP_ENABLED").as_deref(), Some("false" | "0")),
            external_url: env("EXTERNAL_URL").filter(|v| !v.is_empty()),
            additional: env("ADDITIONAL_DIRECT_URLS")
                .map(|v| {
                    v.split(',')
                        .filter(|u| !u.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

/// Whether an address is worth offering: not loopback, link-local or the
/// Docker bridge.
fn usable(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(a == 127 || (a == 169 && b == 254) || (a == 172 && b == 17))
}

/// The usable IPv4 addresses of this machine's interfaces.
pub fn local_ips() -> Vec<Ipv4Addr> {
    let mut seen = HashSet::new();
    netdev::get_interfaces()
        .into_iter()
        .flat_map(|iface| iface.ipv4.into_iter().map(|net| net.addr()))
        .filter(|ip| usable(*ip) && seen.insert(*ip))
        .collect()
}

/// This instance's public IPv4 address, from the first lookup service that
/// answers, cached for five minutes. `None` when disabled or none answers.
pub async fn public_ip(net: &Client, enabled: bool) -> Option<Ipv4Addr> {
    if !enabled {
        return None;
    }
    if let Some((ip, at)) = *PUBLIC_IP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        && at.elapsed() < IP_CACHE_TTL
    {
        return Some(ip);
    }
    for service in IP_SERVICES {
        match net.get_text(service, IP_TIMEOUT).await {
            Ok(body) => {
                if let Ok(ip) = body.trim().parse::<Ipv4Addr>() {
                    *PUBLIC_IP
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some((ip, Instant::now()));
                    return Some(ip);
                }
            }
            Err(error) => tracing::debug!("Public IP lookup at {service} failed: {error}"),
        }
    }
    None
}

/// `http(s)://a-b-c-d.sslip.io:port`.
pub fn sslip_url(ip: Ipv4Addr, scheme: &str, port: u16) -> String {
    let [a, b, c, d] = ip.octets();
    format!("{scheme}://{a}-{b}-{c}-{d}.sslip.io:{port}")
}

/// Every direct URL (`detect_all/0`): `EXTERNAL_URL`, the public IP's URLs,
/// `ADDITIONAL_DIRECT_URLS`, then each LAN address over http and https;
/// duplicates removed.
pub async fn detect_all(net: &Client, settings: &DirectUrlSettings) -> Vec<String> {
    let both = |ip: Ipv4Addr| {
        [
            sslip_url(ip, "http", settings.http_port),
            sslip_url(ip, "https", settings.https_port),
        ]
    };
    let mut urls: Vec<String> = settings.external_url.iter().cloned().collect();
    if let Some(ip) = public_ip(net, settings.public_ip_enabled).await {
        urls.extend(both(ip));
    }
    urls.extend(settings.additional.iter().cloned());
    let local = local_ips();
    urls.extend(
        local
            .iter()
            .map(|ip| sslip_url(*ip, "http", settings.http_port)),
    );
    urls.extend(
        local
            .iter()
            .map(|ip| sslip_url(*ip, "https", settings.https_port)),
    );
    let mut seen = HashSet::new();
    urls.retain(|u| seen.insert(u.clone()));
    urls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sslip_urls_and_filtering() {
        let ip: Ipv4Addr = "192.168.1.100".parse().unwrap();
        assert_eq!(
            sslip_url(ip, "http", 4000),
            "http://192-168-1-100.sslip.io:4000"
        );
        assert!(!usable("127.0.0.1".parse().unwrap()));
        assert!(!usable("169.254.3.4".parse().unwrap()));
        assert!(!usable("172.17.0.1".parse().unwrap()));
        assert!(usable(ip));
    }
}
