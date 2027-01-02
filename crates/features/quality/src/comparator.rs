//! Upgrade cutoff & delta comparison (`Mydia.Upgrades.Comparator`) and hard
//! search-result profile limits (`Mydia.Indexers.ProfileLimits`).

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::attrs::{CanonicalAttrs, MediaFileInput, MediaType, from_media_file, from_quality};
use crate::languages::{
    AudioLanguagePolicy, FileLanguages, LanguageComparison, ReleaseLanguages, compare_languages,
    detect_file_languages, none_preferred,
};
use crate::parser::{ParsedQuality, effective_resolution};
use crate::standards::{
    QualityScoreResult, QualityStandards, VALID_RESOLUTIONS, compare_targets, has_target_audio,
    is_below_target, only_exceeds_maximums, replaces_oversized, score_media_file,
};

const BYTES_PER_MB: f64 = 1_048_576.0;

/// Profile fields required by the comparator.
#[derive(Debug, Clone, PartialEq)]
pub struct ComparatorProfile {
    pub upgrades_allowed: bool,
    pub upgrade_until_score: Option<i32>,
    pub min_upgrade_margin: Option<i32>,
    pub quality_standards: Option<QualityStandards>,
}

/// Why an upgrade search runs (`Comparator.upgrade?/6`'s `:reasons`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpgradeReason {
    Quality,
    Language,
}

/// Extended comparator input: audio policy, the candidate's detected release
/// languages, and the search `reasons` (`Comparator.upgrade?/6` options).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeOptions {
    /// The item's audio-language policy, or `None` to skip language ranking.
    pub audio_policy: Option<AudioLanguagePolicy>,
    /// `ReleaseLanguages.detect/2` of the candidate release title, or `None`
    /// when the candidate carries no language evidence.
    pub candidate_languages: Option<ReleaseLanguages>,
    /// Why the search runs; Elixir defaults to `[:quality]`.
    pub reasons: Vec<UpgradeReason>,
}

impl Default for UpgradeOptions {
    fn default() -> Self {
        Self {
            audio_policy: None,
            candidate_languages: None,
            reasons: vec![UpgradeReason::Quality],
        }
    }
}

/// Outcome of comparing a candidate release against an on-disk media file
/// (`Comparator.upgrade?/6`).
///
/// Elixir's `{:ok, %{reason: :language}}` maps to [`Self::LanguageUpgrade`];
/// its error atoms map to [`Self::DropsLanguage`], [`Self::SameLanguage`],
/// [`Self::Unscorable`] and [`Self::BelowMargin`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UpgradeVerdict {
    /// `{:ok, %{reason: :quality, current:, candidate:, delta:}}`.
    Upgrade {
        current: f64,
        candidate: f64,
        delta: f64,
    },
    /// `{:ok, %{reason: :language}}`: the candidate wins on audio language and
    /// the quality margin does not apply.
    LanguageUpgrade,
    /// `{:error, :below_margin}`: the quality delta did not clear the margin.
    BelowMargin {
        current: f64,
        candidate: f64,
        delta: f64,
    },
    /// `{:error, :unscorable}`: the file has not been analyzed or the profile
    /// carries no quality standards.
    Unscorable,
    /// `{:error, :drops_language}`: the candidate ranks worse on audio
    /// language than the current file, whatever the reasons.
    DropsLanguage,
    /// `{:error, :same_language}`: the ranks tie (or cannot be compared) and
    /// `:language` was the only reason for the search.
    SameLanguage,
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
///
/// Two differences from Elixir. A file under the profile's target resolution, or
/// without the sound it works towards, is below the cutoff however well it scores otherwise. And a file that only
/// exceeds the profile's maximums is not: its score of 0 would let any smaller
/// release "upgrade" it, so a 4K file under a 1080p profile would be replaced
/// by a 1080p one.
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
    let (Some(score), Some(standards)) = (
        score_file(file, profile, media_type),
        profile.quality_standards.as_ref(),
    ) else {
        return false;
    };
    let attrs = from_media_file(file, media_type);
    if is_below_target(standards, &attrs) {
        return true;
    }
    !only_exceeds_maximums(standards, &attrs)
        && (score < f64::from(cutoff) || has_target_audio(standards, &attrs) == Some(false))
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

/// Whether an analyzed file should replace the one on disk, `delta` being how
/// much better it scores. Beyond [`clears_margin`], getting closer to what the
/// profile works towards (`QualityStandards::target_resolution` and
/// `target_audio`) is always an upgrade and getting further away never is, or
/// the sweep would keep searching for what this refuses. A file that only
/// exceeds the maximums gives way to nothing but a higher target resolution.
pub fn is_better_file(
    current: &MediaFileInput,
    new: &MediaFileInput,
    delta: f64,
    profile: &ComparatorProfile,
    media_type: MediaType,
) -> bool {
    is_better(
        &from_media_file(current, media_type),
        &from_media_file(new, media_type),
        delta,
        profile,
    )
}

