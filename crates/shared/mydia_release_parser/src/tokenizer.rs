#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

use std::collections::HashSet;
use std::sync::LazyLock;

use fancy_regex::{Regex as FancyRegex, RegexBuilder as FancyRegexBuilder};
use regex::{Regex, RegexBuilder};

use crate::candidate::Label;
use crate::token::{BracketContext, Token};
use crate::vocabulary;

const RESOLUTION_HEIGHTS_CI: &str = "(?:360|480|540|576|720|1080|1440|2160|4320)[pPiI]";

static COMPOUND_DASHES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
        "WEB-DL",
        "WEB-RIP",
        "H-265",
        "H-264",
        "DTS-HD",
        "DTS-X",
        "HI10P-HI10",
    ]
    .into_iter()
    .collect()
});

static KNOWN_EXTENSIONS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
        "mkv", "mp4", "avi", "mov", "m4v", "ts", "webm", "flv", "wmv", "mpg", "mpeg", "vob", "ogv",
        "3gp", "f4v", "rm", "rmvb", "mp3", "m4a", "flac", "aac", "ogg", "opus", "wav", "srt",
        "ass", "ssa", "sub", "idx", "vtt",
    ]
    .into_iter()
    .collect()
});

static EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"\.([A-Za-z0-9]{1,5})$")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static YEAR_PRIMARY: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"[\(\[](19[0-9]{2}|20[0-9]{2})[\)\]]")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static YEAR_SECONDARY: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegexBuilder::new(r"(?<![0-9])(19[0-9]{2}|20[0-9]{2})(?![0-9])")
        .unicode_mode(false)
        .build()
        .expect("static pattern")
});

static RESOLUTION: LazyLock<FancyRegex> = LazyLock::new(|| {
    let pattern = format!(
        r"(?<![0-9a-zA-Z])(?:{RESOLUTION_HEIGHTS_CI}|4[kK]|8[kK]|[uU][hH][dD])(?![a-zA-Z])"
    );
    FancyRegexBuilder::new(&pattern)
        .unicode_mode(false)
        .build()
        .expect("static pattern")
});

static GLUED_RESOLUTION_ANCHOR: LazyLock<FancyRegex> = LazyLock::new(|| {
    let pattern =
        format!(r"(?<![0-9a-zA-Z])([a-zA-Z][a-zA-Z-]*?)-?({RESOLUTION_HEIGHTS_CI})(?![a-zA-Z])");
    FancyRegexBuilder::new(&pattern)
        .unicode_mode(false)
        .build()
        .expect("static pattern")
});

static EP_SXXEYY: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegexBuilder::new(
        r"(?<![a-zA-Z])[sS][0-9]{1,3}[-\s.]?[eE][0-9]{1,4}(?:[-\s.]?[eE]?[0-9]{1,4})*(?![a-zA-Z])",
    )
    .unicode_mode(false)
    .build()
    .expect("static pattern")
});

static EP_AXB: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegexBuilder::new(r"(?<![a-zA-Z])[0-9]{1,3}[xX][0-9]{1,4}(?![a-zA-Z0-9])")
        .unicode_mode(false)
        .build()
        .expect("static pattern")
});

static EP_SEASON: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegexBuilder::new(r"(?<![a-zA-Z])[sS][0-9]{1,3}(?![0-9a-zA-Z])")
        .unicode_mode(false)
        .build()
        .expect("static pattern")
});

static EP_VERBOSE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"\b[Ss]eason[\s._]+[0-9]{1,3}\b")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static EP_ABSOLUTE: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegexBuilder::new(r"(?<![a-zA-Z0-9])[eE][0-9]{2,4}(?![a-zA-Z0-9])")
        .unicode_mode(false)
        .build()
        .expect("static pattern")
});

static GLUED_RESOLUTION: LazyLock<Regex> = LazyLock::new(|| {
    let pattern = format!(r"^(.+?)(-?)({RESOLUTION_HEIGHTS_CI})$");
    Regex::new(&pattern).expect("static pattern")
});

static RESOLUTION_THEN_WORD: LazyLock<Regex> = LazyLock::new(|| {
    let pattern = format!(r"^{RESOLUTION_HEIGHTS_CI}-([a-zA-Z]+)$");
    RegexBuilder::new(&pattern)
        .unicode(false)
        .build()
        .expect("static pattern")
});

