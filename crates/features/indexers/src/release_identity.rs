//! Release identity matching (`Mydia.Indexers.ReleaseIdentity` and
//! `Mydia.Indexers.ReleaseIdentity.Target`).
//!
//! Decides whether a release name is the media item it was found for: its
//! clean-title key must equal the item's title key (or an alternative title's)
//! and, for movies, its year must be within one of the item's.
//!
//! SIMPLIFIED(indexers): the release-name
//! parse (title, year, season, episodes) reads the common release shapes
//! instead of Elixir's V3 `ReleaseParser` (which is not ported), and the
//! target carries the item's title key only because the Library API's
//! `ApiItem` does not expose `original_title`/`metadata.alternative_titles`.

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;

use mydia_library::api_items::ApiItem;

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

/// A reduced release-name parse, enough for identity and season-pack checks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedRelease {
    pub title: Option<String>,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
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
        let title = strip_year_suffix(&item.title);
        let key = match_key(&title);
        let mut keys = Vec::new();
        if !key.is_empty() {
            keys.push(key);
        }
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
        let mut keys: Vec<String> = Vec::new();
        for title in titles {
            let key = match_key(&strip_year_suffix(title));
            if !key.is_empty() && !keys.contains(&key) {
                keys.push(key);
            }
        }
        Self { kind, year, keys }
    }
}

/// `ReleaseIdentity.check/2`.
pub fn check(release_title: &str, target: &ReleaseIdentityTarget) -> IdentityVerdict {
    let name = strip_leading_tags(release_title);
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

/// Removes leading group/site tags (`[Group]`, `【Site www.host】`).
fn strip_leading_tags(title: &str) -> String {
    let mut current = title.to_owned();
    loop {
        let mut changed = false;
        for re in [
            &*LEADING_TAGS_RE,
            &*LEADING_FULLWIDTH_TAGS_RE,
            &*LEADING_CJK_TAGS_RE,
        ]
        .into_iter()
        .flatten()
        {
            let next = re.replace(&current, "").into_owned();
            if next != current {
                current = next;
                changed = true;
            }
        }
        if !changed {
            return current;
        }
    }
}

fn title_keys(title: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for side in AKA_RE.as_ref().map_or_else(
        || vec![title.to_owned()],
        |re| re.split(title).map(str::to_owned).collect(),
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
static LEADING_TAGS_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*\[[^\]]*\]\s*").ok());
static LEADING_FULLWIDTH_TAGS_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s*【[^】]*www\.[^】]*】\s*").ok());
static LEADING_CJK_TAGS_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s*［[^］]*www\.[^］]*］\s*").ok());
static AKA_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\s+a\.?k\.?a\.?\s+").ok());
static YEAR_TOKEN_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(19|20)\d{2}$").ok());

// ---- Reduced release-name parsing for identity / season-pack checks ----

static EXTENSION_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\.[A-Za-z0-9]{2,4}$").ok());
static GROUP_PREFIX_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s*(?:\[[^\]]*\]\s*)+").ok());
static SITE_PREFIX_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*(?:[\[\(\{]\s*www\.[\w.-]+\s*[\]\)\}]\s*|www\.[\w-]+(?:\.[\w-]+)*\s*[-–—:|]+\s*)",
    )
    .ok()
});
static SXXEYY_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])s(\d{1,3})[\s._-]*e(\d{1,4})((?:[\s._-]*e\d{1,4})*)").ok()
});
static SPELLED_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])season[\s._-]*(\d{1,3})[\s._-]*episode[\s._-]*(\d{1,4})").ok()
});
static CROSS_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(\d{1,2})x(\d{2,3})(?:[^a-z0-9]|$)").ok());
static BARE_EPISODE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[\s._-])ep?(\d{1,4})(?:[\s._-]|$)").ok());
static ABSOLUTE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(.+?)\s+-\s+(\d{1,4})(?:v\d+)?(?:[^0-9]|$)").ok());
static SEASON_PACK_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[\s._-])s(\d{1,2})(?:[\s._-]|$)").ok());
static YEAR_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:^|[\s._\-\(\[])((?:19|20)\d{2})(?:[\s._\-\)\]]|$)").ok());
static QUALITY_STOP_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\[\(])(?:\d{3,4}p|4k|uhd|hdr\d*|bluray|blu-ray|bdrip|brrip|web-?dl|web-?rip|web|hdtv|dvdrip|remux|x26[45]|h\.?26[45]|hevc|avc|av1|aac|dts|proper|repack)(?:[\s._\-\]\)]|$)")
        .ok()
});
static EPISODE_DIGITS_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\d+").ok());

