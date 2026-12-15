//! Settings the `streaming` slice owns. Labels are the Elixir msgids
//! (`AdminSettingsLive.Labels`).

use mydia_config::{SettingDef, SettingKind};

/// Ceiling on a transcode's output height; unset (Elixir's default) means
/// none.
pub const MAX_TRANSCODE_HEIGHT: SettingDef = SettingDef::new(
    "streaming.max_transcode_height",
    "streaming",
    "Max Transcode Height",
    SettingKind::Int,
)
.env(&["MAX_TRANSCODE_HEIGHT"])
.placeholder("no limit");

/// The slice's setting definitions.
pub fn defs() -> Vec<SettingDef> {
    vec![MAX_TRANSCODE_HEIGHT]
}