static GLUED_RESOLUTION_NOISE: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| ["HD"].into_iter().collect());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Anchors {
    pub year: Option<usize>,
    pub resolution: Option<usize>,
    pub episode_marker: Option<usize>,
}

pub fn tokenize(input: &str) -> Vec<Token> {
    let stripped = drop_extension(input);
    let anchors = anchor_positions(&stripped);
    let boundary = title_boundary(&anchors, &stripped);
    let scannable = unquote_metadata(&stripped, boundary);
    let tokens = scan(&scannable);
    let tokens = apply_glued_source_splits(tokens, boundary);
    apply_compound_dash_splits(tokens, boundary)
}

pub fn anchor_positions(input: &str) -> Anchors {
    let stripped = drop_extension(input);
    let episode = episode_marker_positions(stripped.as_str());
    let primary_year = YEAR_PRIMARY
        .captures(&stripped)
        .and_then(|captures| captures.get(1).map(|m| m.start()));
    let year = primary_year.or_else(|| first_match_pos_fancy(&YEAR_SECONDARY, stripped.as_str()));
    let year = year_after_episode_only(year, episode, primary_year);

    let resolution = first_match_pos_fancy(&RESOLUTION, stripped.as_str())
        .into_iter()
        .chain(glued_resolution_pos(stripped.as_str()))
        .min();

    Anchors {
        year,
        resolution,
        episode_marker: episode,
    }
}

pub fn title_boundary(anchors: &Anchors, input: &str) -> usize {
    let candidates = [anchors.year, anchors.resolution, anchors.episode_marker];
    let present: Vec<usize> = candidates.into_iter().flatten().collect();
    if present.is_empty() {
        drop_extension(input).len()
    } else {
        present.into_iter().min().unwrap_or(0)
    }
}

pub fn drop_extension(input: &str) -> String {
    let Some(captures) = EXTENSION.captures(input) else {
        return input.to_string();
    };
    let (Some(full), Some(ext_match)) = (captures.get(0), captures.get(1)) else {
        return input.to_string();
    };
    let ext = ext_match.as_str().to_lowercase();
    if KNOWN_EXTENSIONS.contains(ext.as_str()) {
        input[..full.start()].to_string()
    } else {
        input.to_string()
    }
}

fn first_match_pos_regex(regex: &Regex, input: &str) -> Option<usize> {
    regex.find(input).map(|m| m.start())
}

fn first_match_pos_fancy(regex: &FancyRegex, input: &str) -> Option<usize> {
    regex.find(input).ok().flatten().map(|m| m.start())
}

fn episode_marker_positions(input: &str) -> Option<usize> {
    [
        first_match_pos_fancy(&EP_SXXEYY, input),
        first_match_pos_fancy(&EP_AXB, input),
        first_match_pos_fancy(&EP_SEASON, input),
        first_match_pos_regex(&EP_VERBOSE, input),
        first_match_pos_fancy(&EP_ABSOLUTE, input),
    ]
    .into_iter()
    .flatten()
    .min()
}

fn year_after_episode_only(
    year: Option<usize>,
    episode: Option<usize>,
    primary_year: Option<usize>,
) -> Option<usize> {
    match year {
        None => None,
        Some(value) => match episode {
            None => Some(value),
            Some(_) => {
                if primary_year.is_some() || value != 0 {
                    Some(value)
                } else {
                    None
                }
            }
        },
    }
}

fn unquote_metadata(input: &str, boundary: usize) -> String {
    if boundary < input.len() {
        let (head, tail) = input.split_at(boundary);
        format!("{head}{}", tail.replace('"', " "))
    } else {
        input.to_string()
    }
}

fn scan(input: &str) -> Vec<Token> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut pos = 0usize;
    let mut start: Option<usize> = None;
    let mut bracket: Option<(BracketContext, usize)> = None;

    while pos < bytes.len() {
        let byte = bytes[pos];
        if matches!(byte, b' ' | b'.' | b'_' | b'\t') {
            emit_pending(input, pos, start.take(), bracket, &mut tokens);
            pos += 1;
        } else if pos + 2 < bytes.len()
            && bytes[pos] == 0xE2
            && bytes[pos + 1] == 0x80
            && bytes[pos + 2] == 0x8B
        {
            emit_pending(input, pos, start.take(), bracket, &mut tokens);
            pos += 3;
        } else if matches!(byte, b'[' | b'(' | b'{') {
            emit_pending(input, pos, start.take(), bracket, &mut tokens);
            bracket = Some((bracket_context(byte), pos));
            pos += 1;
        } else if matches!(byte, b']' | b')' | b'}') {
            emit_pending(input, pos, start.take(), bracket, &mut tokens);
            bracket = None;
            pos += 1;
        } else {
            if start.is_none() {
                start = Some(pos);
            }
            pos += 1;
        }
    }
    emit_pending(input, bytes.len(), start, bracket, &mut tokens);
    tokens
}

