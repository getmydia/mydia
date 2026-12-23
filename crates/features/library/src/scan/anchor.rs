//! Port of `Mydia.Library.PathAnchor` (and `PathParser.season_from_segment/1`):
//! the folder that names a piece of media, from the path alone. Discovered
//! import candidates store its `cluster_key` as `anchor_key`.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

#[expect(clippy::expect_used, reason = "literal patterns")]
static SEASON: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        Regex::new(r"(?i)^Season[\s._-]?0?(\d{1,2})$").expect("pattern"),
        Regex::new(r"(?i)^S0?(\d{1,2})$").expect("pattern"),
    ]
});
#[expect(clippy::expect_used, reason = "literal pattern")]
static SPECIALS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^Specials?$").expect("pattern"));
#[expect(clippy::expect_used, reason = "literal pattern")]
static DISC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(disc|disk|cd|dvd|part)[\s._-]?\d+$").expect("pattern"));
#[expect(clippy::expect_used, reason = "literal pattern")]
static QUALITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(2160p|1080p|720p|576p|480p|4k|uhd|bluray|blu-ray|bdrip|brrip|web-?dl|webrip|hdtv|dvdrip|remux|proper|repack)$",
    )
    .expect("pattern")
});
#[expect(clippy::expect_used, reason = "literal pattern")]
static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]*\]").expect("pattern"));
#[expect(clippy::expect_used, reason = "literal pattern")]
static YEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\((?:18|19|20)\d{2}\)").expect("pattern"));
#[expect(clippy::expect_used, reason = "literal pattern")]
static NON_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").expect("pattern"));
#[expect(clippy::expect_used, reason = "literal pattern")]
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("pattern"));

const DISC_LITERALS: &[&str] = &["bdmv", "video_ts"];
const ROOT_FOLDERS: &[&str] = &[
    "media",
    "tv",
    "shows",
    "series",
    "television",
    "video",
    "videos",
    "library",
    "content",
    "data",
    "home",
    "usr",
    "mnt",
    "movies",
];

/// `PathParser.season_from_segment/1`.
pub fn season_from_segment(segment: &str) -> Option<u32> {
    if SPECIALS.is_match(segment) {
        return Some(0);
    }
    SEASON
        .iter()
        .find_map(|re| re.captures(segment).and_then(|c| c[1].parse().ok()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Segment {
    Season(u32),
    Disc,
    Quality,
    Title,
}

fn classify(segment: &str) -> Segment {
    if let Some(n) = season_from_segment(segment) {
        Segment::Season(n)
    } else if DISC_LITERALS.contains(&segment.to_lowercase().as_str()) || DISC.is_match(segment) {
        Segment::Disc
    } else if QUALITY.is_match(segment) {
        Segment::Quality
    } else {
        Segment::Title
    }
}

/// `PathAnchor.normalize/1`: the stable cluster key of a folder name.
pub fn normalize(name: &str) -> String {
    let s = BRACKETS.replace_all(name, " ");
    let s = YEAR.replace_all(&s, " ");
    let s = s.to_lowercase();
    let s = NON_WORD.replace_all(&s, " ");
    SPACES.replace_all(s.trim(), " ").into_owned()
}

/// What [`anchor_for`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    /// Relative to the library root; `""` for a loose file.
    pub anchor_path: String,
    /// `"__root__"` for a loose file.
    pub cluster_key: String,
    pub season_hint: Option<u32>,
}

fn loose() -> Anchor {
    Anchor {
        anchor_path: String::new(),
        cluster_key: "__root__".to_owned(),
        season_hint: None,
    }
}

/// `PathAnchor.anchor_for/2`: climbs from `path`'s directory toward
/// `library_root`, past season, disc, quality, invalid-title and redundant
/// release folders, to the first folder that names something.
pub fn anchor_for(path: &str, library_root: &str) -> Anchor {
    let dir = Path::new(path).parent().unwrap_or(Path::new(""));
    let rel = dir.strip_prefix(library_root).unwrap_or(dir);
    let segments: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    climb(&segments, None)
}

fn climb(segments: &[String], season: Option<u32>) -> Anchor {
    let Some((segment, above)) = segments.split_last() else {
        return loose();
    };
    match classify(segment) {
        Segment::Season(n) => climb_past(above, segment, season.or(Some(n))),
        Segment::Disc | Segment::Quality => climb_past(above, segment, season),
        Segment::Title => {
            if !valid_title(segment) {
                if above.is_empty() {
                    loose()
                } else {
                    climb(above, season)
                }
            } else if redundant(segment, above) {
                climb_past(above, segment, season)
            } else {
                anchor(segments, season)
            }
        }
    }
}

fn climb_past(above: &[String], segment: &str, season: Option<u32>) -> Anchor {
    if above.is_empty() {
        anchor(&[segment.to_owned()], None)
    } else {
        climb(above, season)
    }
}

fn redundant(segment: &str, above: &[String]) -> bool {
    let Some(parent) = above.last() else {
        return false;
    };
    let key = normalize(parent);
    !key.is_empty() && normalize(segment).starts_with(&key)
}

fn valid_title(segment: &str) -> bool {
    !ROOT_FOLDERS.contains(&segment.to_lowercase().as_str())
        && segment.chars().count() >= 2
        && !segment.starts_with('.')
}

fn anchor(segments: &[String], season: Option<u32>) -> Anchor {
    Anchor {
        anchor_path: segments.join("/"),
        cluster_key: normalize(segments.last().map_or("", String::as_str)),
        season_hint: season,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn climbs_past_season_disc_and_quality_folders() {
        let a = anchor_for("/m/tv/The Office (2005)/Season 02/ep.mkv", "/m/tv");
        assert_eq!(a.anchor_path, "The Office (2005)");
        assert_eq!(a.cluster_key, "the office");
        assert_eq!(a.season_hint, Some(2));
        let a = anchor_for("/m/Movie [1080p]/Disc 1/1080p/x.mkv", "/m");
        assert_eq!(a.cluster_key, "movie");
    }

    #[test]
    fn loose_files_and_redundant_release_folders() {
        assert_eq!(anchor_for("/m/x.mkv", "/m").cluster_key, "__root__");
        let a = anchor_for("/m/Show/Show.S01.1080p.WEB/x.mkv", "/m");
        assert_eq!(a.anchor_path, "Show");
        let a = anchor_for("/m/Season 1/x.mkv", "/m");
        assert_eq!(a.anchor_path, "Season 1");
        assert_eq!(a.season_hint, None);
        assert_eq!(anchor_for("/m/movies/x.mkv", "/m").cluster_key, "__root__");
    }

    #[test]
    fn seasons_from_segments() {
        assert_eq!(season_from_segment("Specials"), Some(0));
        assert_eq!(season_from_segment("season.03"), Some(3));
        assert_eq!(season_from_segment("S1"), Some(1));
        assert_eq!(season_from_segment("Season 123"), None);
    }
}
