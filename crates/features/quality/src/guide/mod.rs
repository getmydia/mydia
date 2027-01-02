//! Guided quality setup: a few answers about screens, sound, space and
//! upgrades become one quality profile, so nobody has to fill in the profile
//! editor to get a sensible one.
//!
//! [`GuideAnswers::build`] turns answers into a profile, [`matching`] says how
//! much of a library fits it, [`suggest`] reads likely answers off a library,
//! and `service` stores the result.
//!
//! The rules follow what the community guides agree on:
//!
//! - `TRaSH` Guides, quality profiles (<https://trash-guides.info/Radarr/radarr-setup-quality-profiles>):
//!   Blu-ray and web releases together, a higher resolution before a better
//!   source, no full discs, 3D or upscales, AV1 kept out because it plays on
//!   few devices, and Dolby Vision without an HDR10 fallback refused unless
//!   every screen supports it.
//! - Its "golden rule" (<https://trash-guides.info/Misc/x265-4k/>): x265 for 4K,
//!   x264 below it, because small x265 encodes are usually made from an already
//!   compressed source. That is advice for the "avoid" answer, not a default:
//!   many people want the space back.
//! - Its size tables (<https://trash-guides.info/Radarr/Radarr-Quality-Settings-File-Size>,
//!   <https://trash-guides.info/SQP/1-web-4k>) in MB per minute, see [`size_limits`].

pub mod matching;
mod service;
pub mod suggest;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use service::{
    GuideLibrary, GuidePreview, GuideProfile, GuideSizeLimit, GuideStatus, GuideUpdate,
    QualityGuide,
};

use crate::attrs::{CanonicalAttrs, MediaType};
use crate::service::ProfileFormatScore;
use crate::sources::CAM_TIER;
use crate::standards::{QualityStandards, score_media_file};

/// Which picture the person wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideResolution)]
pub enum GuideResolution {
    /// 720p, or DVD quality for what has nothing better.
    #[serde(rename = "720p")]
    Hd,
    /// 1080p, or 720p for what has nothing better.
    #[serde(rename = "1080p")]
    FullHd,
    /// 4K when there is one, 1080p until then.
    #[serde(rename = "prefer_2160p")]
    PreferUhd,
    /// 4K and nothing else.
    #[serde(rename = "2160p")]
    UhdOnly,
}

/// How much space a movie or an episode may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideSize)]
#[serde(rename_all = "snake_case")]
pub enum GuideSize {
    Small,
    Balanced,
    High,
    /// The disc's own video and sound, not re-encoded.
    Remux,
}

/// How the person feels about x265 (HEVC) and AV1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideCodec)]
#[serde(rename_all = "snake_case")]
pub enum GuideCodec {
    Any,
    PreferX265,
    /// Something they watch on cannot play x265. 4K has no alternative to it,
    /// so this only concerns lower resolutions.
    AvoidX265,
}

/// What the screens can show. Asked only when 4K is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideHdr)]
#[serde(rename_all = "snake_case")]
pub enum GuideHdr {
    /// No HDR, or not sure.
    Sdr,
    Hdr10,
    DolbyVision,
}

/// What the sound plays on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideAudio)]
#[serde(rename_all = "snake_case")]
pub enum GuideAudio {
    Any,
    Surround,
    Lossless,
}

/// Whether files already in the library are replaced by better ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideUpgrades)]
#[serde(rename_all = "snake_case")]
pub enum GuideUpgrades {
    Never,
    /// Until the file has the resolution (and sound) asked for.
    Target,
    /// Until the file is about the best the other answers allow.
    Best,
}

/// The answers of the guided setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideAnswers)]
pub struct GuideAnswers {
    pub resolution: GuideResolution,
    pub size: GuideSize,
    pub codec: GuideCodec,
    pub hdr: GuideHdr,
    pub audio: GuideAudio,
    pub upgrades: GuideUpgrades,
}

/// Something worth knowing about a combination of answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideNote)]
#[serde(rename_all = "snake_case")]
pub enum GuideNote {
    /// Titles without a 4K release are never downloaded.
    UhdOnlySkipsTitles,
    /// Lossless sound comes with Blu-ray releases larger than the size allows.
    LosslessNeedsLargerFiles,
    /// 4K releases are x265 whatever the codec answer is.
    UhdIsAlwaysX265,
    /// Dolby Vision without an HDR10 fallback is refused.
    DolbyVisionOnlyRefused,
}

