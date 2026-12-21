//! Settings the `collections` slice owns: the `smart_space` section of
//! Elixir's `Mydia.Config.Schema` (defaults from `Schema.SmartSpace`, env
//! names from `Env.SmartSpaceEnv`, labels from the Smart Space card of
//! Admin Settings). Rows are stored with the `general` category, as Elixir
//! does.

use mydia_config::{SettingDef, SettingKind};

/// `SmartSpace.units/0`.
pub const UNITS: &[&str] = &["season", "episode"];
/// `SmartSpace.watched_by_values/0`.
pub const WATCHED_BY: &[&str] = &["all_started", "any", "selected"];

pub const ENABLED: SettingDef = SettingDef::new(
    "smart_space.enabled",
    "general",
    "Clean up watched TV",
    SettingKind::StrictBool,
)
.env(&["SMART_SPACE_ENABLED"])
.default("false");

pub const UNIT: SettingDef = SettingDef::new(
    "smart_space.unit",
    "general",
    "What to clean up",
    SettingKind::CaseFoldingSelect(UNITS),
)
.env(&["SMART_SPACE_UNIT"])
.default("season");

pub const GRACE_DAYS: SettingDef = SettingDef::new(
    "smart_space.grace_days",
    "general",
    "Grace period (days)",
    SettingKind::Int,
)
.env(&["SMART_SPACE_GRACE_DAYS"])
.default("7");

pub const WATCHED_BY_SETTING: SettingDef = SettingDef::new(
    "smart_space.watched_by",
    "general",
    "Who has to have watched it",
    SettingKind::CaseFoldingSelect(WATCHED_BY),
)
.env(&["SMART_SPACE_WATCHED_BY"])
.default("all_started");

pub const SELECTED_USERS: SettingDef = SettingDef::new(
    "smart_space.selected_users",
    "general",
    "Selected people",
    SettingKind::List,
)
.env(&["SMART_SPACE_SELECTED_USERS"])
.default("");

/// The slice's setting definitions, in the Smart Space card's order.
pub fn defs() -> Vec<SettingDef> {
    vec![
        ENABLED,
        UNIT,
        GRACE_DAYS,
        WATCHED_BY_SETTING,
        SELECTED_USERS,
    ]
}