fn emit_pending(
    full: &str,
    end_pos: usize,
    start_pos: Option<usize>,
    bracket: Option<(BracketContext, usize)>,
    acc: &mut Vec<Token>,
) {
    let Some(start) = start_pos else {
        return;
    };
    if end_pos <= start {
        return;
    }
    let (context, opening) = match bracket {
        Some((ctx, pos)) => (Some(ctx), Some(pos)),
        None => (None, None),
    };
    acc.push(Token {
        value: full[start..end_pos].to_string(),
        byte_offset: start,
        byte_length: end_pos - start,
        bracket_context: context,
        bracket_offset: opening,
        candidates: Vec::new(),
    });
}

fn bracket_context(byte: u8) -> BracketContext {
    match byte {
        b'[' => BracketContext::Bracket,
        b'(' => BracketContext::Paren,
        _ => BracketContext::Brace,
    }
}

fn glued_resolution_pos(input: &str) -> Option<usize> {
    for captures in GLUED_RESOLUTION_ANCHOR
        .captures_iter(input)
        .filter_map(Result::ok)
    {
        let Some(prefix) = captures.get(1) else {
            continue;
        };
        let Some(resolution) = captures.get(2) else {
            continue;
        };
        if glued_prefix(&input[prefix.start()..prefix.end()]) {
            return Some(resolution.start());
        }
    }
    None
}

fn glued_prefix(word: &str) -> bool {
    source_word(word) || noise_prefix(word)
}

fn noise_prefix(word: &str) -> bool {
    GLUED_RESOLUTION_NOISE.contains(word.to_uppercase().as_str())
}

fn apply_glued_source_splits(tokens: Vec<Token>, boundary: usize) -> Vec<Token> {
    let mut result = Vec::new();
    for token in tokens {
        if let Some((left, dash, right)) = source_then_resolution(&token.value) {
            result.extend(split_glued(token, &left, &dash, &right));
        } else {
            result.extend(split_unglued(token, boundary));
        }
    }
    result
}

fn split_glued(token: Token, left: &str, dash: &str, right: &str) -> Vec<Token> {
    let left_len = left.len();
    let resolution = Token {
        value: right.to_string(),
        byte_offset: token.byte_offset + left_len + dash.len(),
        byte_length: right.len(),
        ..token.clone()
    };
    if noise_prefix(left) {
        vec![resolution]
    } else {
        vec![
            Token {
                value: left.to_string(),
                byte_length: left_len,
                ..token
            },
            resolution,
        ]
    }
}

fn split_unglued(token: Token, boundary: usize) -> Vec<Token> {
    if resolution_then_source(&token.value) {
        split_compound_dash(token)
    } else if metadata_zone(&token, boundary) {
        split_dashed_codecs(token)
    } else {
        vec![token]
    }
}

fn resolution_then_source(value: &str) -> bool {
    let Some(captures) = RESOLUTION_THEN_WORD.captures(value) else {
        return false;
    };
    let Some(word) = captures.get(1) else {
        return false;
    };
    has_label(word.as_str(), Label::Source)
}

fn remux_part(part: &str) -> bool {
    vocabulary::lookup(part)
        .iter()
        .any(|entry| entry.canonical == "REMUX")
}

fn metadata_zone(token: &Token, boundary: usize) -> bool {
    token.end_offset() > boundary
        || (token.bracket_context.is_some()
            && token.bracket_offset.is_some_and(|offset| offset != 0))
}

fn source_then_resolution(value: &str) -> Option<(String, String, String)> {
    let captures = GLUED_RESOLUTION.captures(value)?;
    let left = captures.get(1)?;
    if !glued_prefix(left.as_str()) {
        return None;
    }
    let dash = captures.get(2)?;
    let right = captures.get(3)?;
    Some((
        left.as_str().to_string(),
        dash.as_str().to_string(),
        right.as_str().to_string(),
    ))
}

