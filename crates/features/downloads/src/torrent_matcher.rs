//! `Mydia.Downloads.TorrentMatcher`: matches a parsed release against the
//! library's movies and TV shows by external id, then by title similarity with
//! a title coverage gate and `TargetContext` binding refinement.

#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]
#![allow(
    clippy::similar_names,
    clippy::too_many_lines,
    reason = "faithful port of TorrentMatcher's scoring and reason builders"
)]

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use mydia_library::Library;
use mydia_library::match_candidates::{MatchCandidate, MatchEpisode};
use mydia_release_parser::text::title_token_coverage;
use mydia_release_parser::{
    ExternalIds, ExternalProvider, MediaType, ParseOptions, ParsedFileInfo, TargetContext,
};
use regex::{Regex, RegexBuilder};
use uuid::Uuid;

const BINDING_SHORTLIST_K: usize = 5;
const BINDING_LOW_CONFIDENCE: f64 = 0.5;
const BINDING_WIDENED_MAX: usize = 25;
const SUGGESTION_FLOOR: f64 = 0.3;
const BINDING_TIEBREAK_WEIGHT: f64 = 0.05;
const TITLE_COVERAGE_FLOOR: f64 = 0.75;
const ALTERNATIVE_TITLE_PENALTY: f64 = 0.05;
const EXACT_ALTERNATIVE_CONFIDENCE: f64 = 0.99;

static ARTICLE_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"\b(the|a|an)\b")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static SEQUEL_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\b(ii|iii|iv|v|vi|vii|viii|ix|x)\b",
        r"\b(part|chapter|episode|volume)\s*\d+\b",
        r"\b\d{1,2}\b",
        r"\b(reloaded|revolutions|returns|resurrection|rises|begins|origins)\b",
        r"\b(revenge|redemption|reckoning|reborn|awakening|legacy)\b",
        r"\b(quest|journey|chronicles|saga)\b",
    ]
    .into_iter()
    .map(|pattern| Regex::new(pattern).expect("static pattern"))
    .collect()
});

/// Why `find_match` found no confident match (`{:error, reason}`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MatchError {
    #[error("no_match_found")]
    NoMatchFound,
    #[error("episode_not_found")]
    EpisodeNotFound,
    #[error("{0}")]
    Library(String),
}

/// The best match for a release (`TorrentMatchResult`).
#[derive(Debug, Clone)]
pub struct TorrentMatch {
    pub media_item: MatchCandidate,
    pub episode: Option<MatchEpisode>,
    pub confidence: f64,
    pub match_reason: String,
}

/// One of the top library candidates for a release
/// (`TorrentMatcher.find_top_candidates_in/3`'s suggestion map).
#[derive(Debug, Clone, PartialEq)]
pub struct CandidateSuggestion {
    pub media_item_id: Uuid,
    pub title: String,
    pub confidence: f64,
    pub match_reason: String,
}

/// `TorrentMatcher.find_match/2` options.
#[derive(Debug, Clone, Copy)]
pub struct MatchOptions {
    pub confidence_threshold: f64,
    pub monitored_only: bool,
    pub require_id_match: bool,
}

impl Default for MatchOptions {
    fn default() -> Self {
        Self {
            confidence_threshold: 0.8,
            monitored_only: true,
            require_id_match: false,
        }
    }
}

/// Library candidates loaded once (`CandidatePool`).
#[derive(Debug, Clone, Default)]
pub struct CandidatePool {
    pub movies: Vec<MatchCandidate>,
    pub tv_shows: Vec<MatchCandidate>,
}

impl CandidatePool {
    /// Load every movie and TV show in one query each.
    pub async fn load(library: &Library, monitored_only: bool) -> Result<Self, MatchError> {
        Ok(Self {
            movies: library
                .match_candidates("movie", monitored_only)
                .await
                .map_err(|error| MatchError::Library(error.to_string()))?,
            tv_shows: library
                .match_candidates("tv_show", monitored_only)
                .await
                .map_err(|error| MatchError::Library(error.to_string()))?,
        })
    }
}

/// `TorrentMatcher.find_match/2` against the database: finds the best library
/// item for a parsed release.
pub async fn find_match(
    library: &Library,
    info: &ParsedFileInfo,
    opts: &MatchOptions,
) -> Result<TorrentMatch, MatchError> {
    let pool = CandidatePool::load(library, opts.monitored_only).await?;
    find_match_in(&pool, info, opts)
}

/// `TorrentMatcher.find_match/2` against a pre-loaded candidate pool.
pub fn find_match_in(
    pool: &CandidatePool,
    info: &ParsedFileInfo,
    opts: &MatchOptions,
) -> Result<TorrentMatch, MatchError> {
    match info_kind(info) {
        InfoKind::Movie => find_movie_match(&pool.movies, info, opts),
        InfoKind::Tv => find_tv_match(&pool.tv_shows, info, opts),
        InfoKind::TvSeason => find_tv_season_match(&pool.tv_shows, info, opts),
        InfoKind::Unknown => Err(MatchError::NoMatchFound),
    }
}

