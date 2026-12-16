//! Release-source vocabulary: every source label the release parser emits,
//! which of them are cam-tier, and `detect` for callers that only want the
//! source of a release or file name (`Mydia.Quality.Sources`).

use crate::parser::parse_release_quality;

/// Release types that are camcorder or pre-release captures rather than clean
/// digital sources.
pub const CAM_TIER: &[&str] = &["CAM", "Telesync", "Telecine", "Screener", "Workprint"];

/// Every source label `detect` can return, in display order (good sources
/// first, roughly best to worst, then cam-tier ones).
pub const ALL_SOURCES: &[&str] = &[
    "REMUX",
    "BluRay",
    "WEB-DL",
    "WEBRip",
    "HDTV",
    "SDTV",
    "DVDRip",
    "Screener",
    "DVD",
    "Telecine",
    "Telesync",
    "CAM",
    "Workprint",
    "PDTV",
];

/// Source names a quality profile may list under `preferred_sources`, in display
/// order (`QualityProfile.valid_sources/0`).
pub const VALID_PROFILE_SOURCES: &[&str] = &[
    "BluRay", "REMUX", "WEB-DL", "WEBRip", "HDTV", "SDTV", "DVD", "DVDRip",
];

/// Returns the cam-tier source labels.
pub const fn cam_tier() -> &'static [&'static str] {
    CAM_TIER
}

/// Returns `true` when `source` is one of the cam-tier labels.
pub fn is_cam_tier(source: Option<&str>) -> bool {
    source.is_some_and(|s| CAM_TIER.contains(&s))
}

/// Returns every source label in display order.
pub const fn all() -> &'static [&'static str] {
    ALL_SOURCES
}

/// Detects the source of a release name or filename, or `None` when no source
/// token is found. Uses the same parser as `parse_release_quality` so the two
/// can never disagree.
pub fn detect(title: &str) -> Option<String> {
    parse_release_quality(title).source
}
