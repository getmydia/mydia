#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

use crate::Quality;
use crate::candidate::Label;
use crate::hdr::{self, HdrBase, ReleaseHdr};
use crate::resolver::{QualityToken, ResolverResult};
use crate::token::Token;

static CANONICAL_I_RESOLUTION: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^[0-9]{3,4}i$")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static CANONICAL_CODEC_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^([hx])[\s.]?(26[45])$")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static RESOLUTION_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"([0-9]{3,4}[pPiI]|4[kK]|8[kK]|[uU][hH][dD])")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static NORMALIZE_RESOLUTION_CHECK: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^[0-9]+[pPiI]$")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static SPLIT_FUSED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?)([0-9]{1,2})$").expect("static pattern"));

static EXTEND_MA_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^MA([0-9]{0,2})(?:-.*)?$")
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static STANDARDIZE_CODEC_265: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^[hx][\s.]?265$")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static STANDARDIZE_CODEC_264: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^[hx][\s.]?264$")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static AUDIO_DDP_CHANNELS_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^(ddp|dd\+)\s?(\d+\.?\d*)?$")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static AUDIO_AC3_CHANNELS_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^ac3\s\d+\.?\d*$")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static AUDIO_DD_CHANNELS_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^dd(\d+\.?\d*)?$")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static WITH_CHANNELS_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"([0-9]+\.?[0-9]*)")
        .unicode(false)
        .build()
        .expect("static pattern")
});

const AUDIO_TIERS: [&str; 13] = [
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

type TokenKey = (usize, usize);

pub fn extract(result: &ResolverResult, standardize: bool) -> Quality {
    extract_quality_tokens(&result.quality_tokens, &result.all_tokens, standardize)
}

pub fn extract_quality_tokens(
    tokens: &[QualityToken],
    all_tokens: &[Token],
    standardize: bool,
) -> Quality {
    let next_by_token = next_token_index(all_tokens);
    let raw = build_raw(tokens, all_tokens, &next_by_token);
    if standardize {
        crate::quality_extractor::standardize(&raw)
    } else {
        raw
    }
}

fn build_raw(
    quality_tokens: &[QualityToken],
    all_tokens: &[Token],
    next_by_token: &HashMap<TokenKey, &Token>,
) -> Quality {
    let resolution = extract_resolution(quality_tokens);
    let source = extract_source(quality_tokens, next_by_token);
    let codec = extract_codec(quality_tokens, all_tokens, next_by_token);
    let (hdr_format, dolby_vision) = extract_hdr(quality_tokens, all_tokens, next_by_token);
    let audio = extract_audio(quality_tokens, next_by_token);

    Quality {
        resolution: canonical_resolution(resolution),
        source: canonical_source(source),
        codec: canonical_codec(codec),
        hdr_format,
        dolby_vision,
        audio,
        proper: has_label(quality_tokens, Label::Proper),
        repack: has_label(quality_tokens, Label::Repack),
    }
}

fn has_label(quality_tokens: &[QualityToken], label: Label) -> bool {
    quality_tokens.iter().any(|entry| entry.label == label)
}

fn canonical_resolution(value: Option<String>) -> Option<String> {
    let value = value?;
    let down = value.to_lowercase();
    if matches!(down.as_str(), "4k" | "uhd") {
        Some("2160p".to_string())
    } else if down == "8k" {
        Some("4320p".to_string())
    } else if down == "1440p" {
        Some("1080p".to_string())
    } else if CANONICAL_I_RESOLUTION.is_match(&down) {
        Some(format!("{}p", &down[..down.len() - 1]))
    } else {
        Some(value)
    }
}

fn canonical_source(value: Option<String>) -> Option<String> {
    let value = value?;
    let down = value.to_lowercase();
    let mapped = match down.as_str() {
        "bluray" | "bd" | "bdrip" | "brrip" => Some("BluRay"),
        "web" => Some("WEB-DL"),
        "web-rip" | "webrip" => Some("WEBRip"),
        "remux" => Some("REMUX"),
        "dvdrip" => Some("DVDRip"),
        _ => None,
    };
    Some(mapped.map_or(value, ToString::to_string))
}

fn canonical_codec(value: Option<String>) -> Option<String> {
    let value = value?;
    let value = value.trim_end_matches(',').to_string();
    let down = value.to_lowercase();
    if down == "hevc" {
        return Some("H.265".to_string());
    }
    if down == "avc" {
        return Some("H.264".to_string());
    }
    if let Some(captures) = CANONICAL_CODEC_RE.captures(&down) {
        if let (Some(head), Some(digits)) = (captures.get(1), captures.get(2)) {
            let head = head.as_str();
            let digits = digits.as_str();
            return Some(if head == "h" {
                format!("H.{digits}")
            } else {
                format!("x{digits}")
            });
        }
    }
    match down.as_str() {
        "xvid" => Some("XviD".to_string()),
        "divx" => Some("DivX".to_string()),
        "vp9" => Some("VP9".to_string()),
        "av1" => Some("AV1".to_string()),
        _ => Some(value),
    }
}

fn canonical_audio_name(name: &str) -> Option<&'static str> {
    match name {
        "ddp" | "eac3" | "e-ac3" | "e-ac-3" | "eac3d" | "dd+" => Some("DD+"),
        "dd" | "ac3" | "ac3d" => Some("AC3"),
        "dts-hd.ma" | "dts-hd ma" | "dtshdma" => Some("DTS-HD MA"),
        "dts-hd" | "dtshd" => Some("DTS-HD"),
        "dts-x" | "dts:x" | "dtsx" => Some("DTS:X"),
        "dts" => Some("DTS"),
        "truehd" => Some("TrueHD"),
        "aac" | "aac-lc" => Some("AAC"),
        "flac" | "2xflac" | "flacx2" => Some("FLAC"),
        "opus" => Some("Opus"),
        "vorbis" => Some("Vorbis"),
        "mp3" => Some("MP3"),
        _ => None,
    }
}