/// `TorrentMatcher.find_top_candidates_in/3`: the highest-scoring library
/// candidates for a release, without a confidence threshold. Unknown-type
/// releases score both pools by title similarity.
#[must_use]
pub fn find_top_candidates_in(
    pool: &CandidatePool,
    info: &ParsedFileInfo,
    max_results: usize,
) -> Vec<CandidateSuggestion> {
    let scored: Vec<(&MatchCandidate, f64)> = match info_kind(info) {
        InfoKind::Movie => pool
            .movies
            .iter()
            .map(|movie| (movie, calculate_movie_confidence(movie, info)))
            .collect(),
        InfoKind::Tv | InfoKind::TvSeason => pool
            .tv_shows
            .iter()
            .map(|show| (show, calculate_tv_show_confidence(show, info)))
            .collect(),
        InfoKind::Unknown => pool
            .movies
            .iter()
            .chain(pool.tv_shows.iter())
            .map(|item| (item, calculate_tv_show_confidence(item, info)))
            .collect(),
    };
    let mut suggestions: Vec<CandidateSuggestion> = scored
        .into_iter()
        .map(|(item, confidence)| CandidateSuggestion {
            media_item_id: item.id,
            title: item.title.clone(),
            confidence: (confidence * 1000.0).round() / 1000.0,
            match_reason: format!("Title similarity: {:.1}%", confidence * 100.0),
        })
        .filter(|suggestion| suggestion.confidence > SUGGESTION_FLOOR)
        .collect();
    suggestions.sort_by(|a, b| {
        b.confidence
            .partial_cmp(&a.confidence)
            .unwrap_or(Ordering::Equal)
    });
    suggestions.truncate(max_results);
    suggestions
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InfoKind {
    Movie,
    Tv,
    TvSeason,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchSide {
    Movie,
    Tv,
    TvSeason,
}

fn info_kind(info: &ParsedFileInfo) -> InfoKind {
    match info.r#type {
        MediaType::Movie => InfoKind::Movie,
        MediaType::TvShow => {
            if info
                .episodes
                .as_ref()
                .is_some_and(|episodes| !episodes.is_empty())
            {
                InfoKind::Tv
            } else {
                InfoKind::TvSeason
            }
        }
        MediaType::Unknown => InfoKind::Unknown,
    }
}

fn find_movie_match(
    movies: &[MatchCandidate],
    info: &ParsedFileInfo,
    opts: &MatchOptions,
) -> Result<TorrentMatch, MatchError> {
    if let Some((movie, confidence, reason)) = try_id_based_match(info, movies, MatchSide::Movie) {
        return Ok(TorrentMatch {
            media_item: movie,
            episode: None,
            confidence,
            match_reason: reason,
        });
    }
    if opts.require_id_match {
        tracing::debug!(
            title = ?info.title,
            year = ?info.year,
            "ID-based match required but not available"
        );
        return Err(MatchError::NoMatchFound);
    }
    find_movie_match_by_title(movies, info, opts.confidence_threshold)
}

fn find_movie_match_by_title(
    movies: &[MatchCandidate],
    info: &ParsedFileInfo,
    threshold: f64,
) -> Result<TorrentMatch, MatchError> {
    let scored: Vec<(&MatchCandidate, f64)> = movies
        .iter()
        .filter(|movie| title_covered(movie, info))
        .map(|movie| (movie, calculate_movie_confidence(movie, info)))
        .collect();
    let mut matches: Vec<(&MatchCandidate, f64, f64)> =
        refine_scores_with_binding(scored, info, threshold)
            .into_iter()
            .filter(|(_, confidence, _)| *confidence >= threshold)
            .collect();
    matches.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(Ordering::Equal));
    match matches.first() {
        Some((movie, confidence, _)) => Ok(TorrentMatch {
            media_item: (*movie).clone(),
            episode: None,
            confidence: *confidence,
            match_reason: build_movie_match_reason(movie, info, *confidence),
        }),
        None => Err(MatchError::NoMatchFound),
    }
}

fn calculate_movie_confidence(movie: &MatchCandidate, info: &ParsedFileInfo) -> f64 {
    let variants = get_title_variants(movie);
    let release_normalized = normalize_string_opt(info.title.as_deref());
    let mut best: Option<(String, f64, bool)> = None;
    for (title, is_alternative) in variants {
        let similarity = string_similarity(&normalize_string(&title), &release_normalized);
        if best
            .as_ref()
            .is_none_or(|(_, best_similarity, _)| similarity > *best_similarity)
        {
            best = Some((title, similarity, is_alternative));
        }
    }
    let (best_title, title_similarity, is_alternative) =
        best.unwrap_or_else(|| (movie.title.clone(), 0.0, false));

    let alt_title_penalty = if is_alternative {
        -ALTERNATIVE_TITLE_PENALTY
    } else {
        0.0
    };
    let word_boundary_penalty =
        if word_boundary_substring(Some(best_title.as_str()), info.title.as_deref()) {
            -0.5
        } else {
            0.0
        };
    let sequel_penalty = if has_sequel_marker(Some(best_title.as_str()))
        == has_sequel_marker(info.title.as_deref())
    {
        0.0
    } else if title_similarity > 0.7 {
        -0.4
    } else {
        0.0
    };

    let year_diff = match (movie.year, info.year) {
        (Some(movie_year), Some(release_year)) => Some((movie_year - release_year).abs()),
        _ => None,
    };
    let year_match = if movie.year == info.year {
        0.3
    } else if let Some(diff) = year_diff {
        if diff <= 1 { 0.15 } else { -0.5 }
    } else {
        -0.1
    };

    let confidence = title_similarity * 0.7
        + year_match
        + sequel_penalty
        + word_boundary_penalty
        + alt_title_penalty;
    confidence.clamp(0.0, 1.0)
}

