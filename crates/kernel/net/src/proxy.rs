//! The effective outbound proxy and its egress categories
//! (`Mydia.Net.Proxy.effective/2` and `route/3`).
//!
//! The URL is the layered `proxy.url` (`MYDIA_PROXY_URL`), else the first
//! of `HTTPS_PROXY`, `https_proxy`, `HTTP_PROXY`, `http_proxy`; the bypass
//! list is `proxy.bypass` (`MYDIA_PROXY_BYPASS`), else `NO_PROXY` /
//! `no_proxy`. `proxy.indexers`, `proxy.metadata` and `proxy.other` (default
//! on) switch each egress category off. `proxy.target = vpn` names the
//! built-in VPN's loopback HTTP proxy: requests go through gluetun while the
//! gate marks it ready with credentials, and fail closed otherwise (never
//! falling back to direct, as Elixir's `Mydia.Net.Proxy` does).

use mydia_config::{Config, SettingDef, SettingKind};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use url::Url;

use crate::bypass::{self, Entry};
use crate::vpn;

const URL: SettingDef = SettingDef::new("proxy.url", "proxy", "proxy.url", SettingKind::String)
    .env(&["MYDIA_PROXY_URL"]);
const BYPASS: SettingDef =
    SettingDef::new("proxy.bypass", "proxy", "proxy.bypass", SettingKind::String)
        .env(&["MYDIA_PROXY_BYPASS"]);
const TARGET: SettingDef = SettingDef::new(
    "proxy.target",
    "proxy",
    "proxy.target",
    SettingKind::Select(&["url", "vpn"]),
)
.env(&["MYDIA_PROXY_TARGET"])
.default("url");
const INDEXERS: SettingDef = SettingDef::new(
    "proxy.indexers",
    "proxy",
    "proxy.indexers",
    SettingKind::Bool,
)
.env(&["MYDIA_PROXY_INDEXERS"])
.default("true");
const METADATA: SettingDef = SettingDef::new(
    "proxy.metadata",
    "proxy",
    "proxy.metadata",
    SettingKind::Bool,
)
.env(&["MYDIA_PROXY_METADATA"])
.default("true");
const OTHER: SettingDef = SettingDef::new("proxy.other", "proxy", "proxy.other", SettingKind::Bool)
    .env(&["MYDIA_PROXY_OTHER"])
    .default("true");

const URL_VARS: &[&str] = &["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"];
const BYPASS_VARS: &[&str] = &["NO_PROXY", "no_proxy"];

/// The proxy configuration setting definitions, in the Elixir admin page's order.
pub fn settings() -> Vec<SettingDef> {
    vec![URL, BYPASS, TARGET, INDEXERS, METADATA, OTHER]
}

/// The egress category `Mydia.Net.Egress` tags a request with. `Client::direct`
/// is the fourth category, never proxied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Egress {
    Indexers,
    Metadata,
    Other,
}

impl Egress {
    fn setting(self) -> &'static SettingDef {
        match self {
            Self::Indexers => &INDEXERS,
            Self::Metadata => &METADATA,
            Self::Other => &OTHER,
        }
    }
}

/// Where proxied requests go.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    /// This proxy URL (credentials removed), with its basic-auth pair.
    Url {
        url: Url,
        auth: Option<(String, String)>,
    },
    /// The built-in VPN's loopback HTTP proxy (`proxy.target = vpn`).
    Vpn {
        url: Url,
        /// Whether the VPN is enabled at all; without it the target refuses
        /// with `vpn_target_without_vpn` (`configured: false`).
        configured: bool,
    },
}

/// The effective outbound proxy and the categories it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyRule {
    target: Target,
    bypass: Vec<Entry>,
    categories: Categories,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Categories {
    indexers: bool,
    metadata: bool,
    other: bool,
}

impl Categories {
    fn get(self, category: Egress) -> bool {
        match category {
            Egress::Indexers => self.indexers,
            Egress::Metadata => self.metadata,
            Egress::Other => self.other,
        }
    }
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

/// `ProxyEnv.put_boolean`: a boolean layer value, with `no`/`off` accepted as
/// false on top of the kernel Bool rule (Elixir normalises them before
/// parsing). An unusable value leaves the setting's default on.
fn category_enabled(config: &Config, category: Egress) -> bool {
    let def = category.setting();
    match config.resolve_def(def).value {
        Some(Value::Bool(on)) => on,
        Some(Value::String(raw)) => !matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "false" | "0" | "no" | "off"
        ),
        _ => true,
    }
}

impl ProxyRule {
    /// The rule for outbound traffic, or `None` when no proxy is configured
    /// or only an unusable proxy URL is (logged; Elixir ignores it the same
    /// way). The per-category switches are carried by the rule (`Egress`).
    pub fn from_config(config: &Config) -> Option<Self> {
        let categories = Categories {
            indexers: category_enabled(config, Egress::Indexers),
            metadata: category_enabled(config, Egress::Metadata),
            other: category_enabled(config, Egress::Other),
        };
        let bypass_list = layered(config, &BYPASS).or_else(|| first_env(config, BYPASS_VARS));
        let bypass = bypass_list
            .as_deref()
            .map(bypass::parse)
            .unwrap_or_default();
        let target = layered(config, &TARGET).map(|t| t.trim().to_ascii_lowercase());
        if Some("vpn") == target.as_deref() {
            let settings = vpn::vpn_proxy_settings(config);
            return Some(Self {
                target: Target::Vpn {
                    url: vpn::proxy_url(settings.proxy_port),
                    configured: settings.enabled,
                },
                bypass,
                categories,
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
            categories,
        })
    }

    /// Whether the category uses the proxy (`Mydia.Net.Proxy` `categories`).
    pub fn category_enabled(&self, category: Egress) -> bool {
        self.categories.get(category)
    }

    /// Whether `url` in `category` would go through a proxy rather than direct
    /// (including a refused VPN target, whose route is not direct).
    pub fn proxies(&self, category: Egress, url: &Url) -> bool {
        self.category_enabled(category) && !self.direct(url)
    }

    /// The proxy to send a request for `url` through, or `None` to go
    /// direct (`Mydia.Net.Proxy.route/3` for `category`).
    pub(crate) fn proxy_for(&self, category: Egress, url: &Url) -> Option<&Url> {
        if !self.proxies(category, url) {
            return None;
        }
        match &self.target {
            Target::Url { url, .. } => Some(url),
            Target::Vpn { url, configured } => configured.then_some(url),
        }
    }

    /// Whether a request for `url` in `category` must be refused because the
    /// proxy it needs cannot carry it (`Mydia.Net.Proxy.VpnUnavailableError`).
    ///
    /// A VPN target is refused when no VPN is configured, when the gate has
    /// not marked the proxy ready, and when gluetun's proxy credentials are
    /// missing (the proxy would refuse every request anyway).
    pub(crate) fn refuses(&self, category: Egress, url: &Url) -> bool {
        if !self.proxies(category, url) {
            return false;
        }
        match &self.target {
            Target::Url { .. } => false,
            Target::Vpn { configured, .. } => {
                !configured || !vpn::proxy_ready() || vpn::proxy_headers().is_empty()
            }
        }
    }

    pub(crate) fn auth(&self) -> Option<&(String, String)> {
        match &self.target {
            Target::Url { auth, .. } => auth.as_ref(),
            Target::Vpn { .. } => None,
        }
    }

    /// Whether this rule routes through the built-in VPN.
    pub(crate) fn is_vpn(&self) -> bool {
        matches!(self.target, Target::Vpn { .. })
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
