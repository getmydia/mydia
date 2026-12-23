//! Port of `Mydia.Library.SegmentDetection.Chapters`: container chapter
//! markers whose whole normalised title names an intro or the credits.
//! Intro spans are bounded (180 s and 25% of runtime); credits spans are not.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use mydia_media::{Tool, Tools};
use regex::Regex;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization as _;

use super::SegError;

/// Detected spans keyed by type (`"intro"`, `"credits"`), `(start_ms, end_ms)`.
pub type Segments = BTreeMap<&'static str, (i64, i64)>;

const INTRO_TITLES: &[&str] = &[
    "intro",
    "opening",
    "op",
    "opening credits",
    "opening titles",
    "main titles",
    "title sequence",
    "theme",
    "opening theme",
    "vorspann",
    "generique de debut",
    "sigla iniziale",
    "apertura",
];

const CREDITS_TITLES: &[&str] = &[
    "credits",
    "end credits",
    "ending",
    "ed",
    "closing credits",
    "closing",
    "end titles",
    "outro",
    "ending theme",
    "abspann",
    "generique de fin",
    "sigla finale",
    "creditos finales",
];

const MAX_INTRO_MS: i64 = 180_000;
const MAX_INTRO_FRACTION: f64 = 0.25;
const PROBE_TIMEOUT: Duration = Duration::from_mins(1);

/// What a chapter title names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Intro,
    Credits,
    Unknown,
}

/// Runs `ffprobe -show_chapters` on `path` and parses the result.
pub async fn detect(tools: &Tools, path: &Path, runtime_ms: i64) -> Result<Segments, SegError> {
    let mut args: Vec<OsString> = ["-v", "quiet", "-print_format", "json", "-show_chapters"]
        .into_iter()
        .map(OsString::from)
        .collect();
    args.push(path.into());
    let out = tools
        .run(Tool::Ffprobe, &args, PROBE_TIMEOUT)
        .await
        .map_err(SegError::from_media("ffprobe"))?;
    parse_chapters(&String::from_utf8_lossy(&out), runtime_ms)
}

/// Parses ffprobe `-show_chapters` JSON (`parse_chapters/2`). The first
/// chapter of a type with a plausible span wins.
pub fn parse_chapters(json: &str, runtime_ms: i64) -> Result<Segments, SegError> {
    let parsed: Value = serde_json::from_str(json).map_err(|e| SegError::Other(format!("{e}")))?;
    let mut found = Segments::new();
    let Some(chapters) = parsed.get("chapters").and_then(Value::as_array) else {
        return Ok(found);
    };
    #[expect(clippy::cast_precision_loss, reason = "runtimes in ms fit f64 exactly")]
    let max_intro = if runtime_ms > 0 {
        MAX_INTRO_MS.min(round(runtime_ms as f64 * MAX_INTRO_FRACTION))
    } else {
        MAX_INTRO_MS
    };
    for chapter in chapters {
        let title = chapter
            .get("tags")
            .and_then(|t| t.get("title"))
            .and_then(Value::as_str);
        let key = match classify(title) {
            Kind::Intro => "intro",
            Kind::Credits => "credits",
            Kind::Unknown => continue,
        };
        if found.contains_key(key) {
            continue;
        }
        let (Some(start), Some(end)) = (
            to_ms(chapter.get("start_time")),
            to_ms(chapter.get("end_time")),
        ) else {
            continue;
        };
        if end <= start || (key == "intro" && end - start > max_intro) {
            continue;
        }
        found.insert(key, (start, end));
    }
    Ok(found)
}

/// Classifies a chapter title by its whole normalised form (`classify/1`).
#[must_use]
pub fn classify(title: Option<&str>) -> Kind {
    let Some(title) = title else {
        return Kind::Unknown;
    };
    let normalised = normalise(title);
    if INTRO_TITLES.contains(&normalised.as_str()) {
        Kind::Intro
    } else if CREDITS_TITLES.contains(&normalised.as_str()) {
        Kind::Credits
    } else {
        Kind::Unknown
    }
}