/// The profile a set of answers makes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = QualityGuideRules)]
pub struct GuideRules {
    pub description: String,
    pub upgrades_allowed: bool,
    pub upgrade_until_score: i32,
    pub min_upgrade_margin: i32,
    pub quality_standards: QualityStandards,
    pub custom_format_scores: Vec<ProfileFormatScore>,
    pub notes: Vec<GuideNote>,
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// The audio codecs that are lossless, or carry a lossless track, best first
/// in `TRaSH`'s order.
pub(crate) const LOSSLESS_AUDIO: &[&str] = &["atmos", "truehd", "dts-hd", "flac"];

/// `(movie min, movie max, episode min, episode max)` in MB.
///
/// The guides give MB per minute, but a profile's limits are per file, so a
/// minimum is taken at the shortest usual running time (80 minutes, or a
/// 7-minute episode, as many shows for children have) and a maximum at the longest (three hours, or a
/// 75-minute episode), and no ordinary release falls outside by its length.
///
/// - Minimums: `TRaSH`'s for web releases, which are the smallest good ones: 12.5
///   (720p, 1080p) and 34.5 (2160p) for movies, 10 and 25 for episodes.
///   Half of that for small files, which are expected to be re-encodes.
/// - Maximums: for balanced files, `TRaSH`'s streaming-optimized ones for web
///   releases (85.7 for 1080p, 222.2 for 2160p); for high quality, its Blu-ray
///   encodes (154 for 1080p, 20 to 60 GB for 2160p). Small follows the compact
///   and efficient Profilarr profiles. A remux is as big as its disc: no maximum.
pub(crate) const fn size_limits(
    resolution: GuideResolution,
    size: GuideSize,
) -> (i64, Option<i64>, i64, Option<i64>) {
    use GuideResolution::{FullHd, Hd, PreferUhd, UhdOnly};
    const GB: i64 = 1024;
    // The smallest release allowed is of the lowest resolution allowed.
    let (movie_min, episode_min) = match resolution {
        Hd | FullHd | PreferUhd => (1000, 70),
        UhdOnly => (2760, 175),
    };
    let (movie_min, episode_min) = match size {
        GuideSize::Small => (movie_min / 2, episode_min / 2),
        _ => (movie_min, episode_min),
    };
    let (movie_max, episode_max) = match (resolution, size) {
        (_, GuideSize::Remux) => return (movie_min, None, episode_min, None),
        (Hd, GuideSize::Small) => (3 * GB, GB),
        (Hd, GuideSize::Balanced) => (8 * GB, 3 * GB),
        (Hd, GuideSize::High) => (12 * GB, 5 * GB),
        (FullHd, GuideSize::Small) => (5 * GB, 2 * GB),
        (FullHd, GuideSize::Balanced) => (15 * GB, 6 * GB),
        (FullHd, GuideSize::High) => (27 * GB, 12 * GB),
        (PreferUhd | UhdOnly, GuideSize::Small) => (20 * GB, 6 * GB),
        (PreferUhd | UhdOnly, GuideSize::Balanced) => (40 * GB, 17 * GB),
        (PreferUhd | UhdOnly, GuideSize::High) => (70 * GB, 30 * GB),
    };
    (movie_min, Some(movie_max), episode_min, Some(episode_max))
}

impl GuideResolution {
    /// The lowest resolution accepted, and the one wanted.
    pub const fn range(self) -> (&'static str, &'static str) {
        match self {
            Self::Hd => ("480p", "720p"),
            Self::FullHd => ("720p", "1080p"),
            Self::PreferUhd => ("1080p", "2160p"),
            Self::UhdOnly => ("2160p", "2160p"),
        }
    }

