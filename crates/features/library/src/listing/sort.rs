//! Sort keys and title folding: ports of Elixir's `LibraryListing.sort/2`
//! and `Mydia.Media.SortTitle`.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{DateTime, NaiveDate, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization as _;
use utoipa::ToSchema;
use uuid::Uuid;

use super::Entry;

/// The 16 sort keys Elixir's listing accepts (`LibraryLisitng.sort_keys/0`).
/// Anything else sorts by title, A to Z.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibrarySortKey)]
pub enum SortKey {
    #[default]
    TitleAsc,
    TitleDesc,
    YearAsc,
    YearDesc,
    AddedAsc,
    AddedDesc,
    RatingAsc,
    RatingDesc,
    SizeAsc,
    SizeDesc,
    LastAiredAsc,
    LastAiredDesc,
    NextAiredAsc,
    NextAiredDesc,
    EpisodeCountAsc,
    EpisodeCountDesc,
}

impl SortKey {
    pub const ALL: [SortKey; 16] = [
        SortKey::TitleAsc,
        SortKey::TitleDesc,
        SortKey::YearAsc,
        SortKey::YearDesc,
        SortKey::AddedAsc,
        SortKey::AddedDesc,
        SortKey::RatingAsc,
        SortKey::RatingDesc,
        SortKey::SizeAsc,
        SortKey::SizeDesc,
        SortKey::LastAiredAsc,
        SortKey::LastAiredDesc,
        SortKey::NextAiredAsc,
        SortKey::NextAiredDesc,
        SortKey::EpisodeCountAsc,
        SortKey::EpisodeCountDesc,
    ];

    /// The Elixir key string.
    pub fn as_str(self) -> &'static str {
        match self {
            SortKey::TitleAsc => "title_asc",
            SortKey::TitleDesc => "title_desc",
            SortKey::YearAsc => "year_asc",
            SortKey::YearDesc => "year_desc",
            SortKey::AddedAsc => "added_asc",
            SortKey::AddedDesc => "added_desc",
            SortKey::RatingAsc => "rating_asc",
            SortKey::RatingDesc => "rating_desc",
            SortKey::SizeAsc => "size_asc",
            SortKey::SizeDesc => "size_desc",
            SortKey::LastAiredAsc => "last_aired_asc",
            SortKey::LastAiredDesc => "last_aired_desc",
            SortKey::NextAiredAsc => "next_aired_asc",
            SortKey::NextAiredDesc => "next_aired_desc",
            SortKey::EpisodeCountAsc => "episode_count_asc",
            SortKey::EpisodeCountDesc => "episode_count_desc",
        }
    }

    /// Parses a URL value; anything unrecognised is `title_asc`, as Elixir's
    /// `ListingParams.parse/2` does.
    pub fn parse_or_default(s: &str) -> SortKey {
        SortKey::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .unwrap_or_default()
    }

    pub(crate) fn is_title(self) -> bool {
        matches!(self, SortKey::TitleAsc | SortKey::TitleDesc)
    }

    pub(crate) fn is_added(self) -> bool {
        matches!(self, SortKey::AddedAsc | SortKey::AddedDesc)
    }
}

/// `Never aired` and `no upcoming airing` sentinels.
fn never_aired() -> NaiveDate {
    NaiveDate::from_ymd_opt(1970, 1, 1).unwrap_or_default()
}

fn no_upcoming_airing() -> NaiveDate {
    NaiveDate::from_ymd_opt(2999, 12, 31).unwrap_or_default()
}

// `\p{Mn}`: nonspacing marks, what NFD splits accents into.
#[expect(
    clippy::expect_used,
    reason = "static pattern, exercised by the unit tests"
)]
static MARKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Mn}").expect("static pattern"));
// Elixir's `~r/\A(?:the|a|an)\s+/` has no `u` flag, so `\s` is PCRE's ASCII
// whitespace set.
#[expect(
    clippy::expect_used,
    reason = "static pattern, exercised by the unit tests"
)]
static ARTICLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A(?:the|a|an)[ \t\n\x0B\x0C\r]+").expect("static pattern"));

/// Elixir `SortTitle.fold/1`: NFD, nonspacing marks dropped, lowercased, then
/// the Latin letters NFD leaves whole folded to ASCII.
pub fn fold(title: &str) -> String {
    let nfd: String = title.nfd().collect();
    let lower = MARKS.replace_all(&nfd, "").to_lowercase();
    let mut out = String::with_capacity(lower.len());
    for c in lower.chars() {
        match c {
            'ø' => out.push('o'),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'ß' => out.push_str("ss"),
            'ł' => out.push('l'),
            'đ' | 'ð' => out.push('d'),
            'þ' => out.push_str("th"),
            c => out.push(c),
        }
    }
    out
}

/// Elixir `SortTitle.key/1`: [`fold`] without one leading "the", "a" or "an"
/// and the whitespace after it; a title that is only an article keeps it.
pub fn sort_title(title: &str) -> String {
    let folded = fold(title);
    let stripped = ARTICLE.replace(&folded, "");
    if stripped.trim().is_empty() {
        folded
    } else {
        stripped.into_owned()
    }
}

/// The jump-bar letter of a folded key: its first byte when a-z, else `#`.
pub(crate) fn initial_of(key: &str) -> String {
    match key.as_bytes().first() {
        Some(c) if c.is_ascii_lowercase() => char::from(*c).to_string(),
        _ => "#".to_owned(),
    }
}

