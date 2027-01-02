//! Normalizes on-disk media files and parsed release titles into the single
//! canonical vocabulary that [`crate::standards::score_media_file`] scores
//! against (`Mydia.Quality.Attrs` and `Mydia.Library.Hdr`).

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::parser::ParsedQuality;
use crate::sources;

const BYTES_PER_MB: u64 = 1024 * 1024;

/// Canonical HDR base formats (`Mydia.Library.Hdr.base()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HdrBase {
    Hdr10,
    Hdr10Plus,
    Hlg,
}

/// Valid HDR preference-list strings (`Mydia.Library.Hdr.profile_format_strings/0`).
pub const VALID_HDR_FORMATS: &[&str] = &["dolby_vision", "hdr10+", "hdr10", "hlg"];

/// Canonical HDR representation (`Mydia.Library.Hdr`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HdrInfo {
    pub base: Option<HdrBase>,
    pub dv_profile: Option<u32>,
    pub bl_compat_id: Option<u32>,
}

impl HdrInfo {
    pub const fn is_dolby_vision(&self) -> bool {
        self.dv_profile.is_some()
    }

    /// Preference-list tokens for this file, most specific first.
    pub fn profile_tokens(&self) -> Vec<String> {
        let mut tokens = Vec::new();
        if self.is_dolby_vision() {
            tokens.push("dolby_vision".to_owned());
        }
        match self.base {
            Some(HdrBase::Hdr10Plus) => {
                tokens.push("hdr10+".to_owned());
                tokens.push("hdr10".to_owned());
            }
            Some(HdrBase::Hdr10) => tokens.push("hdr10".to_owned()),
            Some(HdrBase::Hlg) => tokens.push("hlg".to_owned()),
            None => {}
        }
        tokens
    }

    /// Human-readable HDR text (`Mydia.Library.Hdr.display/1`).
    pub const fn display(&self) -> Option<&'static str> {
        if self.is_dolby_vision() {
            Some("Dolby Vision")
        } else {
            match self.base {
                Some(HdrBase::Hdr10Plus) => Some("HDR10+"),
                Some(HdrBase::Hdr10) => Some("HDR10"),
                Some(HdrBase::Hlg) => Some("HLG"),
                None => None,
            }
        }
    }

    /// Whether this carries no HDR signal at all.
    pub fn is_sdr(&self) -> bool {
        self.profile_tokens().is_empty()
    }
}

/// Whether the scored media item is a movie or an episode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum MediaType {
    #[default]
    Movie,
    Episode,
}

/// On-disk media file attributes needed for quality scoring and upgrade checks.
#[derive(Debug, Clone, Default)]
pub struct MediaFileInput {
    pub resolution: Option<String>,
    pub codec: Option<String>,
    pub audio_codec: Option<String>,
    /// Untouched `metadata.audio_codec_raw` preserved before streaming normalization.
    pub audio_codec_raw: Option<String>,
    /// Channel count of the first audio stream, for a file whose
    /// `audio_codec_raw` does not say (older analyses stored none).
    pub audio_channel_count: Option<u32>,
    pub hdr_format: Option<HdrBase>,
    pub dolby_vision_profile: Option<u32>,
    pub dolby_vision_bl_compat_id: Option<u32>,
    /// `metadata.source` stored on the file, if present.
    pub source_metadata: Option<String>,
    pub relative_path: Option<String>,
    pub size_bytes: Option<u64>,
    pub analyzed: bool,
    /// Language tags ffprobe reported on the file's audio streams
    /// (`metadata.streams` of `type: audio`), used by the upgrade
    /// comparator's language verdict.
    pub audio_languages: Vec<String>,
}

/// Canonical scoring attributes produced by [`from_media_file`] or [`from_quality`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CanonicalAttrs {
    pub resolution: Option<String>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub audio_channels: Option<String>,
    /// `Some(vec![])` for an analyzed SDR file; `None` when a release title
    /// carried no HDR token so the upgrade comparator neutralizes the dimension.
    pub hdr_tokens: Option<Vec<String>>,
    pub source: Option<String>,
    pub file_size_mb: Option<i64>,
    pub media_type: MediaType,
}