fn build_movie_match_reason(
    movie: &MatchCandidate,
    info: &ParsedFileInfo,
    confidence: f64,
) -> String {
    format!(
        "Matched '{}' ({}) to '{}' ({}) with {}% confidence",
        info.title.as_deref().unwrap_or(""),
        format_value(info.year),
        movie.title,
        format_value(movie.year),
        percentage(confidence)
    )
}

fn find_tv_match(
    tv_shows: &[MatchCandidate],
    info: &ParsedFileInfo,
    opts: &MatchOptions,
) -> Result<TorrentMatch, MatchError> {
    if let Some((show, confidence, _reason)) = try_id_based_match(info, tv_shows, MatchSide::Tv) {
        return match find_episode(&show, info) {
            Some(episode) => {
                let reason = build_tv_match_reason_with_id(&show, &episode, info, confidence);
                Ok(TorrentMatch {
                    media_item: show,
                    episode: Some(episode),
                    confidence,
                    match_reason: reason,
                })
            }
            None => Err(MatchError::EpisodeNotFound),
        };
    }
    if opts.require_id_match {
        tracing::debug!(
            title = ?info.title,
            season = ?info.season,
            episode = ?info.primary_episode(),
            "ID-based match required but not available"
        );
        return Err(MatchError::NoMatchFound);
    }
    find_tv_match_by_title(tv_shows, info, opts.confidence_threshold)
}

fn find_tv_match_by_title(
    tv_shows: &[MatchCandidate],
    info: &ParsedFileInfo,
    threshold: f64,
) -> Result<TorrentMatch, MatchError> {
    let scored: Vec<(&MatchCandidate, f64)> = tv_shows
        .iter()
        .filter(|show| title_covered(show, info))
        .map(|show| (show, calculate_tv_show_confidence(show, info)))
        .collect();
    let mut matches: Vec<(&MatchCandidate, f64, f64)> =
        refine_scores_with_binding(scored, info, threshold)
            .into_iter()
            .filter(|(_, confidence, _)| *confidence >= threshold)
            .collect();
    match best_show(&mut matches, info) {
        Some((show, confidence, _)) => match find_episode(show, info) {
            Some(episode) => Ok(TorrentMatch {
                media_item: (*show).clone(),
                episode: Some(episode.clone()),
                confidence: *confidence,
                match_reason: build_tv_match_reason(show, &episode, info, *confidence),
            }),
            None => Err(MatchError::EpisodeNotFound),
        },
        None => Err(MatchError::NoMatchFound),
    }
}

/// The highest-ranked show, the plain confidence deciding what the binding
/// bonus levels. None when only alternative titles name the release and two
/// shows share the best one: it does not say which show it is.
fn best_show<'m, 'c>(
    matches: &'m mut [(&'c MatchCandidate, f64, f64)],
    info: &ParsedFileInfo,
) -> Option<&'m (&'c MatchCandidate, f64, f64)> {
    let rank = |a: &(&MatchCandidate, f64, f64), b: &(&MatchCandidate, f64, f64)| {
        b.2.partial_cmp(&a.2)
            .unwrap_or(Ordering::Equal)
            .then(b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal))
    };
    matches.sort_by(rank);
    let best = matches.first()?;
    let shared = matches
        .get(1)
        .is_some_and(|next| rank(best, next) == Ordering::Equal);
    if shared && own_title_similarity(best.0, info) < best.1 {
        tracing::info!(
            title = ?info.title,
            "Several shows share this alternative title; not matching"
        );
        return None;
    }
    Some(best)
}

fn own_title_similarity(show: &MatchCandidate, info: &ParsedFileInfo) -> f64 {
    string_similarity(
        &normalize_string(&show.title),
        &normalize_string_opt(info.title.as_deref()),
    )
}

/// The best title similarity over the show's titles. An alternative title
/// that is the release's exactly ranks just under the show's own title; a
/// merely similar one takes the movies' penalty.
fn calculate_tv_show_confidence(show: &MatchCandidate, info: &ParsedFileInfo) -> f64 {
    let release = normalize_string_opt(info.title.as_deref());
    let own = own_title_similarity(show, info);
    if release.is_empty() {
        return own;
    }
    get_title_variants(show)
        .iter()
        .map(|(title, _)| normalize_string(title))
        // A title in another script normalizes to nothing, or to a stray
        // digit or letter.
        .filter(|title| !title.is_empty())
        .map(|title| {
            if title == release {
                EXACT_ALTERNATIVE_CONFIDENCE
            } else {
                string_similarity(&title, &release) - ALTERNATIVE_TITLE_PENALTY
            }
        })
        .fold(own, f64::max)
}

fn find_episode(show: &MatchCandidate, info: &ParsedFileInfo) -> Option<MatchEpisode> {
    let season = info.season?;
    let episode = info.primary_episode()?;
    show.episodes
        .iter()
        .find(|candidate| candidate.season_number == season && candidate.episode_number == episode)
        .cloned()
}

