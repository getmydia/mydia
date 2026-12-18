//! Built-in custom formats manifest, pattern validation, and release-title
//! matching/scoring (`Mydia.Settings.CustomFormat`, `CustomFormats.Manifest`,
//! `CustomFormats.Matcher`).

use std::collections::HashSet;

use fancy_regex::{Error as PcreError, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::QualityError;

/// Maximum number of patterns a single custom format may carry.
pub const MAX_PATTERNS: usize = 20;

/// Maximum length of a single pattern, in characters.
pub const MAX_PATTERN_LENGTH: usize = 500;

/// Inclusive bound on a profile's custom format score (`QualityProfileCustomFormat.score_limit/0`).
pub const SCORE_LIMIT: i32 = 10_000;

/// Built-in custom format definition shipped in code (`priv/custom_formats/languages.exs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinFormat {
    pub slug: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub patterns: &'static [&'static str],
}

/// All built-in custom formats in manifest order.
pub const BUILTIN_FORMATS: &[BuiltinFormat] = &[
    BuiltinFormat {
        slug: "lang-vff",
        name: "VFF",
        description: "France French dub. TRUEFRENCH is the older name for the same thing.",
        patterns: &[r"\bVFF\b", r"\bTRUEFRENCH\b"],
    },
    BuiltinFormat {
        slug: "lang-vf2",
        name: "VF2",
        description: "Second French dub, typically a France redub of an older release.",
        patterns: &[r"\bVF2\b"],
    },
    BuiltinFormat {
        slug: "lang-vfi",
        name: "VFI",
        description: "International French dub, produced in France for non-France markets.",
        patterns: &[r"\bVFI\b"],
    },
    BuiltinFormat {
        slug: "lang-vfq",
        name: "VFQ",
        description: "Quebec French dub.",
        patterns: &[r"\bVFQ\b", r"\bVQ\b"],
    },
    BuiltinFormat {
        slug: "lang-multi",
        name: "MULTI",
        description: "Multiple audio tracks, usually the original plus one or more dubs.",
        patterns: &[r"\bMULTI\b"],
    },
    BuiltinFormat {
        slug: "lang-vostfr",
        name: "VOSTFR",
        description: "Original audio with French subtitles. Not a dub.",
        patterns: &[r"\bVOSTFR\b"],
    },
];

/// Returns the built-in entry for `slug`, if any.
pub fn builtin_by_slug(slug: &str) -> Option<&'static BuiltinFormat> {
    BUILTIN_FORMATS.iter().find(|b| b.slug == slug)
}

/// Whether `slug` belongs to a built-in format.
pub fn is_builtin_slug(slug: &str) -> bool {
    builtin_by_slug(slug).is_some()
}

/// Converts a display name into a URL-safe slug (`CustomFormat.slugify/1`).
pub fn slugify(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = false;
    for ch in name.chars() {
        for lower in ch.to_lowercase() {
            if lower.is_ascii_alphanumeric() {
                out.push(lower);
                prev_dash = false;
            } else if !out.is_empty() && !prev_dash {
                out.push('-');
                prev_dash = true;
            }
        }
    }
    out.trim_end_matches('-').to_owned()
}

