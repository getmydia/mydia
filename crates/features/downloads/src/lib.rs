//! The `downloads` feature slice. See `AGENTS.md` for what it owns.

mod activity;
pub mod entities;
pub mod settings;

pub use activity::{DownloadsActivity, Occupied};

use std::sync::Arc;

use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{Feature, ProvideCtx};
use mydia_library::hooks::DownloadActivity;

/// The `downloads` slice, mounted at `/api/v1/downloads`. No routes yet;
/// `settings()` registers its setting definitions and `provide()` the
/// library's [`DownloadActivity`] hook.
#[derive(Debug, Default, Clone, Copy)]
pub struct DownloadsFeature;

impl Feature for DownloadsFeature {
    fn name(&self) -> &'static str {
        "downloads"
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let activity: Arc<dyn DownloadActivity> = Arc::new(DownloadsActivity::new(ctx.db.clone()));
        services.insert(activity)
    }
}