fn extract_resolution(quality_tokens: &[QualityToken]) -> Option<String> {
    let entry = quality_tokens
        .iter()
        .find(|entry| entry.label == Label::Resolution)?;
    let raw = token_text(entry);
    if let Some(captures) = RESOLUTION_RE.captures(&raw) {
        if let Some(matched) = captures.get(1) {
            return Some(normalize_resolution_case(matched.as_str()));
        }
    }
    Some(raw)
}

fn normalize_resolution_case(value: &str) -> String {
    if !NORMALIZE_RESOLUTION_CHECK.is_match(value) {
        return value.to_string();
    }
    let bytes = value.as_bytes();
    let Some(&last) = bytes.last() else {
        return value.to_string();
    };
    if matches!(last, b'P' | b'I') {
        format!(
            "{}{}",
            &value[..value.len() - 1],
            (last as char).to_ascii_lowercase()
        )
    } else {
        value.to_string()
    }
}

fn extract_source(
    quality_tokens: &[QualityToken],
    next_by_token: &HashMap<TokenKey, &Token>,
) -> Option<String> {
    let entry = quality_tokens
        .iter()
        .find(|entry| entry.label == Label::Source)?;
    let raw = token_text(entry);
    if raw.to_uppercase() == "WEB" {
        Some(rejoin_web_compound(&raw, entry, next_by_token))
    } else {
        Some(entry.value.clone())
    }
}

fn rejoin_web_compound(
    raw: &str,
    entry: &QualityToken,
    next_by_token: &HashMap<TokenKey, &Token>,
) -> String {
    let Some(next) = next_token(&entry.token, next_by_token) else {
        return raw.to_string();
    };
    match next.value.to_uppercase().as_str() {
        "DL" => "WEB-DL".to_string(),
        "RIP" => "WEB-Rip".to_string(),
        _ => raw.to_string(),
    }
}

fn extract_codec(
    quality_tokens: &[QualityToken],
    all_tokens: &[Token],
    next_by_token: &HashMap<TokenKey, &Token>,
) -> Option<String> {
    if let Some(entry) = quality_tokens
        .iter()
        .find(|entry| entry.label == Label::Codec)
    {
        let raw = token_text(entry);
        Some(maybe_rejoin_codec(&raw, entry, next_by_token))
    } else {
        find_dotted_codec(all_tokens)
    }
}

