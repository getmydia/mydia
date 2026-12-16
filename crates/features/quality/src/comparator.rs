//! Upgrade cutoff & delta comparison (`Mydia.Upgrades.Comparator`) and hard
//! search-result profile limits (`Mydia.Indexers.ProfileLimits`).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::attrs::{CanonicalAttrs, MediaFileInput, MediaType, from_media_file, from_quality};
use crate::parser::{ParsedQuality, effective_resolution};
use crate::standards::{QualityScoreResult, QualityStandards, VALID_RESOLUTIONS, score_media_file};

const BYTES_PER_MB: f64 = 1_048_576.0;

/// Profile fields required by the comparator.
#[derive(Debug, Clone, PartialEq)]
pub struct ComparatorProfile {
    pub upgrades_allowed: bool,
    pub upgrade_until_score: Option<i32>,
    pub min_upgrade_margin: Option<i32>,
    pub quality_standards: Option<QualityStandards>,
}

/// Outcome of comparing a candidate release against an on-disk media file
/// (`Comparator.upgrade?/6`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UpgradeVerdict {
    Upgrade {
        current: f64,
        candidate: f64,
        delta: f64,
    },
    BelowMargin {
        current: f64,
        candidate: f64,
        delta: f64,
    },
    Unscorable,
}

/// Scores an analyzed file against its profile, returning `None` (`:unscorable`)
/// when the file has not been analyzed or the profile has no standards.
pub fn score_file_with_breakdown(
    file: &MediaFileInput,
    profile: &ComparatorProfile,
    media_type: MediaType,
) -> Option<QualityScoreResult> {
    if !file.analyzed {
        return None;
    }
    let standards = profile.quality_standards.as_ref()?;
    let attrs = from_media_file(file, media_type);
    Some(score_media_file(Some(standards), &attrs))
}

/// Scores an analyzed file against its profile (`Comparator.score_file/3`).
pub fn score_file(
    file: &MediaFileInput,
    profile: &ComparatorProfile,
    media_type: MediaType,
) -> Option<f64> {
    score_file_with_breakdown(file, profile, media_type).map(|r| r.score)
}

/// Whether an analyzed file sits below its profile's upgrade cutoff
/// (`Comparator.below_cutoff?/3`).
pub fn is_below_cutoff(
    file: &MediaFileInput,
    profile: &ComparatorProfile,
    media_type: MediaType,
) -> bool {
    if !profile.upgrades_allowed {
        return false;
    }
    let Some(cutoff) = profile.upgrade_until_score else {
        return false;
    };
    let Some(score) = score_file(file, profile, media_type) else {
        return false;
    };
    score < f64::from(cutoff)
}

/// Whether a score delta counts as a genuine upgrade under `profile`'s margin
/// (`Comparator.clears_margin?/2`). A margin of 0 or `None` means strictly
/// positive improvement (`delta > 0.0`).
pub fn clears_margin(delta: f64, profile: &ComparatorProfile) -> bool {
    match profile.min_upgrade_margin {
        Some(margin) if margin > 0 => delta >= f64::from(margin),
        _ => delta > 0.0,
    }
}

/// Whether a candidate release should replace the file on disk based on quality
/// score comparison (`Comparator.upgrade?/6`).
pub fn check_upgrade(
    file: &MediaFileInput,
    candidate: &ParsedQuality,
    size_bytes: Option<u64>,
    profile: &ComparatorProfile,
    media_type: MediaType,
) -> UpgradeVerdict {
    let Some(current) = score_file(file, profile, media_type) else {
        return UpgradeVerdict::Unscorable;
    };
    let file_attrs = from_media_file(file, media_type);
    let candidate_attrs = from_quality(candidate, size_bytes, media_type);
    let merged = reconcile(&file_attrs, &candidate_attrs);

    let candidate_score = score_media_file(profile.quality_standards.as_ref(), &merged).score;
    let delta = ((candidate_score - current) * 10.0).round() / 10.0;

    if clears_margin(delta, profile) {
        UpgradeVerdict::Upgrade {
            current,
            candidate: candidate_score,
            delta,
        }
    } else {
        UpgradeVerdict::BelowMargin {
            current,
            candidate: candidate_score,
            delta,
        }
    }
}