fn build_tv_match_reason(
    show: &MatchCandidate,
    episode: &MatchEpisode,
    info: &ParsedFileInfo,
    confidence: f64,
) -> String {
    format!(
        "Matched '{}' S{}E{} to '{}' S{}E{} with {}% confidence",
        info.title.as_deref().unwrap_or(""),
        format_value(info.season),
        format_value(info.primary_episode()),
        show.title,
        episode.season_number,
        episode.episode_number,
        percentage(confidence)
    )
}

fn find_tv_season_match(
    tv_shows: &[MatchCandidate],
    info: &ParsedFileInfo,
    opts: &MatchOptions,
) -> Result<TorrentMatch, MatchError> {
    if let Some((show, confidence, reason)) =
        try_id_based_match(info, tv_shows, MatchSide::TvSeason)
    {
        return Ok(TorrentMatch {
            media_item: show,
            episode: None,
            confidence,
            match_reason: reason,
        });
    }
    if opts.require_id_match {
        tracing::debug!(
            title = ?info.title,
            season = ?info.season,
            "ID-based match required but not available"
        );
        return Err(MatchError::NoMatchFound);
    }
    find_tv_season_match_by_title(tv_shows, info, opts.confidence_threshold)
}

fn find_tv_season_match_by_title(
    tv_shows: &[MatchCandidate],
    info: &ParsedFileInfo,
    threshold: f64,
) -> Result<TorrentMatch, MatchError> {
    let scored: Vec<(&MatchCandidate, f64)> = tv_shows
        .iter()
        .filter(|show| title_covered(show, info))
        .map(|show| (show, calculate_tv_show_confidence(show, info)))
        .collect();
    let mut matches: Vec<(&MatchCandidate, f64, f64)> =
        refine_scores_with_binding(scored, info, threshold)
            .into_iter()
            .filter(|(_, confidence, _)| *confidence >= threshold)
            .collect();
    match best_show(&mut matches, info) {
        Some((show, confidence, _)) => Ok(TorrentMatch {
            media_item: (*show).clone(),
            episode: None,
            confidence: *confidence,
            match_reason: build_tv_season_match_reason(show, info, *confidence),
        }),
        None => Err(MatchError::NoMatchFound),
    }
}

fn build_tv_season_match_reason(
    show: &MatchCandidate,
    info: &ParsedFileInfo,
    confidence: f64,
) -> String {
    if info.season.is_none() {
        return format!(
            "Matched series pack '{}' to '{}' with {}% confidence",
            info.title.as_deref().unwrap_or(""),
            show.title,
            percentage(confidence)
        );
    }
    format!(
        "Matched season pack '{}' S{} to '{}' with {}% confidence",
        info.title.as_deref().unwrap_or(""),
        format_value(info.season),
        show.title,
        percentage(confidence)
    )
}

fn build_tv_match_reason_with_id(
    show: &MatchCandidate,
    episode: &MatchEpisode,
    info: &ParsedFileInfo,
    confidence: f64,
) -> String {
    format!(
        "ID-matched '{}' S{}E{} to '{}' S{}E{} with {}% confidence (TMDB/IMDB ID match)",
        info.title.as_deref().unwrap_or(""),
        format_value(info.season),
        format_value(info.primary_episode()),
        show.title,
        episode.season_number,
        episode.episode_number,
        percentage(confidence)
    )
}

fn try_id_based_match(
    info: &ParsedFileInfo,
    library_items: &[MatchCandidate],
    media_type: MatchSide,
) -> Option<(MatchCandidate, f64, String)> {
    let (tvdb_id, tmdb_id, imdb_id) = info_ids(info);
    if let Some(tvdb) = tvdb_id.filter(|id| *id > 0) {
        if let Some(item) = library_items
            .iter()
            .find(|item| item.tvdb_id.map(i64::from) == Some(tvdb))
        {
            let reason = build_id_match_reason(item, info, &format!("TVDB ID {tvdb}"), media_type);
            tracing::info!(tvdb, title = %item.title, "Matched via TVDB ID");
            return Some((item.clone(), 0.98, reason));
        }
        tracing::info!(
            tvdb,
            title = ?info.title,
            "TVDB ID from torrent not found in library"
        );
        return try_tmdb_or_imdb(info, library_items, media_type, tmdb_id, imdb_id.as_deref());
    }
    if let Some(tmdb) = tmdb_id.filter(|id| *id > 0) {
        return try_tmdb_or_imdb(
            info,
            library_items,
            media_type,
            Some(tmdb),
            imdb_id.as_deref(),
        );
    }
    if let Some(imdb) = imdb_id.filter(|id| !id.is_empty()) {
        return try_tmdb_or_imdb(info, library_items, media_type, None, Some(&imdb));
    }
    None
}

fn try_tmdb_or_imdb(
    info: &ParsedFileInfo,
    library_items: &[MatchCandidate],
    media_type: MatchSide,
    tmdb_id: Option<i64>,
    imdb_id: Option<&str>,
) -> Option<(MatchCandidate, f64, String)> {
    if let Some(tmdb) = tmdb_id.filter(|id| *id > 0) {
        if let Some(item) = library_items
            .iter()
            .find(|item| item.tmdb_id.map(i64::from) == Some(tmdb))
        {
            let reason = build_id_match_reason(item, info, &format!("TMDB ID {tmdb}"), media_type);
            tracing::info!(tmdb, title = %item.title, "Matched via TMDB ID");
            return Some((item.clone(), 0.98, reason));
        }
        tracing::info!(
            tmdb,
            title = ?info.title,
            "TMDB ID from torrent not found in library"
        );
        return imdb_id
            .filter(|id| !id.is_empty())
            .and_then(|imdb| try_imdb_match(info, library_items, media_type, imdb));
    }
    if let Some(imdb) = imdb_id.filter(|id| !id.is_empty()) {
        return try_imdb_match(info, library_items, media_type, imdb);
    }
    None
}

