//! The `plugins` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;

use mydia_http::Feature;

/// The `plugins` slice, mounted at `/api/v1/plugins`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct PluginsFeature;

impl Feature for PluginsFeature {
    fn name(&self) -> &'static str {
        "plugins"
    }
}
