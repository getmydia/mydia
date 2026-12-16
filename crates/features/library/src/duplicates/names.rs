//! What a file's name says about it, for the duplicate gates: its title,
//! season and episode numbers, and whether the title binds to an item.
//!
//! Elixir answers these with its V3 `ReleaseParser` (`parse/2` with a
//! `TargetContext` for the binding flags, `parse_with_path/2` for the
//! season and episodes). That parser is not ported yet; this module reads
//! the same signals from the shapes the gates see (scene names, `SxxEyy`,
//! `NxM`, bare `Exx`, `[Group] Title - 12`, a season folder over the
//! filename, a dated movie folder) and binds exactly as Elixir does:
//! `Text.title_similarity/2` of the untargeted title against the item's
//! names, unbound below 0.5, and a name with no title is unbound.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::anchor::season_from_segment;
use super::text::{title_similarity, title_token_coverage};
use crate::entities::media_items;

/// The item a file is attached to, as the parser binds against it
/// (`ReleaseParser.TargetContext`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub title: String,
    pub alt_titles: Vec<String>,
}

impl Target {
    /// `TargetContext.from_media_item/1`: the title, and the original title
    /// and stored `alternative_titles` that differ from it.
    pub fn from_item(item: &media_items::Model) -> Target {
        Target::from_parts(
            &item.title,
            item.original_title.as_deref(),
            item.metadata.as_deref(),
        )
    }

    /// [`Target::from_item`] from the item's title, original title and
    /// metadata JSON.
    pub fn from_parts(title: &str, original_title: Option<&str>, metadata: Option<&str>) -> Target {
        let stored: Vec<String> = metadata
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
            .unwrap_or_default();
        let mut alt_titles: Vec<String> = Vec::new();
        for t in original_title.map(str::to_owned).into_iter().chain(stored) {
            if !t.is_empty() && t != title && !alt_titles.contains(&t) {
                alt_titles.push(t);
            }
        }
        Target {
            title: title.to_owned(),
            alt_titles,
        }
    }

    fn names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.title.as_str())
            .chain(self.alt_titles.iter().map(String::as_str))
            .filter(|t| !t.is_empty())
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

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        #[allow(
            clippy::expect_used,
            reason = "literal pattern is valid; covered by the tests below"
        )]
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("static pattern"));
    };
}

pattern!(EXTENSION, r"\.[A-Za-z0-9]{2,4}$");
pattern!(GROUP_PREFIX, r"^\s*(?:\[[^\]]*\]\s*)+");
pattern!(
    SITE_PREFIX,
    r"(?i)^\s*(?:[\[\(\{]\s*www\.[\w.-]+\s*[\]\)\}]\s*|www\.[\w-]+(?:\.[\w-]+)*\s*[-–—:|]+\s*)"
);
pattern!(
    SXXEYY,
    r"(?i)(?:^|[^a-z0-9])s(\d{1,3})[\s._-]*e(\d{1,4})((?:[\s._-]*e\d{1,4})*)"
);
pattern!(
    SPELLED,
    r"(?i)(?:^|[^a-z0-9])season[\s._-]*(\d{1,3})[\s._-]*episode[\s._-]*(\d{1,4})"
);
pattern!(
    CROSS,
    r"(?i)(?:^|[^a-z0-9])(\d{1,2})x(\d{2,3})(?:[^a-z0-9]|$)"
);
pattern!(BARE_EPISODE, r"(?i)(?:^|[\s._-])ep?(\d{1,4})(?:[\s._-]|$)");
pattern!(ABSOLUTE, r"^(.+?)\s+-\s+(\d{1,4})(?:v\d+)?(?:[^0-9]|$)");
pattern!(SEASON_PACK, r"(?i)(?:^|[\s._-])s(\d{1,2})(?:[\s._-]|$)");
pattern!(
    YEAR,
    r"(?:^|[\s._\-\(\[])((?:19|20)\d{2})(?:[\s._\-\)\]]|$)"
);
pattern!(
    QUALITY,
    r"(?i)(?:^|[\s._\-\[\(])(\d{3,4}p|4k|uhd|hdr\d*|bluray|blu-ray|bdrip|brrip|web-?dl|web-?rip|web|hdtv|dvdrip|remux|x26[45]|h\.?26[45]|hevc|avc|av1|aac|dts|proper|repack)(?:[\s._\-\]\)]|$)"
);
pattern!(EPISODE_DIGITS, r"\d+");
pattern!(FOLDER_TITLE, r"^(.+?)\s*(?:\((\d{4})\))?\s*$");
pattern!(
    EXTERNAL_IDS,
    r"(?i)[\[{](?:tmdb|tvdb|imdb)(?:id)?-[^\]}\s]+[\]}]"
);

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn stem(name: &str) -> &str {
    match EXTENSION.find(name) {
        Some(m) if m.as_str()[1..].chars().any(|c| c.is_ascii_alphabetic()) => &name[..m.start()],
        _ => name,
    }
}

