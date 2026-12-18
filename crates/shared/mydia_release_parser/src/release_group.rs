#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

use crate::candidate::Label;
use crate::token::Token;
use crate::tokenizer;
use crate::vocabulary;

static QUALITY_MARKER_WORDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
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
    ]
    .into_iter()
    .collect()
});

static KNOWN_COMPOUND_SUFFIXES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    ["LC", "HD", "DL", "RIP", "X", "MA", "265", "264"]
        .into_iter()
        .collect()
});

static RELEASE_GROUP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:[-.]|[ \t\n\r\f\v]{2,})([A-Za-z0-9]+(?:[. \t\n\r\f\v][A-Za-z0-9]+)?)(?:\[[^\]]+\])?[ \t\n\r\f\v]*$",
    )
    .expect("static pattern")
});

static REPOSTER_SUFFIXES_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(
        r"(?:-(?:RP|1|NZBGeek|Obfuscated|Scrambled|sample|Pre|postbot|xpost|Rakuv[a-z0-9]*|WhiteRev|BUYMORE|AsRequested|AlternativeToRequested|GEROV|Z0iDS3N|Chamele0n|4P|4Planet|AlteZachen|RePACKPOST))+$",
    )
    .unicode(false)
    .case_insensitive(true)
    .build()
    .expect("static pattern")
});

static CODEC_LED_GROUP_RE: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fancy_regex::Regex::new(
        r"(?<![A-Za-z0-9])(?:[xXhH][ \t\n\r\f\v]?26[45]|[hH][eE][vV][cC]|[aA][vV][cC]|[xX][vV][iI][dD]|[dD][iI][vV][xX]|[aA][vV]1|[vV][pP]9)[ \t\n\r\f\v]?(-)(?:\[([A-Za-z0-9][^\]]*)\]|([A-Za-z0-9]+(?:-[A-Za-z0-9]+)+)(?:\[[^\]]+\])?)[ \t\n\r\f\v]*$",
    )
    .expect("static pattern")
});

static BIT_DEPTH_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^[0-9]{1,2}[-_ ]?bits?$")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static COMBINED_MARKER_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^[0-9]{3,4}[pPiIkK]?\.[A-Z0-9]+$")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static DDP_DD_CHANNEL_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^DD[P]?[0-9]+(?:\.[0-9]+)?$")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static DOTTED_CODEC_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^(?:[HX]\.?[0-9]{3}|HEVC|AVC)$")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static CONTAINS_RESOLUTION_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"\b(?:360p|480p|540p|576p|720p|1080p|1440p|2160p|4320p|4K|8K|UHD)\b")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static EPISODE_MARKER_IN_GROUP_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^(?:S\d{1,3}E\d{1,4}|E\d{1,4})(?:[-\s.]?E?\d{1,4})*")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

pub fn strip_trailing(filename: &str) -> (String, Option<String>, Option<usize>) {
    let dropped = tokenizer::drop_extension(filename);
    let stripped_for_match = REPOSTER_SUFFIXES_RE.replace_all(&dropped, "").into_owned();
    let normalized = stripped_for_match.replace('.', " ").replace('_', " ");

    if let Some((group, dash_offset)) = codec_led_group(&stripped_for_match, &normalized) {
        (
            replace_byte(filename, dash_offset, " "),
            Some(group),
            Some(dash_offset),
        )
    } else {
        strip_generic_release_group(filename, &stripped_for_match, &normalized)
    }
}

pub fn drop_sources(tokens: Vec<Token>, group_offset: Option<usize>) -> Vec<Token> {
    let Some(group_offset) = group_offset else {
        return tokens;
    };
    tokens
        .into_iter()
        .map(|token| {
            if token.byte_offset > group_offset {
                let candidates = token
                    .candidates
                    .into_iter()
                    .filter(|candidate| candidate.label != Label::Source)
                    .collect();
                Token {
                    candidates,
                    ..token
                }
            } else {
                token
            }
        })
        .collect()
}

fn codec_led_group(stripped: &str, normalized: &str) -> Option<(String, usize)> {
    let captures = CODEC_LED_GROUP_RE.captures(normalized).ok().flatten()?;
    let dash = captures.get(1)?;
    let group_match = captures.get(2).or_else(|| captures.get(3))?;
    let group = &stripped[group_match.start()..group_match.end()];
    let cleaned = clean_dashed_group(group);
    let sanitized = sanitize_release_group(&cleaned)?;
    Some((sanitized, dash.start()))
}