/// The letter a title files under in the title sorts.
pub fn initial(title: &str) -> String {
    initial_of(&sort_title(title))
}

/// Elixir `title_key/1`: the `#` group first, then the sort title, the full
/// fold (so "Harbor Watch" and "The Harbor Watch" order), then the id.
pub(crate) type TitleKey = (u8, String, String, Uuid);

pub(crate) fn title_key(title: &str, id: Uuid) -> TitleKey {
    let key = sort_title(title);
    let group = u8::from(initial_of(&key) != "#");
    (group, key, fold(title), id)
}

/// Sorts `rows` by `key`, stably, the way Elixir's `sort/2` does.
/// `added_at` maps item id to content arrival (missing: `inserted_at`).
pub(crate) fn sort(rows: &mut [Entry], key: SortKey, added_at: &HashMap<Uuid, DateTime<Utc>>) {
    fn by<K: Ord>(rows: &mut [Entry], desc: bool, f: impl Fn(&Entry) -> K) {
        if desc {
            rows.sort_by_key(|e| std::cmp::Reverse(f(e)));
        } else {
            rows.sort_by_key(|e| f(e));
        }
    }
    let added = |e: &Entry| added_at.get(&e.row.id).copied().unwrap_or(e.inserted_at);
    match key {
        SortKey::TitleAsc => rows.sort_by_cached_key(|e| title_key(&e.row.title, e.row.id)),
        SortKey::TitleDesc => {
            rows.sort_by_cached_key(|e| std::cmp::Reverse(title_key(&e.row.title, e.row.id)));
        }
        SortKey::YearAsc => by(rows, false, |e| e.row.year.unwrap_or(0)),
        SortKey::YearDesc => by(rows, true, |e| e.row.year.unwrap_or(0)),
        SortKey::AddedAsc => by(rows, false, added),
        SortKey::AddedDesc => by(rows, true, added),
        SortKey::RatingAsc => rows.sort_by(|a, b| a.rating.total_cmp(&b.rating)),
        SortKey::RatingDesc => rows.sort_by(|a, b| b.rating.total_cmp(&a.rating)),
        SortKey::SizeAsc | SortKey::SizeDesc => {
            let desc = key == SortKey::SizeDesc;
            rows.sort_by_cached_key(|e| {
                let size = e.row.total_size;
                (
                    u8::from(size <= 0),
                    if desc { -size } else { size },
                    title_key(&e.row.title, e.row.id),
                    e.row.id,
                )
            });
        }
        SortKey::LastAiredAsc => by(rows, false, |e| {
            e.row.last_air_date.unwrap_or_else(never_aired)
        }),
        SortKey::LastAiredDesc => by(rows, true, |e| {
            e.row.last_air_date.unwrap_or_else(never_aired)
        }),
        SortKey::NextAiredAsc => by(rows, false, |e| {
            e.row.next_air_date.unwrap_or_else(no_upcoming_airing)
        }),
        SortKey::NextAiredDesc => by(rows, true, |e| {
            e.row.next_air_date.unwrap_or_else(no_upcoming_airing)
        }),
        // Erlang term order puts nil (an atom) after every number.
        SortKey::EpisodeCountAsc => by(rows, false, |e| episode_total_key(e.episode_total)),
        SortKey::EpisodeCountDesc => by(rows, true, |e| episode_total_key(e.episode_total)),
    }
}

fn episode_total_key(total: Option<i64>) -> (bool, i64) {
    (total.is_none(), total.unwrap_or(0))
}

/// Compares two title keys, for tests.
#[cfg(test)]
fn cmp_titles(a: &str, b: &str) -> std::cmp::Ordering {
    title_key(a, Uuid::nil()).cmp(&title_key(b, Uuid::nil()))
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::*;

    #[test]
    fn fold_and_key_match_elixir_sort_title() {
        assert_eq!(fold("Émile"), "emile");
        assert_eq!(fold("Ørsted"), "orsted");
        assert_eq!(fold("Æon Straße"), "aeon strasse");
        assert_eq!(fold("Þór Łódź"), "thor lodz");
        assert_eq!(sort_title("The Saltmarsh Years"), "saltmarsh years");
        assert_eq!(sort_title("An Orange"), "orange");
        assert_eq!(sort_title("A"), "a");
        assert_eq!(sort_title("The"), "the");
        assert_eq!(sort_title("The "), "the ");
        assert_eq!(sort_title("Theory"), "theory");
        assert_eq!(sort_title("A  Tale"), "tale");
        assert_eq!(initial("The Zebra"), "z");
        assert_eq!(initial("123"), "#");
        assert_eq!(initial("Ørsted"), "o");
        assert_eq!(initial("[REC]"), "#");
    }

    #[test]
    fn hash_group_first_and_article_twins_ordered() {
        assert_eq!(cmp_titles("~Tilde", "Apple"), Ordering::Less);
        assert_eq!(
            cmp_titles("Harbor Watch", "The Harbor Watch"),
            Ordering::Less
        );
        assert_eq!(cmp_titles("zeta", "Émile"), Ordering::Greater);
    }

    #[test]
    fn sort_keys_round_trip() {
        for k in SortKey::ALL {
            assert_eq!(SortKey::parse_or_default(k.as_str()), k);
        }
        assert_eq!(SortKey::parse_or_default("bogus"), SortKey::TitleAsc);
    }
}
