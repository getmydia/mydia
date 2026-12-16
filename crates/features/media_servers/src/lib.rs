//! The `media_servers` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;
pub mod error;

use mydia_http::Feature;

/// The `media_servers` slice, mounted at `/api/v1/media-servers`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MediaServersFeature;

impl Feature for MediaServersFeature {
    fn name(&self) -> &'static str {
        "media-servers"
    }
}