fn find_dotted_codec(all_tokens: &[Token]) -> Option<String> {
    all_tokens.windows(2).find_map(|pair| {
        if dotted_codec_pair(&pair[0], &pair[1]) {
            Some(format!("{}.{}", pair[0].value, pair[1].value))
        } else {
            None
        }
    })
}

fn dotted_codec_pair(head: &Token, tail: &Token) -> bool {
    let head_upper = head.value.to_uppercase();
    matches!(head_upper.as_str(), "H" | "X")
        && matches!(tail.value.as_str(), "264" | "265")
        && tail.byte_offset == head.byte_offset + head.byte_length + 1
}

fn maybe_rejoin_codec(
    raw: &str,
    entry: &QualityToken,
    next_by_token: &HashMap<TokenKey, &Token>,
) -> String {
    let upper = raw.to_uppercase();
    if matches!(
        upper.as_str(),
        "X264"
            | "X265"
            | "H264"
            | "H265"
            | "HEVC"
            | "AVC"
            | "XVID"
            | "DIVX"
            | "VP9"
            | "AV1"
            | "NVENC"
    ) {
        return raw.to_string();
    }
    let Some(next) = next_token(&entry.token, next_by_token) else {
        return raw.to_string();
    };
    if matches!(next.value.as_str(), "264" | "265") {
        let head_end = entry.token.byte_offset + entry.token.byte_length;
        if next.byte_offset == head_end + 1 {
            return format!("{raw}.{}", next.value);
        }
    }
    raw.to_string()
}

fn extract_hdr(
    quality_tokens: &[QualityToken],
    all_tokens: &[Token],
    next_by_token: &HashMap<TokenKey, &Token>,
) -> (Option<HdrBase>, bool) {
    let mut base: Option<HdrBase> = None;
    let mut dv = false;
    for entry in quality_tokens
        .iter()
        .filter(|entry| entry.label == Label::Hdr)
    {
        match hdr::from_release_token(&hdr_text(entry, next_by_token)) {
            ReleaseHdr::DolbyVision => dv = true,
            ReleaseHdr::Base(found) => {
                if base.is_none() {
                    base = Some(found);
                }
            }
            ReleaseHdr::Unknown => {}
        }
    }
    let dv = dv || spaced_dolby_vision(all_tokens, next_by_token);
    (base, dv)
}

fn hdr_text(entry: &QualityToken, next_by_token: &HashMap<TokenKey, &Token>) -> String {
    if entry.value == "HDR10" {
        if next_word(&entry.token, next_by_token).as_deref() == Some("plus") {
            "HDR10+".to_string()
        } else {
            "HDR10".to_string()
        }
    } else {
        entry.value.clone()
    }
}

fn spaced_dolby_vision(all_tokens: &[Token], next_by_token: &HashMap<TokenKey, &Token>) -> bool {
    all_tokens.iter().any(|token| {
        token.candidates.is_empty()
            && token.value.to_lowercase() == "dolby"
            && next_word(token, next_by_token).as_deref() == Some("vision")
    })
}

fn next_word(token: &Token, next_by_token: &HashMap<TokenKey, &Token>) -> Option<String> {
    let next = next_token(token, next_by_token)?;
    Some(next.value.to_lowercase().trim_end_matches(',').to_string())
}

fn extract_audio(
    quality_tokens: &[QualityToken],
    next_by_token: &HashMap<TokenKey, &Token>,
) -> Option<String> {
    let audio_entries: Vec<&QualityToken> = quality_tokens
        .iter()
        .filter(|entry| entry.label == Label::Audio)
        .collect();
    let mut atmos = Vec::new();
    let mut tracks = Vec::new();
    for entry in audio_entries {
        if token_text(entry).to_uppercase() == "ATMOS" {
            atmos.push(entry);
        } else {
            tracks.push(entry);
        }
    }
    let has_atmos = !atmos.is_empty();
    let built: Vec<(String, Option<String>)> = tracks
        .into_iter()
        .map(|entry| with_atmos(audio_track(entry, next_by_token), has_atmos))
        .collect();
    let best = built
        .iter()
        .fold(None::<&(String, Option<String>)>, |best, track| {
            let tier = audio_tier(&track.0);
            match best {
                Some(current) if audio_tier(&current.0) <= tier => Some(current),
                _ => Some(track),
            }
        });
    audio_label(best, has_atmos)
}

