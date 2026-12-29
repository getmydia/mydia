//! The boot log lines of `MetadataRelay.Application.start/2`.

use tracing::Level;

use crate::config::{Config, DashboardAuth, RelayEnv, UPSTREAM_OVERRIDES, get_non_blank};

/// `Application.log_subtitle_support/0`.
pub fn subtitle_support_line(config: &Config) -> (Level, &'static str) {
    if config.subdl_api_key.is_some() {
        (
            Level::INFO,
            "SUBDL_API_KEY detected, subtitle support enabled",
        )
    } else {
        (
            Level::WARN,
            "SUBDL_API_KEY not configured, subtitle support disabled",
        )
    }
}

/// Whether `maybe_tvdb_auth/0` starts `TVDB.Auth`: `TVDB_API_KEY` set,
/// non-empty and not `test_key`.
pub fn tvdb_enabled(config: &Config) -> bool {
    config
        .tvdb_api_key
        .as_deref()
        .is_some_and(|key| !key.is_empty() && key != "test_key")
}

/// The line `maybe_tvdb_auth/0` logs.
pub fn tvdb_line(config: &Config) -> (Level, &'static str) {
    if tvdb_enabled(config) {
        (Level::INFO, "TVDB API key detected, enabling TVDB support")
    } else {
        (
            Level::WARN,
            "TVDB API key not configured or invalid, TVDB support disabled",
        )
    }
}

/// Who can open the dashboards (no Elixir counterpart).
pub fn dashboard_auth_line(config: &Config) -> (Level, &'static str) {
    match config.dashboard_auth {
        DashboardAuth::Proxy { .. } => (Level::INFO, "Dashboards require a GitHub sign-in"),
        DashboardAuth::Open => (
            Level::WARN,
            "Dashboards are open to everyone: a dev relay without DASHBOARD_AUTH_URL and \
             DASHBOARD_SIGN_IN_URL",
        ),
        DashboardAuth::Closed => (
            Level::WARN,
            "Dashboards are off: DASHBOARD_AUTH_URL and DASHBOARD_SIGN_IN_URL must both be URLs",
        ),
    }
}

/// One warning per `RELAY_UPSTREAM_*` override set (non-blank) in prod: they
/// send the TMDB, TVDB and `SubDL` keys to another host and are meant for tests
/// and the replay only. The value is never printed.
pub fn upstream_override_warnings(
    env: RelayEnv,
    get: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    if env != RelayEnv::Prod {
        return Vec::new();
    }
    UPSTREAM_OVERRIDES
        .iter()
        .filter(|name| get_non_blank(&get, name).is_some())
        .map(|name| {
            format!(
                "{name} is set in prod: upstream requests, with their API keys, go to that \
                 host instead of the real upstream. It is meant for testing and replay only."
            )
        })
        .collect()
}

/// Logs `line` at `level`.
pub fn log(level: Level, line: &str) {
    if level == Level::ERROR {
        tracing::error!("{line}");
    } else if level == Level::WARN {
        tracing::warn!("{line}");
    } else if level == Level::INFO {
        tracing::info!("{line}");
    } else {
        tracing::debug!("{line}");
    }
}
