//! The `library` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;
mod service;
pub mod settings;

pub use service::{Library, LibraryError};

use mydia_config::SettingDef;
use mydia_http::Feature;

/// The `library` slice, mounted at `/api/v1/library`. No routes yet; `settings()`
/// registers its setting definitions.
#[derive(Debug, Default, Clone, Copy)]
pub struct LibraryFeature;

impl Feature for LibraryFeature {
    fn name(&self) -> &'static str {
        "library"
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }
}
