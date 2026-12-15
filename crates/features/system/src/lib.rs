//! The `system` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;

use mydia_http::Feature;

/// The `system` slice, mounted at `/api/v1/system`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemFeature;

impl Feature for SystemFeature {
    fn name(&self) -> &'static str {
        "system"
    }
}