fn try_imdb_match(
    info: &ParsedFileInfo,
    library_items: &[MatchCandidate],
    media_type: MatchSide,
    imdb_id: &str,
) -> Option<(MatchCandidate, f64, String)> {
    if let Some(item) = library_items
        .iter()
        .find(|item| item.imdb_id.as_deref() == Some(imdb_id))
    {
        let reason = build_id_match_reason(item, info, &format!("IMDB ID {imdb_id}"), media_type);
        tracing::info!(imdb_id, title = %item.title, "Matched via IMDB ID");
        Some((item.clone(), 0.98, reason))
    } else {
        tracing::info!(
            imdb_id,
            title = ?info.title,
            "IMDB ID from torrent not found in library"
        );
        None
    }
}

fn build_id_match_reason(
    item: &MatchCandidate,
    info: &ParsedFileInfo,
    id_info: &str,
    media_type: MatchSide,
) -> String {
    let title = info.title.as_deref().unwrap_or("");
    match media_type {
        MatchSide::Movie => format!(
            "ID-matched '{}' ({}) to '{}' ({}) via {} with 98.0% confidence",
            title,
            format_value(info.year),
            item.title,
            format_value(item.year),
            id_info
        ),
        MatchSide::Tv => format!(
            "ID-matched '{}' S{}E{} to '{}' via {} with 98.0% confidence",
            title,
            format_value(info.season),
            format_value(info.primary_episode()),
            item.title,
            id_info
        ),
        MatchSide::TvSeason => format!(
            "ID-matched season pack '{}' S{} to '{}' via {} with 98.0% confidence",
            title,
            format_value(info.season),
            item.title,
            id_info
        ),
    }
}

fn info_ids(info: &ParsedFileInfo) -> (Option<i64>, Option<i64>, Option<String>) {
    match (info.external_provider, info.external_id.as_deref()) {
        (Some(ExternalProvider::Tvdb), Some(id)) => (parse_id(id), None, None),
        (Some(ExternalProvider::Tmdb), Some(id)) => (None, parse_id(id), None),
        (Some(ExternalProvider::Imdb), Some(id)) if !id.is_empty() => {
            (None, None, Some(id.to_owned()))
        }
        _ => (None, None, None),
    }
}

fn parse_id(id: &str) -> Option<i64> {
    if id.is_empty() {
        return None;
    }
    id.parse::<i64>().ok()
}

fn title_covered(item: &MatchCandidate, info: &ParsedFileInfo) -> bool {
    let Some(release_title) = info.title.as_deref().filter(|title| !title.is_empty()) else {
        return true;
    };
    get_title_variants(item)
        .iter()
        .any(|(title, _)| title_token_coverage(title, release_title) >= TITLE_COVERAGE_FLOOR)
}

fn get_title_variants(item: &MatchCandidate) -> Vec<(String, bool)> {
    let mut variants: Vec<(String, bool)> = vec![(item.title.clone(), false)];
    if let Some(original) = &item.original_title
        && original != &item.title
    {
        variants.push((original.clone(), false));
    }
    for alternative in &item.alternative_titles {
        variants.push((alternative.clone(), true));
    }
    let mut seen = HashSet::new();
    variants
        .into_iter()
        .filter(|(title, _)| seen.insert(normalize_string(title)))
        .collect()
}

fn refine_scores_with_binding<'a>(
    scored: Vec<(&'a MatchCandidate, f64)>,
    info: &ParsedFileInfo,
    threshold: f64,
) -> Vec<(&'a MatchCandidate, f64, f64)> {
    let release_name = info.original_filename.as_str();
    if release_name.is_empty() {
        return scored
            .into_iter()
            .map(|(item, base)| (item, base, base))
            .collect();
    }
    let mut sorted = scored.clone();
    sorted.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
    let best = sorted.first().map_or(0.0, |(_, base)| *base);
    let limit = if best < BINDING_LOW_CONFIDENCE {
        BINDING_WIDENED_MAX
    } else {
        BINDING_SHORTLIST_K
    };
    let mut refined: HashMap<Uuid, (f64, f64)> = HashMap::new();
    for (item, base) in sorted.iter().take(limit) {
        refined.insert(
            item.id,
            refine_with_binding(item, release_name, *base, threshold),
        );
    }
    scored
        .into_iter()
        .map(|(item, base)| match refined.get(&item.id) {
            Some(&(confidence, sort_score)) => (item, confidence, sort_score),
            None => (item, base, base),
        })
        .collect()
}

fn refine_with_binding(
    item: &MatchCandidate,
    release_name: &str,
    base: f64,
    threshold: f64,
) -> (f64, f64) {
    let target = target_context(item);
    let options = ParseOptions {
        standardize: false,
        target: Some(&target),
    };
    let bound = mydia_release_parser::parse_with_options(release_name, &options);
    let flags = bound.engine_flags.unwrap_or_default();
    if flags.binding_suspect || flags.parsed_title_unbound.is_some() {
        let demoted = base.min(SUGGESTION_FLOOR);
        (demoted, demoted)
    } else if base >= threshold {
        let binding = bound
            .field_confidence
            .as_ref()
            .and_then(|confidence| confidence.get("binding"))
            .copied()
            .unwrap_or(0.0);
        (base, (base + binding * BINDING_TIEBREAK_WEIGHT).min(1.0))
    } else {
        (base, base)
    }
}

