//! Release title quality parser (`Mydia.Indexers.QualityParser` +
//! `Mydia.Library.ReleaseParser.QualityExtractor`).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::attrs::HdrBase;

/// Resolution assumed when measuring an untagged release against a profile
/// (`QualityParser.assumed_resolution/0`).
pub const ASSUMED_RESOLUTION: &str = "360p";

/// Quality attributes parsed from an indexer release title or filename.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ParsedQuality {
    pub resolution: Option<String>,
    pub source: Option<String>,
    pub codec: Option<String>,
    pub audio: Option<String>,
    pub hdr_format: Option<HdrBase>,
    pub dolby_vision: bool,
    pub proper: bool,
    pub repack: bool,
}

impl ParsedQuality {
    pub fn is_empty(&self) -> bool {
        self.resolution.is_none()
            && self.source.is_none()
            && self.codec.is_none()
            && self.audio.is_none()
            && self.hdr_format.is_none()
            && !self.dolby_vision
            && !self.proper
            && !self.repack
    }

    pub fn has_hdr(&self) -> bool {
        self.dolby_vision || self.hdr_format.is_some()
    }
}

/// Parses quality attributes from a release title (`QualityParser.parse/1`,
/// which delegates to `Mydia.Library.ReleaseParser`).
pub fn parse_release_quality(title: &str) -> ParsedQuality {
    // Replace `/` with space so compound tags like "1080p / x264" survive.
    let normalized = title.replace('/', " ");
    let quality = mydia_release_parser::parse(&normalized).quality;
    ParsedQuality {
        resolution: quality.resolution,
        source: quality.source,
        codec: quality.codec,
        audio: quality.audio,
        hdr_format: quality.hdr_format.map(|hdr| match hdr {
            mydia_release_parser::HdrBase::Hdr10 => HdrBase::Hdr10,
            mydia_release_parser::HdrBase::Hdr10Plus => HdrBase::Hdr10Plus,
            mydia_release_parser::HdrBase::Hlg => HdrBase::Hlg,
        }),
        dolby_vision: quality.dolby_vision,
        proper: quality.proper,
        repack: quality.repack,
    }
}

/// Resolution to judge a release by (`QualityParser.effective_resolution/1`).
pub fn effective_resolution(quality: Option<&ParsedQuality>) -> &str {
    quality
        .and_then(|q| q.resolution.as_deref())
        .unwrap_or(ASSUMED_RESOLUTION)
}

/// TRaSH-tier quality score (`QualityParser.quality_score/1`).
pub fn quality_score(quality: &ParsedQuality) -> i32 {
    resolution_tier_score(quality.resolution.as_deref())
        + source_tier_score(quality.source.as_deref())
        + codec_tier_score(quality.codec.as_deref())
        + audio_tier_score(quality.audio.as_deref())
        + hdr_tier_score(quality)
        + if quality.proper { 25 } else { 0 }
        + if quality.repack { 15 } else { 0 }
}

fn resolution_tier_score(res: Option<&str>) -> i32 {
    match res {
        Some("2160p") => 1000,
        Some("1080p") => 800,
        Some("720p") => 600,
        Some("576p") => 400,
        Some("480p") => 300,
        Some("360p") => 200,
        _ => 0,
    }
}

fn source_tier_score(src: Option<&str>) -> i32 {
    match src {
        Some("REMUX") => 500,
        Some("BluRay") => 450,
        Some("WEB-DL") => 400,
        Some("WEBRip") => 350,
        Some("HDTV") => 300,
        Some("DVDRip") => 250,
        Some("DVD") => 200,
        Some("SDTV" | "PDTV") => 150,
        Some("Telecine") => 100,
        Some("Telesync") => 75,
        Some("Screener") => 50,
        Some("CAM" | "Workprint") => 25,
        _ => 0,
    }
}

fn codec_tier_score(codec: Option<&str>) -> i32 {
    match codec {
        Some("x265" | "H.265") => 150,
        Some("AV1") => 140,
        Some("x264" | "H.264") => 100,
        Some("VP9") => 80,
        Some("XviD") => 50,
        Some("DivX") => 40,
        _ => 0,
    }
}

fn audio_tier_score(audio: Option<&str>) -> i32 {
    let Some(label) = audio else {
        return 0;
    };
    let stripped = strip_trailing_channel_layout(label);
    match stripped {
        "TrueHD Atmos" => 200,
        "DTS:X" => 190,
        "TrueHD" => 180,
        "DTS-HD MA" => 170,
        "DTS-HD" => 160,
        "FLAC" => 150,
        "DD+" => 120,
        "DTS" => 100,
        "AC3" => 80,
        "AAC" => 60,
        "Opus" => 50,
        "Vorbis" => 40,
        "MP3" => 30,
        _ => 0,
    }
}

fn strip_trailing_channel_layout(label: &str) -> &str {
    if let Some((prefix, suffix)) = label.rsplit_once(' ') {
        let bytes = suffix.as_bytes();
        let is_d_dot_d = bytes.len() == 3
            && bytes[0].is_ascii_digit()
            && bytes[1] == b'.'
            && bytes[2].is_ascii_digit();
        if is_d_dot_d {
            return prefix;
        }
    }
    label
}

fn hdr_tier_score(quality: &ParsedQuality) -> i32 {
    if quality.dolby_vision {
        100
    } else {
        match quality.hdr_format {
            Some(HdrBase::Hdr10Plus) => 80,
            Some(HdrBase::Hdr10 | HdrBase::Hlg) => 60,
            None => 0,
        }
    }
}