fn with_atmos(track: (String, Option<String>), has_atmos: bool) -> (String, Option<String>) {
    if has_atmos && track.0 == "TrueHD" {
        ("TrueHD Atmos".to_string(), track.1)
    } else {
        track
    }
}

fn audio_tier(label: &str) -> usize {
    AUDIO_TIERS
        .iter()
        .position(|tier| *tier == label)
        .unwrap_or(AUDIO_TIERS.len())
}

fn audio_label(track: Option<&(String, Option<String>)>, has_atmos: bool) -> Option<String> {
    match track {
        None if !has_atmos => None,
        None => Some("Atmos".to_string()),
        Some((label, None)) => Some(label.clone()),
        Some((label, Some(channels))) => Some(format!("{label} {channels}")),
    }
}

fn audio_track(
    entry: &QualityToken,
    next_by_token: &HashMap<TokenKey, &Token>,
) -> (String, Option<String>) {
    let raw = token_text(entry);
    let kept = keep_dd_plus(raw, entry);
    let (name, fused) = split_fused_channels(&kept);
    let upper = name.to_uppercase();
    let (name, last, fused) = extend_dts(&upper, name, entry.token.clone(), fused, next_by_token);
    let label = canonical_audio_name(&name.to_lowercase()).map_or(name, ToString::to_string);
    let channels = audio_channels(&fused, &last, next_by_token);
    (label, channels)
}

fn split_fused_channels(raw: &str) -> (String, String) {
    if canonical_audio_name(&raw.to_lowercase()).is_some() {
        return (raw.to_string(), String::new());
    }
    if let Some(captures) = SPLIT_FUSED.captures(raw) {
        if let (Some(name), Some(digits)) = (captures.get(1), captures.get(2)) {
            if canonical_audio_name(&name.as_str().to_lowercase()).is_some() {
                return (name.as_str().to_string(), digits.as_str().to_string());
            }
        }
    }
    (raw.to_string(), String::new())
}

fn keep_dd_plus(raw: String, entry: &QualityToken) -> String {
    if raw == "DD" {
        if entry.token.value.to_uppercase() == "DD+" {
            "DD+".to_string()
        } else {
            "DD".to_string()
        }
    } else {
        raw
    }
}

fn extend_dts(
    upper: &str,
    name: String,
    token: Token,
    fused: String,
    next_by_token: &HashMap<TokenKey, &Token>,
) -> (String, Token, String) {
    if upper == "DTS" && fused.is_empty() {
        match adjacent_token(&token, next_by_token) {
            Some(next) => match next.value.to_uppercase().as_str() {
                "HD" | "HR" => extend_ma(next, "DTS-HD", next_by_token),
                "X" => ("DTS-X".to_string(), next.clone(), String::new()),
                "ES" => (name, next.clone(), String::new()),
                _ => extend_ma(&token, &name, next_by_token),
            },
            None => (name, token, String::new()),
        }
    } else if upper == "DTSHD" && fused.is_empty() {
        extend_ma(&token, "DTS-HD", next_by_token)
    } else {
        (name, token, fused)
    }
}

fn extend_ma(
    token: &Token,
    fallback: &str,
    next_by_token: &HashMap<TokenKey, &Token>,
) -> (String, Token, String) {
    if let Some(ma) = adjacent_token(token, next_by_token) {
        if let Some(captures) = EXTEND_MA_RE.captures(&ma.value) {
            if let Some(digits) = captures.get(1) {
                return (
                    "DTS-HD MA".to_string(),
                    ma.clone(),
                    digits.as_str().to_string(),
                );
            }
        }
    }
    (fallback.to_string(), token.clone(), String::new())
}

