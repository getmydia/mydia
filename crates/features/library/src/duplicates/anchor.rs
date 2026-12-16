//! Elixir `Mydia.Library.PathAnchor` (and `PathParser.season_from_segment/1`):
//! the folder that names a piece of media, from the path alone.

use std::sync::LazyLock;

use regex::Regex;

#[expect(
    clippy::expect_used,
    reason = "literal patterns are valid; covered by the tests below"
)]
static SEASON_PATTERNS: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        Regex::new(r"(?i)^Season[\s._-]?0?(\d{1,2})$").expect("static pattern"),
        Regex::new(r"(?i)^S0?(\d{1,2})$").expect("static pattern"),
    ]
});
#[expect(clippy::expect_used, reason = "literal pattern is valid")]
static SPECIALS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^Specials?$").expect("static pattern"));
#[expect(clippy::expect_used, reason = "literal pattern is valid")]
static DISC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(disc|disk|cd|dvd|part)[\s._-]?\d+$").expect("static pattern")
});
#[expect(clippy::expect_used, reason = "literal pattern is valid")]
static QUALITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(2160p|1080p|720p|576p|480p|4k|uhd|bluray|blu-ray|bdrip|brrip|web-?dl|webrip|hdtv|dvdrip|remux|proper|repack)$",
    )
    .expect("static pattern")
});
#[expect(clippy::expect_used, reason = "literal pattern is valid")]
static BRACKETS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]*\]").expect("static pattern"));
#[expect(clippy::expect_used, reason = "literal pattern is valid")]
static PAREN_YEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\((?:18|19|20)\d{2}\)").expect("static pattern"));
#[expect(clippy::expect_used, reason = "literal pattern is valid")]
static NON_ALNUM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").expect("static pattern"));

/// Folder names that are never a title.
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

/// `PathParser.season_from_segment/1`: "Season 01", "S1", "Specials" (0).
pub fn season_from_segment(segment: &str) -> Option<i32> {
    if SPECIALS.is_match(segment) {
        return Some(0);
    }
    SEASON_PATTERNS
        .iter()
        .find_map(|re| re.captures(segment)?.get(1)?.as_str().parse().ok())
}

/// `PathAnchor.classify_segment/1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Segment {
    Season(i32),
    Disc,
    Quality,
    Title,
}

