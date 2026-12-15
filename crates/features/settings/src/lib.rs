//! The `settings` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;
mod error;
mod library_paths;

pub use error::SettingsError;
pub use library_paths::library_path_exists;

use mydia_http::Feature;

/// The `settings` slice, mounted at `/api/v1/settings`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct SettingsFeature;

impl Feature for SettingsFeature {
    fn name(&self) -> &'static str {
        "settings"
    }
}
