//! The `metadata` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;

use mydia_http::Feature;

/// The `metadata` slice, mounted at `/api/v1/metadata`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct MetadataFeature;

impl Feature for MetadataFeature {
    fn name(&self) -> &'static str {
        "metadata"
    }
}
