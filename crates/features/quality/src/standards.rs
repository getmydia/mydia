//! Quality standards schema, legacy-source folding, validation, and scoring
//! (`Mydia.Settings.QualityProfile` + `LegacySources` + `FreeleechPreference`).

use std::cmp::Ordering;
use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::attrs::{CanonicalAttrs, MediaType, VALID_HDR_FORMATS, canonical_video_codec};
use crate::error::QualityError;
use crate::sources::{CAM_TIER, VALID_PROFILE_SOURCES};

/// Valid video codecs accepted in `quality_standards.preferred_video_codecs`.
pub const VALID_VIDEO_CODECS: &[&str] = &[
    "h264", "h265", "hevc", "x264", "x265", "av1", "vc1", "mpeg2", "xvid", "divx",
];

/// Valid audio codecs accepted in `quality_standards.preferred_audio_codecs`.
pub const VALID_AUDIO_CODECS: &[&str] = &[
    "aac", "ac3", "eac3", "dts", "dts-hd", "truehd", "atmos", "flac", "mp3", "opus",
];

/// Valid audio channels accepted in `quality_standards.preferred_audio_channels`.
pub const VALID_AUDIO_CHANNELS: &[&str] =
    &["1.0", "2.0", "2.1", "5.1", "6.1", "7.1", "7.1.2", "7.1.4"];

/// Canonical resolution vocabulary ordered ascending from lowest to highest quality.
pub const VALID_RESOLUTIONS: &[&str] = &["360p", "480p", "576p", "720p", "1080p", "2160p", "4320p"];

/// Allowed values for `quality_standards.freeleech_preference`.
pub const FREELEECH_VALUES: &[&str] = &["ignore", "prefer"];

/// Per-profile quality standards stored as JSON in `quality_profiles.quality_standards`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct QualityStandards {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_video_codecs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_audio_codecs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_audio_channels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_resolutions: Option<Vec<String>>,
    /// The resolution upgrades work towards. An allowed resolution below it
    /// scores nothing, so the gap outweighs source, sound or HDR: a 1080p
    /// Blu-ray still makes way for a 2160p web release. A file below it is
    /// always below the upgrade cutoff. Unset, a resolution
    /// that is allowed but not preferred only scores a little lower.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_resolution: Option<String>,
    /// Whether upgrades also work towards the preferred sound: the preferred
    /// audio codecs, or the preferred channels when no codec is. Otherwise a
    /// good source and codec could make up for a stereo track.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub target_audio: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_sources: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded_sources: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub movie_min_size_mb: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub movie_max_size_mb: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_min_size_mb: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_max_size_mb: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr_formats: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_hdr: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_ratio: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeleech_preference: Option<String>,
}

impl QualityStandards {
    /// Folds legacy source names (`BDRip`, `BRRip`) into `BluRay` for
    /// preferences and drops them from exclusions (`LegacySources.fold/1`).
    pub fn fold_legacy_sources(&mut self) {
        if let Some(sources) = &mut self.preferred_sources {
            let mut seen = HashSet::new();
            let mut folded = Vec::with_capacity(sources.len());
            for s in sources.drain(..) {
                let mapped = match s.as_str() {
                    "BDRip" | "BRRip" => "BluRay".to_owned(),
                    _ => s,
                };
                if seen.insert(mapped.clone()) {
                    folded.push(mapped);
                }
            }
            *sources = folded;
        }
        if let Some(excluded) = &mut self.excluded_sources {
            excluded.retain(|s| !matches!(s.as_str(), "BDRip" | "BRRip"));
        }
    }

