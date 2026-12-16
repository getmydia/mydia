//! The effective outbound proxy for the `other` egress category
//! (`Mydia.Net.Proxy.effective/2` and `route/3`).
//!
//! The URL is the layered `proxy.url` (`MYDIA_PROXY_URL`), else the first
//! of `HTTPS_PROXY`, `https_proxy`, `HTTP_PROXY`, `http_proxy`; the bypass
//! list is `proxy.bypass` (`MYDIA_PROXY_BYPASS`), else `NO_PROXY` /
//! `no_proxy`. `proxy.other` (`MYDIA_PROXY_OTHER`, default on) switches the
//! category off. `proxy.target = vpn` names the built-in VPN, which this
//! port does not have yet, so such a rule refuses every request it would
//! proxy rather than sending it direct (Elixir fails closed the same way
//! while the VPN is not configured).

use mydia_config::{Config, SettingDef, SettingKind};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use url::Url;

use crate::bypass::{self, Entry};

const URL: SettingDef = SettingDef::new("proxy.url", "proxy", "proxy.url", SettingKind::String)
    .env(&["MYDIA_PROXY_URL"]);
const BYPASS: SettingDef =
    SettingDef::new("proxy.bypass", "proxy", "proxy.bypass", SettingKind::String)
        .env(&["MYDIA_PROXY_BYPASS"]);
const TARGET: SettingDef =
    SettingDef::new("proxy.target", "proxy", "proxy.target", SettingKind::String)
        .env(&["MYDIA_PROXY_TARGET"]);
const OTHER: SettingDef = SettingDef::new("proxy.other", "proxy", "proxy.other", SettingKind::Bool)
    .env(&["MYDIA_PROXY_OTHER"])
    .default("true");

const URL_VARS: &[&str] = &["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"];
const BYPASS_VARS: &[&str] = &["NO_PROXY", "no_proxy"];

/// Where proxied requests go.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    /// This proxy URL (credentials removed), with its basic-auth pair.
    Url {
        url: Url,
        auth: Option<(String, String)>,
    },
    /// The built-in VPN, which is not available: refuse.
    Unavailable,
}

/// The proxy rule the `other` category follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyRule {
    target: Target,
    bypass: Vec<Entry>,
}

/// A trimmed, non-empty string.
fn present(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn layered(config: &Config, def: &SettingDef) -> Option<String> {
    present(
        config
            .resolve_def(def)
            .value
            .as_ref()
            .and_then(Value::as_str),
    )
}

/// The value of the environment variable `name` exactly.
fn env_var(config: &Config, name: &str) -> Option<String> {
    present(config.env_with_prefix(name).get(name).map(String::as_str))
}

fn first_env(config: &Config, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| env_var(config, name))
}

/// `proxy.other`: on unless set to a false value (`false`, `0`, `no`, `off`).
fn other_enabled(config: &Config) -> bool {
    match config.resolve_def(&OTHER).value {
        Some(Value::Bool(on)) => on,
        Some(Value::String(raw)) => !matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "no" | "off" | "false" | "0"
        ),
        _ => true,
    }
}

impl ProxyRule {
    /// The rule for the `other` category, or `None` when its requests go
    /// direct: no proxy configured, the category switched off, or an
    /// unusable proxy URL (logged; Elixir ignores it the same way).
    pub fn from_config(config: &Config) -> Option<Self> {
        if !other_enabled(config) {
            return None;
        }
        let bypass_list = layered(config, &BYPASS).or_else(|| first_env(config, BYPASS_VARS));
        let bypass = bypass_list
            .as_deref()
            .map(bypass::parse)
            .unwrap_or_default();
        let target = layered(config, &TARGET).map(|t| t.to_ascii_lowercase());
        if target.as_deref() == Some("vpn") {
            return Some(Self {
                target: Target::Unavailable,
                bypass,
            });
        }
        let (raw, label) = if let Some(url) = layered(config, &URL) {
            (url, "proxy.url")
        } else {
            let var = URL_VARS.iter().find(|v| env_var(config, v).is_some())?;
            (env_var(config, var)?, *var)
        };
        let Some((url, auth)) = parse_url(&raw) else {
            tracing::warn!("Ignoring outbound proxy: invalid proxy URL in {label}");
            return None;
        };
        Some(Self {
            target: Target::Url { url, auth },
            bypass,
        })
    }

    /// The proxy to send a request for `url` through, or `None` to go
    /// direct (`Mydia.Net.Proxy.route/3` for the `other` category).
    pub(crate) fn proxy_for(&self, url: &Url) -> Option<&Url> {
        if self.direct(url) {
            return None;
        }
        match &self.target {
            Target::Url { url, .. } => Some(url),
            Target::Unavailable => None,
        }
    }

    /// Whether a request for `url` must be refused because the proxy it
    /// needs cannot carry it.
    pub(crate) fn refuses(&self, url: &Url) -> bool {
        self.target == Target::Unavailable && !self.direct(url)
    }

    pub(crate) fn auth(&self) -> Option<&(String, String)> {
        match &self.target {
            Target::Url { auth, .. } => auth.as_ref(),
            Target::Unavailable => None,
        }
    }

    /// Whether `url` bypasses the proxy: no host, `localhost`, a
    /// single-label name, a non-public IP literal, or a bypass entry.
    pub fn direct(&self, url: &Url) -> bool {
        let Some(host) = url.host_str() else {
            return true;
        };
        let host = bypass::normalize_host(host);
        if host.is_empty() || host == "localhost" {
            return true;
        }
        let private = match bypass::host_ip(&host) {
            Some(ip) => !bypass::is_public(ip),
            None => !host.contains('.'),
        };
        private || bypass::matches(&host, &self.bypass)
    }
}

/// `Mydia.Net.Proxy.parse_url/1`: an `http` or `https` URL with a host and
/// a port from 1 to 65535 (the scheme's default when absent). Returns the
/// URL without credentials, and the percent-decoded credentials.
fn parse_url(raw: &str) -> Option<(Url, Option<(String, String)>)> {
    let mut url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
        return None;
    }
    url.port_or_known_default().filter(|p| *p != 0)?;
    let auth = (!url.username().is_empty()).then(|| {
        let decode = |s: &str| percent_decode_str(s).decode_utf8_lossy().into_owned();
        (decode(url.username()), decode(url.password().unwrap_or("")))
    });
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    Some((url, auth))
}

#[cfg(test)]
mod tests {
    use super::parse_url;

    #[test]
    fn parse_url_takes_http_and_https_with_credentials() {
        let (url, auth) = parse_url("http://us%40er:p%23ss@proxy.example:3128").unwrap();
        assert_eq!(url.as_str(), "http://proxy.example:3128/");
        assert_eq!(auth, Some(("us@er".to_owned(), "p#ss".to_owned())));
        assert!(parse_url("https://proxy.example").unwrap().1.is_none());
        assert!(parse_url("socks5://proxy.example:1080").is_none());
        assert!(parse_url("proxy.example:3128").is_none());
    }
}
