//! Likely answers, read off the files a library already has.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::matching::LibraryFile;
use super::{
    GuideAnswers, GuideAudio, GuideCodec, GuideHdr, GuideResolution, GuideSize, GuideUpgrades,
    LOSSLESS_AUDIO, size_limits,
};
use crate::attrs::{CanonicalAttrs, MediaType, from_media_file};
use crate::sources;

/// How many files have one value of something (`1080p`, `h265`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideCount)]
pub struct ValueCount {
    /// `unknown` when the analysis found none.
    pub value: String,
    pub count: usize,
}

/// What the library's files are like. Counts are files, one holding two
/// episodes counted for each.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideSummary)]
pub struct LibrarySummary {
    pub movies: usize,
    pub episodes: usize,
    /// Files not analyzed yet, and left out of everything below.
    pub unchecked: usize,
    pub resolutions: Vec<ValueCount>,
    pub video_codecs: Vec<ValueCount>,
    /// `dolby_vision`, `hdr10+`, `hdr10`, `hlg` or `sdr`.
    pub hdr: Vec<ValueCount>,
    /// `lossless`, `surround`, `stereo` or `unknown`.
    pub audio: Vec<ValueCount>,
}

/// Why an answer was suggested. `percent` is a share of the library's titles,
/// where a show counts once however many episodes it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideReason)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SuggestionReason {
    /// Titles in 4K.
    Uhd {
        percent: u8,
    },
    /// Titles in 1080p.
    FullHd {
        percent: u8,
    },
    /// Titles in 720p or less.
    Hd {
        percent: u8,
    },
    /// Titles that are remuxes.
    Remux {
        percent: u8,
    },
    /// The usual file is about this big.
    Size {
        size: GuideSize,
    },
    /// Titles below 4K in x265 or AV1.
    X265 {
        percent: u8,
    },
    /// 4K titles with Dolby Vision.
    DolbyVision {
        percent: u8,
    },
    /// 4K titles with any HDR.
    Hdr {
        percent: u8,
    },
    Lossless {
        percent: u8,
    },
    Surround {
        percent: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideSuggestion)]
pub struct Suggestion {
    pub answers: GuideAnswers,
    pub reasons: Vec<SuggestionReason>,
}

fn is_surround(attrs: &CanonicalAttrs) -> bool {
    attrs
        .audio_channels
        .as_deref()
        .is_some_and(|channels| !matches!(channels, "1.0" | "2.0" | "2.1"))
}

fn is_lossless(attrs: &CanonicalAttrs) -> bool {
    attrs
        .audio_codec
        .as_deref()
        .is_some_and(|codec| LOSSLESS_AUDIO.contains(&codec))
}

fn audio_group(attrs: &CanonicalAttrs) -> &'static str {
    if is_lossless(attrs) {
        "lossless"
    } else if is_surround(attrs) {
        "surround"
    } else if attrs.audio_channels.is_some() {
        "stereo"
    } else {
        "unknown"
    }
}

fn count<'a>(values: impl Iterator<Item = &'a str>) -> Vec<ValueCount> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for value in values {
        *counts.entry(value).or_default() += 1;
    }
    let mut out: Vec<ValueCount> = counts
        .into_iter()
        .map(|(value, count)| ValueCount {
            value: value.to_owned(),
            count,
        })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
    out
}

/// [`from_media_file`], with the source read off the file's name when an import
/// did not record one. Scoring does without that guess; counting remuxes here
/// would find none in a library Mydia only scanned.
fn attrs_of(file: &LibraryFile) -> CanonicalAttrs {
    let mut attrs = from_media_file(&file.input, file.media_type);
    if attrs.source.is_none() {
        attrs.source = file
            .input
            .relative_path
            .as_deref()
            .and_then(sources::detect);
    }
    attrs
}

pub fn summarize(files: &[LibraryFile]) -> LibrarySummary {
    let attrs: Vec<CanonicalAttrs> = files
        .iter()
        .filter(|file| file.input.analyzed)
        .map(attrs_of)
        .collect();
    LibrarySummary {
        movies: attrs
            .iter()
            .filter(|attrs| attrs.media_type == MediaType::Movie)
            .count(),
        episodes: attrs
            .iter()
            .filter(|attrs| attrs.media_type == MediaType::Episode)
            .count(),
        unchecked: files.len() - attrs.len(),
        resolutions: count(
            attrs
                .iter()
                .map(|attrs| attrs.resolution.as_deref().unwrap_or("unknown")),
        ),
        video_codecs: count(
            attrs
                .iter()
                .map(|attrs| attrs.video_codec.as_deref().unwrap_or("unknown")),
        ),
        hdr: count(attrs.iter().map(|attrs| {
            attrs
                .hdr_tokens
                .as_deref()
                .and_then(|tokens| tokens.first())
                .map_or("sdr", String::as_str)
        })),
        audio: count(attrs.iter().map(audio_group)),
    }
}

