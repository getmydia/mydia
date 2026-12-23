//! What a file's name says about it, for the duplicate gates: its title,
//! season and episode numbers, and whether the title binds to an item.
//!
//! Elixir answers these with its V3 `ReleaseParser` (`parse/2` with a
//! `TargetContext` for the binding flags, `parse_with_path/2` for the
//! season, episodes and binding flags). This module delegates to the shared
//! `mydia_release_parser` port and builds its `TargetContext` from the
//! media item the way `TargetContext.from_media_item/1` does.

use std::sync::LazyLock;

use mydia_release_parser::{ExternalIds, MediaType, ParseOptions, TargetContext};
use regex::Regex;
use serde_json::Value;

use super::text::title_token_coverage;
use crate::entities::media_items;

/// The item a file is attached to, as the parser binds against it
/// (`ReleaseParser.TargetContext`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub title: String,
    pub alt_titles: Vec<String>,
    pub media_type: MediaType,
    pub year: Option<i32>,
    pub known_seasons: Vec<i32>,
    pub external_ids: ExternalIds,
}

fn metadata_alt_titles(metadata: Option<&str>) -> Vec<String> {
    metadata
        .and_then(|m| serde_json::from_str::<Value>(m).ok())
        .and_then(|v| v.get("alternative_titles").cloned())
        .and_then(|v| match v {
            Value::Array(a) => Some(
                a.into_iter()
                    .filter_map(|t| t.as_str().map(str::to_owned))
                    .collect(),
            ),
            _ => None,
        })
        .unwrap_or_default()
}

impl Target {
    /// `TargetContext.from_media_item/1`: the item's type, title, year,
    /// original title, stored `alternative_titles` and external ids.
    pub fn from_item(item: &media_items::Model) -> Target {
        let stored = metadata_alt_titles(item.metadata.as_deref());
        let media_type = match item.r#type.as_str() {
            "movie" => MediaType::Movie,
            "tv_show" => MediaType::TvShow,
            _ => MediaType::Unknown,
        };
        Target {
            title: item.title.clone(),
            alt_titles: TargetContext::alt_titles(
                &item.title,
                item.original_title.as_deref(),
                &stored,
            ),
            media_type,
            year: item.year,
            // `MediaItem` does not carry its episodes here; the duplicate
            // gates never consult `season_out_of_range` (see eligibility).
            known_seasons: Vec::new(),
            external_ids: ExternalIds {
                tmdb: item.tmdb_id.map(i64::from),
                tvdb: item.tvdb_id.map(i64::from),
                imdb: item.imdb_id.clone(),
            },
        }
    }

    /// [`Target::from_item`] from the item's title, original title and
    /// metadata JSON (without a media item type, year or ids).
    pub fn from_parts(title: &str, original_title: Option<&str>, metadata: Option<&str>) -> Target {
        let stored = metadata_alt_titles(metadata);
        Target {
            title: title.to_owned(),
            alt_titles: TargetContext::alt_titles(title, original_title, &stored),
            media_type: MediaType::Unknown,
            year: None,
            known_seasons: Vec::new(),
            external_ids: ExternalIds::default(),
        }
    }

    /// The parser's `TargetContext` for this item.
    pub fn context(&self) -> TargetContext {
        TargetContext {
            media_type: self.media_type,
            title: self.title.clone(),
            year: self.year,
            alt_titles: self.alt_titles.clone(),
            known_seasons: self.known_seasons.clone(),
            external_ids: self.external_ids.clone(),
        }
    }
}

/// What a name parses to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    /// The filename's own title, before any binding (`parsed_title_unbound`).
    pub title: Option<String>,
    pub season: Option<i32>,
    /// Empty when the name gives no episode number.
    pub episodes: Vec<i32>,
}

impl Parsed {
    fn from_info(info: mydia_release_parser::ParsedFileInfo) -> Self {
        Parsed {
            title: info.title,
            season: info.season,
            episodes: info.episodes.unwrap_or_default(),
        }
    }
}

