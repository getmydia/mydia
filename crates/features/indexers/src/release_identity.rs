//! Release identity matching (`Mydia.Indexers.ReleaseIdentity` and
//! `Mydia.Indexers.ReleaseIdentity.Target`).
//!
//! Decides whether a release name is the media item it was found for: its
//! parsed title, reduced to a `Mydia.Library.Text.match_key/1` key, equals the
//! key of the item's title, original title or one of its alternative titles
//! and, for movies, its year is within one of the item's.
//!
//! The release-name parse is the shared V3 `mydia_release_parser::parse`, the
//! same parser `Mydia.Library.ReleaseParser` exposes. `from_item` builds the
//! target from an `ApiItem`'s title, original title and stored alternative
//! titles like `Target.from_media_item/1`.

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;

use mydia_library::api_items::ApiItem;
use mydia_release_parser::series_pack::is_complete_series;
use mydia_release_parser::{ParsedFileInfo, TargetContext};

/// Which media type the identity target belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityKind {
    Movie,
    TvShow,
}

/// What a release has to match to be a given media item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseIdentityTarget {
    pub kind: IdentityKind,
    pub year: Option<i32>,
    pub keys: Vec<String>,
}

/// `ReleaseIdentity.check/2`'s verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityVerdict {
    Match,
    MismatchTitle,
    MismatchYear,
}

/// The V3 release-name parse reduced to what identity and season-pack checks
/// need (`ParsedFileInfo`'s title, year, season and episodes).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedRelease {
    pub title: Option<String>,
    pub year: Option<i32>,
    pub season: Option<i32>,
    /// V3's `Option<Vec<i32>>` normalized the way `ReleaseParser` normalizes
    /// nil and `[]` to nil: a missing or empty episode list is empty here.
    pub episodes: Vec<i32>,
}

impl From<ParsedFileInfo> for ParsedRelease {
    fn from(info: ParsedFileInfo) -> Self {
        Self {
            title: info.title,
            year: info.year,
            season: info.season,
            episodes: info.episodes.unwrap_or_default(),
        }
    }
}

impl ParsedRelease {
    /// `ParsedFileInfo.primary_episode/1`: the first parsed episode.
    pub fn primary_episode(&self) -> Option<i32> {
        self.episodes.first().copied()
    }

    /// A season marker with no episode marker.
    pub fn is_season_pack(&self) -> bool {
        self.season.is_some() && self.episodes.is_empty()
    }
}

impl ReleaseIdentityTarget {
    /// `Target.from_media_item/1`.
    pub fn from_item(item: &ApiItem) -> Self {
        let keys = keys_for_titles(
            [item.title.as_str()].into_iter().chain(
                TargetContext::alt_titles(
                    &item.title,
                    item.original_title.as_deref(),
                    &item.alternative_titles,
                )
                .iter()
                .map(String::as_str),
            ),
        );
        Self {
            kind: if item.kind == "tv_show" {
                IdentityKind::TvShow
            } else {
                IdentityKind::Movie
            },
            year: item.year,
            keys,
        }
    }

    /// Builds a target from its parts (used by tests and callers without an
    /// `ApiItem`).
    pub fn from_parts(kind: IdentityKind, year: Option<i32>, titles: &[&str]) -> Self {
        Self {
            kind,
            year,
            keys: keys_for_titles(titles.iter().copied()),
        }
    }
}

/// The `Target.from_media_item/1` key list: each title without a year
/// suffix, reduced to a match key, with empty and duplicate keys dropped.
fn keys_for_titles<'a>(titles: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for title in titles {
        let key = match_key(&strip_year_suffix(title));
        if !key.is_empty() && !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// `ReleaseIdentity.check/2`.
