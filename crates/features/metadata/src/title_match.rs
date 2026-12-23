//! `Mydia.Media.TitleMatch`: recovers missing provider ids by title search
//! and scores search results against a media item.
//!
//! `Refresh.recover/3` (the refresh/backfill title-search fallback),
//! `EpisodeSync.refresh_episodes_for_tv_show/2`'s missing-id recovery and
//! `EpisodeSync.maybe_discover_tvdb_id/3` all use this scored match.

use std::sync::LazyLock;

use regex::Regex;

use crate::error::MetadataError;
use crate::matcher::text::jaro_distance;
use crate::options::SearchOptions;
use crate::service::Metadata;
use crate::types::{MediaKind, Provider, SearchResult};

#[expect(clippy::expect_used, reason = "valid static regex literals")]
static NON_WORD_OR_SPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\w\s]").expect("non-word regex"));
#[expect(clippy::expect_used, reason = "valid static regex literals")]
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("spaces regex"));

/// `TitleMatch.normalize_title/1`: lowercase, drop punctuation, collapse
/// whitespace, trim. Unlike `Library.Text.normalize_title/1` it does not
/// rotate leading articles or convert Roman numerals.
fn normalize_title(title: &str) -> String {
    let lower = title.to_lowercase();
    let stripped = NON_WORD_OR_SPACE.replace_all(&lower, "");
    SPACES.replace_all(&stripped, " ").trim().to_owned()
}

/// `TitleMatch.title_similarity/2`. A missing title scores zero.
fn title_similarity(title1: Option<&str>, title2: &str) -> f64 {
    let Some(title1) = title1 else {
        return 0.0;
    };
    let norm1 = normalize_title(title1);
    let norm2 = normalize_title(title2);
    if norm1 == norm2 {
        1.0
    } else if norm1.contains(&norm2) || norm2.contains(&norm1) {
        0.8
    } else {
        jaro_distance(&norm1, &norm2)
    }
}

/// `TitleMatch.exact_title_match?/2`.
fn exact_title_match(result_title: Option<&str>, search_title: &str) -> bool {
    result_title.is_some_and(|title| normalize_title(title) == normalize_title(search_title))
}

/// `TitleMatch.title_derivative_penalty/2`.
#[expect(
    clippy::cast_precision_loss,
    reason = "title character counts fit in f64 without precision loss"
)]
fn title_derivative_penalty(result_title: Option<&str>, search_title: &str) -> f64 {
    let Some(result_title) = result_title else {
        return 0.0;
    };
    let norm_result = result_title.to_lowercase();
    let norm_result = norm_result.trim();
    let norm_search = search_title.to_lowercase();
    let norm_search = norm_search.trim();
    if norm_result != norm_search && norm_result.contains(norm_search) {
        let search_len = norm_search.chars().count();
        let result_len = norm_result.chars().count();
        if result_len == 0 {
            return 0.0;
        }
        let extra_ratio = (result_len - search_len) as f64 / result_len as f64;
        -extra_ratio * 0.15
    } else {
        0.0
    }
}

/// `TitleMatch.year_matches?/2`. An item without a year counts a result that
/// has one, while a result without a year never matches.
fn year_matches(result_year: Option<i32>, media_year: Option<i32>) -> bool {
    match (result_year, media_year) {
        (Some(r), Some(m)) => (r - m).abs() <= 1,
        (Some(_), None) => true,
        _ => false,
    }
}

/// `TitleMatch.calculate_title_match_score/2`.
pub fn calculate_title_match_score(
    result: &SearchResult,
    item_title: &str,
    item_year: Option<i32>,
) -> f64 {
    let base_score = 0.5;
    let title_sim = title_similarity(result.title.as_deref(), item_title);
    let result_title = result.title.as_deref();
    let score = base_score
        + title_sim * 0.25
        + if year_matches(result.year, item_year) {
            0.15
        } else {
            0.0
        }
        + if exact_title_match(result_title, item_title) {
            0.15
        } else {
            0.0
        }
        + title_derivative_penalty(result_title, item_title);
    score.min(1.0)
}