fn target_context(item: &MatchCandidate) -> TargetContext {
    let mut known_seasons: Vec<i32> = item
        .episodes
        .iter()
        .map(|episode| episode.season_number)
        .collect();
    known_seasons.sort_unstable();
    known_seasons.dedup();
    let media_type = if item.kind == "movie" {
        MediaType::Movie
    } else {
        MediaType::TvShow
    };
    TargetContext {
        media_type,
        title: item.title.clone(),
        year: item.year,
        alt_titles: TargetContext::alt_titles(
            &item.title,
            item.original_title.as_deref(),
            &item.alternative_titles,
        ),
        known_seasons,
        external_ids: ExternalIds {
            tmdb: item.tmdb_id.map(i64::from),
            tvdb: item.tvdb_id.map(i64::from),
            imdb: item.imdb_id.clone(),
        },
    }
}

fn has_sequel_marker(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return false;
    };
    let normalized = value.to_lowercase();
    SEQUEL_PATTERNS
        .iter()
        .any(|pattern| pattern.is_match(&normalized))
}

fn word_boundary_substring(first: Option<&str>, second: Option<&str>) -> bool {
    let first = normalize_string_opt(first);
    let second = normalize_string_opt(second);
    if first == second {
        return false;
    }
    is_plural_of(&first, &second) || is_plural_of(&second, &first)
}

fn is_plural_of(long: &str, short: &str) -> bool {
    let mut chars: Vec<char> = long.chars().collect();
    if chars.last() != Some(&'s') {
        return false;
    }
    chars.pop();
    let stem: String = chars.into_iter().collect();
    stem == short && word_count(long) <= 2 && word_count(short) <= 2
}

fn word_count(value: &str) -> usize {
    value.split_whitespace().count()
}

fn normalize_string(value: &str) -> String {
    normalize_string_opt(Some(value))
}

fn normalize_string_opt(value: Option<&str>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    let lowered = value.to_lowercase();
    let unicode = normalize_unicode(&lowered);
    let without_articles = ARTICLE_WORD_RE.replace_all(&unicode, "");
    let mut out = String::with_capacity(without_articles.len());
    let mut pending_space = false;
    for ch in without_articles.chars() {
        if ch.is_ascii_whitespace() {
            pending_space = true;
        } else if ch.is_ascii_alphanumeric() || ch == '_' {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch);
        }
    }
    out
}

fn normalize_unicode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            'ä' => out.push_str("ae"),
            'ö' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'ß' => out.push_str("ss"),
            'à' | 'á' | 'â' | 'ã' | 'å' => out.push('a'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'ò' | 'ó' | 'ô' | 'õ' => out.push('o'),
            'ù' | 'ú' | 'û' => out.push('u'),
            'ý' | 'ÿ' => out.push('y'),
            'ñ' => out.push('n'),
            'ç' => out.push('c'),
            _ => out.push(ch),
        }
    }
    out
}

fn string_similarity(first: &str, second: &str) -> f64 {
    jaro_winkler_distance(first, second)
}

fn jaro_winkler_distance(first: &str, second: &str) -> f64 {
    if first == second {
        return 1.0;
    }
    if first.is_empty() || second.is_empty() {
        return 0.0;
    }
    let jaro = jaro_similarity(first, second);
    let prefix_length = common_prefix_length(first, second, 4);
    jaro + prefix_length as f64 * 0.1 * (1.0 - jaro)
}

fn jaro_similarity(first: &str, second: &str) -> f64 {
    let chars1: Vec<char> = first.chars().collect();
    let chars2: Vec<char> = second.chars().collect();
    let len1 = chars1.len();
    let len2 = chars2.len();
    let match_distance = (len1.max(len2) / 2).saturating_sub(1);
    let mut matches1 = vec![false; len1];
    let mut matches2 = vec![false; len2];
    for (i, char1) in chars1.iter().enumerate() {
        let start = i.saturating_sub(match_distance);
        let stop = (i + match_distance + 1).min(len2);
        if start >= stop {
            continue;
        }
        if let Some(j) = (start..stop).find(|j| !matches2[*j] && chars2[*j] == *char1) {
            matches1[i] = true;
            matches2[j] = true;
        }
    }
    let match_count = matches1.iter().filter(|matched| **matched).count();
    if match_count == 0 {
        return 0.0;
    }
    let matched1: Vec<char> = chars1
        .iter()
        .zip(&matches1)
        .filter(|(_, matched)| **matched)
        .map(|(ch, _)| *ch)
        .collect();
    let matched2: Vec<char> = chars2
        .iter()
        .zip(&matches2)
        .filter(|(_, matched)| **matched)
        .map(|(ch, _)| *ch)
        .collect();
    let transpositions = matched1
        .iter()
        .zip(&matched2)
        .filter(|(first, second)| first != second)
        .count()
        / 2;
    let m = match_count as f64;
    (m / len1 as f64 + m / len2 as f64 + (match_count - transpositions) as f64 / m) / 3.0
}

