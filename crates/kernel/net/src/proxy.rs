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

use std::time::{Duration, Instant};

use mydia_config::{Config, ConfigError, SettingDef, SettingKind, Source};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use url::Url;

use crate::bypass::{self, Entry};
use crate::{client, vpn};

const URL: SettingDef = SettingDef::new("proxy.url", "proxy", "proxy.url", SettingKind::String)
    .env(&["MYDIA_PROXY_URL"])
    .validate_with(validate_url);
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

/// Whether the built-in VPN is the proxy, which leaves `proxy.url` unused.
fn routes_to_vpn(config: &Config) -> bool {
    layered(config, &TARGET).is_some_and(|target| target.trim().eq_ignore_ascii_case("vpn"))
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

/// Refuses a `proxy.url` from the environment or the YAML file that cannot be
/// used: ignoring it would send the traffic it was meant to carry direct. The
/// message never carries the URL, which may hold credentials. A stored row was
/// checked when it was saved, and a standard proxy variable is another
/// program's setting, so neither stops the server.
pub fn validate_declared(config: &Config) -> Result<(), ConfigError> {
    let resolved = config.resolve_def(&URL);
    if !matches!(resolved.source, Source::Env | Source::Yaml) || routes_to_vpn(config) {
        return Ok(());
    }
    let reason = match &resolved.value {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::String(raw)) => match present(Some(raw)).map(|raw| parse_url(&raw)) {
            Some(Err(error)) => error.reason(),
            _ => return Ok(()),
        },
        Some(_) => "must be one URL".to_owned(),
    };
    let variable = resolved
        .env_var
        .map(|var| format!(" (environment variable {var})"))
        .unwrap_or_default();
    Err(ConfigError::Section {
        section: "proxy".to_owned(),
        message: format!("`proxy.url`{variable} {reason}"),
    })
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
        if routes_to_vpn(config) {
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
        let (url, auth) = match parse_url(&raw) {
            Ok(parsed) => parsed,
            Err(error) => {
                tracing::warn!(
                    "Ignoring outbound proxy: invalid proxy URL in {label}: {}",
                    error.reason()
                );
                return None;
            }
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

    /// The built-in VPN's proxy, when it is what carries a request for `url`.
    pub(crate) fn vpn_proxy_for(&self, category: Egress, url: &Url) -> Option<&Url> {
        self.proxy_for(category, url).filter(|_| self.is_vpn())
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

/// Why a proxy URL is refused (`Mydia.Net.Proxy.parse_error/0`). Never
/// carries the URL, which may hold credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyUrlError {
    Invalid,
    InvalidPort,
    UnsupportedScheme(String),
}

impl ProxyUrlError {
    /// `error_reason/1`.
    #[must_use]
    pub fn reason(&self) -> String {
        match self {
            Self::Invalid => "expected http://host:port or https://host:port".to_owned(),
            Self::InvalidPort => "the port must be a number from 1 to 65535".to_owned(),
            Self::UnsupportedScheme(scheme) => format!("{scheme} is not supported"),
        }
    }

    /// The settings form's message (`Mydia.Config.Schema.Proxy`).
    #[must_use]
    pub fn form_message(&self) -> &'static str {
        match self {
            Self::InvalidPort => "must have a port from 1 to 65535",
            _ => "must be an http:// or https:// proxy URL with a host",
        }
    }
}

type Credentials = (String, String);

/// `Mydia.Net.Proxy.parse_url/1`: an `http` or `https` URL with a host and
/// a port from 1 to 65535 (the scheme's default when absent). Returns the
/// URL without credentials, and the percent-decoded credentials.
fn parse_url(raw: &str) -> Result<(Url, Option<Credentials>), ProxyUrlError> {
    let mut url = parse_raw(raw)?;
    let auth = (!url.username().is_empty()).then(|| {
        let decode = |s: &str| percent_decode_str(s).decode_utf8_lossy().into_owned();
        (decode(url.username()), decode(url.password().unwrap_or("")))
    });
    url.set_username("").map_err(|()| ProxyUrlError::Invalid)?;
    url.set_password(None)
        .map_err(|()| ProxyUrlError::Invalid)?;
    Ok((url, auth))
}

/// The parsed URL with its credentials.
fn parse_raw(raw: &str) -> Result<Url, ProxyUrlError> {
    let raw = raw.trim();
    // Without "://" the "scheme" is really a host or a user name.
    let Some((scheme, _)) = raw.split_once("://") else {
        return Err(ProxyUrlError::Invalid);
    };
    let scheme = scheme.to_ascii_lowercase();
    if scheme.is_empty() {
        return Err(ProxyUrlError::Invalid);
    }
    if scheme != "http" && scheme != "https" {
        return Err(ProxyUrlError::UnsupportedScheme(scheme));
    }
    let url = Url::parse(raw).map_err(|error| match error {
        url::ParseError::InvalidPort => ProxyUrlError::InvalidPort,
        _ => ProxyUrlError::Invalid,
    })?;
    if url.host_str().is_none_or(str::is_empty) {
        return Err(ProxyUrlError::Invalid);
    }
    if url.port_or_known_default().is_none_or(|port| port == 0) {
        return Err(ProxyUrlError::InvalidPort);
    }
    Ok(url)
}

/// `Schema.Proxy.validate_proxy_url/1`; blank falls back to the environment.
fn validate_url(_config: &Config, _key: &str, raw: &str) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Ok(());
    }
    parse_raw(raw)
        .map(drop)
        .map_err(|error| error.form_message().to_owned())
}

