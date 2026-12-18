//! Settings the `library` slice owns. Defaults are Elixir's
//! (`Mydia.Config.Schema` `media` embed; `DatabaseHealthCheck` for
//! `library.*`); labels are the Elixir msgids (`AdminSettingsLive.Labels`).

use mydia_config::{SettingDef, SettingKind};

/// `MediaChangeset.minimum_availability_levels/0`, in order
/// (`MinimumAvailabilityLabels.options/0`).
pub const MINIMUM_AVAILABILITY_LEVELS: &[&str] = &["announced", "in_cinemas", "released"];

/// `Mydia.Config.Schema.season_monitoring_values/0`, in order.
pub const SEASON_MONITORING_VALUES: &[&str] = &["all", "first", "future", "none"];

pub const MOVIES_PATH: SettingDef = SettingDef::new(
    "media.movies_path",
    "media",
    "Movies Path",
    SettingKind::String,
)
.env(&["MOVIES_PATH"]);

pub const TV_PATH: SettingDef =
    SettingDef::new("media.tv_path", "media", "TV Path", SettingKind::String).env(&["TV_PATH"]);

pub const MOVIES_AUTO_ORGANIZE: SettingDef = SettingDef::new(
    "media.movies_auto_organize",
    "media",
    "Movies Auto-Organize",
    SettingKind::Bool,
)
.env(&["MOVIES_AUTO_ORGANIZE"])
.default("false")
.unconsumed("the runtime movies library path is built with auto_organize false (settings::library_paths); Elixir's RuntimeConfig uses this flag");

pub const TV_AUTO_ORGANIZE: SettingDef = SettingDef::new(
    "media.tv_auto_organize",
    "media",
    "TV Auto-Organize",
    SettingKind::Bool,
)
.env(&["TV_AUTO_ORGANIZE"])
.default("false")
.unconsumed("the runtime TV library path is built with auto_organize false (settings::library_paths); Elixir's RuntimeConfig uses this flag");

pub const AUTO_SEARCH_ON_ADD: SettingDef = SettingDef::new(
    "media.auto_search_on_add",
    "media",
    "Auto Search on Add",
    SettingKind::Bool,
)
.env(&["AUTO_SEARCH_ON_ADD"])
.default("true")
.unconsumed(
    "Mydia.Media.AddDefaults is not ported: no add path resolves search-on-add from this setting",
);

pub const MINIMUM_AVAILABILITY: SettingDef = SettingDef::new(
    "media.minimum_availability",
    "media",
    "Minimum Availability (automatic movie search)",
    SettingKind::Select(MINIMUM_AVAILABILITY_LEVELS),
)
.env(&["MINIMUM_AVAILABILITY"])
.default("released");

pub const DEFAULT_SEASON_MONITORING: SettingDef = SettingDef::new(
    "media.default_season_monitoring",
    "media",
    "Default Season Monitoring",
    SettingKind::Select(SEASON_MONITORING_VALUES),
)
.env(&["DEFAULT_SEASON_MONITORING"])
.default("all")
.unconsumed("Mydia.Media.AddDefaults is not ported: no add path resolves season monitoring from this setting");

pub const MONITOR_BY_DEFAULT: SettingDef = SettingDef::new(
    "media.monitor_by_default",
    "media",
    "Monitor by Default",
    SettingKind::Bool,
)
.env(&["MONITOR_BY_DEFAULT"])
.default("true")
.unconsumed(
    "Mydia.Media.AddDefaults is not ported: no add path resolves monitored from this setting",
);

pub const SEASON_REFRESH_THRESHOLD_HOURS: SettingDef = SettingDef::new(
    "media.season_refresh_threshold_hours",
    "media",
    "Season Refresh Threshold (hours)",
    SettingKind::Int,
)
.default("24");

pub const COMPLETED_SHOW_REFRESH_THRESHOLD_HOURS: SettingDef = SettingDef::new(
    "media.completed_show_refresh_threshold_hours",
    "media",
    "Completed Show Refresh Threshold (hours)",
    SettingKind::Int,
)
.default("168");

// Stored as `general`: Elixir's page maps "Library" to a `:library` category
// that `ConfigSetting`'s `Ecto.Enum` does not have, and Elixir cannot load a
// row carrying it.
pub const AUTO_REPAIR_ENABLED: SettingDef = SettingDef::new(
    "library.auto_repair_enabled",
    "general",
    "Auto-Repair Database Issues",
    SettingKind::Bool,
)
.env(&["DATABASE_AUTO_REPAIR"])
.default("true")
.direct_lookup()
.unconsumed("Mydia.Library.DatabaseHealthCheck (startup auto-repair) is not ported");

pub const AUTO_REPAIR_THRESHOLD: SettingDef = SettingDef::new(
    "library.auto_repair_threshold",
    "general",
    "Auto-Repair Threshold",
    SettingKind::Int,
)
.env(&["DATABASE_AUTO_REPAIR_THRESHOLD"])
.default("10")
.direct_lookup()
.unconsumed("Mydia.Library.DatabaseHealthCheck (startup auto-repair) is not ported");

/// Days a trashed file is kept before `TrashCleanup` purges it. Elixir has
/// no form control or label for it; the label here is new.
pub const TRASH_RETENTION_DAYS: SettingDef = SettingDef::new(
    "media.trash_retention_days",
    "media",
    "Trash Retention (days)",
    SettingKind::Int,
)
.env(&["TRASH_RETENTION_DAYS"])
.default("30");