/// The highest-scoring result, keeping the first on a tie
/// (`Enum.max_by/2`). `None` for an empty result list.
pub fn select_best_match<'a>(
    results: &'a [SearchResult],
    item_title: &str,
    item_year: Option<i32>,
) -> Option<(&'a SearchResult, f64)> {
    let mut best: Option<(&SearchResult, f64)> = None;
    for result in results {
        let score = calculate_title_match_score(result, item_title, item_year);
        if best
            .as_ref()
            .is_none_or(|(_, best_score)| score > *best_score)
        {
            best = Some((result, score));
        }
    }
    best
}

/// `TitleMatch.do_recover_provider_id_by_title/3` up to selecting the best
/// match: searches the provider by title (TVDB for TV shows, TMDB for movies),
/// retrying without the year when a year-qualified search found nothing.
///
/// Returns the parsed provider id and its provider when the best match scores
/// at least 0.5; otherwise `None` (Elixir's `:no_matches_found`,
/// `:no_confident_match` or `:invalid_provider_id` all leave the item as it
/// was).
pub async fn recover_provider_id_by_title(
    metadata: &Metadata,
    title: &str,
    year: Option<i32>,
    media_type: MediaKind,
) -> Result<Option<(i64, Provider)>, MetadataError> {
    let mut opts = SearchOptions {
        media_type: Some(media_type),
        year,
        ..SearchOptions::default()
    };
    let mut results = metadata.search_uncached(title, &opts).await?;
    if results.is_empty() && year.is_some() {
        opts.year = None;
        results = metadata.search_uncached(title, &opts).await?;
    }
    let Some((best, score)) = select_best_match(&results, title, year) else {
        return Ok(None);
    };
    if score < 0.5 {
        return Ok(None);
    }
    let Ok(provider_id) = best.provider_id.parse::<i64>() else {
        return Ok(None);
    };
    Ok(Some((provider_id, best.provider)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;

    fn hit(title: &str, year: Option<i32>, id: &str) -> SearchResult {
        SearchResult {
            provider_id: id.to_owned(),
            provider: Provider::Tvdb,
            media_type: MediaKind::TvShow,
            title: Some(title.to_owned()),
            name: Some(title.to_owned()),
            original_title: None,
            original_name: None,
            year,
            release_date: None,
            first_air_date: None,
            poster_path: None,
            backdrop_path: None,
            id: None,
            imdb_id: None,
            overview: None,
            popularity: None,
            vote_average: None,
            vote_count: None,
            original_language: None,
            content_rating: None,
            genre_ids: Vec::new(),
            origin_country: Vec::new(),
        }
    }

    #[test]
    fn scores_a_title_and_year_match_like_elixir() {
        let exact = hit("Breaking Bad", Some(2008), "81189");
        // 0.5 + 0.25 + 0.15 + 0.15, capped at 1.0.
        assert!(
            (calculate_title_match_score(&exact, "Breaking Bad", Some(2008)) - 1.0).abs() < 1e-9
        );
        // A title that contains the search title takes the derivative penalty.
        let longer = hit("Breaking Bad Extra", Some(2008), "1");
        let score = calculate_title_match_score(&longer, "Breaking Bad", Some(2008));
        assert!(score < 1.0, "{score}");
        assert!(score >= 0.5, "{score}");
        // A missing item year still counts a result year.
        assert!(year_matches(Some(2008), None));
        assert!(!year_matches(None, None));
        assert!(!year_matches(Some(2008), Some(2011)));
    }

    #[test]
    fn select_best_keeps_the_first_on_a_tie() {
        let results = vec![
            hit("Breaking Bad", Some(2008), "first"),
            hit("Breaking Bad", Some(2008), "second"),
        ];
        let (best, score) = select_best_match(&results, "Breaking Bad", Some(2008)).unwrap();
        assert_eq!(best.provider_id, "first");
        assert!((score - 1.0).abs() < 1e-9);
        assert!(select_best_match(&[], "Anything", None).is_none());
    }
}