fn split_dashed_codecs(token: Token) -> Vec<Token> {
    let parts: Vec<String> = token.value.split('-').map(ToString::to_string).collect();
    let parts = join_web_compounds(&parts);
    if parts.len() > 1
        && vocabulary::lookup(&token.value).is_empty()
        && parts.iter().any(|part| codec_part(part))
    {
        let mut result = Vec::new();
        for (offset, run) in runs_around_codecs(&parts) {
            let run_token = Token {
                value: run.clone(),
                byte_offset: token.byte_offset + offset,
                byte_length: run.len(),
                ..token.clone()
            };
            result.extend(split_glued_run(run_token));
        }
        result
    } else {
        vec![token]
    }
}

fn split_glued_run(run: Token) -> Vec<Token> {
    if let Some((left, dash, right)) = source_then_resolution(&run.value) {
        split_glued(run, &left, &dash, &right)
    } else {
        vec![run]
    }
}

fn codec_part(part: &str) -> bool {
    matches!(part, "264" | "265")
        || has_label(part, Label::Codec)
        || has_label(part, Label::Audio)
        || has_label(part, Label::Proper)
        || has_label(part, Label::Repack)
        || remux_part(part)
        || web_compound(part)
}

fn web_compound(part: &str) -> bool {
    part.contains('-') && has_label(part, Label::Source)
}

fn join_web_compounds(parts: &[String]) -> Vec<String> {
    if parts.len() < 2 {
        return parts.to_vec();
    }
    let head = &parts[0];
    let next = &parts[1];
    let rest = &parts[2..];
    let joined = format!("{head}-{next}");
    if head.to_uppercase() == "WEB" && has_label(&joined, Label::Source) {
        let mut result = vec![joined];
        result.extend(join_web_compounds(rest));
        result
    } else {
        let mut result = vec![head.clone()];
        result.extend(join_web_compounds(&parts[1..]));
        result
    }
}

fn runs_around_codecs(parts: &[String]) -> Vec<(usize, String)> {
    let mut runs: Vec<(usize, String)> = Vec::new();
    let mut pending: Option<(usize, String)> = None;
    let mut offset = 0usize;
    for part in parts {
        let next = offset + part.len() + 1;
        if part.is_empty() {
            flush(&mut runs, pending.take());
        } else if codec_part(part) {
            flush(&mut runs, pending.take());
            runs.insert(0, (offset, part.clone()));
        } else if pending.is_none() {
            pending = Some((offset, part.clone()));
        } else if let Some((start, run)) = pending.take() {
            pending = Some((start, format!("{run}-{part}")));
        }
        offset = next;
    }
    flush(&mut runs, pending.take());
    runs.reverse();
    runs
}

fn flush(runs: &mut Vec<(usize, String)>, pending: Option<(usize, String)>) {
    if let Some(entry) = pending {
        runs.insert(0, entry);
    }
}

fn source_word(word: &str) -> bool {
    COMPOUND_DASHES.contains(word.to_uppercase().as_str()) || has_label(word, Label::Source)
}

fn has_label(word: &str, label: Label) -> bool {
    vocabulary::lookup(word)
        .iter()
        .any(|entry| entry.label == label)
}

fn apply_compound_dash_splits(tokens: Vec<Token>, boundary: usize) -> Vec<Token> {
    let mut result = Vec::new();
    for token in tokens {
        let upper = token.value.to_uppercase();
        if (upper == "WEB-DL" || upper == "WEB-RIP") && token.byte_offset < boundary {
            result.push(token);
        } else if COMPOUND_DASHES.contains(upper.as_str()) {
            result.extend(split_compound_dash(token));
        } else {
            result.push(token);
        }
    }
    result
}

fn split_compound_dash(token: Token) -> Vec<Token> {
    let Some((left, right)) = token.value.split_once('-') else {
        return vec![token];
    };
    let left_len = left.len();
    vec![
        Token {
            value: left.to_string(),
            byte_length: left_len,
            ..token.clone()
        },
        Token {
            value: right.to_string(),
            byte_offset: token.byte_offset + left_len + 1,
            byte_length: right.len(),
            ..token
        },
    ]
}
