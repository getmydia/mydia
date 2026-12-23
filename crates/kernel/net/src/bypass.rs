//! Proxy bypass entries with curl `NO_PROXY` semantics
//! (`Mydia.Net.Proxy.Bypass`): `*`, a domain (`example.com`,
//! `.example.com`, `*.example.com`: the domain and its subdomains), an IP
//! literal, or a CIDR. Matching ignores case, a trailing dot and any port.
//! Nothing here performs DNS lookups.

use std::net::IpAddr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Entry {
    Any,
    Domain(String),
    Ip(IpAddr),
    Cidr(IpAddr, u8),
}

/// Parses a comma-separated bypass list. Malformed entries are dropped.
pub(crate) fn parse(list: &str) -> Vec<Entry> {
    list.split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .filter_map(parse_entry)
        .collect()
}

fn parse_entry(raw: &str) -> Option<Entry> {
    if raw == "*" {
        return Some(Entry::Any);
    }
    let entry = bracketless(raw).to_ascii_lowercase();
    if entry.contains('/') {
        let (addr, bits) = entry.split_once('/')?;
        let ip: IpAddr = addr.parse().ok()?;
        let bits: u8 = bits.parse().ok()?;
        let max = if ip.is_ipv4() { 32 } else { 128 };
        return (bits <= max).then_some(Entry::Cidr(ip, bits));
    }
    if let Ok(ip) = entry.parse::<IpAddr>() {
        return Some(Entry::Ip(ip));
    }
    let domain = strip_port(&entry);
    let domain = domain.strip_prefix("*.").unwrap_or(domain);
    let domain = domain.trim_start_matches('.').trim_end_matches('.');
    (!domain.is_empty()).then(|| Entry::Domain(domain.to_owned()))
}

/// Whether `host` matches any entry.
pub(crate) fn matches(host: &str, entries: &[Entry]) -> bool {
    let host = normalize_host(host);
    let ip = host_ip(&host);
    entries.iter().any(|entry| match entry {
        Entry::Any => true,
        Entry::Domain(d) => host == *d || host.ends_with(&format!(".{d}")),
        Entry::Ip(want) => ip == Some(*want),
        Entry::Cidr(net, bits) => ip.is_some_and(|ip| in_cidr(ip, *net, *bits)),
    })
}

fn in_cidr(ip: IpAddr, net: IpAddr, bits: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(ip), IpAddr::V4(net)) => {
            let shift = 32 - u32::from(bits);
            top_bits(u128::from(u32::from(ip)), shift)
                == top_bits(u128::from(u32::from(net)), shift)
        }
        (IpAddr::V6(ip), IpAddr::V6(net)) => {
            let shift = 128 - u32::from(bits);
            top_bits(u128::from(ip), shift) == top_bits(u128::from(net), shift)
        }
        _ => false,
    }
}

fn top_bits(value: u128, shift: u32) -> u128 {
    value.checked_shr(shift).unwrap_or(0)
}

/// Lowercase, without brackets, port or trailing dot.
pub(crate) fn normalize_host(host: &str) -> String {
    let host = bracketless(host.trim());
    strip_port(host)
        .to_ascii_lowercase()
        .trim_end_matches('.')
        .to_owned()
}

pub(crate) fn host_ip(host: &str) -> Option<IpAddr> {
    host.parse().ok()
}

fn bracketless(host: &str) -> &str {
    match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => host,
    }
}

/// A single colon means `host:port`; more than one is an IPv6 literal.
fn strip_port(host: &str) -> &str {
    match host.split_once(':') {
        Some((name, port)) if !port.contains(':') => name,
        _ => host,
    }
}

/// Whether `ip` is a public unicast address (`Mydia.Plugins.Net.Gate.public_ip?/1`):
/// not loopback, private, link-local, shared (CGNAT), unspecified,
/// broadcast, documentation, multicast or reserved, and for IPv6 not a
/// unique-local or link-local address or an IPv4-mapped private one.
///
/// Decides proxy bypass only. Never use it to decide whether a destination is
/// safe to reach: it misses forms such as NAT64 addresses with a private IPv4
/// inside. That is `gate::public_ip`.
pub(crate) fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || a == 0
                || a >= 240
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && v4.octets()[2] == 0)
                || (a == 198 && (b == 18 || b == 19)))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
                || (first == 0x2001 && v6.segments()[1] == 0x0db8))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_cover_subdomains_and_ignore_case_and_port() {
        let entries = parse("Example.com, .other.org,*.third.net , bad/x, 10.0.0.0/8, ::1");
        assert!(matches("example.com", &entries));
        assert!(matches("API.example.com:443", &entries));
        assert!(matches("a.other.org.", &entries));
        assert!(matches("third.net", &entries));
        assert!(!matches("notexample.com", &entries));
        assert!(matches("10.1.2.3", &entries));
        assert!(matches("[::1]:80", &entries));
        assert!(!matches("11.0.0.1", &entries));
        assert!(matches("anything", &parse("*")));
    }

    #[test]
    fn public_ip_excludes_private_ranges() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "169.254.1.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "2606:4700::1111"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }
}
