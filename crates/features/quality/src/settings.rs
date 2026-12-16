//! Settings the `quality` slice owns.

use mydia_config::{SettingDef, SettingKind};

/// `media.default_quality_profile_id`: the UUID of the quality profile used
/// when adding new media items (`Mydia.Settings.QualityProfiles`).
///
/// Registered with `.direct_lookup()` so legacy `/api/v1/config` reports no
/// runtime value for it, matching Elixir's `Schema.Paths` `@direct_keys`.
pub const DEFAULT_QUALITY_PROFILE_ID: SettingDef = SettingDef::new(
    "media.default_quality_profile_id",
    "media",
    "Default Quality Profile",
    SettingKind::String,
)
.direct_lookup();

/// The slice's setting definitions.
pub fn defs() -> Vec<SettingDef> {
    vec![DEFAULT_QUALITY_PROFILE_ID]
}