/// What stands for a password in [`ProxyOverview::url`].
const MASK: &str = "****";

/// `host:port`, naming the proxy in messages.
pub(crate) fn endpoint(url: &Url) -> String {
    format!(
        "{}:{}",
        url.host_str().unwrap_or_default(),
        url.port_or_known_default().unwrap_or_default()
    )
}

/// `display_url/4`: the port always shown, the password masked. A user with
/// no password shows bare, so the mask never stands for a password that does
/// not exist.
fn display_url(url: &Url) -> String {
    let user = url.username();
    let credentials = match (user.is_empty(), url.password()) {
        (true, None) => String::new(),
        (false, None) => format!("{user}@"),
        (_, Some(_)) => format!("{user}:{MASK}@"),
    };
    format!("{}://{credentials}{}", url.scheme(), endpoint(url))
}

/// `raw` as it may be shown, its password masked; `None` when it is not a
/// proxy URL, which could hold a password anywhere.
#[must_use]
pub fn masked_url(raw: &str) -> Option<String> {
    parse_raw(raw).ok().map(|url| display_url(&url))
}

/// The proxy as the settings page shows it
/// (`AdminSettingsLive.ProxySettings`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent switches and facts of the settings page"
)]
pub struct ProxyOverview {
    /// The URL the `url` target uses, its password masked.
    pub url: Option<String>,
    /// The URL comes from `HTTPS_PROXY` or `HTTP_PROXY`, usable or not.
    pub url_from_standard_env: bool,
    pub bypass: Option<String>,
    /// The bypass list comes from `NO_PROXY`.
    pub bypass_from_standard_env: bool,
    /// `proxy.target = vpn`.
    pub vpn_target: bool,
    pub vpn_enabled: bool,
    /// Whether requests go through any proxy, an unavailable VPN included.
    pub configured: bool,
    /// The variable or setting that cannot be used, and why.
    pub config_error: Option<(String, String)>,
    pub indexers: bool,
    pub metadata: bool,
    pub other: bool,
}

/// The raw URL of the `url` target and where it comes from.
fn raw_url(config: &Config) -> Option<(String, &'static str, bool)> {
    if let Some(url) = layered(config, &URL) {
        return Some((url, "proxy.url", false));
    }
    URL_VARS
        .iter()
        .find_map(|var| env_var(config, var).map(|value| (value, *var, true)))
}

