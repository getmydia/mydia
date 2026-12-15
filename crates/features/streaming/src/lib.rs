//! The `streaming` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;

use mydia_http::Feature;

/// The `streaming` slice, mounted at `/api/v1/streaming`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct StreamingFeature;

impl Feature for StreamingFeature {
    fn name(&self) -> &'static str {
        "streaming"
    }
}
