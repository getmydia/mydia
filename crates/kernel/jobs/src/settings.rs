//! The `oban` config section (Elixir `Mydia.Config.Schema.Oban`, read by
//! `Mydia.Jobs.ObanConfig` when Oban starts). The kernel registers these
//! definitions next to `mydia_http::kernel_settings()`.
//!
//! Elixir's admin settings page has no label for these keys and shows the
//! key itself (`Labels.label/1` fallback), so the label is the key.

use std::time::Duration;

use mydia_config::{Config, SettingDef, SettingKind};
use serde_json::Value;

/// `oban.poll_interval`: milliseconds between staging runs (Oban's
/// `stage_interval`), which promote due `scheduled`/`retryable` jobs and
/// wake the queues. Values below 1 keep the default.
pub const POLL_INTERVAL: SettingDef = SettingDef::new(
    "oban.poll_interval",
    "oban",
    "oban.poll_interval",
    SettingKind::Int,
)
.env(&["JOBS_POLL_INTERVAL", "OBAN_POLL_INTERVAL"])
.default("1000");

/// `oban.max_age_days`: the pruner deletes `completed`, `cancelled` and
/// `discarded` jobs older than this. Values below 1 keep the default.
pub const MAX_AGE_DAYS: SettingDef = SettingDef::new(
    "oban.max_age_days",
    "oban",
    "oban.max_age_days",
    SettingKind::Int,
)
.env(&["JOBS_MAX_AGE_DAYS", "OBAN_MAX_AGE_DAYS"])
.default("7");

/// The jobs kernel's setting definitions.
pub fn settings() -> Vec<SettingDef> {
    vec![POLL_INTERVAL, MAX_AGE_DAYS]
}

/// The engine's tunables, read once when it starts (as Elixir reads them
/// once when Oban starts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobsConfig {
    pub poll_interval: Duration,
    pub max_age_days: u32,
}

impl Default for JobsConfig {
    fn default() -> Self {
        JobsConfig {
            poll_interval: Duration::from_secs(1),
            max_age_days: 7,
        }
    }
}

impl JobsConfig {
    /// The effective values: environment, `config_settings`, YAML, then the
    /// defaults. Like `ObanConfig.apply_runtime_config/2`, a value that is
    /// not a positive integer is ignored.
    pub fn from_config(config: &Config) -> Self {
        let defaults = JobsConfig::default();
        let positive = |def: &SettingDef| {
            config
                .typed(def)
                .as_ref()
                .and_then(Value::as_i64)
                .filter(|v| *v > 0)
        };
        JobsConfig {
            poll_interval: positive(&POLL_INTERVAL)
                .and_then(|ms| u64::try_from(ms).ok())
                .map_or(defaults.poll_interval, Duration::from_millis),
            max_age_days: positive(&MAX_AGE_DAYS)
                .and_then(|d| u32::try_from(d).ok())
                .unwrap_or(defaults.max_age_days),
        }
    }
}
