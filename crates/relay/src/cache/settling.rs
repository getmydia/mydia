//! `MetadataRelay.Cache.Settling`: episode data that is still being filled in is
//! cached for six hours instead of its path-based TTL.

use std::sync::LazyLock;
use std::time::Duration;

use chrono::{Days, NaiveDate};
use regex::Regex;
use serde_json::Value;

const SETTLING_TTL: Duration = Duration::from_hours(6);
const LOOKBACK_DAYS: u64 = 14;

#[expect(
    clippy::unwrap_used,
    reason = "literal patterns, checked by the tests that exercise every rule"
)]
fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

// `Mydia.Media.EpisodePlaceholder.title?/1`; the optional group also matches a
// blank name. ASCII classes, as PCRE without the `u` flag.
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(tba|tbd|tbc|episode(?-u:\s)*#?[0-9]+)?$"));
static TVDB_SEASON: LazyLock<Regex> = LazyLock::new(|| re(r"^GET:/tvdb/seasons/[0-9]+/extended:"));
static TVDB_EPISODE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^GET:/tvdb/episodes/[0-9]+/extended:"));
static TMDB_SEASON: LazyLock<Regex> = LazyLock::new(|| re(r"^GET:/tmdb/tv/shows/[0-9]+/[0-9]+:"));

#[derive(Clone, Copy)]
enum Shape {
    TvdbSeason,
    TvdbEpisode,
    TmdbSeason,
}

fn shape(key: &str) -> Option<Shape> {
    if TVDB_SEASON.is_match(key) {
        Some(Shape::TvdbSeason)
    } else if TVDB_EPISODE.is_match(key) {
        Some(Shape::TvdbEpisode)
    } else if TMDB_SEASON.is_match(key) {
        Some(Shape::TmdbSeason)
    } else {
        None
    }
}

/// `{air_date, name}` pairs of a decoded body; an unexpected shape yields none.
fn episodes(shape: Shape, body: &Value) -> Vec<(Option<&Value>, Option<&Value>)> {
    fn pair<'a>(e: &'a Value, date: &str) -> (Option<&'a Value>, Option<&'a Value>) {
        (e.get(date), e.get("name"))
    }
    match shape {
        Shape::TvdbSeason => body
            .get("data")
            .and_then(|d| d.get("episodes"))
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter(|e| e.is_object())
                    .map(|e| pair(e, "aired"))
                    .collect()
            })
            .unwrap_or_default(),
        Shape::TvdbEpisode => body
            .get("data")
            .filter(|d| d.is_object())
            .map(|e| vec![pair(e, "aired")])
            .unwrap_or_default(),
        Shape::TmdbSeason => body
            .get("episodes")
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter(|e| e.is_object())
                    .map(|e| pair(e, "air_date"))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// `Date.from_iso8601/1`: exactly `YYYY-MM-DD`.
fn parse_date(v: Option<&Value>) -> Option<NaiveDate> {
    let s = v?.as_str()?;
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    if !b
        .iter()
        .enumerate()
        .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return None;
    }
    NaiveDate::from_ymd_opt(
        s[0..4].parse().ok()?,
        s[5..7].parse().ok()?,
        s[8..10].parse().ok()?,
    )
}

fn placeholder_name(name: Option<&Value>) -> bool {
    match name {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => PLACEHOLDER.is_match(&s.trim().to_lowercase()),
        Some(_) => false,
    }
}

// A placeholder name counts only when the episode has no air date: an old
// episode still named "TBA" is almost always named that way permanently.
fn settling(date: Option<&Value>, name: Option<&Value>, today: NaiveDate) -> bool {
    match parse_date(date) {
        Some(d) => today
            .checked_sub_days(Days::new(LOOKBACK_DAYS))
            .is_none_or(|cutoff| d >= cutoff),
        None => placeholder_name(name),
    }
}

/// The settling TTL for a cache `key` and its response `body`, or `None` when
/// the path-based TTL stands.
pub fn ttl(key: &str, body: &[u8], today: NaiveDate) -> Option<Duration> {
    let shape = shape(key)?;
    let decoded: Value = serde_json::from_slice(body).ok()?;
    episodes(shape, &decoded)
        .into_iter()
        .any(|(date, name)| settling(date, name, today))
        .then_some(SETTLING_TTL)
}
