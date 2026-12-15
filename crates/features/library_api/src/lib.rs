//! The `library_api` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;

use mydia_http::Feature;

/// The `library_api` slice, mounted at `/api/v1/library-api`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct LibraryApiFeature;

impl Feature for LibraryApiFeature {
    fn name(&self) -> &'static str {
        "library-api"
    }
}