/// Picks a unique slug derived from `name` that is not in `taken`.
pub fn unique_slug<S: std::hash::BuildHasher>(name: &str, taken: &HashSet<String, S>) -> String {
    let raw = slugify(name);
    let base = if raw.is_empty() {
        "format".to_owned()
    } else {
        raw
    };
    if !taken.contains(&base) {
        return base;
    }
    for n in 2..=1000 {
        let candidate = format!("{base}-{n}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    format!("{base}-{}", uuid::Uuid::new_v4())
}

/// `Matcher`'s `:re` match limit: a backtracking pattern aborts instead of
/// stalling a search.
const MATCH_LIMIT: usize = 10_000;

/// Compiles one pattern case-insensitively (`Matcher.compile_pattern/1`).
///
/// Elixir compiles with `[:unicode, :caseless]` and no `:ucp`, so `\d`, `\w`,
/// `\s` and `\b` are ASCII-only while matching still runs over code points;
/// [`ascii_classes`] rewrites them before the pattern reaches fancy-regex
/// (whose own classes are Unicode-aware, on its `regex` fast path too).
///
/// SIMPLIFIED(quality): PCRE-only constructs fancy-regex lacks (recursion and
/// subroutine calls such as `(?R)`/`(?1)`, `\Q..\E`, callouts) are rejected
/// as invalid patterns, and `backtrack_limit` bounds fancy-regex's backtracking
/// where PCRE's `match_limit` bounds its internal `match()` calls, so the same
/// pathological pattern aborts at a different point. A full port needs a
/// PCRE2 engine.
pub fn compile_pattern(pattern: &str) -> Result<Regex, String> {
    let (rewritten, spans) = ascii_classes(pattern);
    let mut builder = RegexBuilder::new(&rewritten);
    builder
        .case_insensitive(true)
        .backtrack_limit(MATCH_LIMIT)
        .delegate_size_limit(1_048_576);
    builder
        .build()
        .map_err(|error| format_compile_error(error, &spans))
}

const ASCII_WORD: &str = "A-Za-z0-9_";
const ASCII_SPACE: &str = "\\t\\n\\x0B\\f\\r\\x20";

/// `\b` without `:ucp`: an edge between an ASCII word character and anything
/// else (including a non-ASCII letter).
const WORD_BOUNDARY: &str =
    "(?:(?<=[A-Za-z0-9_])(?![A-Za-z0-9_])|(?<![A-Za-z0-9_])(?=[A-Za-z0-9_]))";
const NOT_WORD_BOUNDARY: &str =
    "(?:(?<=[A-Za-z0-9_])(?=[A-Za-z0-9_])|(?<![A-Za-z0-9_])(?![A-Za-z0-9_]))";

/// One rewritten escape: its byte range in the rewritten pattern and in the
/// original, so a parse error position maps back to what the operator typed.
#[derive(Debug, Clone, Copy)]
struct Span {
    out: (usize, usize),
    original: (usize, usize),
}

/// Appends `[<members>]`, or `[^<members>]` when `negated`.
fn push_class(out: &mut String, members: &str, negated: bool) {
    out.push('[');
    if negated {
        out.push('^');
    }
    out.push_str(members);
    out.push(']');
}

/// Rewrites the Unicode-aware class escapes to PCRE's non-`:ucp` meaning:
/// `\d`, `\w`, `\s` (and their negations) become explicit ASCII classes and
/// `\b`/`\B` become ASCII word-boundary lookarounds. Everything else,
/// including escaped backslashes and `\b` (backspace) inside a character
/// class, is copied untouched.
fn ascii_classes(pattern: &str) -> (String, Vec<Span>) {
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut spans = Vec::new();
    let mut chars = pattern.char_indices().peekable();
    let mut class_depth = 0usize;
    while let Some((start, c)) = chars.next() {
        let out_start = out.len();
        match c {
            '\\' => {
                let Some((_, escaped)) = chars.next() else {
                    out.push('\\');
                    break;
                };
                let in_class = class_depth > 0;
                let rewritten = match (escaped, in_class) {
                    ('d', false) => {
                        push_class(&mut out, "0-9", false);
                        true
                    }
                    ('D', _) => {
                        push_class(&mut out, "0-9", true);
                        true
                    }
                    ('w', false) => {
                        push_class(&mut out, ASCII_WORD, false);
                        true
                    }
                    ('W', _) => {
                        push_class(&mut out, ASCII_WORD, true);
                        true
                    }
                    ('s', false) => {
                        push_class(&mut out, ASCII_SPACE, false);
                        true
                    }
                    ('S', _) => {
                        push_class(&mut out, ASCII_SPACE, true);
                        true
                    }
                    ('b', false) => {
                        out.push_str(WORD_BOUNDARY);
                        true
                    }
                    ('B', false) => {
                        out.push_str(NOT_WORD_BOUNDARY);
                        true
                    }
                    ('d' | 'w' | 's', true) => {
                        out.push_str(match escaped {
                            'd' => "0-9",
                            'w' => ASCII_WORD,
                            _ => ASCII_SPACE,
                        });
                        // PCRE reads a `-` after a class escape as a literal.
                        let mut lookahead = chars.clone();
                        if lookahead.next().is_some_and(|(_, next)| next == '-')
                            && lookahead.next().is_some_and(|(_, next)| next != ']')
                        {
                            chars.next();
                            out.push_str("\\-");
                        }
                        true
                    }
                    _ => {
                        out.push('\\');
                        out.push(escaped);
                        false
                    }
                };
                if rewritten {
                    let end = chars.peek().map_or(pattern.len(), |(index, _)| *index);
                    spans.push(Span {
                        out: (out_start, out.len()),
                        original: (start, end),
                    });
                }
            }
            '[' if class_depth == 0 => {
                class_depth = 1;
                out.push('[');
                if chars.peek().is_some_and(|(_, next)| *next == '^') {
                    out.push('^');
                    chars.next();
                }
                // A leading `]` is a literal member.
                if chars.peek().is_some_and(|(_, next)| *next == ']') {
                    out.push_str("\\]");
                    chars.next();
                }
            }
            '[' => {
                class_depth += 1;
                out.push('[');
            }
            ']' if class_depth > 0 => {
                class_depth -= 1;
                out.push(']');
            }
            other => out.push(other),
        }
    }
    (out, spans)
}

/// Maps a byte position in the rewritten pattern back to the original.
fn original_position(position: usize, spans: &[Span]) -> usize {
    // Bytes the rewritten pattern is ahead of the original at the last span
    // that ended before `position`: its end in the rewritten pattern, and in
    // the original.
    let mut anchor = (0usize, 0usize);
    for span in spans {
        if position < span.out.0 {
            break;
        }
        if position < span.out.1 {
            return span.original.0;
        }
        anchor = (span.out.1, span.original.1);
    }
    anchor.1 + (position - anchor.0)
}

fn format_compile_error(error: PcreError, spans: &[Span]) -> String {
    match error {
        PcreError::ParseError(position, parse_error) => {
            format!(
                "{parse_error} at position {}",
                original_position(position, spans)
            )
        }
        other => other.to_string(),
    }
}

/// Compiles a list of patterns, failing on the first invalid one.
pub fn compile_patterns(patterns: &[String]) -> Result<Vec<Regex>, String> {
    patterns.iter().map(|p| compile_pattern(p)).collect()
}

/// Validates custom format patterns (`CustomFormat.validate_patterns/1`).
pub fn validate_patterns(patterns: &[String]) -> Result<(), QualityError> {
    if patterns.is_empty() {
        return Err(QualityError::invalid(
            "patterns",
            "must include at least one pattern",
        ));
    }
    if patterns.len() > MAX_PATTERNS {
        return Err(QualityError::invalid(
            "patterns",
            format!("cannot exceed {MAX_PATTERNS} patterns"),
        ));
    }
    for pattern in patterns {
        if pattern.chars().count() > MAX_PATTERN_LENGTH {
            return Err(QualityError::invalid(
                "patterns",
                format!("each pattern must be {MAX_PATTERN_LENGTH} characters or fewer"),
            ));
        }
        if let Err(err) = compile_pattern(pattern) {
            return Err(QualityError::invalid(
                "patterns",
                format!("{pattern}: {err}"),
            ));
        }
    }
    Ok(())
}

/// Pre-compiled custom format with its profile-level score and reject flag.
#[derive(Debug, Clone)]
pub struct CompiledFormat {
    pub slug: String,
    pub name: String,
    pub score: i32,
    pub reject: bool,
    pub patterns: Vec<Regex>,
}

impl CompiledFormat {
    /// True when any pattern matches `title`.
    pub fn matches(&self, title: &str) -> bool {
        self.patterns
            .iter()
            .any(|re| matches_pattern(re, title, Some(&self.name)))
    }
}

/// Runs one compiled pattern, treating a backtracking abort as a miss like
/// `Matcher.matches?/2`.
fn matches_pattern(re: &Regex, title: &str, name: Option<&str>) -> bool {
    match re.is_match(title) {
        Ok(matched) => matched,
        Err(error) => {
            let preview: String = title.chars().take(80).collect();
            tracing::warn!(
                format = name.unwrap_or("test"),
                %error,
                title = %preview,
                "[CustomFormats] pattern aborted; treating as no match"
            );
            false
        }
    }
}

/// One matched custom format in [`CustomFormatScoreResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MatchedFormatDetail {
    pub slug: String,
    pub name: String,
    pub score: i32,
    pub reject: bool,
}

/// Result of scoring a release title against a profile's custom formats
/// (`Matcher.score_title/2`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CustomFormatScoreResult {
    pub score: i32,
    pub reject: bool,
    pub matched: Vec<String>,
    pub matched_details: Vec<MatchedFormatDetail>,
}

