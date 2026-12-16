//! Release title quality parser (`Mydia.Indexers.QualityParser` +
//! `Mydia.Library.ReleaseParser.QualityExtractor`).

use std::sync::LazyLock;

use regex::Regex;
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

static SITE_PREFIX_BRACKET_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*[\[\(\{]\s*www\.[\w.-]+\s*[\]\)\}]\s*").ok());
static SITE_PREFIX_SEP_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*www\.[\w-]+(?:\.[\w-]+)*\s*[-–—:|]+\s*").ok());
static SITE_PREFIX_SPACE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*www\.[\w-]+\.[a-z]{2,6}\s+").ok());
static EXTENSION_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)\.(mkv|mp4|avi|m4v|mov|wmv|flv|webm|ts|mpg|mpeg|iso|m2ts)$").ok()
});
static REPOSTER_SUFFIX_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:-(?:RP|1|NZBGeek|Obfuscated|Scrambled|sample|Pre|postbot|xpost|Rakuv[a-z0-9]*|WhiteRev|BUYMORE|AsRequested|AlternativeToRequested|GEROV|Z0iDS3N|Chamele0n|4P|4Planet|AlteZachen|RePACKPOST))+$").ok()
});
static RELEASE_GROUP_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:[-.]|\s{2,})([A-Z0-9]+(?:[.\s][A-Z0-9]+)?)(?:\[[^\]]+\])?\s*$").ok()
});
static PRIMARY_YEAR_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[\(\[](19\d{2}|20\d{2})[\)\]]").ok());
static SECONDARY_YEAR_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:^|[^0-9])(19\d{2}|20\d{2})(?:[^0-9]|$)").ok());
static EPISODE_MARKER_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|[\s._\-\[\(])(S\d{1,4}(?:E\d{1,4})+|S\d{1,4}|\d{1,2}x\d{1,4})(?:$|[\s._\-\]\)])",
    )
    .ok()
});
static RESOLUTION_ANCHOR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^0-9a-zA-Z])(?:(?:360|480|540|576|720|1080|1440|2160|4320)[pi]|4K|8K|UHD)(?:[^a-zA-Z]|$)").ok()
});
static RESOLUTION_EXTRACT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^0-9a-zA-Z])(?:((?:360|480|540|576|720|1080|1440|2160|4320)[pi])|(4K)|(8K)|(UHD))(?:[^a-zA-Z]|$)").ok()
});
static GLUED_RES_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)^([a-zA-Z][a-zA-Z-]*?)-?((?:360|480|540|576|720|1080|1440|2160|4320)[pi])$")
        .ok()
});

