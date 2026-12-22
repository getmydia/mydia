//! `MetadataRelay.ClientConfig`: the document at `GET /client-config`, the
//! iroh relays mydia operates, from `CLIENT_CONFIG_RELAYS` (a comma-separated
//! list of distinct `https` URLs with a host) or the built-in list.

use std::fmt::Write as _;

use tracing::Level;

use crate::config::Config;

/// Served when `CLIENT_CONFIG_RELAYS` is unset or rejected.
pub const DEFAULT_RELAY_URLS: [&str; 2] = [
    "https://cae1-1.relay.mydia.dev",
    "https://cae1-2.relay.mydia.dev",
];

/// The result of `ClientConfig.parse/1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Ok(Vec<String>),
    Unset,
    Error(String),
}

/// `ClientConfig.parse/1`. Blank entries are skipped; one bad entry rejects
/// the whole value.
pub fn parse(raw: Option<&str>) -> Parsed {
    let Some(raw) = raw else {
        return Parsed::Unset;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Parsed::Unset;
    }
    let urls: Vec<String> = trimmed
        .split(',')
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    validate(urls)
}

fn validate(urls: Vec<String>) -> Parsed {
    if urls.is_empty() {
        return Parsed::Error("no relays listed".to_owned());
    }
    if let Some(bad) = urls.iter().find(|url| !https_with_host(url)) {
        return Parsed::Error(format!("{} is not an https URL with a host", inspect(bad)));
    }
    // `List.first(urls -- Enum.uniq(urls))`: the first repeated occurrence.
    if let Some(dup) = urls
        .iter()
        .enumerate()
        .find(|(i, url)| urls[..*i].contains(url))
        .map(|(_, url)| url)
    {
        return Parsed::Error(format!("{} is listed twice", inspect(dup)));
    }
    Parsed::Ok(urls)
}

/// `URI.parse(url)` has scheme `https` and a non-empty host.
fn https_with_host(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let Some(rest) = rest.strip_prefix("//") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host_port.starts_with('[') {
        host_port
            .split_once(']')
            .map_or(host_port, |(h, _)| h.trim_start_matches('['))
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    !host.is_empty()
}

/// Elixir's `inspect/1` of a string: double-quoted with `"`, `\` and control
/// characters escaped.
fn inspect(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:X}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `ClientConfig.relay_urls/0`.
pub fn relay_urls(config: &Config) -> Vec<String> {
    match parse(config.client_config_relays.as_deref()) {
        Parsed::Ok(urls) => urls,
        Parsed::Unset | Parsed::Error(_) => {
            DEFAULT_RELAY_URLS.iter().map(|s| (*s).to_owned()).collect()
        }
    }
}

/// `ClientConfig.document/0` as the JSON the route sends.
pub fn document_json(config: &Config) -> String {
    serde_json::json!({"p2p": {"relays": relay_urls(config)}}).to_string()
}

/// The line `ClientConfig.log_config/0` logs at boot, and its level.
pub fn log_line(config: &Config) -> (Level, String) {
    match parse(config.client_config_relays.as_deref()) {
        Parsed::Ok(urls) => (
            Level::INFO,
            format!("CLIENT_CONFIG_RELAYS set, serving {}", urls.join(", ")),
        ),
        Parsed::Unset => (
            Level::INFO,
            "CLIENT_CONFIG_RELAYS not set, serving the built-in relay list".to_owned(),
        ),
        Parsed::Error(reason) => (
            Level::WARN,
            format!("CLIENT_CONFIG_RELAYS ignored ({reason}), serving the built-in relay list"),
        ),
    }
}