/// `ReleaseParser.parse/2` on a filename, untargeted, as the duplicate
/// gates use it: the title, season and episodes the name itself carries.
pub fn parse_filename(name: &str) -> Parsed {
    Parsed::from_info(mydia_release_parser::parse(name))
}

/// `ReleaseParser.parse_with_path/2`: the filename's parse, enhanced with
/// the season folder's season and the show or dated movie folder's title.
pub fn parse_with_path(path: &str) -> Parsed {
    Parsed::from_info(mydia_release_parser::parse_with_path(path))
}

/// `Misfile.unbound?/2`: the parser's own binding signal for the item
/// (`binding_suspect` or a non-nil `parsed_title_unbound`).
pub fn unbound(relative_path: &str, target: &Target) -> bool {
    let context = target.context();
    let options = ParseOptions {
        standardize: false,
        target: Some(&context),
    };
    let flags = mydia_release_parser::parse_with_path_options(relative_path, &options)
        .engine_flags
        .unwrap_or_default();
    flags.binding_suspect || flags.parsed_title_unbound.is_some()
}

/// `Misfile.wrong_episode?/3`: the name gives a season or an episode that
/// disagrees with the row. A missing number is no evidence.
///
/// The parser's target context does not change the parsed season or
/// episodes (it locks title, year and type), so this compatible signature
/// passes it through [`wrong_episode_for_target`] when the caller has one.
pub fn wrong_episode(relative_path: &str, season: i32, episode: i32) -> bool {
    wrong_episode_parsed(relative_path, season, episode, None)
}

/// `Misfile.wrong_episode?/3` with its `TargetContext`.
pub fn wrong_episode_for_target(
    relative_path: &str,
    season: i32,
    episode: i32,
    target: &Target,
) -> bool {
    let context = target.context();
    wrong_episode_parsed(relative_path, season, episode, Some(&context))
}

fn wrong_episode_parsed(
    relative_path: &str,
    season: i32,
    episode: i32,
    target: Option<&TargetContext>,
) -> bool {
    let options = ParseOptions {
        standardize: false,
        target,
    };
    let parsed = mydia_release_parser::parse_with_path_options(relative_path, &options);
    let season_disagrees = parsed.season.is_some_and(|s| s != season);
    let episode_disagrees = parsed
        .episodes
        .as_ref()
        .is_some_and(|episodes| !episodes.is_empty() && !episodes.contains(&episode));
    season_disagrees || episode_disagrees
}

/// `Misfile.title_uncovered?/2` (the scan's strict rule): the path's parsed
/// title covers less than 0.75 of every one of the item's names.
pub fn title_uncovered(relative_path: &str, target: &Target) -> bool {
    let Some(title) = parse_with_path(relative_path).title else {
        return false;
    };
    if title.is_empty() {
        return false;
    }
    item_names(target)
        .iter()
        .all(|name| title_token_coverage(name, &title) < 0.75)
}

#[expect(clippy::expect_used, reason = "literal pattern is valid")]
static TRAILING_YEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s*\(\d{4}\)\s*$").expect("static pattern"));