pub fn check(release_title: &str, target: &ReleaseIdentityTarget) -> IdentityVerdict {
    let name = strip_leading_tags(release_title);
    // A search wants one season, one episode or a movie: a whole show is none
    // of them.
    if is_complete_series(&name) {
        return IdentityVerdict::MismatchTitle;
    }
    let parsed = parse_release_name(&name);
    if let Some(title) = parsed.title.as_deref().filter(|t| !t.is_empty()) {
        if title_keys(title)
            .iter()
            .any(|key| target.keys.iter().any(|known| known == key))
        {
            return check_year(parsed.year, target);
        }
        return IdentityVerdict::MismatchTitle;
    }
    check_leading_tokens(&name, target)
}

/// `ReleaseIdentity.check`'s title-mismatch reason string, or `None` on a
/// match.
pub fn mismatch_reason(
    release_title: &str,
    target: &ReleaseIdentityTarget,
) -> Option<&'static str> {
    match check(release_title, target) {
        IdentityVerdict::Match => None,
        IdentityVerdict::MismatchTitle => Some("title_mismatch"),
        IdentityVerdict::MismatchYear => Some("year_mismatch"),
    }
}

fn check_year(year: Option<i32>, target: &ReleaseIdentityTarget) -> IdentityVerdict {
    if target.kind == IdentityKind::TvShow {
        return IdentityVerdict::Match;
    }
    if let (Some(year), Some(expected)) = (year, target.year)
        && (year - expected).abs() > 1
    {
        return IdentityVerdict::MismatchYear;
    }
    IdentityVerdict::Match
}

fn check_leading_tokens(name: &str, target: &ReleaseIdentityTarget) -> IdentityVerdict {
    let tokens = match_tokens(name);
    let matched = (1..=tokens.len()).find(|count| {
        let key: String = tokens[..*count].concat();
        target.keys.iter().any(|known| known == &key)
    });
    let Some(count) = matched else {
        return IdentityVerdict::MismatchTitle;
    };
    let year = tokens[count..]
        .iter()
        .find(|token| is_year_token(token))
        .and_then(|token| token.parse::<i32>().ok());
    check_year(year, target)
}

fn is_year_token(token: &str) -> bool {
    YEAR_TOKEN_RE.as_ref().is_some_and(|re| re.is_match(token))
}

fn strip_year_suffix(title: &str) -> String {
    YEAR_SUFFIX_RE
        .as_ref()
        .map_or_else(|| title.to_owned(), |re| re.replace(title, "").into_owned())
}

/// Removes leading group/site tags (`[Group]`, `【Site www.host】`,
/// `［www.host］`). Rust `&str` is already valid UTF-8, so the fullwidth
/// alternative needs no separate fallback.
fn strip_leading_tags(title: &str) -> String {
    LEADING_TAGS_RE
        .as_ref()
        .map_or_else(|| title.to_owned(), |re| re.replace(title, "").into_owned())
}

fn title_keys(title: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for side in AKA_RE.as_ref().map_or_else(
        || vec![title.to_owned()],
        |re| {
            re.split(title)
                .filter(|side| !side.is_empty())
                .map(str::to_owned)
                .collect()
        },
    ) {
        let tokens = match_tokens(&side);
        push_key(&mut keys, &tokens);
        let trimmed = trim_non_latin(&tokens);
        push_key(&mut keys, &trimmed);
    }
    keys
}

fn push_key(keys: &mut Vec<String>, tokens: &[String]) {
    let joined: String = tokens.concat();
    if !joined.is_empty() && !keys.contains(&joined) {
        keys.push(joined);
    }
}

fn trim_non_latin(tokens: &[String]) -> Vec<String> {
    let mut start = 0;
    while start < tokens.len() && !is_latin(&tokens[start]) {
        start += 1;
    }
    let mut end = tokens.len();
    while end > start && !is_latin(&tokens[end - 1]) {
        end -= 1;
    }
    tokens[start..end].to_vec()
}