/// Symmetric neutralization (`Comparator.reconcile/2`):
/// - If the file lacks a dimension (`None`), force the candidate to `None`.
/// - If the candidate lacks a dimension (`None`), inherit the file's value.
fn reconcile(file: &CanonicalAttrs, candidate: &CanonicalAttrs) -> CanonicalAttrs {
    CanonicalAttrs {
        resolution: reconcile_opt(file.resolution.as_ref(), candidate.resolution.as_ref()),
        video_codec: reconcile_opt(file.video_codec.as_ref(), candidate.video_codec.as_ref()),
        audio_codec: reconcile_opt(file.audio_codec.as_ref(), candidate.audio_codec.as_ref()),
        audio_channels: reconcile_opt(
            file.audio_channels.as_ref(),
            candidate.audio_channels.as_ref(),
        ),
        hdr_tokens: reconcile_opt(file.hdr_tokens.as_ref(), candidate.hdr_tokens.as_ref()),
        source: reconcile_opt(file.source.as_ref(), candidate.source.as_ref()),
        file_size_mb: reconcile_opt(file.file_size_mb.as_ref(), candidate.file_size_mb.as_ref()),
        media_type: candidate.media_type,
    }
}

fn reconcile_opt<T: Clone>(file_val: Option<&T>, cand_val: Option<&T>) -> Option<T> {
    match (file_val, cand_val) {
        (None, _) => None,
        (Some(f), None) => Some(f.clone()),
        (Some(_), Some(c)) => Some(c.clone()),
    }
}

/// The first hard profile limit a search result breaks (`ProfileLimits.violation/2`).
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "file sizes in bytes/MB are well within f64 precision for display"
)]
pub fn profile_limit_violation(
    quality: Option<&ParsedQuality>,
    size_bytes: Option<u64>,
    episode_count: Option<u32>,
    is_season_pack: bool,
    standards: &QualityStandards,
    media_type: MediaType,
) -> Option<String> {
    // 1. Excluded sources
    if let (Some(excluded), Some(source)) = (
        standards.excluded_sources.as_deref(),
        quality.and_then(|q| q.source.as_deref()),
    ) && excluded.iter().any(|s| s == source)
    {
        return Some(format!("excluded_source: {source}"));
    }

    // 2. Resolution limits (with assumed 360p fallback when untagged)
    let res = effective_resolution(quality);
    let note = if quality.and_then(|q| q.resolution.as_deref()).is_none() {
        " (assumed, no resolution in title)"
    } else {
        ""
    };
    if let Some(res_idx) = VALID_RESOLUTIONS.iter().position(|r| *r == res) {
        if let Some(min_res) = standards.min_resolution.as_deref()
            && let Some(floor_idx) = VALID_RESOLUTIONS.iter().position(|r| *r == min_res)
            && res_idx < floor_idx
        {
            return Some(format!("resolution_below_minimum: {res}{note} < {min_res}"));
        }
        if let Some(max_res) = standards.max_resolution.as_deref()
            && let Some(ceil_idx) = VALID_RESOLUTIONS.iter().position(|r| *r == max_res)
            && res_idx > ceil_idx
        {
            return Some(format!("resolution_above_maximum: {res}{note} > {max_res}"));
        }
    }

    // 3. HDR requirement
    if standards.require_hdr == Some(true) && !quality.is_some_and(ParsedQuality::has_hdr) {
        return Some("hdr_required: no HDR in title".to_owned());
    }

    // 4. Size limits
    if let Some(raw_size) = size_bytes
        && raw_size > 0
    {
        let (effective_size, per_episode) = match episode_count {
            Some(count) if count > 1 && is_season_pack => {
                (raw_size / u64::from(count), " per episode")
            }
            _ => (raw_size, ""),
        };
        let size_mb = (effective_size as f64) / BYTES_PER_MB;
        let (min_mb, max_mb) = standards.size_bounds(media_type);
        if let Some(min) = min_mb
            && size_mb < (min as f64)
        {
            return Some(format!(
                "size_below_minimum: {} MB{per_episode} < {min} MB",
                size_mb.round() as i64
            ));
        }
        if let Some(max) = max_mb
            && size_mb > (max as f64)
        {
            return Some(format!(
                "size_above_maximum: {} MB{per_episode} > {max} MB",
                size_mb.round() as i64
            ));
        }
    }

    None
}
