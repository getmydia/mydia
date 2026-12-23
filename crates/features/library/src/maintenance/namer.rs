//! `TRaSH` Guides-compatible filename generation (`Mydia.Library.FileNamer`,
//! `ReleaseGroup.not_a_group?/1`).

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::entities::media_files;
use crate::files::hdr_display;

/// Quality metadata fed into [`generate_movie_filename`] and
/// [`generate_episode_filename`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QualityInfo {
    pub resolution: Option<String>,
    pub source: Option<String>,
    pub codec: Option<String>,
    pub audio: Option<String>,
    pub hdr_format: Option<String>,
    pub dolby_vision: bool,
    pub proper: bool,
    pub repack: bool,
}

impl QualityInfo {
    /// Builds `QualityInfo` from a `media_files` row (`FileRenamer.build_quality_info/1`).
    pub fn from_media_file(mf: &media_files::Model) -> Self {
        let source = mf
            .metadata
            .as_deref()
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
            .and_then(|v| v.get("source").and_then(Value::as_str).map(str::to_owned));
        Self {
            resolution: mf.resolution.clone(),
            source,
            codec: mf.codec.clone(),
            audio: mf.audio_codec.clone(),
            hdr_format: mf.hdr_format.clone(),
            dolby_vision: mf.dolby_vision_profile.is_some(),
            proper: false,
            repack: false,
        }
    }

    /// Parses quality info from a release title or filename (`QualityParser.parse/1`).
    pub fn from_release_title(title: &str) -> Self {
        let parsed = mydia_quality::parse_release_quality(title);
        Self {
            resolution: parsed.resolution,
            source: parsed.source,
            codec: parsed.codec,
            audio: parsed.audio,
            hdr_format: parsed.hdr_format.map(|h| match h {
                mydia_quality::HdrBase::Hdr10 => "hdr10".to_owned(),
                mydia_quality::HdrBase::Hdr10Plus => "hdr10_plus".to_owned(),
                mydia_quality::HdrBase::Hlg => "hlg".to_owned(),
            }),
            dolby_vision: parsed.dolby_vision,
            proper: parsed.proper,
            repack: parsed.repack,
        }
    }
}

#[expect(
    clippy::expect_used,
    reason = "static regex patterns, exercised by unit tests"
)]
mod patterns {
    use super::{LazyLock, Regex};

    pub static MULTI_SPACE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\s+").expect("multi-space regex"));
    pub static GROUP_TAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?<group>[^\[\]\s]+)(?<tag>\s*\[[^\[\]]*\])?$").expect("group tail regex")
    });
    pub static RESOLUTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\d{3,4}[pi]$").expect("resolution regex"));
    pub static COMBINED_MARKER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\d{3,4}[pPiIkK]?\.[A-Z0-9]+$").expect("combined"));
    pub static DDP_CHANNEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^DD[P]?\d+(?:\.\d+)?$").expect("ddp"));
    pub static DOTTED_CODEC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:[HX]\.?\d{3}|HEVC|AVC)$").expect("dotted codec"));
    pub static CONTAINS_RES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:360p|480p|540p|576p|720p|1080p|1440p|2160p|4320p|4K|8K|UHD)\b")
            .expect("contains res")
    });
    pub static EP_IN_GROUP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:S\d{1,3}E\d{1,4}|E\d{1,4})(?:[-\s.]?E?\d{1,4})*").expect("ep in group")
    });
    pub static VIDEO_EXT_TAIL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\.(?:mkv|mp4|avi)$").expect("ext tail"));
}

