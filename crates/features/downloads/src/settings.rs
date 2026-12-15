//! Settings the `downloads` slice owns. Defaults are Elixir's
//! (`Mydia.Config.Schema` `downloads` embed); labels are the Elixir msgids
//! (`AdminSettingsLive.Labels`).

use mydia_config::{SettingDef, SettingKind};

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

/// The slice's setting definitions, in the Elixir admin page's order.
pub fn defs() -> Vec<SettingDef> {
    vec![MONITOR_INTERVAL_MINUTES, MIN_SEEDERS]
}