/// Scores `title` against compiled formats (`Matcher.score_title/2`).
/// Rejecting formats contribute no score.
pub fn score_title(title: &str, formats: &[CompiledFormat]) -> CustomFormatScoreResult {
    let matched_formats: Vec<&CompiledFormat> =
        formats.iter().filter(|f| f.matches(title)).collect();

    let score: i32 = matched_formats
        .iter()
        .filter(|f| !f.reject)
        .map(|f| f.score)
        .sum();
    let reject = matched_formats.iter().any(|f| f.reject);
    let matched = matched_formats.iter().map(|f| f.name.clone()).collect();
    let matched_details = matched_formats
        .into_iter()
        .map(|f| MatchedFormatDetail {
            slug: f.slug.clone(),
            name: f.name.clone(),
            score: f.score,
            reject: f.reject,
        })
        .collect();

    CustomFormatScoreResult {
        score,
        reject,
        matched,
        matched_details,
    }
}

/// Status of testing one regex pattern against a sample release title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PatternMatchStatus {
    Match,
    Miss,
    Error { message: String },
}

/// Result for one pattern tested against a release title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PatternTestResult {
    pub pattern: String,
    #[serde(flatten)]
    pub result: PatternMatchStatus,
}

/// Tests raw patterns individually against `title`.
pub fn test_patterns(patterns: &[String], title: &str) -> Vec<PatternTestResult> {
    patterns
        .iter()
        .map(|pattern| {
            let result = match compile_pattern(pattern) {
                Ok(re) => {
                    if matches_pattern(&re, title, None) {
                        PatternMatchStatus::Match
                    } else {
                        PatternMatchStatus::Miss
                    }
                }
                Err(message) => PatternMatchStatus::Error { message },
            };
            PatternTestResult {
                pattern: pattern.clone(),
                result,
            }
        })
        .collect()
}