/// The library's files weighted so that every title counts once, or a
/// 200-episode show would answer for everything else.
struct Weighted {
    /// How many titles have an analyzed file.
    titles: usize,
    files: Vec<(CanonicalAttrs, f64)>,
}

impl Weighted {
    #[expect(clippy::cast_precision_loss, reason = "file counts are far below 2^52")]
    fn new(files: &[LibraryFile]) -> Self {
        let analyzed: Vec<&LibraryFile> = files.iter().filter(|f| f.input.analyzed).collect();
        let mut per_item: HashMap<Uuid, usize> = HashMap::new();
        for file in &analyzed {
            *per_item.entry(file.item).or_default() += 1;
        }
        Self {
            titles: per_item.len(),
            files: analyzed
                .into_iter()
                .map(|file| {
                    let weight = 1.0 / per_item.get(&file.item).copied().unwrap_or(1) as f64;
                    (attrs_of(file), weight)
                })
                .collect(),
        }
    }

    /// The share of the titles `of` picks that `test` holds for, in percent.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a share is between 0 and 100"
    )]
    fn percent(
        &self,
        of: impl Fn(&CanonicalAttrs) -> bool,
        test: impl Fn(&CanonicalAttrs) -> bool,
    ) -> u8 {
        let mut total = 0.0;
        let mut matching = 0.0;
        for (attrs, weight) in self.files.iter().filter(|(attrs, _)| of(attrs)) {
            total += weight;
            if test(attrs) {
                matching += weight;
            }
        }
        if total == 0.0 {
            0
        } else {
            (matching / total * 100.0).round() as u8
        }
    }

    /// `usual`, or the first size above it that few files exceed:
    /// the middle title says nothing about how far the others spread.
    fn fitting_size(&self, usual: GuideSize, resolution: GuideResolution) -> GuideSize {
        let larger = match usual {
            GuideSize::Small => GuideSize::Balanced,
            GuideSize::Balanced => GuideSize::High,
            GuideSize::High | GuideSize::Remux => return usual,
        };
        let (_, movie_max, _, episode_max) = size_limits(resolution, usual);
        let too_large = self.percent(
            |attrs| attrs.file_size_mb.is_some_and(|size| size > 0),
            |attrs| {
                let max = match attrs.media_type {
                    MediaType::Movie => movie_max,
                    MediaType::Episode => episode_max,
                };
                attrs.file_size_mb > max && max.is_some()
            },
        );
        if too_large > TOO_LARGE {
            self.fitting_size(larger, resolution)
        } else {
            usual
        }
    }

    /// The size answer the middle title falls in. Its thresholds sit between
    /// what the answers usually download, below the limits they allow.
    fn usual_size(&self) -> Option<GuideSize> {
        const GB: i64 = 1024;
        let mut sizes: Vec<(GuideSize, f64)> = self
            .files
            .iter()
            .filter_map(|(attrs, weight)| {
                let size = attrs.file_size_mb.filter(|size| *size > 0)?;
                let (small, balanced) = match (attrs.media_type, attrs.resolution.as_deref()) {
                    (MediaType::Movie, Some("2160p" | "4320p")) => (12 * GB, 30 * GB),
                    (MediaType::Movie, Some("1080p")) => (4 * GB, 11 * GB),
                    (MediaType::Movie, _) => (2 * GB, 6 * GB),
                    (MediaType::Episode, Some("2160p" | "4320p")) => (3 * GB, 12 * GB),
                    (MediaType::Episode, Some("1080p")) => (GB, 4 * GB),
                    (MediaType::Episode, _) => (GB / 2, 2 * GB),
                };
                let size = if size <= small {
                    GuideSize::Small
                } else if size <= balanced {
                    GuideSize::Balanced
                } else {
                    GuideSize::High
                };
                Some((size, *weight))
            })
            .collect();
        sizes.sort_by_key(|(size, _)| *size);
        let half = sizes.iter().map(|(_, weight)| weight).sum::<f64>() / 2.0;
        let mut seen = 0.0;
        sizes.into_iter().find_map(|(size, weight)| {
            seen += weight;
            (seen >= half).then_some(size)
        })
    }
}

