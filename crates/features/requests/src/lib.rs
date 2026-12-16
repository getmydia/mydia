//! The `requests` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;
mod error;
pub mod service;

use mydia_http::Feature;

/// The `requests` slice, mounted at `/api/v1/requests`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct RequestsFeature;

impl Feature for RequestsFeature {
    fn name(&self) -> &'static str {
        "requests"
    }
}