/// Parses quality attributes from a release title (`QualityParser.parse/1`).
pub fn parse_release_quality(title: &str) -> ParsedQuality {
    // Replace `/` with space so compound tags like "1080p / x264" survive.
    let normalized = title.replace('/', " ");
    let basename = normalized.rsplit('\\').next().unwrap_or(&normalized);
    let cleaned = strip_site_prefix(basename);
    let without_ext = strip_extension(&cleaned);
    let (prepared, group_offset) = strip_trailing_group(without_ext);

    let boundary = title_boundary(&prepared);
    let tokens = tokenize(&prepared, boundary);

    let resolution = extract_resolution(&tokens);
    let source = extract_source(&tokens, boundary, group_offset);
    let codec = extract_codec(&tokens);
    let (hdr_format, dolby_vision) = extract_hdr(&tokens);
    let audio = extract_audio(&tokens);
    let proper = tokens.iter().any(|t| t.text.eq_ignore_ascii_case("PROPER"));
    let repack = tokens
        .iter()
        .any(|t| t.text.eq_ignore_ascii_case("REPACK") || t.text.eq_ignore_ascii_case("RERIP"));

    ParsedQuality {
        resolution,
        source,
        codec,
        audio,
        hdr_format,
        dolby_vision,
        proper,
        repack,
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

fn strip_site_prefix(input: &str) -> String {
    let mut s = input.to_owned();
    for re in [
        SITE_PREFIX_BRACKET_RE.as_ref(),
        SITE_PREFIX_SEP_RE.as_ref(),
        SITE_PREFIX_SPACE_RE.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        let next = re.replace(&s, "").into_owned();
        if next.len() != s.len() {
            s = next;
            break;
        }
    }
    if s.trim().is_empty() {
        input.to_owned()
    } else {
        s
    }
}

fn strip_extension(input: &str) -> &str {
    match EXTENSION_RE.as_ref().and_then(|re| re.find(input)) {
        Some(m) => &input[..m.start()],
        None => input,
    }
}

fn strip_trailing_group(input: &str) -> (String, Option<usize>) {
    let trimmed = match REPOSTER_SUFFIX_RE.as_ref().and_then(|re| re.find(input)) {
        Some(m) => &input[..m.start()],
        None => input,
    };
    let normalized: String = trimmed
        .chars()
        .map(|c| if c == '.' || c == '_' { ' ' } else { c })
        .collect();

    if let Some(m) = RELEASE_GROUP_RE
        .as_ref()
        .and_then(|re| re.captures(&normalized))
        && let Some(whole) = m.get(0)
    {
        let sep_offset = whole.start();
        let sep_byte = input.as_bytes().get(sep_offset).copied();
        if sep_byte == Some(b'-') {
            let group_token = m.get(1).map_or("", |g| g.as_str());
            // Do not treat codec suffixes like "x264" or compound tokens like
            // "WEB-DL" / "DTS-HD" / "H-264" as a release group.
            if !is_protected_dash_tail(trimmed, sep_offset, group_token) {
                let mut out = input.to_owned();
                if sep_offset < out.len() {
                    out.replace_range(sep_offset..=sep_offset, " ");
                }
                return (out, Some(sep_offset));
            }
        }
    }
    (input.to_owned(), None)
}

fn is_protected_dash_tail(input: &str, dash_offset: usize, tail: &str) -> bool {
    let tail_upper = tail.to_ascii_uppercase();
    if matches!(
        tail_upper.as_str(),
        "DL" | "RIP"
            | "HD"
            | "MA"
            | "X"
            | "PLUS"
            | "264"
            | "265"
            | "1080P"
            | "720P"
            | "2160P"
            | "480P"
            | "X264"
            | "X265"
            | "H264"
            | "H265"
            | "HEVC"
            | "AVC"
            | "AV1"
            | "XVID"
            | "DIVX"
            | "BLURAY"
            | "WEBRIP"
            | "REMUX"
            | "PROPER"
            | "REPACK"
            | "HDR"
            | "HDR10"
            | "ATMOS"
            | "TRUEHD"
            | "FLAC"
            | "AAC"
            | "AC3"
            | "EAC3"
            | "DDP"
            | "DTS"
    ) {
        return true;
    }
    let prefix_before_dash = &input[..dash_offset];
    let last_word = prefix_before_dash
        .rsplit(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(last_word.as_str(), "WEB" | "DTS" | "H" | "CAM" | "HD")
        && matches!(
            tail_upper.as_str(),
            "DL" | "RIP" | "HD" | "X" | "264" | "265" | "CAM" | "TS" | "TC"
        )
}

fn title_boundary(input: &str) -> usize {
    let episode_pos = EPISODE_MARKER_RE
        .as_ref()
        .and_then(|re| re.captures(input))
        .and_then(|c| c.get(1))
        .map(|m| m.start());

    let primary_year_pos = PRIMARY_YEAR_RE
        .as_ref()
        .and_then(|re| re.find(input))
        .map(|m| m.start());

    let year_pos = primary_year_pos.or_else(|| {
        SECONDARY_YEAR_RE
            .as_ref()
            .and_then(|re| re.captures(input))
            .and_then(|c| c.get(1))
            .map(|m| m.start())
    });

    // If year is at offset 0 before an episode marker ("2001 A Space Odyssey S01E01"),
    // treat year as part of the title.
    let year_pos = match (year_pos, episode_pos) {
        (Some(0), Some(_)) => None,
        _ => year_pos,
    };

    let resolution_pos = RESOLUTION_ANCHOR_RE
        .as_ref()
        .and_then(|re| re.find(input))
        .map(|m| {
            let s = m.as_str();
            let trim_lead = s.bytes().take_while(|b| !b.is_ascii_alphanumeric()).count();
            m.start() + trim_lead
        });

    [episode_pos, year_pos, resolution_pos]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(input.len())
}

#[derive(Debug, Clone)]
struct Tok {
    text: String,
    offset: usize,
    len: usize,
}

fn tokenize(input: &str, boundary: usize) -> Vec<Tok> {
    let mut raw = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if is_sep(b, i >= boundary) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && !is_sep(bytes[i], i >= boundary) {
            i += 1;
        }
        let slice = &input[start..i];
        split_compound_token(slice, start, start >= boundary, &mut raw);
    }
    raw
}

fn is_sep(b: u8, past_boundary: bool) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'.' | b'_' | b'[' | b']' | b'(' | b')' | b'{' | b'}' | b','
        )
        || (past_boundary && b == b'"')
}

