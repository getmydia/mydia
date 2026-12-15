//! The `system` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;
pub mod settings;

use mydia_config::SettingDef;
use mydia_http::Feature;

/// The `system` slice, mounted at `/api/v1/system`. No routes yet; `settings()`
/// registers its setting definitions.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemFeature;

impl Feature for SystemFeature {
    fn name(&self) -> &'static str {
        "system"
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }
}
