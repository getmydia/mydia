//! The release-name parse a scan needs: a discovered file's type, season and
//! episodes (`ReleaseParser.parse_with_path/1`), and an episode identity for
//! the rename relink (`ReleaseParser.parse/1` on a base name).
//!
//! The parser is the shared `mydia_release_parser` crate, the Rust port of
//! Elixir's `Mydia.Library.ReleaseParser`.

use std::path::Path;

use mydia_release_parser::MediaType;

/// `%ParsedFileInfo{}`'s fields a scan reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    /// `movie`, `tv_show` or `unknown`.
    pub r#type: &'static str,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub is_sample: bool,
    pub is_trailer: bool,
    pub is_extra: bool,
}

/// `MediaType` as the stored candidate string (`to_string(parsed.type)`).
fn type_name(media_type: MediaType) -> &'static str {
    match media_type {
        MediaType::Movie => "movie",
        MediaType::TvShow => "tv_show",
        MediaType::Unknown => "unknown",
    }
}

/// Parses `path` (absolute) the way discovery and import runs do
/// (`ReleaseParser.parse_with_path/1`).
pub fn parse_with_path(path: &str) -> Parsed {
    let parsed = mydia_release_parser::parse_with_path(path);
    Parsed {
        r#type: type_name(parsed.r#type),
        season: parsed.season,
        episodes: parsed.episodes.unwrap_or_default(),
        is_sample: parsed.is_sample,
        is_trailer: parsed.is_trailer,
        is_extra: parsed.is_extra,
    }
}

/// `Relink.episode_identity/1`: `{season, sorted episodes}` when the base
/// name of `path` names episodes, parsed with `ReleaseParser.parse/1`.
pub fn episode_identity(path: &str) -> Option<(i32, Vec<i32>)> {
    let name = Path::new(path).file_name()?.to_string_lossy();
    let parsed = mydia_release_parser::parse(&name);
    let season = parsed.season?;
    let episodes = parsed.episodes?;
    if episodes.is_empty() {
        return None;
    }
    let mut episodes = episodes;
    episodes.sort_unstable();
    Some((season, episodes))
}

/// `MediaFile.parsed_type_compatible?/2`: a `movies` library refuses parsed
/// episodes, a `series` library refuses parsed movies, `unknown` fits all.
pub fn type_compatible(library_type: &str, parsed_type: &str) -> bool {
    !matches!(
        (library_type, parsed_type),
        ("movies", "tv_show") | ("series", "movie")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn episodes_and_movies() {
        let p = parse_with_path("/tv/Show/Season 01/Show.S01E02E03.mkv");
        assert_eq!(p.r#type, "tv_show");
        assert_eq!(p.season, Some(1));
        assert_eq!(p.episodes, vec![2, 3]);
        assert_eq!(
            parse_with_path("/m/Heat (1995)/Heat (1995).mkv").r#type,
            "movie"
        );
        assert_eq!(episode_identity("/x/a.S02E05.mkv"), Some((2, vec![5])));
        assert_eq!(episode_identity("/x/Heat.mkv"), None);
        // `Relink.episode_identity/1` parses the base name with no library
        // kind prior, so the cross pattern reads as an episode.
        assert_eq!(
            episode_identity("/x/10x10 (2018).mkv"),
            Some((10, vec![10]))
        );
    }

    #[test]
    fn v3_parse_with_path_reads_a_cross_named_movie_folder_as_a_movie() {
        let p = parse_with_path("/movies/10x10 (2018)/10x10 (2018).mkv");
        assert_eq!(p.r#type, "movie");
        assert_eq!(p.season, None);
        assert!(p.episodes.is_empty());
        // The parsed movie type is compatible with the movies library.
        assert!(type_compatible("movies", p.r#type));
    }

    #[test]
    fn library_type_compatibility() {
        assert!(!type_compatible("movies", "tv_show"));
        assert!(!type_compatible("series", "movie"));
        assert!(type_compatible("mixed", "movie"));
        assert!(type_compatible("series", "unknown"));
    }

    #[test]
    fn parsed_sample_trailer_and_extra_flags_follow_sample_detector() {
        let sample = parse_with_path("/m/Movie (2020)/Sample/Movie.2020.mkv");
        assert!(sample.is_sample);
        assert!(!sample.is_trailer && !sample.is_extra);
        let trailer = parse_with_path("/m/Movie (2020)/Movie.2020-trailer.mkv");
        assert!(trailer.is_trailer);
        assert!(!trailer.is_sample && !trailer.is_extra);
        let extra = parse_with_path("/m/Movie (2020)/Extras/behind.mkv");
        assert!(extra.is_extra);
        assert!(!extra.is_sample && !extra.is_trailer);
        let regular = parse_with_path("/m/Movie (2020)/Movie.2020.mkv");
        assert!(!regular.is_sample && !regular.is_trailer && !regular.is_extra);
        // `.m2ts` is a skip-detection extension: flags stay false.
        let m2ts = parse_with_path("/m/Movie (2020)/Sample/Movie.2020-sample.m2ts");
        assert!(!m2ts.is_sample && !m2ts.is_trailer && !m2ts.is_extra);
    }
}