fn targets_vpn(config: &Config) -> bool {
    layered(config, &TARGET).is_some_and(|target| target.eq_ignore_ascii_case("vpn"))
}

/// `ProxySettings.current/1`, without the sources of the layered values.
#[must_use]
pub fn overview(config: &Config) -> ProxyOverview {
    let vpn_target = targets_vpn(config);
    let vpn_enabled = vpn::vpn_proxy_settings(config).enabled;
    let raw = raw_url(config);
    let parsed = raw.as_ref().map(|(url, _, _)| parse_raw(url));
    let url_error = match (&raw, &parsed) {
        (Some((_, label, _)), Some(Err(error))) => Some(((*label).to_owned(), error.reason())),
        _ => None,
    };
    let url = parsed.and_then(Result::ok).map(|url| display_url(&url));
    let configured = vpn_target || url.is_some();
    let layered_bypass = layered(config, &BYPASS);
    // NO_PROXY means nothing without a proxy, so it is not shown then.
    let env_bypass = (configured && layered_bypass.is_none())
        .then(|| first_env(config, BYPASS_VARS))
        .flatten();
    let config_error = if vpn_target {
        (!vpn_enabled).then(|| {
            (
                "proxy.target".to_owned(),
                "the built-in VPN is not configured".to_owned(),
            )
        })
    } else {
        url_error
    };
    ProxyOverview {
        url,
        url_from_standard_env: raw.is_some_and(|(_, _, standard)| standard),
        bypass_from_standard_env: env_bypass.is_some(),
        bypass: layered_bypass.or(env_bypass),
        vpn_target,
        vpn_enabled,
        configured,
        config_error,
        indexers: category_enabled(config, Egress::Indexers),
        metadata: category_enabled(config, Egress::Metadata),
        other: category_enabled(config, Egress::Other),
    }
}

/// Puts the stored password back into a URL edited around its mask
/// (`ProxySettings.unmask/3`). A URL without the mask is kept as typed;
/// `None` when there is no password to restore for that user, since the mask
/// would otherwise be saved as the literal password.
#[must_use]
pub fn unmask_url(config: &Config, submitted: &str) -> Option<String> {
    let Ok(mut url) = parse_raw(submitted) else {
        return Some(submitted.to_owned());
    };
    if url.password() != Some(MASK) {
        return Some(submitted.to_owned());
    }
    let (stored, _, _) = raw_url(config)?;
    let stored = parse_raw(&stored).ok()?;
    let password = stored
        .password()
        .filter(|password| !password.is_empty() && stored.username() == url.username())?;
    // Already percent-encoded, which `set_password` leaves alone.
    url.set_password(Some(password)).ok()?;
    Some(url.to_string().trim_end_matches('/').to_owned())
}

/// The answer to a proxy test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyTest {
    pub status: u16,
    pub ms: u64,
}

const TEST_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TEST_ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

