//! Settings the `downloads` slice owns. Defaults are Elixir's
//! (`Mydia.Config.Schema` `downloads` and `built_in_torrent` embeds,
//! `Mydia.Config.Env.BuiltInTorrentEnv` for environment names); labels are the
//! Elixir msgids (`AdminSettingsLive.Labels`, the language and built-in
//! client forms).

use mydia_config::{Config, SettingDef, SettingKind};
use serde_json::Value;

pub const MONITOR_INTERVAL_MINUTES: SettingDef = SettingDef::new(
    "downloads.monitor_interval_minutes",
    "downloads",
    "Monitor Interval (minutes)",
    SettingKind::Int,
)
.env(&["DOWNLOAD_MONITOR_INTERVAL_MINUTES"])
.default("2");

pub const MIN_SEEDERS: SettingDef = SettingDef::new(
    "downloads.min_seeders",
    "downloads",
    "Minimum Seeders (automatic search)",
    SettingKind::Int,
)
.env(&["AUTO_SEARCH_MIN_SEEDERS"])
.default("0")
.placeholder("0");

pub const RELEASE_BLACKLIST_DEFAULT_TTL_DAYS: SettingDef = SettingDef::new(
    "downloads.release_blacklist_default_ttl_days",
    "downloads",
    "Release Blacklist Default TTL (days)",
    SettingKind::Int,
)
.default("30");

pub const AUTO_REJECT_LIMIT: SettingDef = SettingDef::new(
    "downloads.auto_reject_limit",
    "downloads",
    "Auto-Reject Limit",
    SettingKind::Int,
)
.default("3");

pub const AUDIO_LANGUAGE: SettingDef = SettingDef::new(
    "downloads.audio_language",
    "downloads",
    "Download audio",
    SettingKind::String,
)
.env(&["DOWNLOAD_AUDIO_LANGUAGE"])
.default("original");

pub const SUBTITLE_LANGUAGE: SettingDef = SettingDef::new(
    "downloads.subtitle_language",
    "downloads",
    "Subtitle languages",
    SettingKind::List,
)
.env(&["DOWNLOAD_SUBTITLE_LANGUAGE", "SUBTITLE_LANGUAGE"])
.default("en");

pub const SEED_GOAL_ACTIONS: &[&str] = &["pause", "remove"];

pub const BUILT_IN_ENABLED: SettingDef = SettingDef::new(
    "built_in_torrent.enabled",
    "built_in_torrent",
    "Run the built-in client",
    SettingKind::Bool,
)
.env(&["MYDIA_TORRENT_ENABLED"]);

pub const BUILT_IN_DOWNLOAD_PATH: SettingDef = SettingDef::new(
    "built_in_torrent.download_path",
    "built_in_torrent",
    "Download path",
    SettingKind::String,
)
.env(&["MYDIA_TORRENT_DOWNLOAD_PATH"])
.default("/data/downloads");

pub const BUILT_IN_STATE_PATH: SettingDef = SettingDef::new(
    "built_in_torrent.state_path",
    "built_in_torrent",
    "State path",
    SettingKind::String,
)
.env(&["MYDIA_TORRENT_STATE_PATH"])
.default("/config/rqbit");

pub const BUILT_IN_LISTEN_PORT: SettingDef = SettingDef::new(
    "built_in_torrent.listen_port",
    "built_in_torrent",
    "Listen port",
    SettingKind::Int,
)
.env(&["MYDIA_TORRENT_PORT"])
.default("51413")
.unconsumed(
    "the built-in torrent client (Mydia.Downloads.BuiltIn) is not ported; SIMPLIFIED(built_in)",
);

pub const BUILT_IN_API_PORT: SettingDef = SettingDef::new(
    "built_in_torrent.api_port",
    "built_in_torrent",
    "API port",
    SettingKind::Int,
)
.env(&["MYDIA_TORRENT_API_PORT"])
.default("3030")
.unconsumed(
    "the built-in torrent client (Mydia.Downloads.BuiltIn) is not ported; SIMPLIFIED(built_in)",
);

pub const BUILT_IN_MIN_FREE_SPACE_GB: SettingDef = SettingDef::new(
    "built_in_torrent.min_free_space_gb",
    "built_in_torrent",
    "Keep free (GB)",
    SettingKind::Int,
)
.env(&["MYDIA_TORRENT_MIN_FREE_SPACE_GB"])
.default("5");

pub const BUILT_IN_PRIORITY: SettingDef = SettingDef::new(
    "built_in_torrent.priority",
    "built_in_torrent",
    "Priority",
    SettingKind::Int,
)
.env(&["MYDIA_TORRENT_PRIORITY"])
.default("10")
.unconsumed(
    "the built-in torrent client (Mydia.Downloads.BuiltIn) is not ported; SIMPLIFIED(built_in)",
);