fn split_compound_token(slice: &str, offset: usize, past_boundary: bool, out: &mut Vec<Tok>) {
    // Glued resolution (e.g. Bluray1080p, HDTV-720p)
    if let Some(caps) = GLUED_RES_RE.as_ref().and_then(|re| re.captures(slice))
        && let (Some(left), Some(right)) = (caps.get(1), caps.get(2))
    {
        let left_up = left.as_str().to_ascii_uppercase();
        if is_known_source_prefix(&left_up) {
            out.push(Tok {
                text: left.as_str().to_owned(),
                offset,
                len: left.len(),
            });
            out.push(Tok {
                text: right.as_str().to_owned(),
                offset: offset + right.start(),
                len: right.len(),
            });
            return;
        } else if left_up == "HD" {
            out.push(Tok {
                text: right.as_str().to_owned(),
                offset: offset + right.start(),
                len: right.len(),
            });
            return;
        }
    }

    // Compound dashes in metadata zone (WEB-DL, WEB-Rip, DTS-HD, etc.)
    if slice.contains('-') {
        let upper = slice.to_ascii_uppercase();
        let is_compound = matches!(
            upper.as_str(),
            "WEB-DL" | "WEB-RIP" | "H-265" | "H-264" | "DTS-HD" | "DTS-X"
        );
        let split_anyway = past_boundary
            && !matches!(
                upper.as_str(),
                "WEB-DL"
                    | "WEB-RIP"
                    | "WEB-DLRIP"
                    | "WEB-DLMUX"
                    | "WEB-HDRIP"
                    | "E-AC3"
                    | "E-AC-3"
                    | "AAC-LC"
                    | "HD-CAM"
                    | "CAM-RIP"
                    | "HD-TS"
                    | "HD-TC"
                    | "DVD-R"
                    | "HDR10-PLUS"
            )
            && slice.split('-').any(is_split_worthy_dash_part);

        if is_compound || split_anyway {
            let mut cur_offset = offset;
            for part in slice.split('-') {
                if !part.is_empty() {
                    out.push(Tok {
                        text: part.to_owned(),
                        offset: cur_offset,
                        len: part.len(),
                    });
                }
                cur_offset += part.len() + 1;
            }
            return;
        }
    }

    out.push(Tok {
        text: slice.to_owned(),
        offset,
        len: slice.len(),
    });
}