fn is_latin(token: &str) -> bool {
    token
        .chars()
        .any(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// `Mydia.Library.Text.match_key/1`: clean title key two names share.
pub fn match_key(text: &str) -> String {
    match_tokens(text).concat()
}

/// `Mydia.Library.Text.match_tokens/1`.
pub fn match_tokens(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let roman = convert_roman_numerals(&lower);
    let expanded = roman
        .replace('ä', "ae")
        .replace('ö', "oe")
        .replace('ü', "ue")
        .replace('ß', "ss");
    let folded: String = expanded.nfd().filter(|c| !is_combining_mark(*c)).collect();
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .filter(|token| !MATCH_STOPWORDS.contains(token))
        .map(str::to_owned)
        .collect()
}

const MATCH_STOPWORDS: &[&str] = &["a", "an", "the", "and", "or", "of"];

const ROMAN_REPLACEMENTS: &[(&str, &str)] = &[
    (r"(?i)\bX\b", "10"),
    (r"(?i)\bIX\b", "9"),
    (r"(?i)\bVIII\b", "8"),
    (r"(?i)\bVII\b", "7"),
    (r"(?i)\bVI\b", "6"),
    (r"(?i)\bV\b", "5"),
    (r"(?i)\bIV\b", "4"),
    (r"(?i)\bIII\b", "3"),
    (r"(?i)\bII\b", "2"),
];

static ROMAN_COMPILED: LazyLock<Vec<(Option<Regex>, &str)>> = LazyLock::new(|| {
    ROMAN_REPLACEMENTS
        .iter()
        .map(|(pattern, replacement)| (Regex::new(pattern).ok(), *replacement))
        .collect()
});

fn convert_roman_numerals(text: &str) -> String {
    let mut current = text.to_owned();
    for (regex, replacement) in ROMAN_COMPILED.iter() {
        if let Some(re) = regex {
            current = re.replace_all(&current, *replacement).into_owned();
        }
    }
    current
}

static YEAR_SUFFIX_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\s*\((19|20)\d{2}\)\s*$").ok());
/// Elixir's `@leading_tags`: one or more leading `[...]`/fullwidth site tags.
static LEADING_TAGS_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:(?:\[[^\]]*\]|【[^】]*www\.[^】]*】|［[^］]*www\.[^］]*］)\s*)+").ok()
});
static AKA_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\s+a\.?k\.?a\.?\s+").ok());
static YEAR_TOKEN_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(19|20)\d{2}$").ok());

/// Parses a release name's title, year, season and episodes with the shared
/// V3 parser (`ReleaseParser.parse/1`).
pub fn parse_release_name(name: &str) -> ParsedRelease {
    mydia_release_parser::parse(name).into()
}