pub const BUILT_IN_DOWNLOAD_LIMIT_KIB: SettingDef = SettingDef::new(
    "built_in_torrent.download_limit_kib",
    "built_in_torrent",
    "Download limit (KiB/s)",
    SettingKind::Int,
)
.env(&["MYDIA_TORRENT_DOWNLOAD_LIMIT"])
.placeholder("Unlimited")
.unconsumed(
    "the built-in torrent client (Mydia.Downloads.BuiltIn) is not ported; SIMPLIFIED(built_in)",
);

pub const BUILT_IN_UPLOAD_LIMIT_KIB: SettingDef = SettingDef::new(
    "built_in_torrent.upload_limit_kib",
    "built_in_torrent",
    "Upload limit (KiB/s)",
    SettingKind::Int,
)
.env(&["MYDIA_TORRENT_UPLOAD_LIMIT"])
.placeholder("Unlimited")
.unconsumed(
    "the built-in torrent client (Mydia.Downloads.BuiltIn) is not ported; SIMPLIFIED(built_in)",
);

pub const BUILT_IN_THROUGH_VPN: SettingDef = SettingDef::new(
    "built_in_torrent.through_vpn",
    "built_in_torrent",
    "Route torrent traffic through the VPN",
    SettingKind::Bool,
)
.env(&["MYDIA_TORRENT_THROUGH_VPN"])
.default("true")
.unconsumed(
    "the built-in torrent client (Mydia.Downloads.BuiltIn) is not ported; SIMPLIFIED(built_in)",
);

pub const BUILT_IN_SEED_RATIO: SettingDef = SettingDef::new(
    "built_in_torrent.seed_ratio",
    "built_in_torrent",
    "Seed ratio",
    SettingKind::String,
)
.env(&["MYDIA_TORRENT_SEED_RATIO"])
.placeholder("Blank: seed forever")
.unconsumed(
    "the built-in torrent client (Mydia.Downloads.BuiltIn) is not ported; SIMPLIFIED(built_in)",
);

pub const BUILT_IN_SEED_TIME: SettingDef = SettingDef::new(
    "built_in_torrent.seed_time",
    "built_in_torrent",
    "Seed time (minutes)",
    SettingKind::Int,
)
.env(&["MYDIA_TORRENT_SEED_TIME"])
.placeholder("Blank: seed forever")
.unconsumed(
    "the built-in torrent client (Mydia.Downloads.BuiltIn) is not ported; SIMPLIFIED(built_in)",
);

pub const BUILT_IN_SEED_GOAL_ACTION: SettingDef = SettingDef::new(
    "built_in_torrent.seed_goal_action",
    "built_in_torrent",
    "When a target is reached",
    SettingKind::Select(SEED_GOAL_ACTIONS),
)
.env(&["MYDIA_TORRENT_SEED_GOAL_ACTION"])
.default("pause")
.unconsumed(
    "the built-in torrent client (Mydia.Downloads.BuiltIn) is not ported; SIMPLIFIED(built_in)",
);

/// The slice's setting definitions, in the Elixir admin page's order.
pub fn defs() -> Vec<SettingDef> {
    vec![
        MONITOR_INTERVAL_MINUTES,
        MIN_SEEDERS,
        RELEASE_BLACKLIST_DEFAULT_TTL_DAYS,
        AUTO_REJECT_LIMIT,
        AUDIO_LANGUAGE,
        SUBTITLE_LANGUAGE,
        BUILT_IN_ENABLED,
        BUILT_IN_DOWNLOAD_PATH,
        BUILT_IN_STATE_PATH,
        BUILT_IN_LISTEN_PORT,
        BUILT_IN_API_PORT,
        BUILT_IN_MIN_FREE_SPACE_GB,
        BUILT_IN_PRIORITY,
        BUILT_IN_DOWNLOAD_LIMIT_KIB,
        BUILT_IN_UPLOAD_LIMIT_KIB,
        BUILT_IN_THROUGH_VPN,
        BUILT_IN_SEED_RATIO,
        BUILT_IN_SEED_TIME,
        BUILT_IN_SEED_GOAL_ACTION,
    ]
}

/// `downloads.monitor_interval_minutes`, clamped to a positive integer.
#[must_use]
pub fn monitor_interval_minutes(config: &Config) -> i64 {
    match config.typed(&MONITOR_INTERVAL_MINUTES) {
        Some(Value::Number(n)) if n.as_i64().is_some_and(|v| v > 0) => n.as_i64().unwrap_or(2),
        _ => 2,
    }
}