/// More titles than this outside a size's limit, in percent, and it does not
/// describe the library.
const TOO_LARGE: u8 = 10;

/// Fewer analyzed titles than this say nothing about what somebody likes.
const MIN_TITLES: usize = 3;

/// Answers that describe the library as it is, or `None` while too few of its
/// titles are analyzed. Upgrades cannot be read off files, so they get the default.
pub fn suggest(files: &[LibraryFile]) -> Option<Suggestion> {
    let library = Weighted::new(files);
    if library.titles < MIN_TITLES {
        return None;
    }
    let any = |_: &CanonicalAttrs| true;
    let is =
        |attrs: &CanonicalAttrs, resolution: &str| attrs.resolution.as_deref() == Some(resolution);
    let is_uhd = |attrs: &CanonicalAttrs| is(attrs, "2160p") || is(attrs, "4320p");
    let mut reasons = Vec::new();

    let uhd = library.percent(any, is_uhd);
    let full_hd = library.percent(any, |attrs| is(attrs, "1080p"));
    let resolution = if uhd >= 95 {
        GuideResolution::UhdOnly
    } else if uhd >= 40 {
        GuideResolution::PreferUhd
    } else if uhd + full_hd >= 40 {
        GuideResolution::FullHd
    } else {
        GuideResolution::Hd
    };
    reasons.push(match resolution {
        GuideResolution::UhdOnly | GuideResolution::PreferUhd => {
            SuggestionReason::Uhd { percent: uhd }
        }
        GuideResolution::FullHd => SuggestionReason::FullHd { percent: full_hd },
        GuideResolution::Hd => SuggestionReason::Hd {
            percent: 100_u8.saturating_sub(uhd + full_hd),
        },
    });

    let remux = library.percent(any, |attrs| attrs.source.as_deref() == Some("REMUX"));
    let size = if remux >= 30 {
        reasons.push(SuggestionReason::Remux { percent: remux });
        GuideSize::Remux
    } else {
        let size = library.fitting_size(
            library.usual_size().unwrap_or(GuideSize::Balanced),
            resolution,
        );
        reasons.push(SuggestionReason::Size { size });
        size
    };

    // 4K is x265 anyway, so it says nothing about a preference.
    let x265 = library.percent(
        |attrs| !is_uhd(attrs),
        |attrs| matches!(attrs.video_codec.as_deref(), Some("h265" | "av1")),
    );
    let codec = if x265 >= 60 && resolution != GuideResolution::UhdOnly {
        reasons.push(SuggestionReason::X265 { percent: x265 });
        GuideCodec::PreferX265
    } else {
        GuideCodec::Any
    };

    let has_token = |attrs: &CanonicalAttrs, test: &dyn Fn(&str) -> bool| {
        attrs
            .hdr_tokens
            .iter()
            .flatten()
            .any(|token| test(token.as_str()))
    };
    let dolby_vision = library.percent(is_uhd, |attrs| {
        has_token(attrs, &|token| token == "dolby_vision")
    });
    let hdr_any = library.percent(is_uhd, |attrs| has_token(attrs, &|_| true));
    let hdr = if !resolution.is_uhd() {
        GuideHdr::Sdr
    } else if dolby_vision >= 40 {
        reasons.push(SuggestionReason::DolbyVision {
            percent: dolby_vision,
        });
        GuideHdr::DolbyVision
    } else if hdr_any >= 40 {
        reasons.push(SuggestionReason::Hdr { percent: hdr_any });
        GuideHdr::Hdr10
    } else {
        GuideHdr::Sdr
    };

    let lossless = library.percent(any, is_lossless);
    let surround = library.percent(any, is_surround);
    let audio = if lossless >= 40 {
        reasons.push(SuggestionReason::Lossless { percent: lossless });
        GuideAudio::Lossless
    } else if surround >= 50 {
        reasons.push(SuggestionReason::Surround { percent: surround });
        GuideAudio::Surround
    } else {
        GuideAudio::Any
    };

    Some(Suggestion {
        answers: GuideAnswers {
            resolution,
            size,
            codec,
            hdr,
            audio,
            upgrades: GuideUpgrades::Target,
        }
        .normalized(),
        reasons,
    })
}
