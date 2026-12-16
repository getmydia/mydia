//! The `collections` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;
pub mod graphql;

use mydia_http::Feature;

/// The `collections` slice, mounted at `/api/v1/collections`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct CollectionsFeature;

impl Feature for CollectionsFeature {
    fn name(&self) -> &'static str {
        "collections"
    }
}