fn is_known_source_prefix(upper: &str) -> bool {
    matches!(
        upper,
        "BLURAY"
            | "BLU-RAY"
            | "BDRIP"
            | "BRRIP"
            | "REMUX"
            | "BDREMUX"
            | "UHDREMUX"
            | "WEB"
            | "WEB-DL"
            | "WEBDL"
            | "WEBRIP"
            | "WEB-RIP"
            | "HDTV"
            | "PDTV"
            | "SDTV"
            | "DVD"
            | "DVDRIP"
    )
}

fn is_split_worthy_dash_part(part: &str) -> bool {
    let up = part.to_ascii_uppercase();
    matches!(
        up.as_str(),
        "X264"
            | "X265"
            | "H264"
            | "H265"
            | "HEVC"
            | "AVC"
            | "AV1"
            | "VP9"
            | "XVID"
            | "DIVX"
            | "AAC"
            | "AC3"
            | "EAC3"
            | "DDP"
            | "DTS"
            | "FLAC"
            | "OPUS"
            | "TRUEHD"
            | "ATMOS"
            | "PROPER"
            | "REPACK"
            | "RERIP"
            | "REMUX"
            | "BLURAY"
            | "BDRIP"
            | "BRRIP"
            | "WEBRIP"
            | "HDTV"
            | "1080P"
            | "720P"
            | "2160P"
            | "480P"
    )
}

fn extract_resolution(tokens: &[Tok]) -> Option<String> {
    for tok in tokens {
        if let Some(caps) = RESOLUTION_EXTRACT_RE
            .as_ref()
            .and_then(|re| re.captures(&tok.text))
        {
            if let Some(m) = caps.get(1) {
                let lower = m.as_str().to_ascii_lowercase();
                if lower == "1440p" || lower == "1440i" {
                    return Some("1080p".to_owned());
                }
                if let Some(stem) = lower.strip_suffix('i') {
                    return Some(format!("{stem}p"));
                }
                return Some(lower);
            }
            if caps.get(2).is_some() || caps.get(4).is_some() {
                return Some("2160p".to_owned());
            }
            if caps.get(3).is_some() {
                return Some("4320p".to_owned());
            }
        }
    }
    None
}