/// Whether the release title reads as a season pack.
pub fn is_season_pack(title: &str) -> bool {
    parse_release_name(title).is_season_pack()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_keys_ignore_punctuation_and_filler() {
        assert_eq!(match_key("Salt & Cedar"), "saltcedar");
        assert_eq!(match_key("The Matrix"), "matrix");
        assert_eq!(match_key("Moth-Man: Far From Shore"), "mothmanfarfromshore");
    }

    #[test]
    fn parses_common_release_shapes() {
        let p = parse_release_name("The Matrix 1999 1080p BluRay x264");
        assert_eq!(p.title.as_deref(), Some("The Matrix"));
        assert_eq!(p.year, Some(1999));
        let p = parse_release_name("Glass.Harbor.2031.1080p.WEB-DL");
        assert_eq!(p.title.as_deref(), Some("Glass Harbor"));
        assert_eq!(p.year, Some(2031));
        let p = parse_release_name("Star.Harbor.Rising.S01E05.1080p.WEB-DL.x264-GROUP");
        assert_eq!(p.title.as_deref(), Some("Star Harbor Rising"));
        assert_eq!((p.season, p.episodes.as_slice()), (Some(1), &[5][..]));
        let p = parse_release_name("Show.S01.1080p.WEB-DL");
        assert_eq!(p.title.as_deref(), Some("Show"));
        assert!(p.is_season_pack());
    }

    fn movie(title: &str, year: i32, alts: &[&str]) -> ReleaseIdentityTarget {
        let mut titles = vec![title];
        titles.extend_from_slice(alts);
        ReleaseIdentityTarget::from_parts(IdentityKind::Movie, Some(year), &titles)
    }

    fn show(title: &str, alts: &[&str]) -> ReleaseIdentityTarget {
        let mut titles = vec![title];
        titles.extend_from_slice(alts);
        ReleaseIdentityTarget::from_parts(IdentityKind::TvShow, None, &titles)
    }

    #[test]
    fn a_complete_series_is_no_search_result() {
        let name = "Glass Harbor The Complete Series 1080p BluRay";
        for target in [movie("Glass Harbor", 2031, &[]), show("Glass Harbor", &[])] {
            assert_eq!(check(name, &target), IdentityVerdict::MismatchTitle);
        }
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    fn check_with_a_parsed_title_matches_elixir_cases() {
        // Port of test/mydia/indexers/release_identity_test.exs.
        assert_eq!(
            check(
                "Moth Man.Far.from.Shore.2029.1080p.BluRay.x265-GROUP",
                &movie("Moth-Man: Far From Shore", 2029, &[])
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "Starfall The Lantern And Ash 2031 1080p WEB-DL HEVC x265 5.1 GROUP",
                &movie(
                    "The Lantern and Ash",
                    2031,
                    &["Starfall: The Lantern and Ash"]
                )
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "Lantern Vale - Lantern Came Over For Dinner (01.06.2031)_1080p.mp4",
                &movie("Lantern", 2031, &[])
            ),
            IdentityVerdict::MismatchTitle
        );
        assert_eq!(
            check(
                "Star.Harbor.Rising.S01E05.1080p.WEB-DL.x264-GROUP",
                &show("Star Harbor", &[])
            ),
            IdentityVerdict::MismatchTitle
        );
        assert_eq!(
            check(
                "[geckyzz] Smoke Cat - S01E08 [WEB-DL 1080P AVC, AAC][E24BC7C7].mkv",
                &show("Smoke Cat", &[])
            ),
            IdentityVerdict::Match
        );

        let harbor = movie("The Harbor's Edge", 2031, &[]);
        assert_eq!(
            check(
                "The Harbor's Edge AKA Gang feng bian (2031)_1080p.mkv",
                &harbor
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "Gang.Feng.Bian.aka.The.Harbors.Edge.2031.1080p.WEB-DL-GROUP",
                &harbor
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "港风边.The.Harbor's.Edge.2031.2160p.WEB-DL.DDP5.1.H265-GROUP",
                &harbor
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "The.Harbor's.Edge.港风边.2031.1080p.WEB-DL.x264-GROUP",
                &harbor
            ),
            IdentityVerdict::Match
        );

        assert_eq!(
            check(
                "The.Italian.Harbor.2031.1080p.WEB-DL.x264-GROUP",
                &movie("The Italian Harbor", 2031, &[])
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "Multi Season Show.S01.COMPLETE.1080p.WEB-DL.x264-GROUP",
                &show("Multi Season Show", &[])
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "Lantern Vale AKA Lantern Heaven (2031)_1080p.mkv",
                &movie("Lantern", 2031, &[])
            ),
            IdentityVerdict::MismatchTitle
        );
        assert_eq!(
            check(
                "港风边.Lantern.Vale.2031.1080p.WEB-DL.x264-GROUP",
                &movie("Lantern", 2031, &[])
            ),
            IdentityVerdict::MismatchTitle
        );

        let tide = movie("You and Me Against the Tide", 2031, &[]);
        assert_eq!(
            check(
                "【高清影视之家发布 www.example.com】You.and.Me.Against.the.Tide.2031.1080p.AMZN.WEB-DL.H.264-GRP",
                &tide
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "【高清影视之家发布 www.example.com】你我对抗潮水[简繁英字幕].You.and.Me.Against.the.Tide.2031.1080p.AMZN.WEB-DL.H.264-GRP",
                &tide
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "［www.example.com］You.and.Me.Against.the.Tide.2031.1080p.WEB-DL-GRP",
                &tide
            ),
            IdentityVerdict::Match
        );

        let quiet = show("Quiet Harbor: The Long Tide", &["Quiet Harbor"]);
        assert_eq!(
            check(
                "Quiet.Harbor.S02.1080p.BluRay.REMUX.Dual-Audio.AVC.FLAC2.0-GRP",
                &quiet
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check("Quiet.Harbor.Nights.S02.1080p.WEB-DL-GRP", &quiet),
            IdentityVerdict::MismatchTitle
        );
    }

    #[test]
    fn check_without_a_parsed_title_matches_elixir_cases() {
        assert_eq!(
            check(
                "2043.2031.1080p.BluRay.x264-GROUP",
                &movie("2043", 2031, &[])
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "2031-05-12 Lantern Vale (Harbor Chapter 1 Arrival) 1080p.mkv",
                &movie("Lantern", 2031, &[])
            ),
            IdentityVerdict::MismatchTitle
        );
        assert_eq!(
            check(
                "2043.1990.1080p.BluRay.x264-GROUP",
                &movie("2043", 2031, &[])
            ),
            IdentityVerdict::MismatchYear
        );
    }

    #[test]
    fn check_year_rule_matches_elixir_cases() {
        assert_eq!(
            check(
                "Glass.Harbor.2030.1080p.WEBRip.x265-GROUP",
                &movie("Glass Harbor", 2031, &[])
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "Night.Harbor.1994.1080p.BluRay.x264-GROUP",
                &movie("Night Harbor", 2031, &[])
            ),
            IdentityVerdict::MismatchYear
        );
        assert_eq!(
            check(
                "Glass.Harbor.1080p.WEB-DL.x264-GROUP",
                &movie("Glass Harbor", 2031, &[])
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check(
                "Dark.Lantern.2019.S01E01.1080p.WEB.h264-GROUP",
                &ReleaseIdentityTarget::from_parts(
                    IdentityKind::TvShow,
                    Some(2024),
                    &["Dark Lantern"]
                )
            ),
            IdentityVerdict::Match
        );
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    fn check_matches_elixir_identity_corpus() {
        struct Row {
            note: &'static str,
            kind: IdentityKind,
            title: &'static str,
            year: i32,
            alt_titles: &'static [&'static str],
            release: &'static str,
            expect: IdentityVerdict,
        }

        const MATCH: IdentityVerdict = IdentityVerdict::Match;
        const TITLE: IdentityVerdict = IdentityVerdict::MismatchTitle;
        const YEAR: IdentityVerdict = IdentityVerdict::MismatchYear;
        let rows = [
            Row {
                note: "scene dotted movie",
                kind: IdentityKind::Movie,
                title: "Glass Harbor",
                year: 2031,
                alt_titles: &[],
                release: "Glass.Harbor.2031.1080p.WEB-DL.DDP5.1.H.264-GROUP",
                expect: MATCH,
            },
            Row {
                note: "spaced name, parenthesized year",
                kind: IdentityKind::Movie,
                title: "Glass Harbor",
                year: 2031,
                alt_titles: &[],
                release: "Glass Harbor (2031) (1080p BluRay x265 HEVC 10bit AAC 5.1 Group)",
                expect: MATCH,
            },
            Row {
                note: "no year in the name",
                kind: IdentityKind::Movie,
                title: "Glass Harbor",
                year: 2031,
                alt_titles: &[],
                release: "Glass.Harbor.1080p.WEB-DL.x264-GROUP",
                expect: MATCH,
            },
            Row {
                note: "year off by one",
                kind: IdentityKind::Movie,
                title: "Glass Harbor",
                year: 2031,
                alt_titles: &[],
                release: "Glass.Harbor.2030.1080p.WEBRip.x265-GROUP",
                expect: MATCH,
            },
            Row {
                note: "hyphenated title written with a space",
                kind: IdentityKind::Movie,
                title: "Moth-Man: Far From Shore",
                year: 2029,
                alt_titles: &[],
                release: "Moth Man.Far.from.Shore.2029.1080p.BluRay.DDP5.1.x265.10bit-GROUP",
                expect: MATCH,
            },
            Row {
                note: "hyphenated title written as one word",
                kind: IdentityKind::Movie,
                title: "Moth-Man: Far From Shore",
                year: 2029,
                alt_titles: &[],
                release: "Mothman.Far.From.Shore.2029.720p.WEBRip.x264-GROUP",
                expect: MATCH,
            },
            Row {
                note: "apostrophe and number",
                kind: IdentityKind::TvShow,
                title: "Q-Force '97",
                year: 2024,
                alt_titles: &[],
                release: "Q Force '97 (2024) Season 2 S02 (1080p DSNP WEB-DL x265 HEVC 10bit DDP 5.1 Group)",
                expect: MATCH,
            },
            Row {
                note: "ampersand spelled out",
                kind: IdentityKind::Movie,
                title: "Salt & Cedar",
                year: 2031,
                alt_titles: &[],
                release: "Salt.and.Cedar.2031.1080p.WEBRip.x265-GROUP",
                expect: MATCH,
            },
            Row {
                note: "year-suffixed show title",
                kind: IdentityKind::TvShow,
                title: "Dark Lantern (2024)",
                year: 2024,
                alt_titles: &[],
                release: "Dark.Lantern.2024.S02E02.1080p.HEVC.x265-GROUP",
                expect: MATCH,
            },
            Row {
                note: "site prefix the parser strips",
                kind: IdentityKind::TvShow,
                title: "Dark Lantern (2024)",
                year: 2024,
                alt_titles: &[],
                release: "www.UIndex.org    -    Dark Lantern 2024 S02E03 Everything Quiet 1080p ATVP WEB-DL DDP5 1 H 264-GROUP",
                expect: MATCH,
            },
            Row {
                note: "second site prefix style",
                kind: IdentityKind::Movie,
                title: "Quiet Orchard",
                year: 2031,
                alt_titles: &[],
                release: "www.1TamilMV.top - Quiet Orchard (2031) HQ PreDVD - 1080p - x264 - [Tam + Tel + Hin + Eng] - HQ Clean - 5GB.mkv",
                expect: MATCH,
            },
            Row {
                note: "leading group tag",
                kind: IdentityKind::TvShow,
                title: "Smoke Cat",
                year: 2025,
                alt_titles: &[],
                release: "[geckyzz] Smoke Cat - S01E08 [UNCENSORED, WEB-DL 1080P AVC, AAC][E24BC7C7].mkv",
                expect: MATCH,
            },
            Row {
                note: "leading group tag, subtitle after a dash",
                kind: IdentityKind::TvShow,
                title: "Ember Tide: Jobless Journey",
                year: 2021,
                alt_titles: &["Ember Tide"],
                release: "[Kitsune] Ember Tide - Jobless Journey (2021) - S01 [Bluray-1080p][Opus 2.0][Dual Audio]",
                expect: MATCH,
            },
            Row {
                note: "short alternative title on a pack",
                kind: IdentityKind::TvShow,
                title: "Ember Tide: Jobless Journey",
                year: 2021,
                alt_titles: &["Ember Tide"],
                release: "Ember.Tide.S02E01-E12.1080p.BluRay.REMUX.Dual-Audio.AVC.FLAC2.0-GROUP",
                expect: MATCH,
            },
            Row {
                note: "franchise prefix from an alternative title",
                kind: IdentityKind::Movie,
                title: "The Lantern and Ash",
                year: 2031,
                alt_titles: &["Starfall: The Lantern and Ash"],
                release: "Starfall The Lantern And Ash 2031 1080p WEB-DL HEVC x265 5.1 GROUP",
                expect: MATCH,
            },
            Row {
                note: "Roman numeral written as a digit",
                kind: IdentityKind::Movie,
                title: "Harbor Watch II",
                year: 2031,
                alt_titles: &[],
                release: "Harbor.Watch.2.2031.1080p.BluRay.x264-GROUP",
                expect: MATCH,
            },
            Row {
                note: "accents dropped",
                kind: IdentityKind::Movie,
                title: "Café Lumière",
                year: 2031,
                alt_titles: &[],
                release: "Cafe.Lumiere.2031.1080p.WEB-DL.x264-GROUP",
                expect: MATCH,
            },
            Row {
                note: "country suffix",
                kind: IdentityKind::TvShow,
                title: "The Ledger (US)",
                year: 2029,
                alt_titles: &[],
                release: "The.Ledger.US.S01E01.1080p.WEB.h264-GROUP",
                expect: MATCH,
            },
            Row {
                note: "numeric title the parser reads as a year",
                kind: IdentityKind::Movie,
                title: "2043",
                year: 2031,
                alt_titles: &[],
                release: "2043.2031.1080p.BluRay.x264-GROUP",
                expect: MATCH,
            },
            Row {
                note: "numeric-led title",
                kind: IdentityKind::Movie,
                title: "2071: A Long Night",
                year: 2019,
                alt_titles: &[],
                release: "2071.A.Long.Night.2019.1080p.BluRay.x264-GROUP",
                expect: MATCH,
            },
            Row {
                note: "trailer: identity passes, trailer detection is a separate concern",
                kind: IdentityKind::Movie,
                title: "Glass Harbor",
                year: 2031,
                alt_titles: &[],
                release: "glass-harbor-2031-leaked-2031-theatrical-trailer-2-better-version_203106",
                expect: MATCH,
            },
            Row {
                note: "air-dated name the parser finds no title in",
                kind: IdentityKind::Movie,
                title: "Lantern",
                year: 2031,
                alt_titles: &[],
                release: "2031-05-12 Lantern Vale (Harbor Chapter 1 Arrival) 1080p.mkv",
                expect: TITLE,
            },
            Row {
                note: "name that only starts with a short title",
                kind: IdentityKind::Movie,
                title: "Lantern",
                year: 2031,
                alt_titles: &[],
                release: "Lantern Vale - Lantern Came Over For Dinner (01.06.2031)_1080p.mp4",
                expect: TITLE,
            },
            Row {
                note: "different show sharing the first word",
                kind: IdentityKind::TvShow,
                title: "Star Harbor",
                year: 2025,
                alt_titles: &[],
                release: "Star.Rover.Odyssey.S01E05.Dusty.Harbor.Rag.1080p.AMZN.WEB-DL.DDP5.1.H.264-GROUP",
                expect: TITLE,
            },
            Row {
                note: "different show sharing a word",
                kind: IdentityKind::TvShow,
                title: "The New Seasons",
                year: 2024,
                alt_titles: &[],
                release: "New Almanac S01-S03 (2018-)",
                expect: TITLE,
            },
            Row {
                note: "wanted title appears as an episode title",
                kind: IdentityKind::TvShow,
                title: "Ember",
                year: 2024,
                alt_titles: &[],
                release: "Tidewater S01E04 Ember 1080p AMZN WEB-DL DDP 5.1 H 264-GROUP",
                expect: TITLE,
            },
            Row {
                note: "sequel of the wanted title",
                kind: IdentityKind::Movie,
                title: "Sandglass",
                year: 2029,
                alt_titles: &[],
                release: "Sandglass.Part.Two.2031.1080p.WEB-DL.x264-GROUP",
                expect: TITLE,
            },
            Row {
                note: "same title, decades apart",
                kind: IdentityKind::Movie,
                title: "Night Harbor",
                year: 2031,
                alt_titles: &[],
                release: "Night.Harbor.1994.1080p.BluRay.x264-GROUP",
                expect: YEAR,
            },
            Row {
                note: "accepted loss: second-language title appended",
                kind: IdentityKind::Movie,
                title: "The Salt Stars",
                year: 2031,
                alt_titles: &[],
                release: "The Salt Stars - Le stelle di sale (2031)1080p x264 Ita hardsub ita MD eng - Group.mkv",
                expect: TITLE,
            },
            Row {
                note: "accepted loss: 'Complete' left in the title",
                kind: IdentityKind::TvShow,
                title: "The Widening",
                year: 2015,
                alt_titles: &[],
                release: "The WIDENING   Complete Season 5 S05 (2020 2021)   1080p AMZN WEB-DL x264",
                expect: TITLE,
            },
        ];

        for row in rows {
            let mut titles = vec![row.title];
            titles.extend_from_slice(row.alt_titles);
            let target = ReleaseIdentityTarget::from_parts(row.kind, Some(row.year), &titles);
            assert_eq!(
                check(row.release, &target),
                row.expect,
                "corpus row failed: {} ({})",
                row.note,
                row.release
            );
        }
    }

    #[test]
    fn from_item_keys_original_and_alternative_titles() {
        use mydia_library::api_items::ApiStatus;
        use mydia_library::listing::Status;

        let api_item = |kind: &str,
                        title: &str,
                        year: Option<i32>,
                        original_title: Option<&str>,
                        alternative_titles: &[&str]| ApiItem {
            id: uuid::Uuid::nil(),
            kind: kind.to_owned(),
            title: title.to_owned(),
            original_title: original_title.map(str::to_owned),
            alternative_titles: alternative_titles
                .iter()
                .map(|title| (*title).to_owned())
                .collect(),
            year,
            tmdb_id: None,
            tvdb_id: None,
            imdb_id: None,
            monitored: true,
            first_episode_only: false,
            quality_profile_id: None,
            inserted_at: chrono::DateTime::UNIX_EPOCH,
            status: ApiStatus {
                state: Status::Missing,
                monitored: true,
                file_count: Some(0),
                downloaded: None,
                total: None,
            },
            episodes: Vec::new(),
        };

        let movie = api_item(
            "movie",
            "The Lantern and Ash",
            Some(2031),
            Some("La Lanterna"),
            &[
                "Starfall: The Lantern and Ash",
                "La Lanterna",
                "The Lantern and Ash",
            ],
        );
        let target = ReleaseIdentityTarget::from_item(&movie);
        assert_eq!(
            target.keys,
            vec![
                "lanternash".to_owned(),
                "lalanterna".to_owned(),
                "starfalllanternash".to_owned(),
            ]
        );
        // Only the original title matches.
        assert_eq!(
            check("La.Lanterna.2031.1080p.WEB-DL.x264-GROUP", &target),
            IdentityVerdict::Match
        );
        // Only a stored alternative title matches.
        assert_eq!(
            check(
                "Starfall The Lantern And Ash 2031 1080p WEB-DL HEVC x265 5.1 GROUP",
                &target
            ),
            IdentityVerdict::Match
        );
        assert_eq!(
            check("Some.Other.Film.2031.1080p.WEB-DL.x264-GROUP", &target),
            IdentityVerdict::MismatchTitle
        );

        // A year suffix is stripped from an alternative title too.
        let show = api_item(
            "tv_show",
            "Main Title",
            Some(2024),
            None,
            &["Dark Lantern (2024)"],
        );
        let target = ReleaseIdentityTarget::from_item(&show);
        assert_eq!(
            check("Dark.Lantern.2024.S02E02.1080p.HEVC.x265-GROUP", &target),
            IdentityVerdict::Match
        );
    }

    #[test]
    fn job_release_identity_cases() {
        let target =
            ReleaseIdentityTarget::from_parts(IdentityKind::Movie, Some(2031), &["Lantern"]);
        let junk = "2031-05-12 Lantern Vale (Harbor Chapter 1 Arrival) 1080p.mkv";
        assert_eq!(check(junk, &target), IdentityVerdict::MismatchTitle);
        let target =
            ReleaseIdentityTarget::from_parts(IdentityKind::Movie, Some(2031), &["Glass Harbor"]);
        assert_eq!(
            check("Glass.Harbor.2031.1080p", &target),
            IdentityVerdict::Match
        );
        let show = ReleaseIdentityTarget::from_parts(IdentityKind::TvShow, None, &["Star Harbor"]);
        assert_eq!(
            check("Star.Harbor.Rising.S01E05.1080p.WEB-DL", &show),
            IdentityVerdict::MismatchTitle
        );
    }
}
