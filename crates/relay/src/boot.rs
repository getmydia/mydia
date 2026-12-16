//! The boot log lines of `MetadataRelay.Application.start/2`.

use tracing::Level;

use crate::config::Config;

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