fn extract_source(tokens: &[Tok], boundary: usize, group_offset: Option<usize>) -> Option<String> {
    let mut best: Option<(i32, usize, &'static str)> = None;

    for (idx, tok) in tokens.iter().enumerate() {
        if group_offset.is_some_and(|go| tok.offset > go) {
            continue;
        }
        let in_title_zone = tok.offset < boundary;
        let next = tokens.get(idx + 1).map(|t| t.text.as_str());
        let raw = tok.text.trim_end_matches(['+', '!', '?']);
        let upper = raw.to_ascii_uppercase();

        let candidate: Option<(i32, &'static str)> = if upper == "WEB" {
            match next.map(str::to_ascii_uppercase).as_deref() {
                Some("DL") => Some((95 - if in_title_zone { 20 } else { 0 }, "WEB-DL")),
                Some("RIP") => Some((90 - if in_title_zone { 30 } else { 0 }, "WEBRip")),
                _ if !in_title_zone => Some((85, "WEB-DL")),
                _ => None,
            }
        } else {
            classify_source_token(raw, &upper, in_title_zone)
        };

        if let Some((score, label)) = candidate {
            // Threshold 50 filters out title-zone penalties on ambiguous words.
            if score >= 50
                && best
                    .as_ref()
                    .is_none_or(|(best_score, _, _)| score > *best_score)
            {
                best = Some((score, idx, label));
            }
        }
    }

    best.map(|(_, _, label)| label.to_owned())
}

fn classify_source_token(
    raw: &str,
    upper: &str,
    in_title_zone: bool,
) -> Option<(i32, &'static str)> {
    match upper {
        "REMUX" | "BDREMUX" | "UHDREMUX" => {
            Some((100 - if in_title_zone { 20 } else { 0 }, "REMUX"))
        }
        "BLURAY" | "BLU-RAY" | "BD" | "MBLURAY" | "UHDBD" | "UHD2BD" | "BDRIP" | "UHDBDRIP"
        | "BRRIP" => Some((95 - if in_title_zone { 20 } else { 0 }, "BluRay")),
        "WEB-DL" | "WEBDL" | "WEB-DLRIP" | "WEB-DLMUX" | "WEB-HDRIP" => {
            Some((95 - if in_title_zone { 20 } else { 0 }, "WEB-DL"))
        }
        "WEBRIP" | "WEB-RIP" => Some((90 - if in_title_zone { 30 } else { 0 }, "WEBRip")),
        "HDTV" => Some((90 - if in_title_zone { 20 } else { 0 }, "HDTV")),
        "PDTV" => Some((90 - if in_title_zone { 20 } else { 0 }, "PDTV")),
        "SDTV" => Some((90 - if in_title_zone { 20 } else { 0 }, "SDTV")),
        "DVDRIP" => Some((90 - if in_title_zone { 20 } else { 0 }, "DVDRip")),
        "DVD" | "DVDR" | "DVD-R" | "MDVDR" | "DVD5" | "DVD9" => {
            Some((80 - if in_title_zone { 40 } else { 0 }, "DVD"))
        }
        "HDCAM" | "HD-CAM" | "CAMRIP" | "CAM-RIP" | "HQCAM" => {
            if in_title_zone {
                None
            } else {
                Some((75, "CAM"))
            }
        }
        "TELESYNC" | "HDTS" | "HD-TS" | "PDVD" | "PREDVD" => {
            if in_title_zone {
                None
            } else {
                Some((75, "Telesync"))
            }
        }
        "TELECINE" | "HDTC" | "HD-TC" => {
            if in_title_zone {
                None
            } else {
                Some((75, "Telecine"))
            }
        }
        "DVDSCR" | "BDSCR" | "WEBSCR" | "SCREENER" | "DVDSCREENER" | "BDSCREENER" => {
            if in_title_zone {
                None
            } else {
                Some((75, "Screener"))
            }
        }
        "WORKPRINT" => {
            if in_title_zone {
                None
            } else {
                Some((75, "Workprint"))
            }
        }
        // Short scene abbreviations require exact uppercase and metadata zone.
        "CAM" if !in_title_zone && raw == "CAM" => Some((70, "CAM")),
        "TS" if !in_title_zone && raw == "TS" => Some((70, "Telesync")),
        "TC" if !in_title_zone && raw == "TC" => Some((70, "Telecine")),
        "SCR" if !in_title_zone && raw == "SCR" => Some((70, "Screener")),
        "WP" if !in_title_zone && raw == "WP" => Some((70, "Workprint")),
        _ => None,
    }
}

fn extract_codec(tokens: &[Tok]) -> Option<String> {
    for (idx, tok) in tokens.iter().enumerate() {
        let up = tok.text.to_ascii_uppercase();
        let canonical = match up.as_str() {
            "X265" => Some("x265"),
            "H265" | "HEVC" => Some("H.265"),
            "X264" => Some("x264"),
            "H264" | "AVC" => Some("H.264"),
            "XVID" => Some("XviD"),
            "DIVX" => Some("DivX"),
            "VP9" => Some("VP9"),
            "AV1" => Some("AV1"),
            "NVENC" => Some("NVENC"),
            "H" | "X" => {
                if let Some(next) = tokens.get(idx + 1)
                    && (next.text == "264" || next.text == "265")
                    && next.offset == tok.offset + tok.len + 1
                {
                    if up == "H" {
                        Some(if next.text == "265" { "H.265" } else { "H.264" })
                    } else {
                        Some(if next.text == "265" { "x265" } else { "x264" })
                    }
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(c) = canonical {
            return Some(c.to_owned());
        }
    }
    None
}

fn extract_hdr(tokens: &[Tok]) -> (Option<HdrBase>, bool) {
    let mut base: Option<HdrBase> = None;
    let mut dv = false;

    for (idx, tok) in tokens.iter().enumerate() {
        let up = tok.text.to_ascii_uppercase();
        match up.as_str() {
            "HDR10+" | "HDR10PLUS" | "HDR10-PLUS" => {
                base.get_or_insert(HdrBase::Hdr10Plus);
            }
            "HDR10" => {
                let is_plus = tokens
                    .get(idx + 1)
                    .is_some_and(|n| n.text.eq_ignore_ascii_case("PLUS"));
                if is_plus {
                    base.get_or_insert(HdrBase::Hdr10Plus);
                } else {
                    base.get_or_insert(HdrBase::Hdr10);
                }
            }
            "HDR" => {
                base.get_or_insert(HdrBase::Hdr10);
            }
            "HLG" => {
                base.get_or_insert(HdrBase::Hlg);
            }
            "DOLBYVISION" | "DOVI" | "DV" => {
                dv = true;
            }
            "DOLBY"
                if tokens
                    .get(idx + 1)
                    .is_some_and(|n| n.text.eq_ignore_ascii_case("VISION")) =>
            {
                dv = true;
            }
            _ => {}
        }
    }

    (base, dv)
}

const EXTRACTOR_AUDIO_TIERS: &[&str] = &[
    "TrueHD Atmos",
    "DTS:X",
    "TrueHD",
    "DTS-HD MA",
    "DTS-HD",
    "FLAC",
    "DD+",
    "DTS",
    "AC3",
    "AAC",
    "Opus",
    "Vorbis",
    "MP3",
];

fn extract_audio(tokens: &[Tok]) -> Option<String> {
    let has_atmos = tokens.iter().any(|t| t.text.eq_ignore_ascii_case("ATMOS"));
    let mut best: Option<(usize, String, Option<String>)> = None;

    for (idx, tok) in tokens.iter().enumerate() {
        if tok.text.eq_ignore_ascii_case("ATMOS") {
            continue;
        }
        let Some((mut label, fused, last_idx)) = parse_audio_token(tokens, idx) else {
            continue;
        };
        if label == "TrueHD" && has_atmos {
            label = "TrueHD Atmos";
        }
        let channels = extract_audio_channels(tokens, &fused, last_idx);
        let tier = EXTRACTOR_AUDIO_TIERS
            .iter()
            .position(|t| *t == label)
            .unwrap_or(EXTRACTOR_AUDIO_TIERS.len());

        if best
            .as_ref()
            .is_none_or(|(best_tier, _, _)| tier < *best_tier)
        {
            best = Some((tier, label.to_owned(), channels));
        }
    }

    match best {
        Some((_, label, Some(ch))) => Some(format!("{label} {ch}")),
        Some((_, label, None)) => Some(label),
        None if has_atmos => Some("Atmos".to_owned()),
        None => None,
    }
}

fn parse_audio_token(tokens: &[Tok], idx: usize) -> Option<(&'static str, String, usize)> {
    let raw = &tokens[idx].text;
    let upper = raw.to_ascii_uppercase();

    // Exact or fused codec name
    let (name_up, fused) = split_fused_audio(&upper)?;

    if name_up == "DTS" && fused.is_empty() {
        if let Some(next) = tokens.get(idx + 1)
            && next.offset == tokens[idx].offset + tokens[idx].len + 1
        {
            let next_up = next.text.to_ascii_uppercase();
            if matches!(next_up.as_str(), "HD" | "HR") {
                return Some(extend_ma(tokens, idx + 1, "DTS-HD"));
            }
            if next_up == "X" {
                return Some(("DTS:X", String::new(), idx + 1));
            }
            if next_up == "ES" {
                return Some(("DTS", String::new(), idx + 1));
            }
        }
        return Some(extend_ma(tokens, idx, "DTS"));
    }

    if name_up == "DTSHD" && fused.is_empty() {
        return Some(extend_ma(tokens, idx, "DTS-HD"));
    }

    let label = canonical_audio_label(&name_up)?;
    Some((label, fused, idx))
}

fn extend_ma(tokens: &[Tok], idx: usize, fallback: &'static str) -> (&'static str, String, usize) {
    if let Some(next) = tokens.get(idx + 1)
        && next.offset == tokens[idx].offset + tokens[idx].len + 1
    {
        let up = next.text.to_ascii_uppercase();
        if let Some(rest) = up.strip_prefix("MA") {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if digits.len() <= 2
                && (rest.len() == digits.len() || rest.as_bytes().get(digits.len()) == Some(&b'-'))
            {
                return ("DTS-HD MA", digits, idx + 1);
            }
        }
    }
    (fallback, String::new(), idx)
}

fn split_fused_audio(upper: &str) -> Option<(String, String)> {
    if canonical_audio_label(upper).is_some() || matches!(upper, "DTSHD") {
        return Some((upper.to_owned(), String::new()));
    }
    let bytes = upper.as_bytes();
    let digit_start = bytes
        .iter()
        .rposition(|b| !b.is_ascii_digit())
        .map_or(0, |i| i + 1);
    let digit_count = bytes.len() - digit_start;
    if (1..=2).contains(&digit_count) && digit_start > 0 {
        let prefix = &upper[..digit_start];
        let digits = &upper[digit_start..];
        if canonical_audio_label(prefix).is_some() || prefix == "DTSHD" {
            return Some((prefix.to_owned(), digits.to_owned()));
        }
    }
    None
}

fn canonical_audio_label(upper: &str) -> Option<&'static str> {
    match upper {
        "DDP" | "EAC3" | "E-AC3" | "E-AC-3" | "EAC3D" | "DD+" => Some("DD+"),
        "DD" | "AC3" | "AC3D" => Some("AC3"),
        "DTS-HD.MA" | "DTS-HD MA" | "DTSHDMA" => Some("DTS-HD MA"),
        "DTS-HD" => Some("DTS-HD"),
        "DTS-X" | "DTS:X" | "DTSX" => Some("DTS:X"),
        "DTS" => Some("DTS"),
        "TRUEHD" => Some("TrueHD"),
        "AAC" | "AAC-LC" => Some("AAC"),
        "FLAC" | "2XFLAC" | "FLACX2" => Some("FLAC"),
        "OPUS" => Some("Opus"),
        "VORBIS" => Some("Vorbis"),
        "MP3" => Some("MP3"),
        _ => None,
    }
}

fn extract_audio_channels(tokens: &[Tok], fused: &str, last_idx: usize) -> Option<String> {
    let f = fused.as_bytes();
    if f.len() == 2 && f[0].is_ascii_digit() && f[1].is_ascii_digit() {
        return Some(format!("{}.{}", f[0] as char, f[1] as char));
    }
    if f.len() == 1 && f[0].is_ascii_digit() {
        let next = tokens.get(last_idx + 1)?;
        if next.offset == tokens[last_idx].offset + tokens[last_idx].len + 1
            && let Some(b) = single_channel_digit(&next.text)
        {
            return Some(format!("{}.{}", f[0] as char, b));
        }
        return None;
    }

    let mut n1_idx = last_idx + 1;
    if tokens
        .get(n1_idx)
        .is_some_and(|t| t.text.eq_ignore_ascii_case("ATMOS"))
    {
        n1_idx += 1;
    }
    let n1 = tokens.get(n1_idx)?;
    let n2 = tokens.get(n1_idx + 1)?;
    let a = single_channel_digit(&n1.text)?;
    let b = single_channel_digit(&n2.text)?;
    Some(format!("{a}.{b}"))
}

fn single_channel_digit(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let first = chars.next()?;
    if !first.is_ascii_digit() {
        return None;
    }
    match chars.next() {
        None | Some(',') => Some(first),
        _ => None,
    }
}