const QUALITY_MARKER_WORDS: &[&str] = &[
    "web",
    "bluray",
    "bdrip",
    "brrip",
    "webrip",
    "webdl",
    "hdtv",
    "dvd",
    "dvdrip",
    "dvdscr",
    "remux",
    "hdr",
    "hdr10",
    "hdr10+",
    "dolbyvision",
    "dovi",
    "dv",
    "atmos",
    "dts",
    "dts-x",
    "dts-hd",
    "truehd",
    "aac",
    "ac3",
    "dd",
    "ddp",
    "eac3",
    "hevc",
    "avc",
    "xvid",
    "divx",
    "vp9",
    "av1",
    "nvenc",
    "opus",
    "vorbis",
    "flac",
    "mp3",
    "x264",
    "x265",
    "h264",
    "h265",
    "proper",
    "repack",
    "internal",
    "limited",
    "unrated",
    "extended",
    "theatrical",
    "hybrid",
    "amzn",
    "nf",
    "atvp",
    "dsnp",
    "hmax",
    "hulu",
    "pmtp",
    "pcok",
    "stan",
    "4k",
    "8k",
    "uhd",
    "720p",
    "1080p",
    "2160p",
    "360p",
    "480p",
    "540p",
    "576p",
    "1440p",
    "4320p",
    "ddp5",
    "ddp7",
    "dd5",
    "dd7",
    "ddp51",
    "ddp71",
    "dd51",
    "dd71",
    "ddp20",
    "dd20",
    "aac20",
    "aac51",
];

const DASHED_MARKERS: &[&str] = &["web-dl", "web-rip", "blu-ray", "dts-hd", "dts-x", "dts-es"];

/// Sanitizes a title for use in a filename (`FileNamer.sanitize_title/1`).
pub fn sanitize_title(title: &str) -> String {
    let s = title
        .replace(':', " -")
        .replace(['/', '\\', '|'], "-")
        .replace(['<', '>', '?', '*'], "")
        .replace('"', "'")
        .replace('&', "and");
    patterns::MULTI_SPACE.replace_all(&s, " ").trim().to_owned()
}

/// Generates a movie filename (`FileNamer.generate_movie_filename/3`).
pub fn generate_movie_filename(
    title: &str,
    year: Option<i32>,
    quality: &QualityInfo,
    original_filename: &str,
) -> String {
    let (base_name, ext) = split_ext(original_filename);
    let release_group = extract_release_group(base_name);
    let mut parts = vec![sanitize_title(title)];
    // Elixir's `"(#{media_item.year})"`: a movie with no year still gets an
    // empty `()`, unlike the episode name's `if media_item.year`.
    parts.push(format!(
        "({})",
        year.map_or_else(String::new, |y| y.to_string())
    ));
    push_quality_tags(&mut parts, quality);
    finish_name(&parts, release_group.as_deref(), ext)
}

/// Generates a TV episode filename (`FileNamer.generate_episode_filename/4`).
pub fn generate_episode_filename(
    show_title: &str,
    show_year: Option<i32>,
    season: i32,
    episode: i32,
    episode_title: Option<&str>,
    quality: &QualityInfo,
    original_filename: &str,
) -> String {
    let (base_name, ext) = split_ext(original_filename);
    let release_group = extract_release_group(base_name);
    let mut parts = vec![sanitize_title(show_title)];
    if let Some(y) = show_year {
        parts.push(format!("({y})"));
    }
    parts.push(format!("- S{season:02}E{episode:02} -"));
    if let Some(ep_t) = episode_title {
        let sanitized = sanitize_title(ep_t);
        if !sanitized.is_empty() {
            parts.push(sanitized);
        }
    }
    push_quality_tags(&mut parts, quality);
    finish_name(&parts, release_group.as_deref(), ext)
}

fn split_ext(filename: &str) -> (&str, &str) {
    match Path::new(filename).extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => {
            let split = filename.len() - ext.len() - 1;
            (&filename[..split], &filename[split..])
        }
        _ => (filename, ""),
    }
}

fn push_quality_tags(parts: &mut Vec<String>, q: &QualityInfo) {
    let mut qparts: Vec<&str> = Vec::new();
    if let Some(src) = q.source.as_deref().filter(|s| !s.is_empty()) {
        qparts.push(src);
    }
    if let Some(res) = q.resolution.as_deref().filter(|s| !s.is_empty()) {
        qparts.push(res);
    }
    if q.proper {
        qparts.push("Proper");
    }
    if q.repack {
        qparts.push("Repack");
    }
    if !qparts.is_empty() {
        parts.push(format!("[{}]", qparts.join("-")));
    }
    if let Some(audio) = q.audio.as_deref().filter(|s| !s.is_empty()) {
        parts.push(format!("[{audio}]"));
    }
    if let Some(hdr) = hdr_display(q.hdr_format.as_deref(), q.dolby_vision.then_some(8)) {
        parts.push(format!("[{hdr}]"));
    }
    if let Some(codec) = q.codec.as_deref().filter(|s| !s.is_empty()) {
        parts.push(format!("[{codec}]"));
    }
}

