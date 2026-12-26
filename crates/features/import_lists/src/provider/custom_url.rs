//! Custom URL JSON provider (`Mydia.ImportLists.Provider.CustomURL`) with
//! SSRF destination validation and multi-format JSON parsing.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use mydia_config::Config;
use mydia_net::{Client, RawReply, RawRequest};
use serde_json::Value;
use url::Url;

use crate::domain::config_list_url;
use crate::provider::ProviderItem;
use crate::settings::allow_private_destinations;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;
const MAX_RESPONSE_BYTES: usize = 20 * 1024 * 1024;

/// Returns `true` if the `CustomURL` provider handles `list_type`.
pub fn supports(list_type: &str) -> bool {
    list_type == "custom_url"
}

/// Fetches and parses items from a `custom_url` import list.
pub async fn fetch_items(
    net: &Client,
    config: &Config,
    media_type: &str,
    list_config: Option<&Value>,
) -> Result<Vec<ProviderItem>, String> {
    let Some(url) = config_list_url(list_config) else {
        return Err("No URL configured".to_owned());
    };
    let allow_private = allow_private_destinations(config);
    fetch_from_url(net, &url, media_type, allow_private).await
}

/// Fetches `url`, following redirects itself so every hop is revalidated by
/// the SSRF guard (`CustomURL.fetch_with_redirects/2`).
async fn fetch_with_redirects(
    net: &Client,
    url: &str,
    allow_private: bool,
) -> Result<RawReply, String> {
    let mut current = url.to_owned();
    let mut remaining = MAX_REDIRECTS;
    loop {
        validate_url(&current, allow_private).await?;
        let req = RawRequest::get(&current, REQUEST_TIMEOUT)
            .header("accept", "application/json")
            .max_bytes(MAX_RESPONSE_BYTES)
            .no_redirects();
        let reply = net
            .raw(req)
            .await
            .map_err(|e| format!("Request failed: {e}"))?;
        if !matches!(reply.status, 301 | 302 | 303 | 307 | 308) {
            return Ok(reply);
        }
        if remaining == 0 {
            return Err(format!(
                "Too many redirects (max {MAX_REDIRECTS}) while fetching import list URL"
            ));
        }
        let location = reply
            .header("location")
            .ok_or_else(|| "Redirect response is missing a Location header".to_owned())?;
        let target = Url::parse(&current)
            .and_then(|base| base.join(location))
            .map_err(|e| format!("Invalid redirect URL: {e}"))?;
        tracing::debug!(
            from = %redact_url(&current),
            to = %redact_url(target.as_str()),
            "[CustomURL] Following redirect"
        );
        current = target.to_string();
        remaining -= 1;
    }
}

/// Validates a custom list URL for scheme and resolved IP SSRF rules.
pub async fn validate_url(raw_url: &str, allow_private: bool) -> Result<(), String> {
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid URL: {e}"))?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(format!(
            "Unsupported URL scheme {scheme:?}; only http and https are allowed"
        ));
    }

    let Some(host) = parsed.host_str().filter(|h| !h.is_empty()) else {
        return Err("URL is missing a host".to_owned());
    };
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    let port = parsed.port_or_known_default().unwrap_or(80);

    let addrs: Vec<IpAddr> = if let Ok(ip) = host_unbracketed.parse::<IpAddr>() {
        vec![ip]
    } else {
        tokio::net::lookup_host((host_unbracketed, port))
            .await
            .map_err(|_| format!("Could not resolve host {host}"))?
            .map(|sa| sa.ip())
            .collect()
    };

    if addrs.is_empty() {
        return Err(format!("Could not resolve host {host}"));
    }

    if !allow_private && let Some(blocked) = addrs.into_iter().find(|ip| !is_public_address(*ip)) {
        return Err(format!(
            "Refusing to fetch {host}: resolves to a private/internal address ({blocked})"
        ));
    }

    Ok(())
}

/// Checks if an IP address is publicly routable (`public_address?/1` in Elixir).
pub fn is_public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    if ip.is_unspecified() || ip.is_broadcast() || ip.is_loopback() || ip.is_link_local() {
        return false;
    }
    // RFC1918
    if a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) {
        return false;
    }
    // 100.64.0.0/10 (CGNAT)
    if a == 100 && (64..=127).contains(&b) {
        return false;
    }
    // 198.18.0.0/15 (benchmarking)
    if a == 198 && (18..=19).contains(&b) {
        return false;
    }
    // 224.0.0.0/4 (multicast) and 240.0.0.0/4 (reserved)
    if a >= 224 {
        return false;
    }
    true
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip.is_loopback() {
        return false;
    }
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    let first = ip.segments()[0];
    // fc00::/7 (unique local)
    if (first & 0xFE00) == 0xFC00 {
        return false;
    }
    // fe80::/10 (link-local)
    if (first & 0xFFC0) == 0xFE80 {
        return false;
    }
    // fec0::/10 (deprecated site-local)
    if (first & 0xFFC0) == 0xFEC0 {
        return false;
    }
    // ff00::/8 (multicast)
    if (first & 0xFF00) == 0xFF00 {
        return false;
    }
    true
}

