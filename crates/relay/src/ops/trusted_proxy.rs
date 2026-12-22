//! `MetadataRelay.TrustedProxy`: whether a TCP peer may set the caller's
//! address through `X-Forwarded-For`. The set comes from
//! `RELAY_TRUSTED_PROXY_CIDRS` (`Config::trusted_proxy_cidrs`): loopback plus
//! RFC 1918 by default, replaced (not extended) when the variable is set.

use std::net::IpAddr;

use ipnet::IpNet;

/// `TrustedProxy.parse_cidr/1`: `addr/prefix`, the prefix an integer
/// (`Integer.parse` with nothing left over) within the address family's
/// range; anything else is `None`.
pub fn parse_cidr(entry: &str) -> Option<IpNet> {
    let (addr, prefix) = entry.split_once('/')?;
    let addr: IpAddr = addr.parse().ok()?;
    let digits = prefix.strip_prefix(['+', '-']).unwrap_or(prefix);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value: i64 = prefix.parse().ok()?;
    let max = if addr.is_ipv4() { 32 } else { 128 };
    let len = u8::try_from(value).ok().filter(|len| *len <= max)?;
    IpNet::new(addr, len).ok()
}

/// `TrustedProxy.trusted?/1`. An address only matches a CIDR of its own
/// family (an IPv4 peer never matches `::/0`).
pub fn trusted(ip: IpAddr, cidrs: &[IpNet]) -> bool {
    cidrs.iter().any(|net| net.contains(&ip))
}