fn audio_channels(
    fused: &str,
    last: &Token,
    next_by_token: &HashMap<TokenKey, &Token>,
) -> Option<String> {
    let bytes = fused.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_digit() && bytes[1].is_ascii_digit() {
        return Some(format!("{}.{}", bytes[0] as char, bytes[1] as char));
    }
    if bytes.len() == 1 && bytes[0].is_ascii_digit() {
        return adjacent_token(last, next_by_token)
            .and_then(channel_digit)
            .map(|b| format!("{}.{}", bytes[0] as char, b as char));
    }
    let n1 = next_token(last, next_by_token);
    let n1 = skip_atmos(n1, next_by_token);
    let n2 = n1.and_then(|token| next_token(token, next_by_token));
    match (n1.and_then(channel_digit), n2.and_then(channel_digit)) {
        (Some(a), Some(b)) => Some(format!("{}.{}", a as char, b as char)),
        _ => None,
    }
}

fn skip_atmos<'a>(
    token: Option<&'a Token>,
    next_by_token: &HashMap<TokenKey, &'a Token>,
) -> Option<&'a Token> {
    let token = token?;
    if token.value.to_uppercase() == "ATMOS" {
        next_token(token, next_by_token)
    } else {
        Some(token)
    }
}

fn channel_digit(token: &Token) -> Option<u8> {
    let bytes = token.value.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_digit() {
        Some(bytes[0])
    } else if bytes.len() >= 2 && bytes[0].is_ascii_digit() && bytes[1] == b',' {
        Some(bytes[0])
    } else {
        None
    }
}

fn adjacent_token<'a>(
    token: &Token,
    next_by_token: &HashMap<TokenKey, &'a Token>,
) -> Option<&'a Token> {
    let next = next_token(token, next_by_token)?;
    if next.byte_offset == token.byte_offset + token.byte_length + 1 {
        Some(next)
    } else {
        None
    }
}

fn token_text(entry: &QualityToken) -> String {
    strip_trailing_punct_bytes(&entry.token.value)
}

fn strip_trailing_punct_bytes(value: &str) -> String {
    let mut current = value;
    loop {
        if current.is_empty() {
            return String::new();
        }
        let bytes = current.as_bytes();
        let last = bytes[bytes.len() - 1];
        if matches!(last, b'+' | b'!' | b'?' | b'\'') && !preserve_trailing_punct(current) {
            current = &current[..current.len() - 1];
        } else {
            return current.to_string();
        }
    }
}

fn preserve_trailing_punct(value: &str) -> bool {
    value.to_uppercase() == "HDR10+"
}

fn next_token_index(all_tokens: &[Token]) -> HashMap<TokenKey, &Token> {
    let mut map = HashMap::new();
    for pair in all_tokens.windows(2) {
        map.insert(token_key(&pair[0]), &pair[1]);
    }
    map
}

fn next_token<'a>(
    current: &Token,
    next_by_token: &HashMap<TokenKey, &'a Token>,
) -> Option<&'a Token> {
    next_by_token.get(&token_key(current)).copied()
}

fn token_key(token: &Token) -> TokenKey {
    (token.byte_offset, token.byte_length)
}

enum AudioAction {
    Bare,
    Channels,
    ChannelsAfterAc3,
}

pub fn standardize(q: &Quality) -> Quality {
    Quality {
        resolution: standardize_resolution(q.resolution.as_deref()),
        source: standardize_source(q.source.as_deref()),
        codec: standardize_codec(q.codec.as_deref()),
        audio: standardize_audio(q.audio.as_deref()),
        hdr_format: q.hdr_format,
        dolby_vision: q.dolby_vision,
        proper: q.proper,
        repack: q.repack,
    }
}

fn standardize_resolution(value: Option<&str>) -> Option<String> {
    let value = value?;
    let normalized = value.to_lowercase();
    let out = if matches!(normalized.as_str(), "2160p" | "4k" | "uhd") {
        "2160p (4K)".to_string()
    } else if normalized == "1080p" {
        "1080p (Full HD)".to_string()
    } else if normalized == "720p" {
        "720p (HD)".to_string()
    } else if matches!(normalized.as_str(), "4320p" | "8k") {
        "4320p (8K)".to_string()
    } else if matches!(normalized.as_str(), "576p" | "540p" | "480p" | "360p") {
        format!("{value} (SD)")
    } else {
        value.to_string()
    };
    Some(out)
}