#[expect(
    clippy::expect_used,
    reason = "static patterns, covered by the unit tests"
)]
static LETTER_DIGIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\p{L})(\p{N})").expect("static pattern"));
#[expect(
    clippy::expect_used,
    reason = "static patterns, covered by the unit tests"
)]
static PUNCT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}\s]").expect("static pattern"));

fn normalise(title: &str) -> String {
    let lower: String = title
        .to_lowercase()
        .nfd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect();
    let split = LETTER_DIGIT.replace_all(&lower, "$1 $2");
    let spaced = PUNCT.replace_all(&split, " ");
    spaced
        .split_whitespace()
        .filter(|t| !t.chars().all(char::is_numeric))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Seconds as text (rejecting trailing garbage) or a number, to whole ms.
fn to_ms(value: Option<&Value>) -> Option<i64> {
    let seconds = match value? {
        Value::String(s) => s.trim_end().parse::<f64>().ok()?,
        Value::Number(n) => n.as_f64()?,
        _ => return None,
    };
    seconds.is_finite().then(|| round(seconds * 1000.0))
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "millisecond values of real media fit in i64"
)]
pub(super) fn round(x: f64) -> i64 {
    x.round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_match_only_whole_normalised_sequences() {
        for t in [
            "Intro",
            "OP1",
            "Opening Credits",
            "Générique de début",
            "op 2",
            "THEME",
        ] {
            assert_eq!(classify(Some(t)), Kind::Intro, "{t}");
        }
        for t in [
            "Credits",
            "ED2",
            "Ending 2",
            "End-Credits",
            "Créditos finales",
            "outro",
        ] {
            assert_eq!(classify(Some(t)), Kind::Credits, "{t}");
        }
        for t in [
            "Prologue",
            "Preview",
            "Epilogue",
            "Wedding",
            "Stop",
            "The Credits Union Heist",
            "Chapter 1",
        ] {
            assert_eq!(classify(Some(t)), Kind::Unknown, "{t}");
        }
        assert_eq!(classify(None), Kind::Unknown);
    }

    #[test]
    fn spans_follow_elixirs_rules() {
        let json = r#"{"chapters":[
            {"start_time":"0.000000","end_time":"60.000000","tags":{"title":"Intro"}},
            {"start_time":"60.000000","end_time":"150.000000","tags":{"title":"Opening"}},
            {"start_time":"150.000000","end_time":"1300.000000","tags":{"title":"Part A"}},
            {"start_time":"1300.5","end_time":"1440.000000","tags":{"title":"Credits"}},
            {"start_time":"1400","end_time":"1440","tags":{"title":"Ending"}}
        ]}"#;
        // 1440 s runtime: intro bound min(180 s, 360 s) = 180 s.
        let found = parse_chapters(json, 1_440_000).expect("parse");
        assert_eq!(found.get("intro"), Some(&(0, 60_000)));
        assert_eq!(found.get("credits"), Some(&(1_300_500, 1_440_000)));

        // Bluey: the intro chapter runs to the credits, so it is rejected.
        let bluey = r#"{"chapters":[
            {"start_time":"0","end_time":"400","tags":{"title":"Intro"}},
            {"start_time":"400","end_time":"420","tags":{"title":"Credits"}}]}"#;
        let found = parse_chapters(bluey, 420_000).expect("parse");
        assert_eq!(found.get("intro"), None);
        assert_eq!(found.get("credits"), Some(&(400_000, 420_000)));

        // An implausible first intro lets a later one win; garbage is skipped.
        let jjk = r#"{"chapters":[
            {"start_time":"0","end_time":"300","tags":{"title":"Intro"}},
            {"start_time":"300","end_time":"390","tags":{"title":"Opening"}},
            {"start_time":"12.3oops","end_time":"20","tags":{"title":"Credits"}}]}"#;
        let found = parse_chapters(jjk, 1_440_000).expect("parse");
        assert_eq!(found.get("intro"), Some(&(300_000, 390_000)));
        assert_eq!(found.get("credits"), None);

        assert!(parse_chapters("{}", 1000).expect("parse").is_empty());
        assert!(parse_chapters("not json", 1000).is_err());
    }
}