const CANONICAL_RESOLUTIONS: &[&str] = &["360p", "480p", "576p", "720p", "1080p", "2160p", "4320p"];

const CANONICAL_SOURCES: &[&str] = &[
    "BluRay",
    "REMUX",
    "WEB-DL",
    "WEBRip",
    "HDTV",
    "SDTV",
    "DVD",
    "DVDRip",
    "CAM",
    "Telesync",
    "Telecine",
    "Screener",
    "Workprint",
    "PDTV",
];

const AUDIO_CODEC_PRIORITY: &[&str] = &[
    "atmos", "truehd", "dts-hd", "dts", "eac3", "ac3", "flac", "aac", "opus", "mp3",
];

static TRAILING_PAREN_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\s*\(.*\)\s*$").ok());

static BARE_ATMOS_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*atmos(\s+\S+)?\s*$").ok());

/// Normalizes an on-disk media file into canonical scoring attributes.
pub fn from_media_file(file: &MediaFileInput, media_type: MediaType) -> CanonicalAttrs {
    let audio_desc = file
        .audio_codec_raw
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(file.audio_codec.as_deref());
    let (audio_codec, named_channels) = split_audio(audio_desc);
    let audio_channels = named_channels.or_else(|| {
        let layout = match file.audio_channel_count? {
            0 => return None,
            1 => "1.0",
            2 => "2.0",
            3 | 4 => "2.1",
            5 | 6 => "5.1",
            7 => "6.1",
            _ => "7.1",
        };
        Some(layout.to_owned())
    });

    let hdr = HdrInfo {
        base: file.hdr_format,
        dv_profile: file.dolby_vision_profile,
        bl_compat_id: file.dolby_vision_bl_compat_id,
    };

    let raw_source = metadata_source(file);

    CanonicalAttrs {
        resolution: canonical_resolution(file.resolution.as_deref()),
        video_codec: canonical_video_codec(file.codec.as_deref()),
        audio_codec,
        audio_channels,
        hdr_tokens: Some(hdr.profile_tokens()),
        source: canonical_source(raw_source.as_deref()),
        file_size_mb: bytes_to_mb(file.size_bytes),
        media_type,
    }
}

/// Normalizes a parsed release quality into canonical scoring attributes.
pub fn from_quality(
    quality: &ParsedQuality,
    size_bytes: Option<u64>,
    media_type: MediaType,
) -> CanonicalAttrs {
    let (audio_codec, audio_channels) = split_release_audio(quality.audio.as_deref());

    let hdr = HdrInfo {
        base: quality.hdr_format,
        dv_profile: quality.dolby_vision.then_some(8),
        bl_compat_id: None,
    };
    let tokens = hdr.profile_tokens();
    let hdr_tokens = if tokens.is_empty() {
        None
    } else {
        Some(tokens)
    };

    CanonicalAttrs {
        resolution: canonical_resolution(quality.resolution.as_deref()),
        video_codec: canonical_video_codec(quality.codec.as_deref()),
        audio_codec,
        audio_channels,
        hdr_tokens,
        source: canonical_source(quality.source.as_deref()),
        file_size_mb: bytes_to_mb(size_bytes),
        media_type,
    }
}

fn metadata_source(file: &MediaFileInput) -> Option<String> {
    if let Some(src) = file.source_metadata.as_deref().filter(|s| !s.is_empty()) {
        return Some(src.to_owned());
    }
    if let Some(rel) = file.relative_path.as_deref() {
        let detected = sources::detect(rel);
        if sources::is_cam_tier(detected.as_deref()) {
            return detected;
        }
    }
    None
}