pub fn classify_segment(segment: &str) -> Segment {
    if let Some(n) = season_from_segment(segment) {
        Segment::Season(n)
    } else if matches!(segment.to_lowercase().as_str(), "bdmv" | "video_ts")
        || DISC.is_match(segment)
    {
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
    let s = PAREN_YEAR.replace_all(&s, " ");
    let s = s.to_lowercase();
    let s = NON_ALNUM.replace_all(&s, " ");
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The anchor folder of a file (`PathAnchor.anchor_for/2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    /// Relative to the library root; `""` for a loose file.
    pub anchor_path: String,
    pub cluster_key: String,
    pub season_hint: Option<i32>,
}

fn valid_title(segment: &str) -> bool {
    !ROOT_FOLDERS.contains(&segment.to_lowercase().as_str())
        && segment.chars().count() >= 2
        && !segment.starts_with('.')
}

fn loose() -> Anchor {
    Anchor {
        anchor_path: String::new(),
        cluster_key: "__root__".to_owned(),
        season_hint: None,
    }
}

fn anchor(segments: &[&str], season: Option<i32>) -> Anchor {
    Anchor {
        anchor_path: segments.join("/"),
        cluster_key: segments.last().map_or_else(String::new, |s| normalize(s)),
        season_hint: season,
    }
}

/// The anchor for a file at `relative_path` under its library root: the
/// first folder, climbing from the file toward the root, that names
/// something (season, disc, quality and redundant release folders are
/// climbed past; a descriptive folder right under the root anchors on
/// itself).
pub fn anchor_for(relative_path: &str) -> Anchor {
    let rel = relative_path.trim_start_matches('/');
    let dir: Vec<&str> = match rel.rsplit_once('/') {
        Some((dir, _)) => dir
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect(),
        None => Vec::new(),
    };
    climb(&dir, None)
}

fn climb(segments: &[&str], season: Option<i32>) -> Anchor {
    let Some((segment, above)) = segments.split_last() else {
        return loose();
    };
    let past = |season: Option<i32>| {
        if above.is_empty() {
            anchor(&[segment], None)
        } else {
            climb(above, season)
        }
    };
    match classify_segment(segment) {
        Segment::Season(n) => past(season.or(Some(n))),
        Segment::Disc | Segment::Quality => past(season),
        Segment::Title => {
            if !valid_title(segment) {
                if above.is_empty() {
                    loose()
                } else {
                    climb(above, season)
                }
            } else if redundant(segment, above) {
                past(season)
            } else {
                anchor(segments, season)
            }
        }
    }
}

fn redundant(segment: &str, above: &[&str]) -> bool {
    let Some(parent) = above.last() else {
        return false;
    };
    let parent_key = normalize(parent);
    !parent_key.is_empty() && normalize(segment).starts_with(&parent_key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_segments() {
        assert_eq!(classify_segment("Season 01"), Segment::Season(1));
        assert_eq!(classify_segment("S02"), Segment::Season(2));
        assert_eq!(classify_segment("Specials"), Segment::Season(0));
        for disc in ["Disc 1", "CD2", "BDMV", "VIDEO_TS"] {
            assert_eq!(classify_segment(disc), Segment::Disc);
        }
        for q in ["1080p", "2160p", "BluRay"] {
            assert_eq!(classify_segment(q), Segment::Quality);
        }
        assert_eq!(classify_segment("Breaking Bad"), Segment::Title);
        assert_eq!(classify_segment("Passe-Partout (2018)"), Segment::Title);
    }

    #[test]
    fn normalizes_folder_names() {
        assert_eq!(normalize("Passe-Partout (2018)"), "passe partout");
        assert_eq!(normalize("The Matrix [tmdb-603]"), "the matrix");
        assert_eq!(normalize("Breaking.Bad"), "breaking bad");
        assert_eq!(normalize("  Cornemuse   "), "cornemuse");
    }

    #[test]
    fn anchors_like_elixir() {
        let a = anchor_for("Cornemuse (1999)/Season 02/Cornemuse (1999) - S02E01.mkv");
        assert_eq!(a.anchor_path, "Cornemuse (1999)");
        assert_eq!(a.cluster_key, "cornemuse");
        assert_eq!(a.season_hint, Some(2));

        let a = anchor_for("Show Name/ep.mkv");
        assert_eq!((a.anchor_path.as_str(), a.season_hint), ("Show Name", None));

        let a = anchor_for("The Wire/Season 01/1080p/Disc 2/ep.mkv");
        assert_eq!(
            (a.anchor_path.as_str(), a.season_hint),
            ("The Wire", Some(1))
        );

        let a = anchor_for("The Wire/The.Wire.S01.1080p.BluRay/Season 01/ep.mkv");
        assert_eq!(
            (a.anchor_path.as_str(), a.cluster_key.as_str()),
            ("The Wire", "the wire")
        );

        let a = anchor_for("Season 01/ep.mkv");
        assert_eq!(a.anchor_path, "Season 01");
        assert_eq!(a.cluster_key, "season 01");
        assert_eq!(a.season_hint, None);

        assert_eq!(anchor_for("movie.mkv"), loose());
        assert_eq!(anchor_for("media/x.mkv"), loose());

        let a = anchor_for("Show Name/.hidden/ep.mkv");
        assert_eq!(
            (a.anchor_path.as_str(), a.cluster_key.as_str()),
            ("Show Name", "show name")
        );

        let a = anchor_for("Anime/One Piece/Season 1/ep.mkv");
        assert_eq!(a.anchor_path, "Anime/One Piece");
        assert_eq!(a.cluster_key, "one piece");
        assert_eq!(a.season_hint, Some(1));
    }
}
