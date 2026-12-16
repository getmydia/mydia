//! The release-name parse a scan needs: a discovered file's type, season and
//! episodes (`ReleaseParser.parse_with_path/1`), and an episode identity for
//! the rename relink (`ReleaseParser.parse/1` on a base name).

use std::path::Path;

use mydia_media_names::parser::{self, LibraryKind, ParsedKind};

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
// priors, `SampleDetector`). Until it is ported this uses the shared
// `mydia_media_names` parser: episode markers make a `tv_show`, otherwise a
// parsable title makes a `movie`, else `unknown`; `is_sample`, `is_trailer`
// and `is_extra` are always false. A full port needs `release_parser/*`,
// `path_parser.ex` and `sample_detector.ex`.
/// Parses `path` (absolute) the way discovery does.
pub fn parse_with_path(path: &str) -> Parsed {
    let p = Path::new(path);
    let root = p.parent().and_then(Path::parent).unwrap_or(Path::new("/"));
    match parser::parse(p, root, LibraryKind::Mixed) {
        Some(file) => match file.kind {
            ParsedKind::Episode {
                season,
                episode,
                episode_end,
            } => Parsed {
                r#type: "tv_show",
                season: Some(season),
                episodes: (episode..=episode_end.unwrap_or(episode).max(episode)).collect(),
                is_sample: false,
                is_trailer: false,
                is_extra: false,
            },
            ParsedKind::Movie => Parsed {
                r#type: "movie",
                season: None,
                episodes: Vec::new(),
                is_sample: false,
                is_trailer: false,
                is_extra: false,
            },
        },
        None => Parsed {
            r#type: "unknown",
            season: None,
            episodes: Vec::new(),
            is_sample: false,
            is_trailer: false,
            is_extra: false,
        },
    }
}

// SIMPLIFIED(job:Mydia.Jobs.LibraryScanner): `Relink.episode_identity/1`
// parses the base name with `ReleaseParser.parse/1`; this reads episode
// markers with `mydia_media_names` (see `parse_with_path`).
/// `{season, sorted episodes}` when the base name of `path` names episodes.
pub fn episode_identity(path: &str) -> Option<(i32, Vec<i32>)> {
    let name = Path::new(path).file_name()?;
    let fake = Path::new("/").join(name);
    let parsed = parse_with_path(&fake.to_string_lossy());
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
        assert_eq!(episode_identity("/x/a.S02E05.mkv"), Some((2, vec![5])));
        assert_eq!(episode_identity("/x/Heat.mkv"), None);
    }

    #[test]
    fn library_type_compatibility() {
        assert!(!type_compatible("movies", "tv_show"));
        assert!(!type_compatible("series", "movie"));
        assert!(type_compatible("mixed", "movie"));
        assert!(type_compatible("series", "unknown"));
    }
}
