//! `Mydia.Downloads.ReleaseIntake`: the sole release-name parse entry point
//! for the downloads slice. Validates the original name through
//! `ReleaseValidator` before stripping torrent noise and parsing with the
//! shared V3 parser.

#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

use std::sync::LazyLock;

use mydia_release_parser::{MediaType, ParsedFileInfo};
use regex::Regex;

static CJK_BRACKET_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"【[^】]*】\s*").expect("static pattern"));
static BRACKET_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]+\]\s*").expect("static pattern"));
static CURLY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{[^\}]+\}\s*").expect("static pattern"));
static CJK_SEASON_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"第\d+季\s*").expect("static pattern"));
static CJK_SEASON_WORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"第[一二三四五六七八九十]+季\s*").expect("static pattern"));

/// Validate then parse a release name (`ReleaseIntake.parse_release/1`).
///
/// Returns the parsed info for a usable parse, or the validator's rejection
/// reason / `unable_to_parse` / `missing_title` as text.
pub fn parse_release(name: &str) -> Result<ParsedFileInfo, &'static str> {
    mydia_indexers::release_validator::validate_release(name)?;
    let cleaned = clean_torrent_name(name);
    let info = mydia_release_parser::parse(&cleaned);
    classify(info)
}

/// Strip torrent-specific noise the file-oriented V3 parser does not handle:
/// tracker-site bracket tags, CJK bracket blocks and CJK season markers.
fn clean_torrent_name(name: &str) -> String {
    let name = CJK_BRACKET_RE.replace_all(name, "");
    let name = BRACKET_RE.replace_all(&name, "");
    let name = CURLY_RE.replace_all(&name, "");
    let name = CJK_SEASON_RE.replace_all(&name, "");
    let name = CJK_SEASON_WORD_RE.replace_all(&name, "");
    name.trim().to_owned()
}

fn usable_title(info: &ParsedFileInfo) -> bool {
    info.title
        .as_deref()
        .is_some_and(|title| !title.trim().is_empty())
}

fn classify(info: ParsedFileInfo) -> Result<ParsedFileInfo, &'static str> {
    match info.r#type {
        MediaType::Unknown => {
            if usable_title(&info) {
                Ok(info)
            } else {
                Err("unable_to_parse")
            }
        }
        _ => {
            if usable_title(&info) {
                Ok(info)
            } else {
                Err("missing_title")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_suspicious_and_hashed_names() {
        assert_eq!(
            parse_release("From.S04E05.1080p.WEB.h264-ETHEL.exe"),
            Err("suspicious_extension")
        );
        assert_eq!(
            parse_release("Some.Movie.[ABCDEF0123456789ABCDEF01]"),
            Err("hashed_release")
        );
    }

    #[test]
    fn cleans_torrent_tags_before_parsing() {
        let info = parse_release("[47BT] The.Matrix.1999.1080p.BluRay.x264-GROUP").unwrap();
        assert_eq!(info.title.as_deref(), Some("The Matrix"));
        assert_eq!(info.year, Some(1999));
    }
}
