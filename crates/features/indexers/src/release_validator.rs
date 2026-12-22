//! Release name validation (`Mydia.Downloads.ReleaseValidator`).
//!
//! Rewrites the Elixir validator's rejection patterns in Rust so ranking can
//! drop invalid/fake/malicious releases before scoring. The reason strings are
//! Elixir's atoms as text (`hashed_release`, `numeric_only_title`, ...).

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

fn regex(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

static HASHED_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r"(?i)[\[\(]([A-F0-9]{24,32})[\]\)]"));
static TITLE_SPLIT_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r"(?i)\b(?:19|20)\d{2}\b|\b\d{3,4}p\b"));
static REVERSED_RE: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"(?i)^p\d{3,4}[\.\s\-_]"));
static TRAILING_TAGS_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r"(?s)(?:\s*(?:\[[^\]]*\]|【[^】]*】|\{[^}]*\}))+\s*$"));
static BRACKETS_RE: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"\[[^\]]+\]"));
static PARENS_RE: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"\([^\)]+\)"));
static YEAR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"\b(?:19|20)\d{2}\b"));
static RESOLUTION_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r"(?i)\b(?:480|720|1080|2160)p\b"));
static QUALITY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(r"(?i)\b(?:BluRay|WEB-?DL|WEBRip|HDTV|x264|x265|H\.?264|H\.?265)\b"));
static MEANINGFUL_RE: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"[a-zA-Z]{2,}"));

const EXECUTABLE_EXTENSIONS: &[&str] = &[
    ".exe", ".scr", ".bat", ".cmd", ".com", ".msi", ".vbs", ".js", ".jar", ".pif",
];
const ARCHIVE_EXTENSIONS: &[&str] = &[".zip", ".zipx", ".rar", ".7z"];

/// `ReleaseValidator.validate_release/1`: `Ok(())` when valid, otherwise the
/// Elixir rejection atom as a string.
pub fn validate_release(name: &str) -> Result<(), &'static str> {
    if suspicious_extension(name) {
        return Err("suspicious_extension");
    }
    if is_hashed_release(name) {
        return Err("hashed_release");
    }
    if is_numeric_only(name) {
        return Err("numeric_only_title");
    }
    if is_password_protected(name) {
        return Err("password_protected");
    }
    if is_reversed_pattern(name) {
        return Err("reversed_pattern");
    }
    if is_yenc_pattern(name) {
        return Err("yenc_pattern");
    }
    if has_no_meaningful_content(name) {
        return Err("no_meaningful_content");
    }
    Ok(())
}

fn suspicious_extension(name: &str) -> bool {
    let trimmed = name.trim();
    let stripped = strip_trailing_tags(trimmed);
    [trimmed, stripped.as_str()].into_iter().any(|candidate| {
        Path::new(candidate)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| format!(".{}", ext.to_ascii_lowercase()))
            .is_some_and(|ext| {
                EXECUTABLE_EXTENSIONS.contains(&ext.as_str())
                    || ARCHIVE_EXTENSIONS.contains(&ext.as_str())
            })
    })
}

fn strip_trailing_tags(name: &str) -> String {
    TRAILING_TAGS_RE
        .as_ref()
        .map_or_else(|| name.to_owned(), |re| re.replace(name, "").into_owned())
        .trim()
        .to_owned()
}

fn is_hashed_release(name: &str) -> bool {
    HASHED_RE.as_ref().is_some_and(|re| re.is_match(name))
}

fn is_numeric_only(name: &str) -> bool {
    let title = extract_title_portion(name);
    !title.is_empty()
        && title
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_whitespace() || matches!(c, '.' | '-' | '_'))
}

fn extract_title_portion(name: &str) -> String {
    let Some(re) = TITLE_SPLIT_RE.as_ref() else {
        return name.to_owned();
    };
    let first = re.splitn(name, 2).next().unwrap_or("");
    first.trim().to_owned()
}

fn is_password_protected(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("password") || lower.contains("passworded") || lower.contains("pass protected")
}

fn is_reversed_pattern(name: &str) -> bool {
    REVERSED_RE.as_ref().is_some_and(|re| re.is_match(name))
}

fn is_yenc_pattern(name: &str) -> bool {
    name.to_lowercase().contains("yenc")
}

fn has_no_meaningful_content(name: &str) -> bool {
    let mut cleaned = name.to_owned();
    for re in [
        &*BRACKETS_RE,
        &*PARENS_RE,
        &*YEAR_RE,
        &*RESOLUTION_RE,
        &*QUALITY_RE,
    ]
    .into_iter()
    .flatten()
    {
        cleaned = re.replace_all(&cleaned, "").into_owned();
    }
    !MEANINGFUL_RE
        .as_ref()
        .is_some_and(|re| re.is_match(cleaned.trim()))
}
