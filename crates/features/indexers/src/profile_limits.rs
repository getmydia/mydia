//! Quality-profile hard limits applied to search results
//! (`Mydia.Indexers.ProfileLimits`).
//!
//! Limits remove releases unless the caller passes `apply_profile_limits:
//! false` (manual search); `violation/2` still reports the reason for display.

use mydia_quality::sources;
use mydia_quality::standards::VALID_RESOLUTIONS;
use mydia_quality::{ParsedQuality, QualityStandards, effective_resolution, parse_release_quality};

use crate::model::SearchResult;
use crate::ranking::RankingOptions;
use crate::release_identity;

const BYTES_PER_MB: f64 = 1_048_576.0;

/// `ProfileLimits.enforced?/1`: whether limits remove releases for this pass.
pub fn enforced(opts: &RankingOptions) -> bool {
    opts.apply_profile_limits
}

/// `ProfileLimits.per_episode_sized/2`: a season pack's size divided by
/// `episode_count`, so it is judged against per-episode bounds.
pub fn per_episode_sized(result: &SearchResult, episode_count: Option<u32>) -> SearchResult {
    let Some(count) = episode_count.filter(|count| *count > 1) else {
        return result.clone();
    };
    if result.size <= 0 || !release_identity::is_season_pack(&result.title) {
        return result.clone();
    }
    let mut sized = result.clone();
    sized.size /= i64::from(count);
    sized
}

/// `ProfileLimits.reject/2`.
pub fn reject(results: Vec<SearchResult>, opts: &RankingOptions) -> Vec<SearchResult> {
    if !enforced(opts) {
        return results;
    }
    results
        .into_iter()
        .filter(|result| {
            if let Some(reason) = violation(result, opts) {
                tracing::info!(
                    title = %result.title,
                    reason = %reason,
                    "[ReleaseRanker] Filtered out"
                );
                false
            } else {
                true
            }
        })
        .collect()
}

/// `ProfileLimits.violation/2`: the first hard limit `result` breaks, as a
/// `"<reason>: <detail>"` string, ignoring `apply_profile_limits`.
pub fn violation(result: &SearchResult, opts: &RankingOptions) -> Option<String> {
    let standards = standards(opts);
    source_limit(result, standards)
        .or_else(|| resolution_limit(result, standards))
        .or_else(|| hdr_limit(result, standards))
        .or_else(|| size_limit(result, opts))
}

fn standards(opts: &RankingOptions) -> Option<&QualityStandards> {
    opts.quality_profile
        .as_ref()
        .and_then(|profile| profile.quality_standards.as_ref())
}

fn source_limit(result: &SearchResult, standards: Option<&QualityStandards>) -> Option<String> {
    let excluded = standards?.excluded_sources.as_deref()?;
    if excluded.is_empty() {
        return None;
    }
    let source = match &result.quality {
        Some(quality) => quality
            .source
            .as_deref()
            .filter(|source| !source.is_empty())
            .map(str::to_owned),
        None => sources::detect(&result.title),
    }?;
    excluded
        .iter()
        .any(|candidate| candidate == &source)
        .then(|| format!("excluded_source: {source}"))
}

fn resolution_limit(result: &SearchResult, standards: Option<&QualityStandards>) -> Option<String> {
    let standards = standards?;
    let resolution = effective_resolution(result.quality.as_ref());
    let index = VALID_RESOLUTIONS
        .iter()
        .position(|candidate| *candidate == resolution)?;
    let floor_index = standards
        .min_resolution
        .as_deref()
        .and_then(|bound| VALID_RESOLUTIONS.iter().position(|r| *r == bound));
    let ceiling_index = standards
        .max_resolution
        .as_deref()
        .and_then(|bound| VALID_RESOLUTIONS.iter().position(|r| *r == bound));
    let note = if result
        .quality
        .as_ref()
        .and_then(|quality| quality.resolution.as_deref())
        .is_none()
    {
        " (assumed, no resolution in title)"
    } else {
        ""
    };
    if let Some(floor) = floor_index
        && index < floor
    {
        return Some(format!(
            "resolution_below_minimum: {resolution}{note} < {}",
            VALID_RESOLUTIONS[floor]
        ));
    }
    if let Some(ceiling) = ceiling_index
        && index > ceiling
    {
        return Some(format!(
            "resolution_above_maximum: {resolution}{note} > {}",
            VALID_RESOLUTIONS[ceiling]
        ));
    }
    None
}

fn hdr_limit(result: &SearchResult, standards: Option<&QualityStandards>) -> Option<String> {
    let standards = standards?;
    if standards.require_hdr == Some(true)
        && !result.quality.as_ref().is_some_and(ParsedQuality::has_hdr)
    {
        return Some("hdr_required: no HDR in title".to_owned());
    }
    None
}

fn size_limit(result: &SearchResult, opts: &RankingOptions) -> Option<String> {
    let sized = per_episode_sized(result, opts.episode_count);
    if sized.size <= 0 {
        return None;
    }
    let (min_mb, max_mb) = match opts.size_range {
        Some(range) => range,
        None => standards(opts)
            .map(|standards| standards.size_bounds(opts.media_type))
            .unwrap_or((None, None)),
    };
    if min_mb.is_none() && max_mb.is_none() {
        return None;
    }
    #[allow(
        clippy::cast_precision_loss,
        reason = "byte sizes of media releases are well within f64 precision"
    )]
    let size_mb = sized.size as f64 / BYTES_PER_MB;
    let per_episode = if sized.size == result.size {
        ""
    } else {
        " per episode"
    };
    if let Some(min) = min_mb
        && size_mb < min as f64
    {
        return Some(format!(
            "size_below_minimum: {} MB{per_episode} < {min} MB",
            size_mb.round() as i64
        ));
    }
    if let Some(max) = max_mb
        && size_mb > max as f64
    {
        return Some(format!(
            "size_above_maximum: {} MB{per_episode} > {max} MB",
            size_mb.round() as i64
        ));
    }
    None
}

/// `ProfileLimits.source_limit` when the caller passes a title-only result
/// with no parsed quality: the same fallback the Elixir `result_source` uses.
#[allow(dead_code, reason = "kept with the module's public limit helpers")]
pub fn detect_source(result: &SearchResult) -> Option<String> {
    match &result.quality {
        Some(quality) => quality.source.clone(),
        None => parse_release_quality(&result.title).source,
    }
}