fn standardize_source(value: Option<&str>) -> Option<String> {
    let value = value?;
    let normalized = value.to_lowercase();
    let out = match normalized.as_str() {
        "bluray" | "bdrip" | "brrip" => "Blu-ray".to_string(),
        "remux" => "Remux".to_string(),
        "web-dl" => "WEB-DL".to_string(),
        "webrip" | "web-rip" => "WEBRip".to_string(),
        "web" => "WEB".to_string(),
        "hdtv" => "HDTV".to_string(),
        "dvd" | "dvdrip" => "DVD".to_string(),
        _ => value.to_string(),
    };
    Some(out)
}

fn standardize_codec(value: Option<&str>) -> Option<String> {
    let value = value?;
    let normalized = value.to_lowercase();
    let out = if STANDARDIZE_CODEC_265.is_match(&normalized) || normalized == "hevc" {
        "H.265/HEVC".to_string()
    } else if STANDARDIZE_CODEC_264.is_match(&normalized) || normalized == "avc" {
        "H.264/AVC".to_string()
    } else if normalized == "xvid" {
        "XviD".to_string()
    } else if normalized == "divx" {
        "DivX".to_string()
    } else if normalized == "vp9" {
        "VP9".to_string()
    } else if normalized == "av1" {
        "AV1".to_string()
    } else if normalized == "nvenc" {
        "NVENC".to_string()
    } else {
        value.to_string()
    };
    Some(out)
}

fn standardize_audio(value: Option<&str>) -> Option<String> {
    let value = value?;
    let normalized = value.to_lowercase();
    let matched = if normalized == "eac3" {
        Some(("Dolby Digital Plus", AudioAction::Bare))
    } else if AUDIO_DDP_CHANNELS_RE.is_match(&normalized) {
        Some(("Dolby Digital Plus", AudioAction::Channels))
    } else if normalized == "ac3" {
        Some(("Dolby Digital", AudioAction::Bare))
    } else if AUDIO_AC3_CHANNELS_RE.is_match(&normalized) {
        Some(("Dolby Digital", AudioAction::ChannelsAfterAc3))
    } else if AUDIO_DD_CHANNELS_RE.is_match(&normalized) {
        Some(("Dolby Digital", AudioAction::Channels))
    } else if normalized.contains("dts-hd") && normalized.contains("ma") {
        Some(("DTS-HD Master Audio", AudioAction::Bare))
    } else if normalized.contains("dts-hd") {
        Some(("DTS-HD High Resolution Audio", AudioAction::Bare))
    } else if normalized == "dts-x" || normalized == "dts:x" {
        Some(("DTS:X", AudioAction::Bare))
    } else if normalized == "dts" {
        Some(("DTS", AudioAction::Bare))
    } else if normalized.contains("truehd atmos") {
        Some(("Dolby TrueHD Atmos", AudioAction::Channels))
    } else if normalized.contains("truehd") {
        Some(("Dolby TrueHD", AudioAction::Channels))
    } else if normalized == "atmos" {
        Some(("Dolby Atmos", AudioAction::Bare))
    } else if normalized.starts_with("aac-lc") {
        Some(("AAC-LC", AudioAction::Bare))
    } else if normalized.starts_with("aac") {
        Some(("AAC", AudioAction::Channels))
    } else {
        None
    };
    let out = match matched {
        None => value.to_string(),
        Some((display, AudioAction::Bare)) => display.to_string(),
        Some((display, AudioAction::Channels)) => with_channels(value, display),
        Some((display, AudioAction::ChannelsAfterAc3)) => {
            let dropped = drop_ac3_name(value);
            with_channels(&dropped, display)
        }
    };
    Some(out)
}

fn drop_ac3_name(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 4
        && bytes[..3].eq_ignore_ascii_case(b"ac3")
        && matches!(bytes[3], b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ')
    {
        value[4..].to_string()
    } else {
        value.to_string()
    }
}

fn with_channels(value: &str, base_name: &str) -> String {
    if let Some(captures) = WITH_CHANNELS_RE.captures(value) {
        if let Some(channels) = captures.get(1) {
            return format!("{base_name} {}", channels.as_str());
        }
    }
    base_name.to_string()
}