/// Parses a release name's title, year, season and episodes from the common
/// release shapes.
pub fn parse_release_name(name: &str) -> ParsedRelease {
    let stem = strip_extension(basename(name));
    let site_stripped = SITE_PREFIX_RE
        .as_ref()
        .map_or_else(|| stem.to_owned(), |re| re.replace(stem, "").into_owned());
    let had_group = GROUP_PREFIX_RE
        .as_ref()
        .is_some_and(|re| re.is_match(&site_stripped));
    let s = GROUP_PREFIX_RE.as_ref().map_or_else(
        || site_stripped.clone(),
        |re| re.replace(&site_stripped, "").into_owned(),
    );

    let mark = find_marker(&s, had_group);
    let year_match = YEAR_RE.as_ref().and_then(|re| {
        re.captures_iter(&s).find_map(|caps| {
            let group = caps.get(1)?;
            let whole = caps.get(0)?;
            let offset = whole.start() + (group.start() - whole.start());
            let value: i32 = group.as_str().parse().ok()?;
            (offset > 0).then_some((whole.start(), value))
        })
    });
    let quality_pos = QUALITY_STOP_RE
        .as_ref()
        .and_then(|re| re.find(&s))
        .map(|m| {
            // The pattern may start with a separator; keep the separator in the cut
            // so the title does not end in stray punctuation (clean_title trims it).
            m.start()
        });

    let cut = [
        mark.as_ref().map(|m| m.0),
        year_match.map(|(start, _)| start),
        quality_pos,
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(s.len());

    let (season, episodes) = mark.map_or((None, Vec::new()), |(_, season, eps)| (season, eps));
    ParsedRelease {
        title: clean_title(&s[..cut]),
        year: year_match.map(|(_, value)| value),
        season,
        episodes,
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn strip_extension(name: &str) -> &str {
    match EXTENSION_RE.as_ref().and_then(|re| re.find(name)) {
        Some(m) if m.as_str()[1..].chars().any(|c| c.is_ascii_alphabetic()) => &name[..m.start()],
        _ => name,
    }
}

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

fn marker_start(caps: &regex::Captures<'_>) -> usize {
    let Some(whole) = caps.get(0) else {
        return 0;
    };
    let first = caps.get(1).map_or(whole.start(), |m| m.start());
    let prefix = &whole.as_str()[..first - whole.start()];
    whole.start()
        + prefix
            .find(|ch: char| ch.is_ascii_alphanumeric())
            .unwrap_or(prefix.len())
}

fn capture_number(caps: &regex::Captures<'_>, index: usize) -> Option<i32> {
    caps.get(index)?.as_str().parse().ok()
}

fn find_marker(s: &str, had_group: bool) -> Option<(usize, Option<i32>, Vec<i32>)> {
    if let Some(caps) = SXXEYY_RE.as_ref().and_then(|re| re.captures(s)) {
        let mut episodes: Vec<i32> = capture_number(&caps, 2).into_iter().collect();
        if let Some(tail) = caps.get(3) {
            if let Some(digits) = EPISODE_DIGITS_RE.as_ref() {
                episodes.extend(
                    digits
                        .find_iter(tail.as_str())
                        .filter_map(|m| m.as_str().parse::<i32>().ok()),
                );
            }
        }
        return Some((marker_start(&caps), capture_number(&caps, 1), episodes));
    }
    for re in [&*SPELLED_RE, &*CROSS_RE].into_iter().flatten() {
        if let Some(caps) = re.captures(s) {
            return Some((
                marker_start(&caps),
                capture_number(&caps, 1),
                capture_number(&caps, 2).into_iter().collect(),
            ));
        }
    }
    if let Some(caps) = BARE_EPISODE_RE.as_ref().and_then(|re| re.captures(s)) {
        return Some((
            marker_start(&caps),
            Some(1),
            capture_number(&caps, 1).into_iter().collect(),
        ));
    }
    if had_group
        && let Some(caps) = ABSOLUTE_RE.as_ref().and_then(|re| re.captures(s))
        && let Some(episode) = capture_number(&caps, 2).filter(|n| !(1900..=2100).contains(n))
    {
        return Some((caps.get(1).map_or(0, |m| m.end()), Some(1), vec![episode]));
    }
    SEASON_PACK_RE
        .as_ref()
        .and_then(|re| re.captures(s))
        .map(|caps| (marker_start(&caps), capture_number(&caps, 1), Vec::new()))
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
