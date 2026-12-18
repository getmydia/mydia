//! The release-name parse a scan needs: a discovered file's type, season and
//! episodes (`ReleaseParser.parse_with_path/1`), and an episode identity for
//! the rename relink (`ReleaseParser.parse/1` on a base name).

use std::path::Path;

use mydia_media_names::parser::{self, ParsedKind};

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

// SIMPLIFIED(job:Mydia.Jobs.LibraryScanner): Elixir parses with the V3
// `Mydia.Library.ReleaseParser` (tokenizer, classifier, resolver, folder
// priors). Until it is ported this uses the shared `mydia_media_names`
// parser with the library's kind (`movies` never yields an episode, so
// "10x10 (2018)" is a movie), episode markers make a `tv_show`, otherwise a
// parsable title makes a `movie`, else `unknown`. Sample/trailer/extra flags
// come from the existing `SampleDetector` port (`imports::media_import::placement`).
// A full port needs `release_parser/*` and `path_parser.ex`.
/// Parses `path` (absolute) the way discovery does for a library of `kind`.
pub fn parse_with_path_kind(path: &str, kind: parser::LibraryKind) -> Parsed {
    let (is_sample, is_trailer, is_extra) =
        crate::imports::media_import::placement::detection_flags(path);
    let p = Path::new(path);
    let root = p.parent().and_then(Path::parent).unwrap_or(Path::new("/"));
    let parsed = parser::parse(p, root, kind).or_else(|| {
        // A series library's parser only yields episodes; classify a
        // non-episode file as a movie anyway so `type_compatible` excludes it
        // instead of treating it as an untyped candidate.
        (kind == parser::LibraryKind::Series)
            .then(|| parser::parse(p, root, parser::LibraryKind::Mixed))
            .flatten()
    });
    match parsed {
        Some(file) => match file.kind {
            ParsedKind::Episode {
                season,
                episode,
                episode_end,
            } => Parsed {
                r#type: "tv_show",
                season: Some(season),
                episodes: (episode..=episode_end.unwrap_or(episode).max(episode)).collect(),
                is_sample,
                is_trailer,
                is_extra,
            },
            ParsedKind::Movie => Parsed {
                r#type: "movie",
                season: None,
                episodes: Vec::new(),
                is_sample,
                is_trailer,
                is_extra,
            },
        },
        None => Parsed {
            r#type: "unknown",
            season: None,
            episodes: Vec::new(),
            is_sample,
            is_trailer,
            is_extra,
        },
    }
}

/// Parses `path` without a library-kind prior (mixed).
pub fn parse_with_path(path: &str) -> Parsed {
    parse_with_path_kind(path, parser::LibraryKind::Mixed)
}

// SIMPLIFIED(job:Mydia.Jobs.LibraryScanner): `Relink.episode_identity/1`
// parses the base name with `ReleaseParser.parse/1`; this reads episode
// markers with `mydia_media_names` under the scanned library's kind (see
// `parse_with_path_kind`), so a movies library never yields an identity.
/// `{season, sorted episodes}` when the base name of `path` names episodes.
pub fn episode_identity(path: &str, kind: parser::LibraryKind) -> Option<(i32, Vec<i32>)> {
    let name = Path::new(path).file_name()?;
    let fake = Path::new("/").join(name);
    let parsed = parse_with_path_kind(&fake.to_string_lossy(), kind);
    let season = parsed.season?;
    if parsed.episodes.is_empty() {
        return None;
    }
    let mut episodes = parsed.episodes;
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
        let mixed = parser::LibraryKind::Mixed;
        assert_eq!(
            episode_identity("/x/a.S02E05.mkv", mixed),
            Some((2, vec![5]))
        );
        assert_eq!(episode_identity("/x/Heat.mkv", mixed), None);
        // A movies library never reads "10x10 (2018)" as an episode.
        assert_eq!(
            episode_identity("/x/10x10 (2018).mkv", parser::LibraryKind::Movies),
            None
        );
    }

    #[test]
    fn movies_library_kind_keeps_a_cross_named_movie() {
        let movies = parser::LibraryKind::Movies;
        let p = parse_with_path_kind("/movies/10x10 (2018)/10x10 (2018).mkv", movies);
        assert_eq!(p.r#type, "movie");
        assert_eq!(p.season, None);
        assert!(p.episodes.is_empty());
        // Without the kind prior the cross pattern reads as an episode.
        assert_eq!(
            parse_with_path("/movies/10x10 (2018)/10x10 (2018).mkv").r#type,
            "tv_show"
        );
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
