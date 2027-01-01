//! Settings the `system` slice owns. Defaults are Elixir's readers'
//! (`Mydia.CrashReporter`, `Mydia.Feedback.enabled?/0`,
//! `Mydia.UpdateCheck.enabled?/1`); labels are the Elixir msgids
//! (`AdminSettingsLive.Labels`).

use mydia_config::{SettingDef, SettingKind};

/// A privacy opt-out: the stored row wins over `CRASH_REPORTING_ENABLED`,
/// so the toggle stays editable while the variable is set.
pub const CRASH_REPORTING_ENABLED: SettingDef = SettingDef::new(
    "crash_reporting.enabled",
    "crash_reporting",
    "Share Crashes with Developers",
    SettingKind::Bool,
)
.env(&["CRASH_REPORTING_ENABLED"])
.default("false")
.db_over_env()
.direct_lookup();

pub const FEEDBACK_ENABLED: SettingDef = SettingDef::new(
    "feedback.enabled",
    "feedback",
    "Show Send feedback button",
    SettingKind::Bool,
)
.default("true")
.direct_lookup();

/// `Mydia.UpdateCheck.env_var/0` is `UPDATE_CHECK_ENABLED`; Elixir's page
/// stores "Updates" rows as `general`.
pub const UPDATE_CHECK_ENABLED: SettingDef = SettingDef::new(
    "update_check.enabled",
    "general",
    "Check for updates",
    SettingKind::Bool,
)
.env(&["UPDATE_CHECK_ENABLED"])
.default("true")
.direct_lookup();

/// Install new releases without asking (`crate::self_update`). Off by default:
/// a release can migrate the database, and the version before it may not open
/// the result.
pub const UPDATE_AUTO_INSTALL: SettingDef = SettingDef::new(
    "update_check.auto_install",
    "general",
    "Install updates automatically",
    SettingKind::Bool,
)
.env(&["UPDATE_AUTO_INSTALL"])
.default("false");

/// Native runtime: download missing media tools at boot.
pub const TOOLS_AUTO_PROVISION: SettingDef = SettingDef::new(
    "tools.auto_provision",
    "tools",
    "Download media tools automatically",
    SettingKind::Bool,
)
.env(&["MYDIA_TOOLS_AUTO_PROVISION"])
.default("true");

/// Native runtime: an explicit ffmpeg executable, a stored path.
pub const TOOLS_FFMPEG_PATH: SettingDef = SettingDef::new(
    "tools.ffmpeg_path",
    "tools",
    "FFmpeg path",
    SettingKind::String,
)
.env(&["FFMPEG_PATH"]);

/// Native runtime: an explicit ffprobe executable, a stored path.
pub const TOOLS_FFPROBE_PATH: SettingDef = SettingDef::new(
    "tools.ffprobe_path",
    "tools",
    "FFprobe path",
    SettingKind::String,
)
.env(&["FFPROBE_PATH"]);

/// Native runtime: an explicit fpcalc executable, a stored path.
pub const TOOLS_FPCALC_PATH: SettingDef = SettingDef::new(
    "tools.fpcalc_path",
    "tools",
    "Fpcalc path",
    SettingKind::String,
)
.env(&["FPCALC_PATH"]);

/// The slice's setting definitions, in the Elixir admin page's order.
pub fn defs() -> Vec<SettingDef> {
    vec![
        CRASH_REPORTING_ENABLED,
        FEEDBACK_ENABLED,
        UPDATE_CHECK_ENABLED,
        UPDATE_AUTO_INSTALL,
        TOOLS_AUTO_PROVISION,
        TOOLS_FFMPEG_PATH,
        TOOLS_FFPROBE_PATH,
        TOOLS_FPCALC_PATH,
    ]
}
