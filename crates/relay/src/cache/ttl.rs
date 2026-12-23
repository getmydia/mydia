//! Path-based cache TTLs: `MetadataRelay.Cache.auto_ttl/1` at the pin.

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

const fn hours(h: u64) -> Duration {
    Duration::from_hours(h)
}

const METADATA_TTL: Duration = hours(24 * 30);
const IMAGES_TTL: Duration = hours(24 * 90);
const TRENDING_TTL: Duration = hours(1);
const SEARCH_TTL: Duration = hours(24 * 7);
const DETAILS_TTL: Duration = hours(24 * 30);
const SEASON_TTL: Duration = hours(24 * 14);
const WATCH_PROVIDERS_TTL: Duration = hours(24);
const PERSON_TTL: Duration = hours(24 * 3);

#[expect(
    clippy::unwrap_used,
    reason = "literal patterns, checked by the tests that exercise every rule"
)]
fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

// TMDB ranks these lists by popularity or date; each page is cached on its own.
static RANKED_LIST: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r":/tmdb/(movies|tv|person)/(discover|popular|upcoming|now_playing|on_the_air|airing_today):",
    )
});
// `/(movies|tv/shows)/\d+:(?!search)`: the lookahead is checked by hand.
static DETAILS: LazyLock<Regex> = LazyLock::new(|| re(r"/(?:movies|tv/shows)/[0-9]+:"));
static MUSIC_DETAILS: LazyLock<Regex> =
    LazyLock::new(|| re(r"/music/(artist|release|release-group|recording)/"));
static SEASON: LazyLock<Regex> = LazyLock::new(|| re(r"/[0-9]+/[0-9]+:"));

/// The TTL `Cache.put/3` stores `key` with when the caller gives none.
pub fn auto_ttl(key: &str) -> Duration {
    if key.contains("/images") || key.contains("/music/cover/") {
        IMAGES_TTL
    } else if key.contains("/trending") || RANKED_LIST.is_match(key) {
        // A ranked list drifts as fast as trending; it comes ahead of the
        // person rule, which would otherwise claim /tmdb/person/popular.
        TRENDING_TTL
    } else if key.contains("/watch/providers") {
        WATCH_PROVIDERS_TTL
    } else if key.contains("/search") {
        SEARCH_TTL
    } else if DETAILS
        .find_iter(key)
        .any(|m| !key[m.end()..].starts_with("search"))
        || MUSIC_DETAILS.is_match(key)
    {
        DETAILS_TTL
    } else if key.contains("/tv/shows/") && SEASON.is_match(key) {
        SEASON_TTL
    } else if key.contains("/tmdb/person/") {
        PERSON_TTL
    } else {
        METADATA_TTL
    }
}
