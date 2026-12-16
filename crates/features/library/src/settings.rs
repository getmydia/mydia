//! Settings the `library` slice owns. Defaults are Elixir's
//! (`Mydia.Config.Schema` `media` embed; `DatabaseHealthCheck` for
//! `library.*`); labels are the Elixir msgids (`AdminSettingsLive.Labels`).

use mydia_config::{SettingDef, SettingKind};

/// `MediaChangeset.minimum_availability_levels/0`, in order
/// (`MinimumAvailabilityLabels.options/0`).
pub const MINIMUM_AVAILABILITY_LEVELS: &[&str] = &["announced", "in_cinemas", "released"];

pub const MOVIES_PATH: SettingDef = SettingDef::new(
    "media.movies_path",
    "media",
    "Movies Path",
    SettingKind::String,
)
.env(&["MOVIES_PATH"]);

pub const TV_PATH: SettingDef =
    SettingDef::new("media.tv_path", "media", "TV Path", SettingKind::String).env(&["TV_PATH"]);

pub const MINIMUM_AVAILABILITY: SettingDef = SettingDef::new(
    "media.minimum_availability",
    "media",
    "Minimum Availability (automatic movie search)",
    SettingKind::Select(MINIMUM_AVAILABILITY_LEVELS),
)
.env(&["MINIMUM_AVAILABILITY"])
.default("released");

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
.direct_lookup();

pub const AUTO_REPAIR_THRESHOLD: SettingDef = SettingDef::new(
    "library.auto_repair_threshold",
    "general",
    "Auto-Repair Threshold",
    SettingKind::Int,
)
.env(&["DATABASE_AUTO_REPAIR_THRESHOLD"])
.default("10")
.direct_lookup();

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
        MINIMUM_AVAILABILITY,
        AUTO_REPAIR_ENABLED,
        AUTO_REPAIR_THRESHOLD,
        TRASH_RETENTION_DAYS,
    ]
}
