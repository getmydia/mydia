//! TV names without a season marker: whole-series packs
//! ("Glass Harbor The Complete Series (2009-2015)") and files that give only
//! an episode number ("Episode 13 The Lantern.mkv").

#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

use std::sync::LazyLock;

use regex::Regex;

static COMPLETE_SERIES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|[^\p{L}\p{N}])complete[\s._-]+(?:(?:tv|television|animated|original)[\s._-]+)?series(?:$|[^\p{L}\p{N}])",
    )
    .expect("static pattern")
});

static COMPLETE_SERIES_TAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(.*?[^\s:,(-])[\s:,(-]+(?:the\s+)?complete[\s-]+(?:(?:tv|television|animated|original)[\s-]+)?series(?:$|[^\p{L}\p{N}].*$)",
    )
    .expect("static pattern")
});

static LEADING_EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:episode|ep)[\s._#-]*([0-9]{1,4})(.*)$").expect("static pattern")
});

/// What follows a number that is not one whole episode: more digits or
/// letters ("1080p"), a range ("1-3") or a recap number ("13.5").
static NOT_ONE_EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:[\p{L}\p{N}]|\s*[-–&+]\s*[0-9]+(?:[^\p{L}\p{N}]|$)|\.[0-9]{1,3}(?:[^\p{L}\p{N}]|$))",
    )
    .expect("static pattern")
});

/// Whether a release name says it holds a whole show.
#[must_use]
pub fn is_complete_series(name: &str) -> bool {
    COMPLETE_SERIES.is_match(name)
}

/// A parsed title without its "The Complete Series" tail; a title that is
/// nothing else stays.
pub(crate) fn strip_complete_series(title: &str) -> String {
    COMPLETE_SERIES_TAIL
        .captures(title)
        .and_then(|captures| captures.get(1))
        .map_or_else(|| title.to_owned(), |show| show.as_str().to_owned())
}

/// The episode number of a file name that starts with "Episode N" and names
/// no season. The parser itself leaves such a name unknown: which season it
/// belongs to depends on the show or the folder, which only a caller knows.
#[must_use]
pub fn leading_episode(file_name: &str) -> Option<i32> {
    let captures = LEADING_EPISODE.captures(file_name)?;
    if NOT_ONE_EPISODE.is_match(captures.get(2)?.as_str()) {
        return None;
    }
    captures.get(1)?.as_str().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MediaType, parse, parse_with_path};

    #[test]
    fn a_complete_series_is_a_show_without_the_suffix() {
        for name in [
            "Glass Harbor Z The Complete Series (2009–2015)",
            "Glass Harbor Z The Complete Series (2009-2015)",
            "Glass.Harbor.Z.Complete.Series.1080p.BluRay.x265-GROUP",
            "Glass Harbor Z (2009) The Complete Series 1080p",
            "Glass Harbor Z - The Complete TV Series",
        ] {
            let info = parse(name);
            assert_eq!(info.r#type, MediaType::TvShow, "{name}");
            assert_eq!(info.title.as_deref(), Some("Glass Harbor Z"), "{name}");
            assert_eq!((info.season, info.episodes), (None, None), "{name}");
        }
    }

    #[test]
    fn other_uses_of_the_words_stay_movies() {
        for name in [
            "The Complete Seriesmaker 2031 1080p BluRay",
            "Glass Harbor Series 2031 1080p BluRay",
            "Glass Harbor Trilogy (2001-2003) 1080p",
        ] {
            assert_eq!(parse(name).r#type, MediaType::Movie, "{name}");
        }
    }

    #[test]
    fn leading_episode_reads_one_whole_number() {
        for (name, expected) in [
            ("Episode 13 The Lantern! Harbor vs. Tide!.mkv", Some(13)),
            ("Episode 158 A Final Tide.mkv", Some(158)),
            ("Episode.07.1080p.mkv", Some(7)),
            ("Ep 5 - The Quay.mkv", Some(5)),
            ("Episode 9.mkv", Some(9)),
            ("Episode 1-3.mkv", None),
            ("Episode 1 - 3.mkv", None),
            ("Episode 13.5 Recap.mkv", None),
            ("Episode 13.25 Recap.mkv", None),
            ("Episode.13.720p.mkv", Some(13)),
            ("Episode 1080p.mkv", None),
            ("Harbor Episode 4.mkv", None),
            ("Epic 5.mkv", None),
        ] {
            assert_eq!(leading_episode(name), expected, "{name}");
        }
    }

    #[test]
    fn a_season_folder_gives_the_season_of_a_leading_episode() {
        let info = parse_with_path("/media/Series/Glass Harbor/Season 02/Episode 13 The Quay.mkv");
        assert_eq!(info.r#type, MediaType::TvShow);
        assert_eq!((info.season, info.episodes), (Some(2), Some(vec![13])));
    }
}