/// The slice's setting definitions, in the Elixir admin page's order.
pub fn defs() -> Vec<SettingDef> {
    vec![
        MOVIES_PATH,
        TV_PATH,
        MOVIES_AUTO_ORGANIZE,
        TV_AUTO_ORGANIZE,
        AUTO_SEARCH_ON_ADD,
        MINIMUM_AVAILABILITY,
        DEFAULT_SEASON_MONITORING,
        MONITOR_BY_DEFAULT,
        SEASON_REFRESH_THRESHOLD_HOURS,
        COMPLETED_SHOW_REFRESH_THRESHOLD_HOURS,
        AUTO_REPAIR_ENABLED,
        AUTO_REPAIR_THRESHOLD,
        TRASH_RETENTION_DAYS,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defs_match_elixir_schema_and_env() {
        let all = defs();
        assert_eq!(all.len(), 13);
        let find = |key: &str| all.iter().find(|d| d.key == key);

        let auto_search = find("media.auto_search_on_add").expect("auto_search_on_add");
        assert_eq!(auto_search.category, "media");
        assert_eq!(auto_search.kind, SettingKind::Bool);
        assert_eq!(auto_search.env, &["AUTO_SEARCH_ON_ADD"]);
        assert_eq!(auto_search.default, Some("true"));
        assert!(!auto_search.direct_lookup);

        let monitor_default = find("media.monitor_by_default").expect("monitor_by_default");
        assert_eq!(monitor_default.category, "media");
        assert_eq!(monitor_default.kind, SettingKind::Bool);
        assert_eq!(monitor_default.env, &["MONITOR_BY_DEFAULT"]);
        assert_eq!(monitor_default.default, Some("true"));
        assert!(!monitor_default.direct_lookup);

        let season_mon =
            find("media.default_season_monitoring").expect("default_season_monitoring");
        assert_eq!(season_mon.category, "media");
        assert_eq!(
            season_mon.kind,
            SettingKind::Select(&["all", "first", "future", "none"])
        );
        assert_eq!(season_mon.env, &["DEFAULT_SEASON_MONITORING"]);
        assert_eq!(season_mon.default, Some("all"));
        assert!(!season_mon.direct_lookup);

        let movies_org = find("media.movies_auto_organize").expect("movies_auto_organize");
        assert_eq!(movies_org.category, "media");
        assert_eq!(movies_org.kind, SettingKind::Bool);
        assert_eq!(movies_org.env, &["MOVIES_AUTO_ORGANIZE"]);
        assert_eq!(movies_org.default, Some("false"));
        assert!(!movies_org.direct_lookup);

        let tv_org = find("media.tv_auto_organize").expect("tv_auto_organize");
        assert_eq!(tv_org.category, "media");
        assert_eq!(tv_org.kind, SettingKind::Bool);
        assert_eq!(tv_org.env, &["TV_AUTO_ORGANIZE"]);
        assert_eq!(tv_org.default, Some("false"));
        assert!(!tv_org.direct_lookup);

        let season_refresh =
            find("media.season_refresh_threshold_hours").expect("season_refresh_threshold_hours");
        assert_eq!(season_refresh.category, "media");
        assert_eq!(season_refresh.kind, SettingKind::Int);
        assert!(season_refresh.env.is_empty());
        assert_eq!(season_refresh.default, Some("24"));
        assert!(!season_refresh.direct_lookup);

        let completed_refresh = find("media.completed_show_refresh_threshold_hours")
            .expect("completed_show_refresh_threshold_hours");
        assert_eq!(completed_refresh.category, "media");
        assert_eq!(completed_refresh.kind, SettingKind::Int);
        assert!(completed_refresh.env.is_empty());
        assert_eq!(completed_refresh.default, Some("168"));
        assert!(!completed_refresh.direct_lookup);

        let movies_path = find("media.movies_path").expect("movies_path");
        assert_eq!(movies_path.category, "media");
        assert_eq!(movies_path.label, "Movies Path");
        assert_eq!(movies_path.kind, SettingKind::String);
        assert_eq!(movies_path.env, &["MOVIES_PATH"]);
        assert_eq!(movies_path.default, None);
        assert!(!movies_path.direct_lookup);

        let tv_path = find("media.tv_path").expect("tv_path");
        assert_eq!(tv_path.category, "media");
        assert_eq!(tv_path.label, "TV Path");
        assert_eq!(tv_path.kind, SettingKind::String);
        assert_eq!(tv_path.env, &["TV_PATH"]);
        assert_eq!(tv_path.default, None);
        assert!(!tv_path.direct_lookup);

        let min_availability = find("media.minimum_availability").expect("minimum_availability");
        assert_eq!(min_availability.category, "media");
        assert_eq!(
            min_availability.label,
            "Minimum Availability (automatic movie search)"
        );
        assert_eq!(
            min_availability.kind,
            SettingKind::Select(&["announced", "in_cinemas", "released"])
        );
        assert_eq!(min_availability.env, &["MINIMUM_AVAILABILITY"]);
        assert_eq!(min_availability.default, Some("released"));
        assert!(!min_availability.direct_lookup);
    }
}