async fn fetch_from_url(
    net: &Client,
    url: &str,
    media_type: &str,
    allow_private: bool,
) -> Result<Vec<ProviderItem>, String> {
    tracing::info!(url = %redact_url(url), "[CustomURL] Fetching from URL");
    let reply = fetch_with_redirects(net, url, allow_private).await?;

    if let Some(len) = reply
        .header("content-length")
        .and_then(|v| v.trim().parse::<usize>().ok())
        && len > MAX_RESPONSE_BYTES
    {
        return Err(format!(
            "Response body too large ({len} bytes declared, max {MAX_RESPONSE_BYTES})"
        ));
    }

    if reply.body.len() > MAX_RESPONSE_BYTES {
        return Err(format!(
            "Response body too large ({} bytes, max {MAX_RESPONSE_BYTES})",
            reply.body.len()
        ));
    }

    if reply.status != 200 {
        let snippet = String::from_utf8_lossy(&reply.body);
        return Err(format!("HTTP {}: {snippet}", reply.status));
    }

    let body: Value = serde_json::from_slice(&reply.body).map_err(|_| {
        "Unexpected JSON format - expected array or object with items/results key".to_owned()
    })?;

    handle_json_body(&body, media_type)
}

fn handle_json_body(body: &Value, media_type: &str) -> Result<Vec<ProviderItem>, String> {
    if let Some(items) = body.as_array() {
        return Ok(parse_items(items, media_type));
    }

    if let Some(obj) = body.as_object() {
        if obj.get("format").and_then(Value::as_str) == Some("mydia-library")
            && let Some(items) = obj.get("items").and_then(Value::as_array)
        {
            let kept: Vec<Value> = items
                .iter()
                .filter(|entry| {
                    let Some(map) = entry.as_object() else {
                        return false;
                    };
                    match map.get("type") {
                        None | Some(Value::Null) => true,
                        Some(Value::String(t)) => t == media_type,
                        _ => false,
                    }
                })
                .cloned()
                .collect();
            let skipped = items.len().saturating_sub(kept.len());
            if skipped > 0 {
                tracing::debug!(
                    skipped,
                    list_media_type = media_type,
                    "[CustomURL] Skipped items of another media type"
                );
            }
            return Ok(parse_items(&kept, media_type));
        }

        if let Some(items) = obj.get("items").and_then(Value::as_array) {
            return Ok(parse_items(items, media_type));
        }

        if let Some(results) = obj.get("results").and_then(Value::as_array) {
            return Ok(parse_items(results, media_type));
        }
    }

    tracing::warn!("[CustomURL] Unexpected response format");
    Err("Unexpected JSON format - expected array or object with items/results key".to_owned())
}

fn parse_items(items: &[Value], media_type: &str) -> Vec<ProviderItem> {
    let parsed: Vec<ProviderItem> = items
        .iter()
        .filter_map(|item| parse_item(item, media_type))
        .collect();
    tracing::info!(
        parsed = parsed.len(),
        total = items.len(),
        "[CustomURL] Parsed items"
    );
    parsed
}

fn parse_item(item: &Value, media_type: &str) -> Option<ProviderItem> {
    let map = item.as_object()?;
    let tmdb_id = get_tmdb_id(map)?;
    let title = map
        .get("title")
        .and_then(Value::as_str)
        .or_else(|| map.get("name").and_then(Value::as_str))
        .or_else(|| map.get("originalTitle").and_then(Value::as_str))
        .unwrap_or("Unknown")
        .to_owned();
    let year = get_year(map);
    let poster_path = map
        .get("poster_path")
        .and_then(Value::as_str)
        .or_else(|| map.get("posterPath").and_then(Value::as_str))
        .or_else(|| map.get("poster").and_then(Value::as_str))
        .map(str::to_owned);

    Some(ProviderItem {
        tmdb_id,
        title,
        year,
        poster_path,
        media_type: media_type.to_owned(),
    })
}

fn get_tmdb_id(map: &serde_json::Map<String, Value>) -> Option<i32> {
    for key in ["tmdb_id", "tmdbId", "id"] {
        if let Some(val) = map.get(key) {
            if let Some(n) = val.as_i64().and_then(|n| i32::try_from(n).ok()) {
                return Some(n);
            }
            if let Some(s) = val.as_str()
                && let Some(n) = parse_int_prefix(s)
            {
                return Some(n);
            }
        }
    }
    None
}

fn get_year(map: &serde_json::Map<String, Value>) -> Option<i32> {
    if let Some(val) = map.get("year") {
        if let Some(n) = val.as_i64().and_then(|n| i32::try_from(n).ok()) {
            return Some(n);
        }
        if let Some(s) = val.as_str()
            && let Some(n) = parse_int_prefix(s)
        {
            return Some(n);
        }
    }
    for key in ["release_date", "first_air_date", "releaseDate"] {
        if let Some(s) = map.get(key).and_then(Value::as_str)
            && s.len() >= 4
            && let Some(n) = parse_int_prefix(&s[..4])
        {
            return Some(n);
        }
    }
    None
}

fn parse_int_prefix(raw: &str) -> Option<i32> {
    let trimmed = raw.trim();
    let end = trimmed
        .char_indices()
        .take_while(|(i, c)| c.is_ascii_digit() || (*i == 0 && *c == '-'))
        .last()
        .map(|(i, c)| i + c.len_utf8())?;
    trimmed[..end].parse::<i32>().ok()
}

fn redact_url(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(mut url) => {
            if url.password().is_some() {
                let _ = url.set_password(Some("***"));
            }
            if !url.username().is_empty() {
                let _ = url.set_username("***");
            }
            url.set_query(None);
            url.into()
        }
        Err(_) => "<invalid-url>".to_owned(),
    }
}
