//! The `downloads` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;
pub mod settings;

use mydia_config::SettingDef;
use mydia_http::Feature;

/// The `downloads` slice, mounted at `/api/v1/downloads`. No routes yet; `settings()`
/// registers its setting definitions.
#[derive(Debug, Default, Clone, Copy)]
pub struct DownloadsFeature;

impl Feature for DownloadsFeature {
    fn name(&self) -> &'static str {
        "downloads"
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }
}
