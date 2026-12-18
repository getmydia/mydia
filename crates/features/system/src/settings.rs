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
.direct_lookup()
.unconsumed("the crash reporter (Mydia.CrashReporter) is not ported");

pub const FEEDBACK_ENABLED: SettingDef = SettingDef::new(
    "feedback.enabled",
    "feedback",
    "Show Send feedback button",
    SettingKind::Bool,
)
.default("true")
.direct_lookup()
.unconsumed("the feedback sender (Mydia.Feedback) is not ported");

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

/// The slice's setting definitions, in the Elixir admin page's order.
pub fn defs() -> Vec<SettingDef> {
    vec![
        CRASH_REPORTING_ENABLED,
        FEEDBACK_ENABLED,
        UPDATE_CHECK_ENABLED,
    ]
}