    pub const fn is_uhd(self) -> bool {
        matches!(self, Self::PreferUhd | Self::UhdOnly)
    }
}

impl GuideAnswers {
    /// The answers without the parts another answer makes meaningless, so
    /// equal profiles come from equal answers.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        if !self.resolution.is_uhd() {
            self.hdr = GuideHdr::Sdr;
        }
        if self.resolution == GuideResolution::UhdOnly {
            self.codec = GuideCodec::Any;
        }
        // Nobody releases 720p remuxes.
        if self.resolution == GuideResolution::Hd && self.size == GuideSize::Remux {
            self.size = GuideSize::High;
        }
        self
    }

    /// The profile these answers make.
    #[must_use]
    pub fn build(self) -> GuideRules {
        let answers = self.normalized();
        let standards = answers.standards();
        let (cutoff, margin) = answers.cutoff(&standards);
        GuideRules {
            description: answers.description(),
            upgrades_allowed: answers.upgrades != GuideUpgrades::Never,
            upgrade_until_score: cutoff,
            min_upgrade_margin: margin,
            quality_standards: standards,
            custom_format_scores: answers.formats(),
            notes: answers.notes(),
        }
    }

    fn standards(self) -> QualityStandards {
        let (lowest, wanted) = self.resolution.range();
        let (movie_min, movie_max, episode_min, episode_max) =
            size_limits(self.resolution, self.size);
        QualityStandards {
            min_resolution: Some(lowest.to_owned()),
            max_resolution: Some(wanted.to_owned()),
            preferred_resolutions: Some(strings(&[wanted])),
            target_resolution: Some(wanted.to_owned()),
            target_audio: self.audio != GuideAudio::Any,
            preferred_video_codecs: self.video_codecs(),
            preferred_audio_codecs: (self.audio == GuideAudio::Lossless)
                .then(|| strings(LOSSLESS_AUDIO)),
            preferred_audio_channels: match self.audio {
                GuideAudio::Any => None,
                GuideAudio::Surround => Some(strings(&["5.1", "7.1", "6.1", "7.1.2", "7.1.4"])),
                GuideAudio::Lossless => Some(strings(&["7.1", "7.1.2", "7.1.4", "6.1", "5.1"])),
            },
            preferred_sources: Some(strings(self.sources())),
            excluded_sources: Some(strings(CAM_TIER)),
            // An empty list ranks any HDR below none at all.
            hdr_formats: Some(strings(match self.hdr {
                GuideHdr::Sdr => &[],
                GuideHdr::Hdr10 => &["hdr10+", "hdr10", "hlg"],
                GuideHdr::DolbyVision => &["dolby_vision", "hdr10+", "hdr10", "hlg"],
            })),
            movie_min_size_mb: Some(movie_min),
            movie_max_size_mb: movie_max,
            episode_min_size_mb: Some(episode_min),
            episode_max_size_mb: episode_max,
            ..QualityStandards::default()
        }
    }

    fn video_codecs(self) -> Option<Vec<String>> {
        match self.codec {
            GuideCodec::Any => None,
            GuideCodec::PreferX265 => Some(strings(&["h265", "av1", "h264"])),
            // The preference would rank a 4K release below a 1080p one's codec.
            GuideCodec::AvoidX265 if self.resolution.is_uhd() => None,
            GuideCodec::AvoidX265 => Some(strings(&["h264", "h265"])),
        }
    }

    const fn sources(self) -> &'static [&'static str] {
        match self.size {
            // A small Blu-ray encode has lost more than a small web release.
            GuideSize::Small => &["WEB-DL", "WEBRip", "BluRay"],
            GuideSize::Balanced | GuideSize::High => &["BluRay", "WEB-DL", "WEBRip"],
            GuideSize::Remux => &["REMUX", "BluRay", "WEB-DL", "WEBRip"],
        }
    }

    /// The score upgrades stop at, and how much better a replacement must be.
    ///
    /// The score is that of a file which is just good enough, so it follows the
    /// scoring instead of being a guess. A lower resolution than the one wanted
    /// never ends the upgrades, whatever it scores (`target_resolution`).
    fn cutoff(self, standards: &QualityStandards) -> (i32, i32) {
        let first = |list: Option<&Vec<String>>| list.and_then(|items| items.first()).cloned();
        let last = |list: Option<&Vec<String>>| list.and_then(|items| items.last()).cloned();
        let best = CanonicalAttrs {
            resolution: standards.target_resolution.clone(),
            video_codec: first(standards.preferred_video_codecs.as_ref())
                .or_else(|| Some("h264".to_owned())),
            audio_codec: first(standards.preferred_audio_codecs.as_ref())
                .or_else(|| Some("aac".to_owned())),
            audio_channels: first(standards.preferred_audio_channels.as_ref())
                .or_else(|| Some("2.0".to_owned())),
            hdr_tokens: Some(
                first(standards.hdr_formats.as_ref())
                    .into_iter()
                    .collect::<Vec<_>>(),
            ),
            source: first(standards.preferred_sources.as_ref()),
            file_size_mb: standards.movie_min_size_mb,
            media_type: MediaType::Movie,
        };
        let score = |attrs: &CanonicalAttrs| score_media_file(Some(standards), attrs).score;
        let (good_enough, margin) = if self.upgrades == GuideUpgrades::Best {
            // Web releases are the best there is for most TV, so only someone
            // who asked for disc quality is kept waiting for a disc.
            let source = match self.size {
                GuideSize::Small | GuideSize::Balanced => Some("WEB-DL".to_owned()),
                GuideSize::High | GuideSize::Remux => best.source.clone(),
            };
            let margin = 2;
            let top = score(&CanonicalAttrs { source, ..best });
            (top - f64::from(margin), margin)
        } else {
            let remux = self.size == GuideSize::Remux;
            let acceptable = CanonicalAttrs {
                video_codec: last(standards.preferred_video_codecs.as_ref())
                    .or_else(|| best.video_codec.clone()),
                // Sound nobody asked about may be unknown: the analysis does
                // not name every codec.
                audio_codec: match self.audio {
                    GuideAudio::Any => None,
                    GuideAudio::Surround => best.audio_codec.clone(),
                    GuideAudio::Lossless => last(standards.preferred_audio_codecs.as_ref()),
                },
                audio_channels: match self.audio {
                    GuideAudio::Any => None,
                    // Not the last, rare layouts: a stereo file from a good
                    // source would pass then.
                    GuideAudio::Surround => Some("7.1".to_owned()),
                    GuideAudio::Lossless => Some("5.1".to_owned()),
                },
                hdr_tokens: Some(Vec::new()),
                // A file that was already there rarely says where it came from.
                // Only a remux has to.
                source: remux.then(|| "REMUX".to_owned()),
                ..best
            };
            (score(&acceptable), if remux { 2 } else { 5 })
        };
        #[expect(
            clippy::cast_possible_truncation,
            reason = "scores are between 0 and 100"
        )]
        let cutoff = good_enough.floor() as i32;
        (cutoff, margin)
    }

    fn formats(self) -> Vec<ProfileFormatScore> {
        let refuse = |slug: &str| ProfileFormatScore {
            format_slug: slug.to_owned(),
            score: 0,
            reject: true,
        };
        let lower = |slug: &str, score: i32| ProfileFormatScore {
            format_slug: slug.to_owned(),
            score,
            reject: false,
        };
        let mut formats = vec![refuse("full-disc"), refuse("3d"), refuse("upscaled")];
        if self.hdr != GuideHdr::DolbyVision {
            formats.push(refuse("dv-no-fallback"));
        }
        match self.codec {
            GuideCodec::Any => formats.push(lower("av1", -100)),
            GuideCodec::PreferX265 => {}
            GuideCodec::AvoidX265 => {
                formats.push(refuse("av1"));
                formats.push(refuse("x265-hd"));
            }
        }
        // The groups that make very small files are who a "small files" answer
        // is asking for.
        if self.size != GuideSize::Small {
            formats.push(lower("low-quality-group", -200));
        }
        formats
    }

    fn notes(self) -> Vec<GuideNote> {
        let mut notes = Vec::new();
        if self.resolution == GuideResolution::UhdOnly {
            notes.push(GuideNote::UhdOnlySkipsTitles);
        }
        if self.audio == GuideAudio::Lossless
            && matches!(self.size, GuideSize::Small | GuideSize::Balanced)
        {
            notes.push(GuideNote::LosslessNeedsLargerFiles);
        }
        if self.codec == GuideCodec::AvoidX265 && self.resolution.is_uhd() {
            notes.push(GuideNote::UhdIsAlwaysX265);
        }
        if self.resolution.is_uhd() && self.hdr != GuideHdr::DolbyVision {
            notes.push(GuideNote::DolbyVisionOnlyRefused);
        }
        notes
    }

    /// What the profile pickers show under the name.
    fn description(self) -> String {
        let resolution = match self.resolution {
            GuideResolution::Hd => "720p",
            GuideResolution::FullHd => "1080p",
            GuideResolution::PreferUhd => "4K when available, otherwise 1080p",
            GuideResolution::UhdOnly => "4K only",
        };
        let size = match self.size {
            GuideSize::Small => "small files",
            GuideSize::Balanced => "balanced size",
            GuideSize::High => "high quality",
            GuideSize::Remux => "untouched disc quality",
        };
        let mut parts = vec![resolution, size];
        match self.codec {
            GuideCodec::Any => {}
            GuideCodec::PreferX265 => parts.push("x265 preferred"),
            GuideCodec::AvoidX265 => parts.push("no x265 below 4K"),
        }
        match self.hdr {
            GuideHdr::Sdr => {}
            GuideHdr::Hdr10 => parts.push("HDR"),
            GuideHdr::DolbyVision => parts.push("Dolby Vision"),
        }
        match self.audio {
            GuideAudio::Any => {}
            GuideAudio::Surround => parts.push("surround sound"),
            GuideAudio::Lossless => parts.push("lossless sound"),
        }
        parts.push(match self.upgrades {
            GuideUpgrades::Never => "no upgrades",
            GuideUpgrades::Target => "upgrades until it fits",
            GuideUpgrades::Best => "keeps upgrading",
        });
        format!("Made by the quality guide: {}.", parts.join(", "))
    }
}