    /// Validates all fields of `quality_standards` (`QualityProfile.validate_quality_standards/1`
    /// and `validate_preferred_resolutions_present/1`).
    pub fn validate(&self) -> Result<(), QualityError> {
        validate_list(
            self.preferred_video_codecs.as_deref(),
            VALID_VIDEO_CODECS,
            "contains invalid video codecs",
            "Valid codecs",
        )?;
        validate_list(
            self.preferred_audio_codecs.as_deref(),
            VALID_AUDIO_CODECS,
            "contains invalid audio codecs",
            "Valid codecs",
        )?;
        validate_list(
            self.preferred_audio_channels.as_deref(),
            VALID_AUDIO_CHANNELS,
            "contains invalid audio channels",
            "Valid channels",
        )?;
        validate_resolution_ranges(
            self.min_resolution.as_deref(),
            self.max_resolution.as_deref(),
        )?;
        validate_list(
            self.preferred_resolutions.as_deref(),
            VALID_RESOLUTIONS,
            "contains invalid resolutions",
            "Valid resolutions",
        )?;
        self.validate_target_resolution()?;
        validate_list(
            self.preferred_sources.as_deref(),
            VALID_PROFILE_SOURCES,
            "contains invalid sources",
            "Valid sources",
        )?;
        validate_excluded_sources(self.excluded_sources.as_deref())?;
        validate_sizes(
            self.movie_min_size_mb,
            self.movie_max_size_mb,
            "movie_min_size_mb cannot be greater than movie_max_size_mb",
        )?;
        validate_sizes(
            self.episode_min_size_mb,
            self.episode_max_size_mb,
            "episode_min_size_mb cannot be greater than episode_max_size_mb",
        )?;
        validate_list(
            self.hdr_formats.as_deref(),
            VALID_HDR_FORMATS,
            "contains invalid HDR formats",
            "Valid formats",
        )?;
        if let Some(ratio) = self.min_ratio
            && (!ratio.is_finite() || ratio < 0.0)
        {
            return Err(QualityError::invalid(
                "quality_standards",
                "min_ratio must be a non-negative number",
            ));
        }
        if let Some(pref) = self.freeleech_preference.as_deref()
            && !FREELEECH_VALUES.contains(&pref)
        {
            return Err(QualityError::invalid(
                "quality_standards",
                format!(
                    "freeleech_preference must be one of: {}",
                    FREELEECH_VALUES.join(", ")
                ),
            ));
        }
        if self
            .preferred_resolutions
            .as_ref()
            .is_none_or(Vec::is_empty)
        {
            return Err(QualityError::invalid(
                "quality_standards",
                "must include at least one preferred resolution",
            ));
        }
        Ok(())
    }

    fn validate_target_resolution(&self) -> Result<(), QualityError> {
        let Some(target) = self.target_resolution.as_deref() else {
            return Ok(());
        };
        if !VALID_RESOLUTIONS.contains(&target) {
            return Err(QualityError::invalid(
                "quality_standards",
                format!(
                    "target_resolution must be one of: {}",
                    VALID_RESOLUTIONS.join(", ")
                ),
            ));
        }
        if !is_within_resolution_range(
            target,
            self.min_resolution.as_deref(),
            self.max_resolution.as_deref(),
        ) {
            return Err(QualityError::invalid(
                "quality_standards",
                format!(
                    "target_resolution ({target}) must be between min_resolution and max_resolution"
                ),
            ));
        }
        Ok(())
    }

    /// Whether `freeleech_preference` is `"prefer"` (`FreeleechPreference.prefer?/1`).
    pub fn prefers_freeleech(&self) -> bool {
        self.freeleech_preference.as_deref() == Some("prefer")
    }

    /// Size bounds `(min_mb, max_mb)` for `media_type`.
    pub const fn size_bounds(&self, media_type: MediaType) -> (Option<i64>, Option<i64>) {
        match media_type {
            MediaType::Movie => (self.movie_min_size_mb, self.movie_max_size_mb),
            MediaType::Episode => (self.episode_min_size_mb, self.episode_max_size_mb),
        }
    }
}