/// Canonical resolution string, or `None` when unknown (`Attrs.canonical_resolution/1`).
pub fn canonical_resolution(value: Option<&str>) -> Option<String> {
    let v = value?;
    if CANONICAL_RESOLUTIONS.contains(&v) {
        return Some(v.to_owned());
    }
    let mapped = match v {
        "4K" | "4k" | "UHD" => "2160p",
        "1440p" | "2K" | "FHD" => "1080p",
        "HD" => "720p",
        "SD" => "480p",
        _ => return None,
    };
    Some(mapped.to_owned())
}

/// Canonical video codec for a release-naming or analyzer spelling (`Attrs.canonical_video_codec/1`).
pub fn canonical_video_codec(value: Option<&str>) -> Option<String> {
    let raw = value?;
    let stripped = match TRAILING_PAREN_RE.as_ref() {
        Some(re) => re.replace(raw, ""),
        None => std::borrow::Cow::Borrowed(raw),
    };
    let normalized = stripped.trim().to_ascii_lowercase();
    let canonical = match normalized.as_str() {
        "h.264" | "h264" | "avc" | "x264" => "h264",
        "h.265" | "h265" | "hevc" | "x265" => "h265",
        "av1" => "av1",
        "vc1" | "vc-1" => "vc1",
        "mpeg2" | "mpeg-2" => "mpeg2",
        "vp9" => "vp9",
        "xvid" | "mpeg4" => "xvid",
        "divx" => "divx",
        _ => return None,
    };
    Some(canonical.to_owned())
}

/// Canonical source label, or `None` when unknown.
pub fn canonical_source(value: Option<&str>) -> Option<String> {
    let normalized = value?.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "bdrip" | "brrip" => Some("BluRay".to_owned()),
        // How files imported by older versions name a web release.
        "web" => Some("WEB-DL".to_owned()),
        _ => CANONICAL_SOURCES
            .iter()
            .find(|s| s.to_ascii_lowercase() == normalized)
            .map(|s| (*s).to_owned()),
    }
}

fn split_release_audio(audio: Option<&str>) -> (Option<String>, Option<String>) {
    if let Some(a) = audio
        && BARE_ATMOS_RE.as_ref().is_some_and(|re| re.is_match(a))
    {
        return (None, split_audio(Some(a)).1);
    }
    split_audio(audio)
}

fn split_audio(value: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(raw) = value else {
        return (None, None);
    };
    let tokens: Vec<String> = raw
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();

    let channels = tokens.iter().find_map(|tok| match tok.as_str() {
        "mono" | "1.0" => Some("1.0".to_owned()),
        "stereo" | "2.0" => Some("2.0".to_owned()),
        "2.1" => Some("2.1".to_owned()),
        "5.1" => Some("5.1".to_owned()),
        "6.1" => Some("6.1".to_owned()),
        "7.1" => Some("7.1".to_owned()),
        "7.1.2" => Some("7.1.2".to_owned()),
        "7.1.4" => Some("7.1.4".to_owned()),
        _ => None,
    });

    let codec = tokens
        .iter()
        .filter_map(|tok| match tok.as_str() {
            "aac" => Some("aac"),
            "ac3" | "dd" => Some("ac3"),
            "dd+" | "eac3" | "e-ac3" | "ddp" => Some("eac3"),
            "dts" => Some("dts"),
            "dts-hd" | "dtshd" | "dts:x" => Some("dts-hd"),
            "truehd" => Some("truehd"),
            "atmos" => Some("atmos"),
            "flac" => Some("flac"),
            "mp3" => Some("mp3"),
            "opus" => Some("opus"),
            "vorbis" => Some("vorbis"),
            _ => None,
        })
        .min_by_key(|c| {
            AUDIO_CODEC_PRIORITY
                .iter()
                .position(|p| p == c)
                .unwrap_or(AUDIO_CODEC_PRIORITY.len())
        })
        .map(str::to_owned);

    (codec, channels)
}

fn bytes_to_mb(bytes: Option<u64>) -> Option<i64> {
    bytes.and_then(|b| i64::try_from(b / BYTES_PER_MB).ok())
}
