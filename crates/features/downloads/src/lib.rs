//! The `downloads` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;

use mydia_http::Feature;

/// The `downloads` slice, mounted at `/api/v1/downloads`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct DownloadsFeature;

impl Feature for DownloadsFeature {
    fn name(&self) -> &'static str {
        "downloads"
    }
}