fn validate_excluded_sources(excluded: Option<&[String]>) -> Result<(), QualityError> {
    let Some(excluded) = excluded else {
        return Ok(());
    };
    let valid_excluded: Vec<&str> = VALID_PROFILE_SOURCES
        .iter()
        .chain(CAM_TIER.iter())
        .copied()
        .collect();
    let invalid: Vec<&str> = excluded
        .iter()
        .map(String::as_str)
        .filter(|s| !valid_excluded.contains(s))
        .collect();
    if invalid.is_empty() {
        Ok(())
    } else {
        Err(QualityError::invalid(
            "quality_standards",
            format!(
                "contains invalid excluded sources: {}. Valid sources: {}",
                invalid.join(", "),
                valid_excluded.join(", ")
            ),
        ))
    }
}

fn validate_sizes(min: Option<i64>, max: Option<i64>, message: &str) -> Result<(), QualityError> {
    if let (Some(min), Some(max)) = (min, max)
        && min > max
    {
        return Err(QualityError::invalid("quality_standards", message));
    }
    Ok(())
}

fn validate_list(
    items: Option<&[String]>,
    valid: &[&str],
    prefix: &str,
    valid_label: &str,
) -> Result<(), QualityError> {
    let Some(items) = items else {
        return Ok(());
    };
    let invalid: Vec<&str> = items
        .iter()
        .map(String::as_str)
        .filter(|s| !valid.contains(s))
        .collect();
    if invalid.is_empty() {
        Ok(())
    } else {
        Err(QualityError::invalid(
            "quality_standards",
            format!(
                "{prefix}: {}. {valid_label}: {}",
                invalid.join(", "),
                valid.join(", ")
            ),
        ))
    }
}

fn validate_resolution_ranges(
    min_res: Option<&str>,
    max_res: Option<&str>,
) -> Result<(), QualityError> {
    if let Some(min) = min_res
        && !VALID_RESOLUTIONS.contains(&min)
    {
        return Err(QualityError::invalid(
            "quality_standards",
            format!(
                "min_resolution must be one of: {}",
                VALID_RESOLUTIONS.join(", ")
            ),
        ));
    }
    if let Some(max) = max_res
        && !VALID_RESOLUTIONS.contains(&max)
    {
        return Err(QualityError::invalid(
            "quality_standards",
            format!(
                "max_resolution must be one of: {}",
                VALID_RESOLUTIONS.join(", ")
            ),
        ));
    }
    if let (Some(min), Some(max)) = (min_res, max_res) {
        let min_idx = VALID_RESOLUTIONS.iter().position(|r| *r == min);
        let max_idx = VALID_RESOLUTIONS.iter().position(|r| *r == max);
        if let (Some(a), Some(b)) = (min_idx, max_idx)
            && a > b
        {
            return Err(QualityError::invalid(
                "quality_standards",
                format!("min_resolution ({min}) cannot be greater than max_resolution ({max})"),
            ));
        }
    }
    Ok(())
}

/// Per-dimension component scores returned by [`score_media_file`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ComponentScores {
    pub video_codec: f64,
    pub audio_codec: f64,
    pub audio_channels: f64,
    pub resolution: f64,
    pub source: f64,
    pub file_size: f64,
    pub hdr: f64,
}

/// Result of scoring canonical attributes against a profile's standards
/// (`QualityProfile.score_media_file/2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct QualityScoreResult {
    pub score: f64,
    pub breakdown: ComponentScores,
    pub violations: Vec<String>,
}

