//! Relay configuration, read from the environment as `config/runtime.exs`,
//! `MetadataRelay.Config` and `MetadataRelay.TrustedProxy` do.
//!
//! Every variable keeps its Elixir name, default and blank handling
//! (`get_non_blank`: unset and blank after trimming are the same). The Mix
//! environment is `MYDIA_RELAY_ENV`. `DASHBOARD_AUTH_URL` and
//! `DASHBOARD_SIGN_IN_URL` replace Elixir's `DASHBOARD_USERNAME` and
//! `DASHBOARD_PASSWORD`, which are no longer read.

use std::path::{Path, PathBuf};

use ipnet::IpNet;
use mydia_core::error::{Classify, ErrorKind};
use url::Url;

/// The Mix environment the Elixir relay ran in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayEnv {
    Prod,
    Dev,
    Test,
}

/// A configuration that stops the boot, with Elixir's message.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    /// A required variable is unset or blank (`<NAME> not set`).
    #[error("{0} not set")]
    NotSet(&'static str),
    #[error("SMTP_HOST must be set when FEEDBACK_EMAIL_TO is configured")]
    SmtpHostRequired,
    #[error("{name} is not a valid integer: {value:?}")]
    InvalidInteger { name: &'static str, value: String },
    #[error("MYDIA_RELAY_ENV must be prod, dev or test, not {0:?}")]
    InvalidEnv(String),
}

impl Classify for ConfigError {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Invalid
    }
}

/// SMTP delivery settings (`MetadataRelay.Mailer`'s adapter options).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl SmtpConfig {
    /// Elixir sets `auth: :always` only when both username and password are set.
    pub fn auth_always(&self) -> bool {
        self.username.is_some() && self.password.is_some()
    }
}

/// The feedback notification mail; present only when `FEEDBACK_EMAIL_TO` is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackMail {
    pub recipient: String,
    pub from: String,
    pub dashboard_url: Option<String>,
    /// `None` without `SMTP_HOST` (allowed outside prod: nothing is delivered).
    pub smtp: Option<SmtpConfig>,
}

/// Upstream base URLs. The `RELAY_UPSTREAM_*` variables are for tests and
/// replay; unset means the production URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamUrls {
    pub tmdb: String,
    /// Base of the v4 API; the login URL is `<tvdb>/login`.
    pub tvdb: String,
    pub musicbrainz: String,
    pub coverart: String,
    pub openlibrary: String,
    pub subdl_api: String,
    pub subdl_dl: String,
    /// The full releases-list URL.
    pub github: String,
}

/// How the dashboards tell a maintainer (`crate::dashboard::auth`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DashboardAuth {
    /// An `oauth2-proxy` answers for the caller's cookies.
    Proxy {
        /// `DASHBOARD_AUTH_URL`: its `/oauth2/auth`, asked by the relay.
        check_url: Url,
        /// `DASHBOARD_SIGN_IN_URL`: its `/oauth2/start`, opened by a browser.
        sign_in_url: Url,
    },
    /// No sign-in: a dev relay with neither variable set.
    Open,
    /// The dashboards answer 503: a variable is missing or not a URL.
    Closed,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub env: RelayEnv,
    pub port: u16,
    pub sqlite_db_path: PathBuf,
    pub redis_url: Option<String>,
    pub dashboard_auth: DashboardAuth,
    pub tmdb_api_key: Option<String>,
    pub tvdb_api_key: Option<String>,
    pub subdl_api_key: Option<String>,
    /// `PHX_HOST`: the public host subtitle download URLs point at (Elixir
    /// reads it per request and ignores only the empty string).
    pub phx_host: Option<String>,
    pub rendezvous_master_pepper: Option<String>,
    /// The raw (trimmed) `CLIENT_CONFIG_RELAYS`; validated when served.
    pub client_config_relays: Option<String>,
    pub proxy_rate_limit_enabled: bool,
    pub trusted_proxy_cidrs: Vec<IpNet>,
    pub backup_address_limits: bool,
    pub player_logs_dir: PathBuf,
    pub player_logs_max_bytes: u64,
    pub player_logs_report_budget_bytes: u64,
    pub backup_dir: PathBuf,
    pub backup_max_bytes: u64,
    pub backup_max_vaults: u64,
    pub feedback: Option<FeedbackMail>,
    pub upstream: UpstreamUrls,
}

const DEFAULT_PLAYER_LOGS_MAX_BYTES: u64 = 2_147_483_648;
const DEFAULT_REPORT_BUDGET_BYTES: u64 = 268_435_456;
const DEFAULT_BACKUP_MAX_BYTES: u64 = 10_737_418_240;
const DEFAULT_BACKUP_MAX_VAULTS: u64 = 100_000;
const DEFAULT_TRUSTED_CIDRS: [&str; 5] = [
    "127.0.0.0/8",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "::1/128",
];
const TEST_PEPPER: &str = "test-pepper-not-for-production";