fn clean_dashed_group(group: &str) -> String {
    let parts: Vec<&str> = group
        .split('-')
        .skip_while(|part| quality_marker_word(part))
        .collect();
    if parts.iter().any(|part| quality_part(part)) {
        String::new()
    } else {
        parts.join("-")
    }
}

fn quality_part(part: &str) -> bool {
    quality_marker_word(part)
        || BIT_DEPTH_RE.is_match(part)
        || vocabulary::lookup(part).iter().any(|entry| {
            matches!(
                entry.label,
                Label::Codec
                    | Label::Source
                    | Label::Hdr
                    | Label::Audio
                    | Label::Language
                    | Label::StreamingService
            )
        })
}

fn replace_byte(binary: &str, offset: usize, replacement: &str) -> String {
    if offset >= binary.len() || !binary.is_char_boundary(offset) {
        return binary.to_string();
    }
    format!(
        "{}{}{}",
        &binary[..offset],
        replacement,
        &binary[offset + 1..]
    )
}

fn strip_generic_release_group(
    filename: &str,
    stripped_for_match: &str,
    normalized: &str,
) -> (String, Option<String>, Option<usize>) {
    let Some(captures) = RELEASE_GROUP_RE.captures(normalized) else {
        return (filename.to_string(), None, None);
    };
    let (Some(full), Some(group_match)) = (captures.get(0), captures.get(1)) else {
        return (filename.to_string(), None, None);
    };
    let full_start = full.start();
    let group_name = &normalized[group_match.start()..group_match.end()];
    let compound = forms_known_compound(stripped_for_match, full_start, group_name);

    if compound {
        (filename.to_string(), None, None)
    } else if let Some(group) = sanitize_release_group(group_name) {
        let rewritten = rewrite_trailing_separator(filename, normalized);
        (rewritten, Some(group), Some(full_start))
    } else if quality_marker_after_anchor(group_name, stripped_for_match, full_start) {
        let rewritten = rewrite_trailing_separator(filename, normalized);
        (rewritten, None, None)
    } else {
        (filename.to_string(), None, None)
    }
}

fn forms_known_compound(stripped: &str, full_start: usize, group_name: &str) -> bool {
    KNOWN_COMPOUND_SUFFIXES.contains(group_name.to_uppercase().as_str())
        || blu_ray(stripped, full_start, group_name)
}

fn blu_ray(stripped: &str, dash_offset: usize, group_name: &str) -> bool {
    if group_name.to_lowercase() != "ray" || dash_offset < 3 {
        return false;
    }
    stripped
        .as_bytes()
        .get(dash_offset - 3..dash_offset)
        .is_some_and(|bytes| bytes.eq_ignore_ascii_case(b"blu"))
}

fn rewrite_trailing_separator(filename: &str, normalized: &str) -> String {
    let Some(full) = RELEASE_GROUP_RE.find(normalized) else {
        return filename.to_string();
    };
    let full_start = full.start();
    if full_start >= filename.len() || !filename.is_char_boundary(full_start + 1) {
        return filename.to_string();
    }
    format!(
        "{} {}",
        &filename[..full_start],
        &filename[full_start + 1..]
    )
}

pub fn not_a_group(word: &str) -> bool {
    sanitize_release_group(word).is_none()
}

fn sanitize_release_group(group: &str) -> Option<String> {
    if QUALITY_MARKER_WORDS.contains(group.to_lowercase().as_str())
        || COMBINED_MARKER_RE.is_match(group)
        || DDP_DD_CHANNEL_RE.is_match(group)
        || DOTTED_CODEC_RE.is_match(group)
        || CONTAINS_RESOLUTION_RE.is_match(group)
        || EPISODE_MARKER_IN_GROUP_RE.is_match(group)
        || group.len() < 2
    {
        None
    } else {
        Some(group.to_string())
    }
}

fn quality_marker_after_anchor(group_name: &str, input: &str, separator_offset: usize) -> bool {
    let anchors = tokenizer::anchor_positions(input);
    quality_marker_word(group_name) && separator_offset > tokenizer::title_boundary(&anchors, input)
}

fn quality_marker_word(word: &str) -> bool {
    QUALITY_MARKER_WORDS.contains(word.to_lowercase().as_str())
}