/// Calculates a quality score (0.0 - 100.0) for canonical attributes based on
/// a profile's `quality_standards` (`QualityProfile.score_media_file/2`).
pub fn score_media_file(
    standards: Option<&QualityStandards>,
    attrs: &CanonicalAttrs,
) -> QualityScoreResult {
    let Some(standards) = standards else {
        return QualityScoreResult {
            score: 0.0,
            breakdown: ComponentScores::default(),
            violations: vec!["No quality standards defined".to_owned()],
        };
    };

    let breakdown = ComponentScores {
        video_codec: score_video_codec(standards, attrs),
        audio_codec: score_audio_codec(standards, attrs),
        audio_channels: score_audio_channels(standards, attrs),
        resolution: score_resolution(standards, attrs),
        source: score_source(standards, attrs),
        file_size: score_file_size(standards, attrs),
        hdr: score_hdr_format(standards, attrs),
    };

    let violations = collect_violations(standards, attrs);
    if !violations.is_empty() {
        return QualityScoreResult {
            score: 0.0,
            breakdown,
            violations,
        };
    }

    let total = breakdown.video_codec * 0.22
        + breakdown.audio_codec * 0.16
        + breakdown.audio_channels * 0.12
        + breakdown.resolution * 0.24
        + breakdown.source * 0.12
        + breakdown.file_size * 0.07
        + breakdown.hdr * 0.07;

    QualityScoreResult {
        score: (total * 10.0).round() / 10.0,
        breakdown,
        violations: Vec::new(),
    }
}

fn score_video_codec(standards: &QualityStandards, attrs: &CanonicalAttrs) -> f64 {
    let Some(codec) = attrs.video_codec.as_deref() else {
        return 50.0;
    };
    let Some(prefs) = standards.preferred_video_codecs.as_deref() else {
        return 100.0;
    };
    let canonical = canonical_codecs(prefs);
    score_from_preference_list(codec, &canonical)
}

fn canonical_codecs(codecs: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(codecs.len());
    for c in codecs {
        let mapped = canonical_video_codec(Some(c)).unwrap_or_else(|| c.clone());
        if seen.insert(mapped.clone()) {
            out.push(mapped);
        }
    }
    out
}

fn score_audio_codec(standards: &QualityStandards, attrs: &CanonicalAttrs) -> f64 {
    let Some(codec) = attrs.audio_codec.as_deref() else {
        return 50.0;
    };
    let Some(prefs) = standards.preferred_audio_codecs.as_deref() else {
        return 100.0;
    };
    score_from_preference_list_str(codec, prefs)
}

fn score_audio_channels(standards: &QualityStandards, attrs: &CanonicalAttrs) -> f64 {
    let Some(channels) = attrs.audio_channels.as_deref() else {
        return 50.0;
    };
    let Some(prefs) = standards.preferred_audio_channels.as_deref() else {
        return 100.0;
    };
    score_from_preference_list_str(channels, prefs)
}

fn score_resolution(standards: &QualityStandards, attrs: &CanonicalAttrs) -> f64 {
    let Some(res) = attrs.resolution.as_deref() else {
        return 50.0;
    };
    if is_below_target(standards, attrs) {
        return 0.0;
    }
    if standards
        .preferred_resolutions
        .as_deref()
        .is_some_and(|prefs| prefs.iter().any(|p| p == res))
    {
        return 100.0;
    }
    if is_within_resolution_range(
        res,
        standards.min_resolution.as_deref(),
        standards.max_resolution.as_deref(),
    ) {
        75.0
    } else {
        25.0
    }
}

fn score_source(standards: &QualityStandards, attrs: &CanonicalAttrs) -> f64 {
    let Some(source) = attrs.source.as_deref() else {
        return 50.0;
    };
    let Some(prefs) = standards.preferred_sources.as_deref() else {
        return 100.0;
    };
    score_from_preference_list_str(source, prefs)
}

fn score_file_size(standards: &QualityStandards, attrs: &CanonicalAttrs) -> f64 {
    let Some(size) = attrs.file_size_mb else {
        return 50.0;
    };
    let (min_val, max_val) = standards.size_bounds(attrs.media_type);
    match (min_val, max_val) {
        (Some(min), Some(max)) if size >= min && size <= max => 75.0,
        (Some(min), None) if size >= min => 75.0,
        (None, Some(max)) if size <= max => 75.0,
        (None, None) => 100.0,
        _ => 25.0,
    }
}

fn score_hdr_format(standards: &QualityStandards, attrs: &CanonicalAttrs) -> f64 {
    let Some(tokens) = attrs.hdr_tokens.as_deref().filter(|t| !t.is_empty()) else {
        return 50.0;
    };
    let Some(formats) = standards.hdr_formats.as_deref() else {
        return 100.0;
    };
    tokens
        .iter()
        .map(|tok| score_from_preference_list_str(tok, formats))
        .fold(0.0_f64, f64::max)
}