/// `MetadataRelay.Config.get_non_blank/1`: unset and blank both give `None`;
/// otherwise the trimmed value.
pub fn get_non_blank(get: impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    get(name).and_then(|value| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

/// `System.get_env/1` without normalising.
fn raw(get: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    get(name)
}

/// [`DashboardAuth`] from `DASHBOARD_AUTH_URL` and `DASHBOARD_SIGN_IN_URL`.
/// Never a boot error: metadata, pairing and backups must not go down with
/// the maintainers' pages.
fn dashboard_auth(get: &impl Fn(&str) -> Option<String>, env: RelayEnv) -> DashboardAuth {
    let check = get_non_blank(get, "DASHBOARD_AUTH_URL");
    let sign_in = get_non_blank(get, "DASHBOARD_SIGN_IN_URL");
    if env == RelayEnv::Dev && check.is_none() && sign_in.is_none() {
        return DashboardAuth::Open;
    }
    let http_url = |value: Option<String>| {
        value
            .and_then(|value| Url::parse(&value).ok())
            .filter(|url| matches!(url.scheme(), "http" | "https"))
    };
    match (http_url(check), http_url(sign_in)) {
        (Some(check_url), Some(sign_in_url)) => DashboardAuth::Proxy {
            check_url,
            sign_in_url,
        },
        _ => DashboardAuth::Closed,
    }
}

/// `value in ~w(1 true yes on)`, after trimming.
fn flag(get: &impl Fn(&str) -> Option<String>, name: &str) -> bool {
    matches!(
        get_non_blank(get, name).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

/// A positive integer from the environment, else the default (never a boot error).
fn positive(get: &impl Fn(&str) -> Option<String>, name: &str, default: u64) -> u64 {
    get_non_blank(get, name)
        .as_deref()
        .and_then(parse_elixir_integer)
        .and_then(|n| u64::try_from(n).ok())
        .filter(|n| *n > 0)
        .unwrap_or(default)
}

/// `Integer.parse(value)` matching `{n, ""}`: an optional sign, then digits only.
fn parse_elixir_integer(value: &str) -> Option<i128> {
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<i128>().ok()
}

/// `String.to_integer/1` for a port: an invalid value stops the boot.
fn port_value(name: &'static str, value: &str) -> Result<u16, ConfigError> {
    parse_elixir_integer(value)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| ConfigError::InvalidInteger {
            name,
            value: value.to_string(),
        })
}

/// `Path.dirname/1`, with `.` for a bare file name.
fn dirname(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if parent.as_os_str().is_empty() => Path::new("."),
        Some(parent) => parent,
        None => path,
    }
}

fn trusted_cidrs(get: &impl Fn(&str) -> Option<String>) -> Vec<IpNet> {
    let configured: Vec<String> = raw(get, "RELAY_TRUSTED_PROXY_CIDRS")
        .unwrap_or_default()
        .split(',')
        .map(|entry| entry.trim().to_string())
        .filter(|entry| !entry.is_empty())
        .collect();
    // Explicit configuration replaces the default set, even when every entry is invalid.
    let entries: Vec<String> = if configured.is_empty() {
        DEFAULT_TRUSTED_CIDRS
            .iter()
            .map(ToString::to_string)
            .collect()
    } else {
        configured
    };
    entries
        .iter()
        .filter_map(|entry| crate::ops::trusted_proxy::parse_cidr(entry))
        .collect()
}

impl Config {
    /// Reads the configuration through `get` (the process environment in `main`).
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Config, ConfigError> {
        let env = match get_non_blank(&get, "MYDIA_RELAY_ENV").as_deref() {
            None | Some("dev") => RelayEnv::Dev,
            Some("prod") => RelayEnv::Prod,
            Some("test") => RelayEnv::Test,
            Some(other) => return Err(ConfigError::InvalidEnv(other.to_string())),
        };

        let sqlite_db_path = PathBuf::from(
            raw(&get, "SQLITE_DB_PATH").unwrap_or_else(|| "./metadata_relay.db".into()),
        );
        let db_dir = dirname(&sqlite_db_path).to_path_buf();

        let port = port_value("PORT", &raw(&get, "PORT").unwrap_or_else(|| "4001".into()))?;

        let feedback = feedback_mail(&get, env)?;

        let rendezvous_master_pepper = match raw(&get, "RENDEZVOUS_MASTER_PEPPER") {
            Some(pepper) => Some(pepper),
            None if env == RelayEnv::Prod => {
                return Err(ConfigError::NotSet("RENDEZVOUS_MASTER_PEPPER"));
            }
            None if env == RelayEnv::Test => Some(TEST_PEPPER.to_string()),
            None => None,
        };

        Ok(Config {
            env,
            port,
            redis_url: raw(&get, "REDIS_URL"),
            dashboard_auth: dashboard_auth(&get, env),
            tmdb_api_key: raw(&get, "TMDB_API_KEY"),
            tvdb_api_key: raw(&get, "TVDB_API_KEY"),
            subdl_api_key: get_non_blank(&get, "SUBDL_API_KEY"),
            phx_host: raw(&get, "PHX_HOST").filter(|host| !host.is_empty()),
            rendezvous_master_pepper,
            client_config_relays: get_non_blank(&get, "CLIENT_CONFIG_RELAYS"),
            proxy_rate_limit_enabled: flag(&get, "RELAY_PROXY_RATE_LIMIT"),
            trusted_proxy_cidrs: trusted_cidrs(&get),
            backup_address_limits: flag(&get, "RELAY_BACKUP_ADDRESS_LIMITS"),
            player_logs_dir: get_non_blank(&get, "PLAYER_LOGS_DIR")
                .map_or_else(|| db_dir.join("player_logs"), PathBuf::from),
            player_logs_max_bytes: positive(
                &get,
                "PLAYER_LOGS_MAX_BYTES",
                DEFAULT_PLAYER_LOGS_MAX_BYTES,
            ),
            player_logs_report_budget_bytes: positive(
                &get,
                "PLAYER_LOGS_REPORT_BUDGET_BYTES",
                DEFAULT_REPORT_BUDGET_BYTES,
            ),
            backup_dir: get_non_blank(&get, "BACKUP_DIR")
                .map_or_else(|| db_dir.join("backup"), PathBuf::from),
            backup_max_bytes: positive(&get, "BACKUP_MAX_BYTES", DEFAULT_BACKUP_MAX_BYTES),
            backup_max_vaults: positive(&get, "BACKUP_MAX_VAULTS", DEFAULT_BACKUP_MAX_VAULTS),
            feedback,
            upstream: upstream_urls(&get),
            sqlite_db_path,
        })
    }
}

fn feedback_mail(
    get: &impl Fn(&str) -> Option<String>,
    env: RelayEnv,
) -> Result<Option<FeedbackMail>, ConfigError> {
    let Some(recipient) = get_non_blank(get, "FEEDBACK_EMAIL_TO") else {
        return Ok(None);
    };
    let from = get_non_blank(get, "FEEDBACK_EMAIL_FROM")
        .unwrap_or_else(|| "metadata-relay@localhost".to_string());
    let dashboard_url = get_non_blank(get, "FEEDBACK_DASHBOARD_URL");

    let smtp = match get_non_blank(get, "SMTP_HOST") {
        Some(host) => {
            let port = get_non_blank(get, "SMTP_PORT").unwrap_or_else(|| "587".into());
            Some(SmtpConfig {
                host,
                port: port_value("SMTP_PORT", &port)?,
                username: get_non_blank(get, "SMTP_USERNAME"),
                password: get_non_blank(get, "SMTP_PASSWORD"),
            })
        }
        None if env == RelayEnv::Prod => return Err(ConfigError::SmtpHostRequired),
        None => None,
    };
    Ok(Some(FeedbackMail {
        recipient,
        from,
        dashboard_url,
        smtp,
    }))
}

/// The test-only upstream base overrides (spec section 3: "for testing and
/// replay only").
pub const UPSTREAM_OVERRIDES: [&str; 8] = [
    "RELAY_UPSTREAM_TMDB_URL",
    "RELAY_UPSTREAM_TVDB_URL",
    "RELAY_UPSTREAM_MUSICBRAINZ_URL",
    "RELAY_UPSTREAM_COVERART_URL",
    "RELAY_UPSTREAM_OPENLIBRARY_URL",
    "RELAY_UPSTREAM_SUBDL_API_URL",
    "RELAY_UPSTREAM_SUBDL_DL_URL",
    "RELAY_UPSTREAM_GITHUB_URL",
];

fn upstream_urls(get: &impl Fn(&str) -> Option<String>) -> UpstreamUrls {
    let url =
        |name: &str, default: &str| get_non_blank(get, name).unwrap_or_else(|| default.into());
    UpstreamUrls {
        tmdb: url("RELAY_UPSTREAM_TMDB_URL", "https://api.themoviedb.org/3"),
        tvdb: url("RELAY_UPSTREAM_TVDB_URL", "https://api4.thetvdb.com/v4"),
        musicbrainz: url(
            "RELAY_UPSTREAM_MUSICBRAINZ_URL",
            "https://musicbrainz.org/ws/2",
        ),
        coverart: url("RELAY_UPSTREAM_COVERART_URL", "https://coverartarchive.org"),
        openlibrary: url("RELAY_UPSTREAM_OPENLIBRARY_URL", "https://openlibrary.org"),
        subdl_api: url("RELAY_UPSTREAM_SUBDL_API_URL", "https://api.subdl.com"),
        subdl_dl: url("RELAY_UPSTREAM_SUBDL_DL_URL", "https://dl.subdl.com"),
        github: url(
            "RELAY_UPSTREAM_GITHUB_URL",
            "https://api.github.com/repos/getmydia/mydia/releases",
        ),
    }
}