/// Sends one GET to `url` through the configured proxy
/// (`Mydia.Net.Proxy.test_connection/1`), skipping the bypass and category
/// rules so the test always exercises the proxy. A VPN target that cannot
/// carry requests is refused, never sent direct.
///
/// # Errors
///
/// What went wrong, naming the proxy but never its credentials.
pub async fn test_connection(config: &Config, url: &str) -> Result<ProxyTest, String> {
    let rule = ProxyRule::from_config(config).ok_or("No proxy is configured")?;
    let (proxy_url, auth) = match &rule.target {
        Target::Url { url, auth } => (
            url.clone(),
            auth.as_ref().map(|(user, pass)| {
                reqwest::Proxy::all(url.clone()).map(|proxy| proxy.basic_auth(user, pass))
            }),
        ),
        Target::Vpn { url, configured } => {
            if !configured {
                return Err(vpn::VPN_NOT_CONFIGURED_MESSAGE.to_owned());
            }
            let headers = vpn::proxy_headers();
            let header = headers
                .first()
                .and_then(|(_, value)| reqwest::header::HeaderValue::from_str(value).ok());
            let Some(header) = header.filter(|_| vpn::proxy_ready()) else {
                return Err(vpn::blocking_message().unwrap_or(vpn::VPN_DOWN_MESSAGE.to_owned()));
            };
            (
                url.clone(),
                Some(reqwest::Proxy::all(url.clone()).map(|proxy| proxy.custom_http_auth(header))),
            )
        }
    };
    let endpoint = endpoint(&proxy_url);
    let failed = |reason: &str| format!("connection through proxy {endpoint} failed: {reason}");
    let proxy = auth
        .unwrap_or_else(|| reqwest::Proxy::all(proxy_url))
        .map_err(|error| failed(&root_cause(&error)))?;
    let client = client::proxy_test_client(proxy, TEST_CONNECT_TIMEOUT, TEST_ANSWER_TIMEOUT)
        .map_err(|error| failed(&root_cause(&error)))?;
    let started = Instant::now();
    match client.get(url).send().await {
        // A plain-http request gets the proxy's own refusal as an answer.
        Ok(response) if response.status().as_u16() == 407 => {
            Err(format!("proxy {endpoint} requires authentication"))
        }
        Ok(response) => Ok(ProxyTest {
            status: response.status().as_u16(),
            ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        }),
        Err(error) => {
            let error = error.without_url();
            let cause = root_cause(&error);
            // SIMPLIFIED(page:/admin/settings): the HTTP client does not say which status refused the
            // tunnel, so the message lacks Elixir's "(HTTP n)"; it needs an own CONNECT handshake.
            Err(if cause.contains("proxy authorization required") {
                format!("proxy {endpoint} requires authentication")
            } else if cause.contains("unsuccessful") {
                format!("proxy {endpoint} refused the tunnel")
            } else if error.is_connect() && error.is_timeout() {
                format!("proxy {endpoint} did not answer")
            } else if error.is_timeout() {
                failed("timeout")
            } else {
                failed(&cause)
            })
        }
    }
}

/// The innermost cause, which names the failure without reqwest's layers.
fn root_cause(error: &dyn std::error::Error) -> String {
    let mut last = error;
    while let Some(source) = last.source() {
        last = source;
    }
    last.to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::{ProxyUrlError, display_url, parse_raw, parse_url};

    #[test]
    fn parse_url_takes_http_and_https_with_credentials() {
        let (url, auth) = parse_url("http://us%40er:p%23ss@proxy.example:3128").unwrap();
        assert_eq!(url.as_str(), "http://proxy.example:3128/");
        assert_eq!(auth, Some(("us@er".to_owned(), "p#ss".to_owned())));
        assert!(parse_url("https://proxy.example").unwrap().1.is_none());
        assert_eq!(
            parse_url("socks5://proxy.example:1080").map(drop),
            Err(ProxyUrlError::UnsupportedScheme("socks5".to_owned()))
        );
        assert_eq!(
            parse_url("proxy.example:3128").map(drop),
            Err(ProxyUrlError::Invalid)
        );
        for port in [
            "http://proxy.example:0",
            "http://proxy.example:70000",
            "http://p:x1",
        ] {
            assert_eq!(
                parse_url(port).map(drop),
                Err(ProxyUrlError::InvalidPort),
                "{port}"
            );
        }
    }

    #[test]
    fn display_url_masks_only_a_password_that_exists() {
        let show = |raw| display_url(&parse_raw(raw).unwrap());
        assert_eq!(
            show("http://user:secret@proxy.example"),
            "http://user:****@proxy.example:80"
        );
        assert_eq!(
            show("http://user@proxy.example:3128"),
            "http://user@proxy.example:3128"
        );
        assert_eq!(show("https://[::1]:8443/"), "https://[::1]:8443");
    }
}