/// Whether `attrs` has a resolution under the one the profile works towards.
pub fn is_below_target(standards: &QualityStandards, attrs: &CanonicalAttrs) -> bool {
    standards
        .target_resolution
        .as_deref()
        .zip(attrs.resolution.as_deref())
        .is_some_and(|(target, res)| is_below_resolution(res, target))
}

/// Whether the sound of `attrs` is what the profile works towards. `None` when
/// the profile does not ask for any, or the sound is unknown.
pub fn has_target_audio(standards: &QualityStandards, attrs: &CanonicalAttrs) -> Option<bool> {
    if !standards.target_audio {
        return None;
    }
    let (wanted, has) = match &standards.preferred_audio_codecs {
        Some(codecs) => (codecs, &attrs.audio_codec),
        None => (
            standards.preferred_audio_channels.as_ref()?,
            &attrs.audio_channels,
        ),
    };
    has.as_ref().map(|has| wanted.contains(has))
}

/// How `new` compares with `current` in what the profile works towards:
/// resolution up to the target first, then sound. `Equal` for a profile without
/// targets, for an unknown resolution, and when a hard limit is broken. Unknown
/// sound counts as not the wanted one: a tie with both kinds would let the
/// score margin lead from one to the other and back.
pub fn compare_targets(
    standards: &QualityStandards,
    current: &CanonicalAttrs,
    new: &CanonicalAttrs,
) -> Ordering {
    if [current, new]
        .iter()
        .any(|attrs| !collect_violations(standards, attrs).is_empty())
    {
        return Ordering::Equal;
    }
    let audio = |attrs: &CanonicalAttrs| has_target_audio(standards, attrs) == Some(true);
    compare_resolutions(standards, current, new).then_with(|| audio(new).cmp(&audio(current)))
}

/// How much closer `new` is to the target resolution than `current`.
fn compare_resolutions(
    standards: &QualityStandards,
    current: &CanonicalAttrs,
    new: &CanonicalAttrs,
) -> Ordering {
    let position = |res: &str| VALID_RESOLUTIONS.iter().position(|valid| *valid == res);
    let target = standards.target_resolution.as_deref().and_then(position);
    let reached = |attrs: &CanonicalAttrs| {
        let resolution = attrs.resolution.as_deref().and_then(position)?;
        target.map(|target| resolution.min(target))
    };
    compare_known(reached(current), reached(new))
}

/// Whether `new` may replace a file that [`only_exceeds_maximums`]: only by
/// getting closer to the target resolution. That file scores 0, so any smaller
/// one would clear the upgrade margin.
pub fn replaces_oversized(
    standards: &QualityStandards,
    current: &CanonicalAttrs,
    new: &CanonicalAttrs,
) -> bool {
    collect_violations(standards, new).is_empty()
        && compare_resolutions(standards, current, new) == Ordering::Greater
}

fn compare_known<T: Ord>(current: Option<T>, new: Option<T>) -> Ordering {
    match (current, new) {
        (Some(current), Some(new)) => new.cmp(&current),
        _ => Ordering::Equal,
    }
}

/// Whether the only limits `attrs` breaks are maximums: more pixels or a bigger
/// file than the profile asks for. Such a file scores 0, but replacing it
/// would be a downgrade.
pub fn only_exceeds_maximums(standards: &QualityStandards, attrs: &CanonicalAttrs) -> bool {
    let (_, max_size) = standards.size_bounds(attrs.media_type);
    let without_maximums = QualityStandards {
        max_resolution: None,
        movie_max_size_mb: None,
        episode_max_size_mb: None,
        ..standards.clone()
    };
    let exceeds = standards
        .max_resolution
        .as_deref()
        .zip(attrs.resolution.as_deref())
        .is_some_and(|(max, res)| is_above_resolution(res, max))
        || max_size
            .zip(attrs.file_size_mb)
            .is_some_and(|(max, size)| size > max);
    exceeds && collect_violations(&without_maximums, attrs).is_empty()
}