/// A raw fragment as a title: dots and underscores are separators unless
/// the fragment already has spaces; trailing separators and brackets go.
fn clean_title(raw: &str) -> Option<String> {
    let s = if raw.contains(' ') {
        raw.replace('_', " ")
    } else {
        raw.replace(['.', '_'], " ")
    };
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s
        .trim_end_matches(|c: char| c.is_whitespace() || "-([{–:,".contains(c))
        .trim_start_matches(|c: char| c.is_whitespace() || "-)]}".contains(c))
        .to_owned();
    (!s.is_empty()).then_some(s)
}

fn num(m: Option<regex::Match<'_>>) -> Option<i32> {
    m?.as_str().parse().ok()
}

/// The episode marker in a name: where it starts, and its season and
/// episodes. `SxxEyy`, `Season N Episode M`, `NxM`, a bare `Exx` (season 1,
/// as `Resolver.parse_absolute_episode/1` defaults it), `[Group] Title - 12`
/// (season 1), then a season pack `Sxx`.
fn marker(s: &str, had_group: bool) -> Option<(usize, Option<i32>, Vec<i32>)> {
    if let Some(c) = SXXEYY.captures(s) {
        let mut eps: Vec<i32> = num(c.get(2)).into_iter().collect();
        if let Some(tail) = c.get(3) {
            eps.extend(
                EPISODE_DIGITS
                    .find_iter(tail.as_str())
                    .filter_map(|m| m.as_str().parse::<i32>().ok()),
            );
        }
        return Some((start_of(&c), num(c.get(1)), eps));
    }
    for re in [&*SPELLED, &*CROSS] {
        if let Some(c) = re.captures(s) {
            return Some((
                start_of(&c),
                num(c.get(1)),
                num(c.get(2)).into_iter().collect(),
            ));
        }
    }
    if let Some(c) = BARE_EPISODE.captures(s) {
        return Some((start_of(&c), Some(1), num(c.get(1)).into_iter().collect()));
    }
    if had_group
        && let Some(c) = ABSOLUTE.captures(s)
        && let Some(ep) = num(c.get(2)).filter(|n| !(1900..=2100).contains(n))
    {
        return Some((c.get(1).map_or(0, |m| m.end()), Some(1), vec![ep]));
    }
    SEASON_PACK
        .captures(s)
        .map(|c| (start_of(&c), num(c.get(1)), Vec::new()))
}

/// `ReleaseParser.parse/2` on a filename, untargeted: the title (what comes
/// before the first episode marker, year or quality token), season and
/// episodes the name itself carries.
// SIMPLIFIED(page:/admin/duplicates): Elixir parses with the V3 ReleaseParser;
// this reads title, season and episodes from the common naming shapes only
// (scene names, SxxEyy, NxM, bare Exx, `[Group] Title - 12`, season packs).
// Unusual release names may parse differently. A full port replaces this with
// the ported ReleaseParser.
pub fn parse_filename(name: &str) -> Parsed {
    let stem = stem(basename(name));
    let stripped = SITE_PREFIX.replace(stem, "");
    let had_group = GROUP_PREFIX.is_match(&stripped);
    let s = GROUP_PREFIX.replace(&stripped, "").into_owned();
    let mark = marker(&s, had_group);
    let year = YEAR
        .captures(&s)
        .filter(|c| c.get(1).is_some_and(|y| y.start() > 0))
        .and_then(|c| c.get(0))
        .map(|m| m.start());
    let quality = QUALITY.find(&s).map(|m| m.start());
    let cut = [mark.as_ref().map(|m| m.0), year, quality]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(s.len());
    let (season, episodes) = mark.map_or((None, Vec::new()), |(_, season, eps)| (season, eps));
    Parsed {
        title: clean_title(&s[..cut]),
        season,
        episodes,
    }
}