/// Whether `file` rather than `best`, another copy of the same title, is the one
/// to judge the title by: closer to what the profile works towards, then better
/// scored. Files outside a limit all score 0, but one that is only too big needs
/// no replacement, whatever is wrong with its copies.
pub fn is_better_copy(
    best: &MediaFileInput,
    file: &MediaFileInput,
    profile: &ComparatorProfile,
    media_type: MediaType,
) -> bool {
    let (Some(standards), Some(best_score), Some(score)) = (
        profile.quality_standards.as_ref(),
        score_file(best, profile, media_type),
        score_file(file, profile, media_type),
    ) else {
        return false;
    };
    let below = |file| is_below_cutoff(file, profile, media_type);
    compare_targets(
        standards,
        &from_media_file(best, media_type),
        &from_media_file(file, media_type),
    )
    .then(score.total_cmp(&best_score))
    .then_with(|| below(best).cmp(&below(file)))
    .is_gt()
}

fn is_better(
    current: &CanonicalAttrs,
    new: &CanonicalAttrs,
    delta: f64,
    profile: &ComparatorProfile,
) -> bool {
    let Some(standards) = profile.quality_standards.as_ref() else {
        return clears_margin(delta, profile);
    };
    if only_exceeds_maximums(standards, current) {
        return replaces_oversized(standards, current, new);
    }
    match compare_targets(standards, current, new) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => clears_margin(delta, profile),
    }
}

/// Whether a candidate release should replace the file on disk
/// (`Comparator.upgrade?/6`).
///
/// Audio language is judged first, when `options` carry a policy and the
/// candidate's detected languages:
///
/// 1. A candidate ranking strictly better is a language upgrade, and the
///    quality margin does not apply. It counts only when `:language` is among
///    the reasons, and an assumed detection counts only when the file carries
///    none of the preferred languages.
/// 2. A candidate ranking worse is [`UpgradeVerdict::DropsLanguage`] whatever
///    the reasons.
/// 3. Otherwise the ranks tie, or cannot be compared, and the quality
///    comparison decides, but only when `:quality` is among the reasons. A
///    language-only search gets [`UpgradeVerdict::SameLanguage`].
///
/// An assumed detection naming no language at all is ignored outright.
pub fn check_upgrade(
    file: &MediaFileInput,
    candidate: &ParsedQuality,
    size_bytes: Option<u64>,
    profile: &ComparatorProfile,
    media_type: MediaType,
    options: &UpgradeOptions,
) -> UpgradeVerdict {
    match language_verdict(file, options) {
        LanguageComparison::Better => return UpgradeVerdict::LanguageUpgrade,
        LanguageComparison::Worse => return UpgradeVerdict::DropsLanguage,
        LanguageComparison::Equal => {}
    }

    if !options.reasons.contains(&UpgradeReason::Quality) {
        return UpgradeVerdict::SameLanguage;
    }

    let Some(current) = score_file(file, profile, media_type) else {
        return UpgradeVerdict::Unscorable;
    };
    let file_attrs = from_media_file(file, media_type);
    let candidate_attrs = from_quality(candidate, size_bytes, media_type);
    let merged = reconcile(&file_attrs, &candidate_attrs);

    let candidate_score = score_media_file(profile.quality_standards.as_ref(), &merged).score;
    let delta = ((candidate_score - current) * 10.0).round() / 10.0;

    if is_better(&file_attrs, &merged, delta, profile) {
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

fn language_verdict(file: &MediaFileInput, options: &UpgradeOptions) -> LanguageComparison {
    let Some(candidate) = &options.candidate_languages else {
        return LanguageComparison::Equal;
    };
    judge_language(file, candidate, options)
}

fn judge_language(
    file: &MediaFileInput,
    candidate: &ReleaseLanguages,
    options: &UpgradeOptions,
) -> LanguageComparison {
    // An assumed detection naming no language at all is no evidence either way.
    if candidate.assumed && candidate.languages.is_empty() {
        return LanguageComparison::Equal;
    }
    let current = detect_file_languages(file);
    let candidate_languages = FileLanguages::Known(candidate.languages.clone());

    match compare_languages(
        options.audio_policy.as_ref(),
        &current,
        &candidate_languages,
    ) {
        LanguageComparison::Better => {
            if language_win(options, &current, candidate) {
                LanguageComparison::Better
            } else {
                LanguageComparison::Equal
            }
        }
        verdict => verdict,
    }
}

fn language_win(
    options: &UpgradeOptions,
    current: &FileLanguages,
    candidate: &ReleaseLanguages,
) -> bool {
    options.reasons.contains(&UpgradeReason::Language)
        && (!candidate.assumed || none_preferred(options.audio_policy.as_ref(), current))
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
#[expect(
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
