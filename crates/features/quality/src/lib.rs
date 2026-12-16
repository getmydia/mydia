//! The `quality` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;
pub mod profiles;

use mydia_http::Feature;

/// The `quality` slice, mounted at `/api/v1/quality`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct QualityFeature;

impl Feature for QualityFeature {
    fn name(&self) -> &'static str {
        "quality"
    }
}