/// Where a marker match starts, past the separator it was anchored on.
fn start_of(c: &regex::Captures<'_>) -> usize {
    let Some(whole) = c.get(0) else {
        return 0;
    };
    let first = c.get(1).map_or(whole.start(), |m| m.start());
    let prefix = &whole.as_str()[..first - whole.start()];
    whole.start()
        + prefix
            .find(|ch: char| ch.is_ascii_alphanumeric())
            .unwrap_or(prefix.len())
}

/// A folder name's title (`PathParser.parse_tv_show_folder/1`): the name
/// without provider tags or a trailing `(year)`.
fn folder_title(folder: &str) -> Option<(String, Option<i32>)> {
    let stripped = EXTERNAL_IDS.replace_all(folder, "");
    let c = FOLDER_TITLE.captures(stripped.trim())?;
    let title = c.get(1)?.as_str().trim().to_owned();
    let year = num(c.get(2)).filter(|y| (1900..=2100).contains(y));
    (title.chars().count() >= 2).then_some((title, year))
}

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
];

/// The deepest season folder with a usable show folder above it
/// (`PathParser.extract_from_path/1`): `(show folder, season)`.
fn tv_structure(path: &str) -> Option<(&str, i32)> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let (_, dirs) = segments.split_last()?;
    dirs.iter().enumerate().rev().find_map(|(i, seg)| {
        let season = season_from_segment(seg)?;
        let show = dirs.get(i.checked_sub(1)?)?;
        let valid = !ROOT_FOLDERS.contains(&show.to_lowercase().as_str())
            && show.chars().count() >= 2
            && !show.starts_with('.');
        valid.then_some((*show, season))
    })
}

/// `ReleaseParser.parse_with_path/2`: the filename's parse, with the
/// season folder's season (which wins) and the show or dated movie
/// folder's title.
pub fn parse_with_path(path: &str) -> Parsed {
    let mut parsed = parse_filename(path);
    if let Some((show, season)) = tv_structure(path) {
        parsed.season = Some(season);
        if let Some((title, _)) = folder_title(show) {
            parsed.title = Some(title);
        }
    } else if let Some((dir, _)) = path.trim_start_matches('/').rsplit_once('/') {
        let parent = dir.rsplit('/').next().unwrap_or(dir);
        if let Some((title, Some(_))) = folder_title(parent) {
            parsed.title = Some(title);
            parsed.season = None;
            parsed.episodes = Vec::new();
        }
    }
    parsed
}

/// `Misfile.unbound?/2`: the filename's own title does not bind to the
/// item (best similarity against its names below 0.5; no title at all is
/// unbound).
// SIMPLIFIED(page:/admin/duplicates): binding uses `title_similarity` of the
// parsed title against the item's names (< 0.5 unbound), not the V3 parser's
// TargetContext binding flags. A full port uses the ported ReleaseParser.
pub fn unbound(relative_path: &str, target: &Target) -> bool {
    let Some(title) = parse_filename(relative_path).title else {
        return true;
    };
    let best = target
        .names()
        .map(|n| title_similarity(&title, n))
        .fold(0.0_f64, f64::max);
    best < 0.5
}

/// `Misfile.wrong_episode?/3`: the name gives a season or an episode that
/// disagrees with the row. A missing number is no evidence.
pub fn wrong_episode(relative_path: &str, season: i32, episode: i32) -> bool {
    let parsed = parse_with_path(relative_path);
    parsed.season.is_some_and(|s| s != season)
        || (!parsed.episodes.is_empty() && !parsed.episodes.contains(&episode))
}

/// `Misfile.title_uncovered?/2` (the scan's strict rule): the path's parsed
/// title covers less than 0.75 of every one of the item's names.
pub fn title_uncovered(relative_path: &str, target: &Target) -> bool {
    let Some(title) = parse_with_path(relative_path).title else {
        return false;
    };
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
        Target {
            title: title.to_owned(),
            alt_titles: Vec::new(),
        }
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

        let p = parse_filename("[SubsPlease] Frieren - 12 (1080p).mkv");
        assert_eq!(p.title.as_deref(), Some("Frieren"));
        assert_eq!((p.season, p.episodes.as_slice()), (Some(1), &[12][..]));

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
