//! The `subtitles` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;
pub mod graphql;

use mydia_http::Feature;

/// The `subtitles` slice, mounted at `/api/v1/subtitles`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct SubtitlesFeature;

impl Feature for SubtitlesFeature {
    fn name(&self) -> &'static str {
        "subtitles"
    }
}