fn common_prefix_length(first: &str, second: &str, max_length: usize) -> usize {
    first
        .chars()
        .zip(second.chars())
        .take(max_length)
        .take_while(|(a, b)| a == b)
        .count()
}

fn format_value<T: std::fmt::Display>(value: Option<T>) -> String {
    value.map_or_else(String::new, |value| value.to_string())
}

fn percentage(confidence: f64) -> String {
    format!("{:.1}", confidence * 100.0)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::float_cmp,
        clippy::unwrap_used,
        reason = "test: exact fixture values and failures must fail the test"
    )]

    use super::*;
    use crate::release_intake::parse_release;

    fn movie(
        id: Uuid,
        title: &str,
        year: Option<i32>,
        original_title: Option<&str>,
        alternative_titles: &[&str],
        tmdb_id: Option<i32>,
    ) -> MatchCandidate {
        MatchCandidate {
            id,
            kind: "movie".to_owned(),
            title: title.to_owned(),
            original_title: original_title.map(str::to_owned),
            alternative_titles: alternative_titles.iter().map(|t| (*t).to_owned()).collect(),
            year,
            tmdb_id,
            tvdb_id: None,
            imdb_id: None,
            episodes: Vec::new(),
        }
    }

    fn show(id: Uuid, title: &str, episodes: Vec<MatchEpisode>) -> MatchCandidate {
        MatchCandidate {
            id,
            kind: "tv_show".to_owned(),
            title: title.to_owned(),
            original_title: None,
            alternative_titles: Vec::new(),
            year: None,
            tmdb_id: None,
            tvdb_id: None,
            imdb_id: None,
            episodes,
        }
    }

    fn episode(id: Uuid, show_id: Uuid, season: i32, number: i32) -> MatchEpisode {
        MatchEpisode {
            id,
            media_item_id: show_id,
            season_number: season,
            episode_number: number,
        }
    }

    fn opts() -> MatchOptions {
        MatchOptions::default()
    }

    #[test]
    fn matches_movie_by_title_and_year() {
        let matrix = movie(Uuid::new_v4(), "The Matrix", Some(1999), None, &[], None);
        let pool = CandidatePool {
            movies: vec![matrix.clone()],
            tv_shows: Vec::new(),
        };
        let info = parse_release("The.Matrix.1999.1080p.BluRay.x264-GROUP").unwrap();
        let found = find_match_in(&pool, &info, &opts()).unwrap();
        assert_eq!(found.media_item.id, matrix.id);
        assert!(found.confidence > 0.8);
        assert!(found.episode.is_none());
    }

    #[test]
    fn movie_year_off_by_one_scores_below_perfect() {
        let zephyr = movie(
            Uuid::new_v4(),
            "Zephyr Station",
            Some(2030),
            None,
            &[],
            None,
        );
        let pool = CandidatePool {
            movies: vec![zephyr.clone()],
            tv_shows: Vec::new(),
        };
        let info = parse_release("Zephyr.Station.2031.1080p.WEB-DL.x265").unwrap();
        let found = find_match_in(&pool, &info, &opts()).unwrap();
        assert_eq!(found.media_item.id, zephyr.id);
        assert!((found.confidence - 0.85).abs() < 0.001);
    }

    #[test]
    fn movie_sequel_and_coverage_gate_reject_wrong_titles() {
        let matrix = movie(Uuid::new_v4(), "The Matrix", Some(1999), None, &[], None);
        let nightglass = movie(Uuid::new_v4(), "Nightglass", Some(2029), None, &[], None);
        let pool = CandidatePool {
            movies: vec![matrix, nightglass],
            tv_shows: Vec::new(),
        };
        let reloaded = parse_release("The.Matrix.Reloaded.2003.1080p.BluRay").unwrap();
        assert_eq!(
            find_match_in(&pool, &reloaded, &opts()).unwrap_err(),
            MatchError::NoMatchFound
        );
        let near = parse_release("Nightglider.2029.1080p.WEB-DL.x265").unwrap();
        assert_eq!(
            find_match_in(&pool, &near, &opts()).unwrap_err(),
            MatchError::NoMatchFound
        );
    }

    #[test]
    fn alternative_title_matches_with_a_small_penalty() {
        let movie_item = movie(
            Uuid::new_v4(),
            "The Quiet Wards",
            Some(2028),
            Some("Los pabellones tranquilos"),
            &[],
            None,
        );
        let pool = CandidatePool {
            movies: vec![movie_item.clone()],
            tv_shows: Vec::new(),
        };
        let info = parse_release("Los.pabellones.tranquilos.2028.1080p").unwrap();
        let found = find_match_in(&pool, &info, &opts()).unwrap();
        assert_eq!(found.media_item.id, movie_item.id);
        assert!(found.confidence > 0.9);
    }

    #[test]
    fn id_match_wins_with_098_confidence() {
        let movie_item = movie(
            Uuid::new_v4(),
            "Different Title",
            Some(1999),
            None,
            &[],
            Some(603),
        );
        let pool = CandidatePool {
            movies: vec![movie_item.clone()],
            tv_shows: Vec::new(),
        };
        let mut info = parse_release("Completely.Other.1999.1080p").unwrap();
        info.external_id = Some("603".to_owned());
        info.external_provider = Some(ExternalProvider::Tmdb);
        let found = find_match_in(&pool, &info, &opts()).unwrap();
        assert_eq!(found.media_item.id, movie_item.id);
        assert_eq!(found.confidence, 0.98);
    }

    #[test]
    fn a_complete_series_matches_a_show_by_its_alternative_title() {
        let mut harbor = show(Uuid::new_v4(), "Glass Harbor Kai", Vec::new());
        harbor.alternative_titles = vec!["玻璃港".to_owned(), "Glass Harbor Z Kai".to_owned()];
        // Closer to the release than the show's own title, but not its name.
        let near = show(Uuid::new_v4(), "Glass Harbor Z", Vec::new());
        let film = movie(
            Uuid::new_v4(),
            "Glass Harbor Z Kai",
            Some(2024),
            None,
            &[],
            None,
        );
        let pool = CandidatePool {
            movies: vec![film],
            tv_shows: vec![near, harbor.clone()],
        };
        let info = parse_release("Glass Harbor Z Kai The Complete Series (2009–2015)").unwrap();
        let options = MatchOptions {
            confidence_threshold: 0.9,
            ..opts()
        };
        let found = find_match_in(&pool, &info, &options).unwrap();
        assert_eq!(found.media_item.id, harbor.id);
        assert!(found.episode.is_none());
        assert_eq!(found.confidence, EXACT_ALTERNATIVE_CONFIDENCE);
        assert_eq!(
            find_top_candidates_in(&pool, &info, 3)[0].media_item_id,
            harbor.id
        );
    }

    #[test]
    fn a_shows_own_title_outranks_the_same_alternative_title() {
        let mut alias = show(Uuid::new_v4(), "Harbor Nights", Vec::new());
        alias.alternative_titles = vec!["Glass Harbor".to_owned()];
        let own = show(Uuid::new_v4(), "Glass Harbor", Vec::new());
        let mut pool = CandidatePool {
            movies: Vec::new(),
            tv_shows: vec![alias.clone(), own.clone()],
        };
        let info = parse_release("Glass.Harbor.S01.1080p.WEB-DL").unwrap();
        let found = find_match_in(&pool, &info, &opts()).unwrap();
        assert_eq!(found.media_item.id, own.id);

        // Without it, one show with that alternative title is the match, and
        // two leave the choice to the user.
        pool.tv_shows.pop();
        let found = find_match_in(&pool, &info, &opts()).unwrap();
        assert_eq!(found.media_item.id, alias.id);
        let mut other = show(Uuid::new_v4(), "Copper Quay", Vec::new());
        other.alternative_titles = vec!["Glass Harbor".to_owned()];
        pool.tv_shows.push(other);
        assert_eq!(
            find_match_in(&pool, &info, &opts()).unwrap_err(),
            MatchError::NoMatchFound
        );
        assert_eq!(find_top_candidates_in(&pool, &info, 3).len(), 2);
    }

    #[test]
    fn tv_episode_and_season_pack_match() {
        let show_id = Uuid::new_v4();
        let episode_id = Uuid::new_v4();
        let mut episodes = vec![episode(episode_id, show_id, 1, 1)];
        episodes.push(episode(Uuid::new_v4(), show_id, 1, 2));
        let tv = show(show_id, "The Lowland Watch", episodes);
        let pool = CandidatePool {
            movies: Vec::new(),
            tv_shows: vec![tv.clone()],
        };
        let single = parse_release("The.Lowland.Watch.S01E01.1080p.WEB-DL").unwrap();
        let found = find_match_in(&pool, &single, &opts()).unwrap();
        assert_eq!(found.media_item.id, show_id);
        assert_eq!(found.episode.unwrap().id, episode_id);

        let missing = parse_release("The.Lowland.Watch.S01E09.1080p.WEB-DL").unwrap();
        assert_eq!(
            find_match_in(&pool, &missing, &opts()).unwrap_err(),
            MatchError::EpisodeNotFound
        );

        let pack = parse_release("The.Lowland.Watch.S01.1080p.WEB-DL").unwrap();
        let found = find_match_in(&pool, &pack, &opts()).unwrap();
        assert_eq!(found.media_item.id, show_id);
        assert!(found.episode.is_none());
        assert!(found.match_reason.contains("season pack"));
    }

    #[test]
    fn binding_suspect_demotes_a_mistitled_release() {
        let show_id = Uuid::new_v4();
        let episode_id = Uuid::new_v4();
        let tv = show(show_id, "From", vec![episode(episode_id, show_id, 4, 7)]);
        let pool = CandidatePool {
            movies: Vec::new(),
            tv_shows: vec![tv],
        };
        let mut info = parse_release("From.S04E07.1080p.WEB.h264-GROUP").unwrap();
        info.original_filename = "Shark.Tank.India.S04E07.1080p.WEB.h264-GROUP".to_owned();
        assert_eq!(
            find_match_in(&pool, &info, &opts()).unwrap_err(),
            MatchError::NoMatchFound
        );

        let mut consistent = parse_release("From.S04E07.1080p.WEB.h264-GROUP").unwrap();
        consistent.original_filename = "From.S04E07.1080p.WEB.h264-GROUP".to_owned();
        let found = find_match_in(&pool, &consistent, &opts()).unwrap();
        assert_eq!(found.episode.unwrap().id, episode_id);
    }
}