fn finish_name(parts: &[String], release_group: Option<&str>, ext: &str) -> String {
    let mut base = parts.join(" ");
    if let Some(group) = release_group
        && !group.is_empty()
    {
        base.push('-');
        base.push_str(group);
    }
    base.push_str(ext);
    base
}

fn not_a_group(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    word.len() < 2
        || QUALITY_MARKER_WORDS.contains(&lower.as_str())
        || patterns::COMBINED_MARKER.is_match(word)
        || patterns::DDP_CHANNEL.is_match(word)
        || patterns::DOTTED_CODEC.is_match(word)
        || patterns::CONTAINS_RES.is_match(word)
        || patterns::EP_IN_GROUP.is_match(word)
}

pub fn extract_release_group(base_name: &str) -> Option<String> {
    let (before, tail) = base_name.rsplit_once('-')?;
    let tail = patterns::VIDEO_EXT_TAIL.replace(tail.trim(), "");
    let caps = patterns::GROUP_TAIL.captures(&tail)?;
    let group = caps.name("group")?.as_str();
    let tag = caps.name("tag").map_or("", |m| m.as_str());
    if !group_position(before, group) {
        return None;
    }
    if tag.starts_with('[') {
        Some(format!("{group}{tag}"))
    } else {
        Some(group.to_owned())
    }
}

fn group_position(before: &str, group: &str) -> bool {
    if not_a_group(group) || patterns::RESOLUTION.is_match(group) {
        return false;
    }
    let last_word = before.split([' ', '.']).next_back().unwrap_or("");
    let dashed = format!("{last_word}-{group}").to_ascii_lowercase();
    if DASHED_MARKERS.contains(&dashed.as_str()) {
        return false;
    }
    if before.ends_with(char::is_whitespace) {
        return false;
    }
    if before.ends_with([']', ')']) {
        return true;
    }
    if !before.contains(char::is_whitespace) {
        return true;
    }
    not_a_group(last_word)
}

#[cfg(test)]
mod tests {
    use super::{
        QualityInfo, extract_release_group, generate_episode_filename, generate_movie_filename,
        sanitize_title,
    };

    #[test]
    fn generates_movie_and_episode_names_matching_elixir() {
        let q = QualityInfo {
            resolution: Some("1080p".to_owned()),
            source: Some("BluRay".to_owned()),
            codec: Some("x264".to_owned()),
            audio: Some("DTS".to_owned()),
            hdr_format: None,
            dolby_vision: false,
            proper: false,
            repack: false,
        };
        assert_eq!(
            generate_movie_filename(
                "The Matrix",
                Some(1999),
                &q,
                "The.Matrix.1999.1080p.BluRay.x264.DTS-GROUP.mkv"
            ),
            "The Matrix (1999) [BluRay-1080p] [DTS] [x264]-GROUP.mkv"
        );
        // A movie with no year keeps Elixir's empty parentheses.
        assert_eq!(
            generate_movie_filename("Unknown Film", None, &q, "Unknown.Film.mkv"),
            "Unknown Film () [BluRay-1080p] [DTS] [x264].mkv"
        );
        assert_eq!(
            generate_episode_filename(
                "Breaking Bad",
                Some(2008),
                1,
                1,
                Some("Pilot"),
                &QualityInfo { audio: None, ..q },
                "Breaking.Bad.S01E01.1080p.BluRay.x264-GROUP.mkv"
            ),
            "Breaking Bad (2008) - S01E01 - Pilot [BluRay-1080p] [x264]-GROUP.mkv"
        );
        assert_eq!(sanitize_title("Law & Order"), "Law and Order");
        assert_eq!(
            extract_release_group("Show (2020) - S01E01 - Pilot WEBDL-1080p"),
            None
        );
    }
}
