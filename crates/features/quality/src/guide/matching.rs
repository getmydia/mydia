//! How much of a library fits a guided profile.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{GuideAnswers, GuideAudio, GuideCodec, GuideHdr, GuideRules, LOSSLESS_AUDIO};
use crate::attrs::{CanonicalAttrs, MediaFileInput, MediaType, from_media_file};
use crate::comparator::{ComparatorProfile, is_below_cutoff};
use crate::sources::is_cam_tier;
use crate::standards::{is_above_resolution, is_below_resolution, score_media_file};

/// Titles listed as examples of what does not fit.
const EXAMPLES: usize = 8;

/// One video file of the library, with what it belongs to.
#[derive(Debug, Clone)]
pub struct LibraryFile {
    /// The movie, or the episode.
    pub subject: Uuid,
    /// The movie, or the episode's show.
    pub item: Uuid,
    pub title: String,
    pub media_type: MediaType,
    pub input: MediaFileInput,
}

/// A way a file falls short of the answers.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[schema(as = QualityGuideIssue)]
#[serde(rename_all = "snake_case")]
pub enum GuideIssue {
    /// A camera or pre-release copy.
    BadSource,
    LowerResolution,
    /// More pixels than asked for. Never replaced.
    HigherResolution,
    /// A bigger file than asked for. Never replaced.
    TooLarge,
    /// So small that the picture suffers.
    TooSmall,
    Codec,
    Audio,
    Hdr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideIssueCount)]
pub struct IssueCount {
    pub issue: GuideIssue,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideExample)]
pub struct MatchExample {
    /// The movie's or the show's media item.
    pub item_id: Uuid,
    pub title: String,
    pub issues: Vec<GuideIssue>,
}

/// How a library compares with a guided profile. Counts are movies and
/// episodes, each by its best file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideMatch)]
pub struct LibraryMatch {
    /// Movies and episodes whose file has been analyzed.
    pub checked: usize,
    pub matching: usize,
    /// How many the upgrade sweep would look for a better file of.
    pub upgradable: usize,
    /// Movies and episodes whose file has not been analyzed yet.
    pub unchecked: usize,
    /// Most frequent first. A file can have several.
    pub issues: Vec<IssueCount>,
    pub examples: Vec<MatchExample>,
}

/// What `attrs` lacks, or has too much of, for `answers`.
pub fn issues(
    answers: GuideAnswers,
    rules: &GuideRules,
    attrs: &CanonicalAttrs,
) -> Vec<GuideIssue> {
    let answers = answers.normalized();
    let (_, wanted) = answers.resolution.range();
    let mut out = Vec::new();
    if is_cam_tier(attrs.source.as_deref()) {
        out.push(GuideIssue::BadSource);
    }
    let resolution = attrs.resolution.as_deref().unwrap_or_default();
    if is_below_resolution(resolution, wanted) {
        out.push(GuideIssue::LowerResolution);
    }
    if is_above_resolution(resolution, wanted) {
        out.push(GuideIssue::HigherResolution);
    }
    let (min, max) = rules.quality_standards.size_bounds(attrs.media_type);
    if let Some(size) = attrs.file_size_mb.filter(|size| *size > 0) {
        if min.is_some_and(|min| size < min) {
            out.push(GuideIssue::TooSmall);
        }
        if max.is_some_and(|max| size > max) {
            out.push(GuideIssue::TooLarge);
        }
    }
    let codec = attrs.video_codec.as_deref();
    let codec_fits = match answers.codec {
        GuideCodec::Any => true,
        GuideCodec::PreferX265 => matches!(codec, None | Some("h265" | "av1")),
        GuideCodec::AvoidX265 => resolution == "2160p" || !matches!(codec, Some("h265" | "av1")),
    };
    if !codec_fits {
        out.push(GuideIssue::Codec);
    }
    let audio_fits = match answers.audio {
        GuideAudio::Any => true,
        GuideAudio::Surround => {
            !matches!(attrs.audio_channels.as_deref(), Some("1.0" | "2.0" | "2.1"))
        }
        GuideAudio::Lossless => attrs
            .audio_codec
            .as_deref()
            .is_none_or(|codec| LOSSLESS_AUDIO.contains(&codec)),
    };
    if !audio_fits {
        out.push(GuideIssue::Audio);
    }
    if resolution == "2160p" && !hdr_fits(answers.hdr, attrs.hdr_tokens.as_deref()) {
        out.push(GuideIssue::Hdr);
    }
    out
}

fn hdr_fits(hdr: GuideHdr, tokens: Option<&[String]>) -> bool {
    let Some(tokens) = tokens else { return true };
    let dolby_vision_only = tokens == ["dolby_vision"];
    match hdr {
        // HDR is converted for an SDR screen; Dolby Vision alone is not.
        GuideHdr::Sdr => !dolby_vision_only,
        GuideHdr::Hdr10 => !tokens.is_empty() && !dolby_vision_only,
        GuideHdr::DolbyVision => !tokens.is_empty(),
    }
}

/// Compares `files` with the profile `answers` make.
pub fn compare(answers: GuideAnswers, rules: &GuideRules, files: &[LibraryFile]) -> LibraryMatch {
    let profile = ComparatorProfile {
        upgrades_allowed: rules.upgrades_allowed,
        upgrade_until_score: Some(rules.upgrade_until_score),
        min_upgrade_margin: Some(rules.min_upgrade_margin),
        quality_standards: Some(rules.quality_standards.clone()),
    };
    // The best file of each movie and episode; `None` while none is analyzed.
    let mut best: HashMap<Uuid, Option<(&LibraryFile, CanonicalAttrs, f64)>> = HashMap::new();
    for file in files {
        let entry = best.entry(file.subject).or_default();
        if !file.input.analyzed {
            continue;
        }
        let attrs = from_media_file(&file.input, file.media_type);
        let score = score_media_file(Some(&rules.quality_standards), &attrs).score;
        if entry.as_ref().is_none_or(|(_, _, other)| score > *other) {
            *entry = Some((file, attrs, score));
        }
    }

    let mut report = LibraryMatch::default();
    let mut counts: HashMap<GuideIssue, usize> = HashMap::new();
    let mut examples: HashMap<Uuid, MatchExample> = HashMap::new();
    for entry in best.into_values() {
        let Some((file, attrs, _)) = entry else {
            report.unchecked += 1;
            continue;
        };
        report.checked += 1;
        if is_below_cutoff(&file.input, &profile, file.media_type) {
            report.upgradable += 1;
        }
        let found = issues(answers, rules, &attrs);
        if found.is_empty() {
            report.matching += 1;
            continue;
        }
        for issue in &found {
            *counts.entry(*issue).or_default() += 1;
        }
        let example = examples.entry(file.item).or_insert_with(|| MatchExample {
            item_id: file.item,
            title: file.title.clone(),
            issues: Vec::new(),
        });
        for issue in found {
            if !example.issues.contains(&issue) {
                example.issues.push(issue);
            }
        }
    }
    report.issues = counts
        .into_iter()
        .map(|(issue, count)| IssueCount { issue, count })
        .collect();
    report
        .issues
        .sort_by_key(|entry| (std::cmp::Reverse(entry.count), entry.issue));
    report.examples = examples.into_values().collect();
    for example in &mut report.examples {
        example.issues.sort_unstable();
    }
    report
        .examples
        .sort_by(|a, b| (&a.issues, &a.title, a.item_id).cmp(&(&b.issues, &b.title, b.item_id)));
    report.examples.truncate(EXAMPLES);
    report
}