fn item_names(target: &Target) -> Vec<String> {
    let bare = TRAILING_YEAR.replace(&target.title, "").into_owned();
    let mut out: Vec<String> = Vec::new();
    for n in [target.title.clone(), bare]
        .into_iter()
        .chain(target.alt_titles.iter().cloned())
    {
        if !n.is_empty() && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(title: &str) -> Target {
        Target::from_parts(title, None, None)
    }

    #[test]
    fn parses_scene_and_folder_names() {
        let p = parse_filename("Harbor.Lights.S01E01.1080p.mkv");
        assert_eq!(p.title.as_deref(), Some("Harbor Lights"));
        assert_eq!((p.season, p.episodes.as_slice()), (Some(1), &[1][..]));

        let p = parse_filename("From.S04E02.Fray.WEB-DL.1080p.UkrEng.mkv");
        assert_eq!(p.title.as_deref(), Some("From"));
        assert_eq!(p.episodes, vec![2]);

        let p = parse_filename("Show.S01E02E03.mkv");
        assert_eq!(p.episodes, vec![2, 3]);

        let p = parse_filename("Starveil.2031.1080p.mkv");
        assert_eq!(p.title.as_deref(), Some("Starveil"));

        let p = parse_filename("Muppets Most Wanted (2014) 1080p.mkv");
        assert_eq!(p.title.as_deref(), Some("Muppets Most Wanted"));

        let p = parse_filename("Gag Reel.mkv");
        assert_eq!(p.title.as_deref(), Some("Gag Reel"));

        // Elixir's V3 parser (CORPUS_FAILURES.md, anime fansub cluster) keeps
        // a leading `[Group]` bracket and a `- 12` absolute episode in the
        // title rather than recognizing them; the old substitute special-cased
        // both. Assert the Elixir parser's actual output.
        let p = parse_filename("[SubsPlease] Frieren - 12 (1080p).mkv");
        assert_eq!(p.title.as_deref(), Some("Subsplease Frieren 12"));
        assert_eq!((p.season, p.episodes.as_slice()), (None, &[][..]));

        let p = parse_filename("S03E24.mkv");
        assert_eq!(p.title, None);
        assert_eq!(p.episodes, vec![24]);

        let p = parse_with_path("Show Name/Season 03/Show.Name.E05.1080p.WEB.mkv");
        assert_eq!((p.season, p.episodes.as_slice()), (Some(3), &[5][..]));
        assert_eq!(p.title.as_deref(), Some("Show Name"));

        let p = parse_with_path("Starveil (2031)/Starveil.2031.1080p.mkv");
        assert_eq!(p.title.as_deref(), Some("Starveil"));
    }

    #[test]
    fn binds_like_the_parser_flag() {
        assert!(!unbound(
            "Harbor Lights/Season 01/Harbor.Lights.S01E01.mkv",
            &target("Harbor Lights")
        ));
        assert!(unbound(
            "Quillmoor/Season 01/Quillmoor.S01E01.mkv",
            &target("Harbor Lights")
        ));
        assert!(unbound(
            "Zephyr Station (2030)/Gag Reel.mkv",
            &target("Zephyr Station")
        ));
        assert!(!unbound(
            "Vardo/Season 01/Vardo.S01E02.1080p.mkv",
            &target("Harbor Lights")
        ));
        assert!(title_uncovered(
            "Vardo/Season 01/Vardo.S01E02.1080p.mkv",
            &target("Harbor Lights")
        ));
        assert!(!title_uncovered(
            "Harbor Lights/Season 01/Harbor.Lights.S01E01.mkv",
            &target("Harbor Lights")
        ));
        assert!(unbound("TA/S03E24.mkv", &target("Anything")));
    }

    #[test]
    fn wrong_episode_reads_the_season_folder() {
        assert!(wrong_episode(
            "Harbor Lights/Season 01/Harbor.Lights.S01E02.mkv",
            1,
            1
        ));
        assert!(!wrong_episode(
            "Harbor Lights/Season 01/Harbor.Lights.S01E01.mkv",
            1,
            1
        ));
        assert!(!wrong_episode(
            "Show Name/Season 03/Show.Name.E05.720p.WEB.mkv",
            3,
            5
        ));
        assert!(!wrong_episode("Movie (2010)/Movie.2010.mkv", 1, 1));
    }

    #[test]
    fn target_alt_titles() {
        let t = Target::from_parts(
            "Le Film",
            Some("The Film"),
            Some(r#"{"alternative_titles":["Film","Le Film",7]}"#),
        );
        assert_eq!(t.alt_titles, vec!["The Film", "Film"]);
        assert!(
            Target::from_parts("Le Film", None, None)
                .alt_titles
                .is_empty()
        );
    }
}