/// `downloads.release_blacklist_default_ttl_days` (30 when unset/invalid).
#[must_use]
pub fn release_blacklist_default_ttl_days(config: &Config) -> i64 {
    match config.typed(&RELEASE_BLACKLIST_DEFAULT_TTL_DAYS) {
        Some(Value::Number(n)) if n.as_i64().is_some_and(|v| v > 0) => n.as_i64().unwrap_or(30),
        _ => 30,
    }
}

/// `downloads.auto_reject_limit` (3 when unset/invalid).
#[must_use]
pub fn auto_reject_limit(config: &Config) -> i64 {
    match config.typed(&AUTO_REJECT_LIMIT) {
        Some(Value::Number(n)) if n.as_i64().is_some_and(|v| v > 0) => n.as_i64().unwrap_or(3),
        _ => 3,
    }
}

/// `downloads.audio_language` (default `original`).
#[must_use]
pub fn audio_language(config: &Config) -> String {
    config
        .typed(&AUDIO_LANGUAGE)
        .and_then(|v| v.as_str().map(str::to_owned))
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "original".to_owned())
}

/// `downloads.subtitle_language` (default `["en"]`).
#[must_use]
pub fn subtitle_language(config: &Config) -> Vec<String> {
    match config.typed(&SUBTITLE_LANGUAGE) {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .filter(|v| !v.is_empty())
            .collect(),
        _ => vec!["en".to_owned()],
    }
}

/// `built_in_torrent.download_path`: the built-in client's download volume
/// (`BuiltIn.Config.download_path/1`, default `/data/downloads`).
#[must_use]
pub fn built_in_download_path(config: &Config) -> String {
    config
        .typed(&BUILT_IN_DOWNLOAD_PATH)
        .and_then(|v| v.as_str().map(str::to_owned))
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "/data/downloads".to_owned())
}

/// `built_in_torrent.min_free_space_gb` in bytes (decimal GB, `0` when the
/// reserve is unset or non-positive).
#[must_use]
pub fn built_in_min_free_space_bytes(config: &Config) -> u64 {
    match config.typed(&BUILT_IN_MIN_FREE_SPACE_GB) {
        Some(Value::Number(n)) => n
            .as_i64()
            .filter(|gb| *gb > 0)
            .and_then(|gb| u64::try_from(gb).ok())
            .map_or(0, |gb| gb.saturating_mul(1_000_000_000)),
        _ => 0,
    }
}

/// The managed built-in client's display name.
pub const BUILT_IN_NAME: &str = "Built-in";

/// Whether `name` is reserved for the built-in torrent client.
#[must_use]
pub fn reserved_built_in_name(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case(BUILT_IN_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_env_match_elixir() {
        let all = defs();
        assert_eq!(all.len(), 19);
        let find = |key: &str| all.iter().find(|d| d.key == key).expect(key);
        assert_eq!(
            find("downloads.monitor_interval_minutes").env,
            &["DOWNLOAD_MONITOR_INTERVAL_MINUTES"]
        );
        assert_eq!(find("downloads.min_seeders").default, Some("0"));
        assert_eq!(
            find("downloads.release_blacklist_default_ttl_days").default,
            Some("30")
        );
        assert_eq!(find("downloads.auto_reject_limit").default, Some("3"));
        assert_eq!(find("downloads.audio_language").default, Some("original"));
        assert_eq!(
            find("downloads.subtitle_language").env,
            &["DOWNLOAD_SUBTITLE_LANGUAGE", "SUBTITLE_LANGUAGE"]
        );
        assert_eq!(
            find("built_in_torrent.download_path").default,
            Some("/data/downloads")
        );
        assert_eq!(
            find("built_in_torrent.state_path").default,
            Some("/config/rqbit")
        );
        assert_eq!(find("built_in_torrent.listen_port").default, Some("51413"));
        assert_eq!(find("built_in_torrent.api_port").default, Some("3030"));
        assert_eq!(
            find("built_in_torrent.min_free_space_gb").default,
            Some("5")
        );
        assert_eq!(find("built_in_torrent.priority").default, Some("10"));
        assert_eq!(find("built_in_torrent.through_vpn").default, Some("true"));
        assert_eq!(
            find("built_in_torrent.seed_goal_action").default,
            Some("pause")
        );
        assert_eq!(find("built_in_torrent.enabled").default, None);
        for def in &all {
            if let Some(raw) = def.default {
                assert!(
                    def.default_value().is_some(),
                    "{}: default {raw} parses",
                    def.key
                );
            }
        }
    }
}
