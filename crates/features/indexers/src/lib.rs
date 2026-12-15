//! The `indexers` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;

use mydia_http::Feature;

/// The `indexers` slice, mounted at `/api/v1/indexers`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct IndexersFeature;

impl Feature for IndexersFeature {
    fn name(&self) -> &'static str {
        "indexers"
    }
}
