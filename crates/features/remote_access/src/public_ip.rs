//! This machine's public IPv4 address, which goes into the p2p node address
//! (`Mydia.RemoteAccess.DirectUrls`). Elixir also offered players a list of
//! direct URLs; the player never used it, so this server has none.

use std::net::Ipv4Addr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mydia_config::Config;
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

/// `PUBLIC_IP_ENABLED`: off only for `false` or `0`.
pub fn enabled(config: &Config) -> bool {
    let name = "PUBLIC_IP_ENABLED";
    !matches!(
        config.env_with_prefix(name).get(name).map(String::as_str),
        Some("false" | "0")
    )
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