fn collect_violations(standards: &QualityStandards, attrs: &CanonicalAttrs) -> Vec<String> {
    let mut violations = Vec::new();

    if standards.require_hdr == Some(true) && attrs.hdr_tokens.as_deref().unwrap_or(&[]).is_empty()
    {
        violations.push("HDR is required but file does not have HDR".to_owned());
    }

    if let (Some(min_res), Some(res)) = (
        standards.min_resolution.as_deref(),
        attrs.resolution.as_deref(),
    ) && is_below_resolution(res, min_res)
    {
        violations.push(format!("Resolution {res} is below minimum {min_res}"));
    }

    if let (Some(max_res), Some(res)) = (
        standards.max_resolution.as_deref(),
        attrs.resolution.as_deref(),
    ) && is_above_resolution(res, max_res)
    {
        violations.push(format!("Resolution {res} is above maximum {max_res}"));
    }

    if let (Some(excluded), Some(source)) = (
        standards.excluded_sources.as_deref(),
        attrs.source.as_deref(),
    ) && excluded.iter().any(|s| s == source)
    {
        violations.push(format!("Source {source} is excluded by this profile"));
    }

    if let Some(size) = attrs.file_size_mb
        && size > 0
    {
        let (min_size, max_size) = standards.size_bounds(attrs.media_type);
        if let Some(min) = min_size
            && size < min
        {
            violations.push(format!("File size {size} MB is below minimum {min} MB"));
        } else if let Some(max) = max_size
            && size > max
        {
            violations.push(format!("File size {size} MB is above maximum {max} MB"));
        }
    }

    violations
}

fn score_from_preference_list(value: &str, list: &[String]) -> f64 {
    score_from_preference_list_str(value, list)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "preference list lengths are small (tens of items)"
)]
fn score_from_preference_list_str(value: &str, list: &[String]) -> f64 {
    let Some(index) = list.iter().position(|item| item == value) else {
        return 25.0;
    };
    let len = list.len();
    if len == 1 {
        100.0
    } else {
        100.0 - (index as f64) * 40.0 / ((len - 1) as f64)
    }
}

/// Whether `resolution` sits within `[min_res, max_res]`.
pub fn is_within_resolution_range(
    resolution: &str,
    min_res: Option<&str>,
    max_res: Option<&str>,
) -> bool {
    let Some(res_idx) = VALID_RESOLUTIONS.iter().position(|r| *r == resolution) else {
        return false;
    };
    if let Some(min) = min_res
        && let Some(min_idx) = VALID_RESOLUTIONS.iter().position(|r| *r == min)
        && res_idx < min_idx
    {
        return false;
    }
    if let Some(max) = max_res
        && let Some(max_idx) = VALID_RESOLUTIONS.iter().position(|r| *r == max)
        && res_idx > max_idx
    {
        return false;
    }
    true
}

/// Whether `resolution` is strictly below `min_resolution`.
pub fn is_below_resolution(resolution: &str, min_resolution: &str) -> bool {
    match (
        VALID_RESOLUTIONS.iter().position(|r| *r == resolution),
        VALID_RESOLUTIONS.iter().position(|r| *r == min_resolution),
    ) {
        (Some(res_idx), Some(min_idx)) => res_idx < min_idx,
        _ => false,
    }
}

/// Whether `resolution` is strictly above `max_resolution`.
pub fn is_above_resolution(resolution: &str, max_resolution: &str) -> bool {
    match (
        VALID_RESOLUTIONS.iter().position(|r| *r == resolution),
        VALID_RESOLUTIONS.iter().position(|r| *r == max_resolution),
    ) {
        (Some(res_idx), Some(max_idx)) => res_idx > max_idx,
        _ => false,
    }
}
