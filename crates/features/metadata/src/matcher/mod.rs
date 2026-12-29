//! Metadata matching for discovered import candidates: ports of
//! `Mydia.Library.BatchMatcher`, `Mydia.Library.MetadataMatcher`,
//! `Mydia.Library.MatchScoring`, `Mydia.Library.Text`, and the decision logic
//! of `Mydia.Library.FileIngest`.

pub mod text;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_library::Library;
use mydia_library::entities::{episodes, media_items};
use mydia_library::filter::{CmpOp, FilterValue, ItemField, ItemPredicate, ItemQuery};
use mydia_library::hooks::LibraryPathData;
use mydia_library::scan::anchor::anchor_for;
use mydia_library::scan::{CandidateMatcher, OutstandingCandidate};
use mydia_release_parser::{ExternalProvider, MediaType};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::error::MetadataError;
use crate::options::{FetchOptions, SearchOptions};
use crate::service::Metadata;
use crate::types::{MediaKind, Provider, Ref, SearchResult};

use self::text::{
    exact_title_match, match_key, normalize_search_query, popularity_score, split_title_year,
    title_derivative_penalty, title_similarity, year_contradiction, year_match,
};

/// Default auto-accept threshold (`Mydia.ImportCandidates.auto_accept_threshold/0`).
pub const AUTO_ACCEPT_THRESHOLD: f64 = 0.85;
/// Local database match confidence (`MetadataMatcher.@local_match_confidence`).
const LOCAL_MATCH_CONFIDENCE: f64 = 0.95;
/// Penalty confidence when a local TV show lacks the parsed episode
/// (`MetadataMatcher.@missing_episode_confidence`).
const MISSING_EPISODE_CONFIDENCE: f64 = 0.6;
/// Penalty applied when both sides carry years that disagree by more than 1.
const YEAR_CONTRADICTION_PENALTY: f64 = 0.25;
/// Default group concurrency for [`BatchMatcher`].
const DEFAULT_MAX_CONCURRENCY: usize = 4;

/// How a match was obtained (`MatchResult.match_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchType {
    FullMatch,
    PartialMatch,
    DirectIdLookup,
}

/// Parsed file attributes extracted for matching and ingest decisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPathInfo {
    pub media_type: Option<MediaKind>,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub is_sample: bool,
    pub is_trailer: bool,
    pub is_extra: bool,
    pub external_id: Option<String>,
    pub external_provider: Option<Provider>,
}

/// A candidate match verdict (`Mydia.Library.Structs.MatchResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct MatchResult {
    pub provider_id: String,
    pub provider_type: Provider,
    pub title: String,
    pub year: Option<i32>,
    pub match_confidence: f64,
    pub match_type: MatchType,
    pub parsed: ParsedPathInfo,
    pub from_local_db: bool,
}

/// Failure reasons returned when matching a file path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MatchError {
    #[error("unknown media type")]
    UnknownMediaType,
    #[error("no title extracted")]
    NoTitleExtracted,
    #[error("no matches found")]
    NoMatchesFound,
    #[error("low confidence match")]
    LowConfidenceMatch,
    #[error("relay error: {0}")]
    Relay(String),
    #[error("library error: {0}")]
    Library(String),
}

fn system_admin() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::LibraryEnvKey,
    )
}

/// `Mydia.Metadata.TvProvider.for_library/1`.
pub fn tv_provider_for_library(lp: &LibraryPathData) -> Option<Provider> {
    if matches!(lp.r#type.as_str(), "series" | "mixed") {
        lp.tv_metadata_source.as_deref().and_then(Provider::parse)
    } else {
        None
    }
}

/// `Mydia.Metadata.TvProvider.other/1`.
pub fn other_tv_provider(provider: Option<Provider>) -> Option<Provider> {
    match provider {
        Some(Provider::Tvdb) => Some(Provider::Tmdb),
        Some(Provider::Tmdb) => Some(Provider::Tvdb),
        None => None,
    }
}

/// `MetadataMatcher.match_file/2`'s parse: the shared
/// `mydia_release_parser::parse_with_path` (`ReleaseParser.parse_with_path/1`),
/// including folder-derived title/year/external IDs and sample flags. The
/// library root and type are kept for callers' grouping and compatibility
/// checks; the parser itself has no library-kind prior.
pub fn parse_candidate_path(
    path: &str,
    _library_root: &str,
    _library_type: &str,
) -> ParsedPathInfo {
    let parsed = mydia_release_parser::parse_with_path(path);
    let media_type = match parsed.r#type {
        MediaType::Movie => Some(MediaKind::Movie),
        MediaType::TvShow => Some(MediaKind::TvShow),
        MediaType::Unknown => None,
    };
    let (external_provider, external_id) = match parsed.external_provider {
        Some(ExternalProvider::Tmdb) => (Some(Provider::Tmdb), parsed.external_id.clone()),
        Some(ExternalProvider::Tvdb) => (Some(Provider::Tvdb), parsed.external_id.clone()),
        _ => (None, None),
    };
    ParsedPathInfo {
        media_type,
        title: parsed.title.filter(|title| !title.is_empty()),
        year: parsed.year,
        season: parsed.season,
        episodes: parsed.episodes.unwrap_or_default(),
        is_sample: parsed.is_sample,
        is_trailer: parsed.is_trailer,
        is_extra: parsed.is_extra,
        external_id,
        external_provider,
    }
}

/// Resolves individual file paths against local library items and the metadata relay
/// (`Mydia.Library.MetadataMatcher`).
#[derive(Clone)]
pub struct MetadataMatcher {
    metadata: Metadata,
    library: Library,
}

impl MetadataMatcher {
    pub fn new(metadata: Metadata, library: Library) -> Self {
        Self { metadata, library }
    }

    /// Matches one file path (`MetadataMatcher.match_file/2`).
    pub async fn match_file(
        &self,
        path: &str,
        library_root: &str,
        library_type: &str,
        tv_provider: Option<Provider>,
    ) -> Result<MatchResult, MatchError> {
        let parsed = parse_candidate_path(path, library_root, library_type);
        match parsed.media_type {
            Some(MediaKind::Movie) => self.match_movie(&parsed).await,
            Some(MediaKind::TvShow) => self.match_tv_show(&parsed, tv_provider).await,
            None => Err(MatchError::UnknownMediaType),
        }
    }

    async fn match_movie(&self, parsed: &ParsedPathInfo) -> Result<MatchResult, MatchError> {
        if let Some(Ok(matched)) = self.lookup_by_external_id(parsed, MediaKind::Movie).await {
            return Ok(matched);
        }
        let Some(title) = parsed.title.as_deref() else {
            return Err(MatchError::NoTitleExtracted);
        };
        if let Some(local) = self.find_local_movie(parsed, title).await? {
            return Ok(local);
        }
        self.search_external_movie(parsed, title).await
    }

    async fn match_tv_show(
        &self,
        parsed: &ParsedPathInfo,
        tv_provider: Option<Provider>,
    ) -> Result<MatchResult, MatchError> {
        if let Some(Ok(matched)) = self.lookup_by_external_id(parsed, MediaKind::TvShow).await {
            return Ok(matched);
        }
        let Some(title) = parsed.title.as_deref() else {
            return Err(MatchError::NoTitleExtracted);
        };
        if let Some(local) = self.find_local_tv_show(parsed, title).await? {
            return Ok(local);
        }
        self.search_external_tv_show_with_fallback(parsed, title, tv_provider)
            .await
    }

    async fn lookup_by_external_id(
        &self,
        parsed: &ParsedPathInfo,
        kind: MediaKind,
    ) -> Option<Result<MatchResult, MetadataError>> {
        let provider = parsed.external_provider?;
        let raw_id = parsed.external_id.as_deref()?;
        let int_id = raw_id.parse::<i64>().ok().filter(|id| *id > 0)?;

        if let (MediaKind::Movie, Provider::Tvdb) = (kind, provider) {
            return None;
        }

        let r = Ref {
            provider,
            id: int_id,
        };
        let opts = FetchOptions {
            media_type: Some(kind),
            ..FetchOptions::default()
        };
        match self.metadata.fetch(r, &opts).await {
            Ok(meta) => {
                let title = meta
                    .title
                    .clone()
                    .unwrap_or_else(|| parsed.title.clone().unwrap_or_default());
                Some(Ok(MatchResult {
                    provider_id: raw_id.to_owned(),
                    provider_type: provider,
                    title,
                    year: meta.year,
                    match_confidence: 0.99,
                    match_type: MatchType::DirectIdLookup,
                    parsed: parsed.clone(),
                    from_local_db: false,
                }))
            }
            Err(err) => {
                tracing::warn!(
                    provider = provider.as_str(),
                    id = raw_id,
                    error = %err,
                    "Direct external ID lookup failed; falling back to title search"
                );
                Some(Err(err))
            }
        }
    }

    async fn load_items_by_type(&self, kind: &str) -> Result<Vec<media_items::Model>, MatchError> {
        let q = ItemQuery::new(ItemPredicate::Cmp(
            ItemField::Type,
            CmpOp::Eq,
            FilterValue::Text(kind.to_owned()),
        ));
        let ids = self
            .library
            .filter_item_ids(None, &q)
            .await
            .map_err(|e| MatchError::Library(e.to_string()))?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.library
            .visible_items(&system_admin(), &ids)
            .await
            .map_err(|e| MatchError::Library(e.to_string()))
    }

    async fn find_local_movie(
        &self,
        parsed: &ParsedPathInfo,
        title: &str,
    ) -> Result<Option<MatchResult>, MatchError> {
        let items = self.load_items_by_type("movie").await?;
        let candidates: Vec<_> = items
            .into_iter()
            .filter(|item| {
                same_title(item, title) && years_compatible(item_year(item), parsed.year)
            })
            .collect();
        let Some(item) = pick_local(candidates, parsed.year) else {
            return Ok(None);
        };
        let (pid, ptype) = provider_id_for_item(&item, MediaKind::Movie);
        Ok(Some(MatchResult {
            provider_id: pid.unwrap_or_else(|| item.id.0.to_string()),
            provider_type: ptype.unwrap_or(Provider::Tmdb),
            title: item.title,
            year: item.year,
            match_confidence: LOCAL_MATCH_CONFIDENCE,
            match_type: MatchType::FullMatch,
            parsed: parsed.clone(),
            from_local_db: true,
        }))
    }

    async fn find_local_tv_show(
        &self,
        parsed: &ParsedPathInfo,
        title: &str,
    ) -> Result<Option<MatchResult>, MatchError> {
        let items = self.load_items_by_type("tv_show").await?;
        let candidates: Vec<_> = items
            .into_iter()
            .filter(|item| {
                same_title(item, title) && years_compatible(item_year(item), parsed.year)
            })
            .collect();
        let Some(item) = pick_local(candidates, parsed.year) else {
            return Ok(None);
        };
        let (pid, ptype) = provider_id_for_item(&item, MediaKind::TvShow);
        let confidence = self.local_tv_confidence(item.id.0, parsed).await?;
        Ok(Some(MatchResult {
            provider_id: pid.unwrap_or_else(|| item.id.0.to_string()),
            provider_type: ptype.unwrap_or(Provider::Tmdb),
            title: item.title,
            year: item.year,
            match_confidence: confidence,
            match_type: MatchType::FullMatch,
            parsed: parsed.clone(),
            from_local_db: true,
        }))
    }

    async fn local_tv_confidence(
        &self,
        show_id: Uuid,
        parsed: &ParsedPathInfo,
    ) -> Result<f64, MatchError> {
        let Some(season) = parsed.season else {
            return Ok(LOCAL_MATCH_CONFIDENCE);
        };
        if parsed.episodes.is_empty() {
            return Ok(LOCAL_MATCH_CONFIDENCE);
        }
        let eps: Vec<episodes::Model> = self
            .library
            .episodes_of(&system_admin(), show_id)
            .await
            .map_err(|e| MatchError::Library(e.to_string()))?;
        if eps.is_empty() {
            return Ok(LOCAL_MATCH_CONFIDENCE);
        }
        let known: HashSet<(i32, i32)> = eps
            .into_iter()
            .map(|e| (e.season_number, e.episode_number))
            .collect();
        if parsed
            .episodes
            .iter()
            .all(|ep| known.contains(&(season, *ep)))
        {
            Ok(LOCAL_MATCH_CONFIDENCE)
        } else {
            Ok(MISSING_EPISODE_CONFIDENCE)
        }
    }

    async fn search_external_movie(
        &self,
        parsed: &ParsedPathInfo,
        title: &str,
    ) -> Result<MatchResult, MatchError> {
        let normalized = normalize_search_query(title);
        let mut opts = SearchOptions {
            media_type: Some(MediaKind::Movie),
            year: parsed.year,
            ..SearchOptions::default()
        };
        let mut results = self
            .metadata
            .search(&normalized, &opts)
            .await
            .map_err(|e| MatchError::Relay(e.to_string()))?;
        if results.is_empty() && parsed.year.is_some() {
            opts.year = None;
            results = self
                .metadata
                .search(&normalized, &opts)
                .await
                .map_err(|e| MatchError::Relay(e.to_string()))?;
        }
        if results.is_empty() {
            return Err(MatchError::NoMatchesFound);
        }
        select_best_movie_match(&results, parsed, title)
    }

    async fn search_external_tv_show_with_fallback(
        &self,
        parsed: &ParsedPathInfo,
        title: &str,
        tv_provider: Option<Provider>,
    ) -> Result<MatchResult, MatchError> {
        match self
            .search_external_tv_show(parsed, title, tv_provider)
            .await
        {
            Err(MatchError::NoMatchesFound) => {
                let Some(other) = other_tv_provider(tv_provider) else {
                    return Err(MatchError::NoMatchesFound);
                };
                self.search_external_tv_show(parsed, title, Some(other))
                    .await
            }
            other_res => other_res,
        }
    }

    async fn search_external_tv_show(
        &self,
        parsed: &ParsedPathInfo,
        title: &str,
        provider: Option<Provider>,
    ) -> Result<MatchResult, MatchError> {
        let normalized = normalize_search_query(title);
        let mut opts = SearchOptions {
            media_type: Some(MediaKind::TvShow),
            year: parsed.year,
            provider,
            ..SearchOptions::default()
        };
        let results = self
            .metadata
            .search(&normalized, &opts)
            .await
            .map_err(|e| MatchError::Relay(e.to_string()))?;

        if results.is_empty() {
            if parsed.year.is_some() {
                opts.year = None;
                let retry = self
                    .metadata
                    .search(&normalized, &opts)
                    .await
                    .map_err(|e| MatchError::Relay(e.to_string()))?;
                if !retry.is_empty() {
                    return select_best_tv_match(&retry, parsed, title);
                }
            }
            return self.try_series_level_match(parsed, title, provider).await;
        }

        match select_best_tv_match(&results, parsed, title) {
            Ok(matched) => Ok(matched),
            Err(MatchError::LowConfidenceMatch) => {
                self.try_series_level_match(parsed, title, provider).await
            }
            Err(e) => Err(e),
        }
    }

    async fn try_series_level_match(
        &self,
        parsed: &ParsedPathInfo,
        title: &str,
        provider: Option<Provider>,
    ) -> Result<MatchResult, MatchError> {
        let normalized = normalize_search_query(title);
        let opts = SearchOptions {
            media_type: Some(MediaKind::TvShow),
            provider,
            ..SearchOptions::default()
        };
        let results = self
            .metadata
            .search(&normalized, &opts)
            .await
            .map_err(|e| MatchError::Relay(e.to_string()))?;
        if results.is_empty() {
            return Err(MatchError::NoMatchesFound);
        }
        let best = best_scored(results.iter().filter_map(|r| {
            let result_title = r.display_title()?;
            let score = calculate_series_match_score(r, result_title, title, parsed.year);
            Some((r, result_title, score))
        }));

        match best {
            Some((series, result_title, score)) if score >= 0.5 => {
                let provider_type =
                    Ref::from_search_result(series).map_or(series.provider, |r| r.provider);
                Ok(MatchResult {
                    provider_id: series.provider_id.clone(),
                    provider_type,
                    title: result_title.to_owned(),
                    year: series.year,
                    match_confidence: score,
                    match_type: MatchType::PartialMatch,
                    parsed: parsed.clone(),
                    from_local_db: false,
                })
            }
            _ => Err(MatchError::NoMatchesFound),
        }
    }
}

/// The highest-scored result, the earliest one on a tie: providers list the
/// best-known title first, and `Enum.max_by/2` keeps it where
/// [`Iterator::max_by`] would keep the last.
fn best_scored<'a>(
    scored: impl Iterator<Item = (&'a SearchResult, &'a str, f64)>,
) -> Option<(&'a SearchResult, &'a str, f64)> {
    scored.reduce(|best, next| if next.2 > best.2 { next } else { best })
}

fn select_best_movie_match(
    results: &[SearchResult],
    parsed: &ParsedPathInfo,
    search_title: &str,
) -> Result<MatchResult, MatchError> {
    let best = best_scored(results.iter().filter_map(|r| {
        let result_title = r.display_title()?;
        let score = calculate_movie_match_score(r, result_title, search_title, parsed.year);
        Some((r, result_title, score))
    }));

    match best {
        Some((r, result_title, score)) if score >= 0.5 => Ok(MatchResult {
            provider_id: r.provider_id.clone(),
            provider_type: Provider::Tmdb,
            title: result_title.to_owned(),
            year: r.year,
            match_confidence: score,
            match_type: MatchType::FullMatch,
            parsed: parsed.clone(),
            from_local_db: false,
        }),
        _ => Err(MatchError::LowConfidenceMatch),
    }
}

fn select_best_tv_match(
    results: &[SearchResult],
    parsed: &ParsedPathInfo,
    search_title: &str,
) -> Result<MatchResult, MatchError> {
    let best = best_scored(results.iter().filter_map(|r| {
        let result_title = r.display_title()?;
        let score = calculate_tv_match_score(r, result_title, search_title, parsed.year);
        Some((r, result_title, score))
    }));

    match best {
        Some((r, result_title, score)) if score >= 0.5 => {
            let provider_type = Ref::from_search_result(r).map_or(r.provider, |rf| rf.provider);
            Ok(MatchResult {
                provider_id: r.provider_id.clone(),
                provider_type,
                title: result_title.to_owned(),
                year: r.year,
                match_confidence: score,
                match_type: MatchType::FullMatch,
                parsed: parsed.clone(),
                from_local_db: false,
            })
        }
        _ => Err(MatchError::LowConfidenceMatch),
    }
}

fn calculate_movie_match_score(
    result: &SearchResult,
    result_title: &str,
    search_title: &str,
    parsed_year: Option<i32>,
) -> f64 {
    let mut score = 0.5;
    score += title_similarity(result_title, search_title) * 0.2;
    if year_match(result.year, parsed_year) {
        score += 0.15;
    }
    if year_contradiction(result.year, parsed_year) {
        score -= YEAR_CONTRADICTION_PENALTY;
    }
    score += popularity_score(result.popularity) * 0.1;
    if exact_title_match(result_title, search_title) {
        score += 0.1;
    }
    score += title_derivative_penalty(result_title, search_title);
    score.min(1.0)
}

fn calculate_tv_match_score(
    result: &SearchResult,
    raw_title: &str,
    search_title: &str,
    parsed_year: Option<i32>,
) -> f64 {
    let (result_title, title_year) = split_title_year(raw_title);
    let result_year = result.year.or(title_year);
    let mut score = 0.5;
    score += title_similarity(result_title, search_title) * 0.25;
    if year_match(result_year, parsed_year) {
        score += 0.1;
    }
    if year_contradiction(result_year, parsed_year) {
        score -= YEAR_CONTRADICTION_PENALTY;
    }
    score += popularity_score(result.popularity) * 0.1;
    if result.first_air_date.is_some() {
        score += 0.05;
    }
    if exact_title_match(result_title, search_title) {
        score += 0.15;
    }
    score += title_derivative_penalty(result_title, search_title);
    score.min(1.0)
}

fn calculate_series_match_score(
    result: &SearchResult,
    result_title: &str,
    search_title: &str,
    parsed_year: Option<i32>,
) -> f64 {
    let mut score = 0.5;
    score += title_similarity(result_title, search_title) * 0.2;
    if year_match(result.year, parsed_year) {
        score += 0.1;
    }
    score += popularity_score(result.popularity) * 0.1;
    if exact_title_match(result_title, search_title) {
        score += 0.15;
    }
    score += title_derivative_penalty(result_title, search_title);
    score.min(1.0)
}

fn alt_titles(item: &media_items::Model) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(orig) = &item.original_title
        && !orig.is_empty()
    {
        out.push(orig.clone());
    }
    if let Some(raw) = item.metadata.as_deref()
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw)
        && let Some(Value::Array(alts)) = map.get("alternative_titles")
    {
        for a in alts {
            if let Some(s) = a.as_str()
                && !s.is_empty()
            {
                out.push(s.to_owned());
            }
        }
    }
    out
}

fn same_title(item: &media_items::Model, parsed_title: &str) -> bool {
    let key = match_key(parsed_title);
    if key.is_empty() {
        return false;
    }
    let (bare, _) = split_title_year(&item.title);
    if match_key(&item.title) == key || match_key(bare) == key {
        return true;
    }
    alt_titles(item).into_iter().any(|t| match_key(&t) == key)
}

fn item_year(item: &media_items::Model) -> Option<i32> {
    item.year.or_else(|| split_title_year(&item.title).1)
}

fn years_compatible(item_year: Option<i32>, parsed_year: Option<i32>) -> bool {
    match (item_year, parsed_year) {
        (Some(iy), Some(py)) => (iy - py).abs() <= 1,
        _ => true,
    }
}

fn pick_local(
    mut candidates: Vec<media_items::Model>,
    parsed_year: Option<i32>,
) -> Option<media_items::Model> {
    match candidates.len() {
        0 => None,
        1 => candidates.pop(),
        _ => {
            let py = parsed_year?;
            let mut exact: Vec<_> = candidates
                .into_iter()
                .filter(|c| item_year(c) == Some(py))
                .collect();
            if exact.len() == 1 { exact.pop() } else { None }
        }
    }
}

fn provider_id_for_item(
    item: &media_items::Model,
    kind: MediaKind,
) -> (Option<String>, Option<Provider>) {
    match kind {
        MediaKind::TvShow => {
            if let Some(tvdb) = item.tvdb_id {
                (Some(tvdb.to_string()), Some(Provider::Tvdb))
            } else if let Some(tmdb) = item.tmdb_id {
                (Some(tmdb.to_string()), Some(Provider::Tmdb))
            } else {
                (None, None)
            }
        }
        MediaKind::Movie => item.tmdb_id.map_or((None, None), |id| {
            (Some(id.to_string()), Some(Provider::Tmdb))
        }),
    }
}

/// Classify a matcher result into the library hook's candidate outcome.
pub(crate) fn match_result_outcome(
    candidate_media_type: Option<&str>,
    result: Result<MatchResult, MatchError>,
) -> mydia_library::hooks::CandidateMatchOutcome {
    match result {
        Ok(m) => {
            let media_type = m
                .parsed
                .media_type
                .map(MediaKind::as_str)
                .or(candidate_media_type)
                .unwrap_or("movie");
            mydia_library::hooks::CandidateMatchOutcome::Matched(
                mydia_library::hooks::CandidateMatchResult {
                    candidate_id: Uuid::nil(),
                    provider_type: m.provider_type.as_str().to_owned(),
                    provider_id: m.provider_id,
                    title: m.title,
                    year: m.year,
                    media_type: media_type.to_owned(),
                    confidence: m.match_confidence,
                    from_local_db: m.from_local_db,
                    season: m.parsed.season,
                    episodes: m.parsed.episodes,
                    is_sample: m.parsed.is_sample,
                    is_trailer: m.parsed.is_trailer,
                    is_extra: m.parsed.is_extra,
                },
            )
        }
        Err(err) => match err {
            MatchError::NoMatchesFound
            | MatchError::UnknownMediaType
            | MatchError::NoTitleExtracted => mydia_library::hooks::CandidateMatchOutcome::NoMatch,
            other => mydia_library::hooks::CandidateMatchOutcome::Error(other.to_string()),
        },
    }
}

/// Outcome for one candidate id, fixing the id onto the result.
pub(crate) fn outcome_for_candidate(
    candidate_id: Uuid,
    candidate_media_type: Option<&str>,
    result: Result<MatchResult, MatchError>,
) -> mydia_library::hooks::CandidateMatchOutcome {
    match match_result_outcome(candidate_media_type, result) {
        mydia_library::hooks::CandidateMatchOutcome::Matched(mut m) => {
            m.candidate_id = candidate_id;
            mydia_library::hooks::CandidateMatchOutcome::Matched(m)
        }
        other => other,
    }
}

/// A file of a batch with what its path says.
struct BatchFile {
    index: usize,
    path: String,
    parsed: ParsedPathInfo,
}

/// Files that may share a lookup.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum GroupKey {
    /// The versions of one film in one folder.
    Movie {
        folder: String,
        title: String,
        year: Option<i32>,
        external_id: Option<(&'static str, String)>,
    },
    /// The folder [`anchor_for`] says names a show, relative to the library.
    Show(String),
    /// Matched by itself.
    File(String),
}

fn group_key(path: &str, parsed: &ParsedPathInfo, library_root: &str) -> GroupKey {
    if parsed.media_type == Some(MediaKind::Movie) {
        let title = parsed.title.as_deref().map(match_key).unwrap_or_default();
        return match path.rsplit_once('/') {
            Some((folder, _)) if !title.is_empty() => GroupKey::Movie {
                folder: folder.to_owned(),
                title,
                year: parsed.year,
                external_id: parsed
                    .external_provider
                    .map(Provider::as_str)
                    .zip(parsed.external_id.clone()),
            },
            _ => GroupKey::File(path.to_owned()),
        };
    }
    let anchor = anchor_for(path, library_root);
    if anchor.anchor_path.is_empty() {
        GroupKey::File(path.to_owned())
    } else {
        GroupKey::Show(anchor.anchor_path)
    }
}

/// Whether the match found for `head` holds for `tail`, a file of the same
/// group: nothing in its own name or folders says it is something else.
fn shares_match(head: &ParsedPathInfo, tail: &ParsedPathInfo) -> bool {
    if head.media_type != tail.media_type && tail.media_type.is_some() {
        return false;
    }
    if tail.year.is_some() && tail.year != head.year {
        return false;
    }
    if tail.external_id.is_some()
        && (&tail.external_id, tail.external_provider)
            != (&head.external_id, head.external_provider)
    {
        return false;
    }
    let (Some(head_title), Some(tail_title)) = (&head.title, &tail.title) else {
        return tail.title.is_none();
    };
    let (head_title, tail_title) = (match_key(head_title), match_key(tail_title));
    // "Quiet Harbor - 03": a file of no known type keeps its number in the
    // title.
    head_title == tail_title
        || (tail.media_type.is_none()
            && tail_title.trim_end_matches(|c: char| c.is_ascii_digit()) == head_title)
}

/// Matches a batch of files with as few lookups as their paths allow
/// (`Mydia.Library.BatchMatcher`): the versions of a film in one folder share
/// one, and the files of a show share one as long as their own title, year
/// and external id agree with it. Every file keeps its own season and
/// episodes. Elixir gave the first file's match to every file whose anchor
/// folder normalized to the same name, so a folder of different films, or a
/// film and its remake, became one.
#[derive(Clone)]
pub struct BatchMatcher {
    matcher: MetadataMatcher,
    max_concurrency: usize,
}

impl BatchMatcher {
    pub fn new(matcher: MetadataMatcher) -> Self {
        Self {
            matcher,
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
        }
    }

    /// Matches the files of one group, first the ones that say most about
    /// themselves, and reuses a verdict for the files it holds for.
    async fn match_group(
        matcher: &MetadataMatcher,
        mut files: Vec<BatchFile>,
        library: (&str, &str),
        tv_provider: Option<Provider>,
    ) -> Vec<(usize, Result<MatchResult, MatchError>)> {
        files.sort_by_key(|file| (file.parsed.media_type.is_none(), file.parsed.year.is_none()));
        let mut verdicts: Vec<(ParsedPathInfo, Result<MatchResult, MatchError>)> = Vec::new();
        let mut out = Vec::with_capacity(files.len());
        for file in files {
            let known = verdicts
                .iter()
                .find(|(head, _)| shares_match(head, &file.parsed));
            let verdict = if let Some((_, verdict)) = known {
                verdict.clone().map(|found| MatchResult {
                    parsed: file.parsed,
                    ..found
                })
            } else {
                let (root, kind) = library;
                let verdict = matcher
                    .match_file(&file.path, root, kind, tv_provider)
                    .await;
                verdicts.push((file.parsed, verdict.clone()));
                verdict
            };
            out.push((file.index, verdict));
        }
        out
    }

    /// Matches `candidates` for `library_path`, returning one `Result` per input candidate
    /// in the same order.
    pub async fn match_candidates(
        &self,
        library_path: &LibraryPathData,
        candidates: &[OutstandingCandidate],
        tv_provider: Option<Provider>,
    ) -> Vec<Result<MatchResult, MatchError>> {
        if candidates.is_empty() {
            return Vec::new();
        }

        let (root, kind) = (&library_path.path, &library_path.r#type);
        let mut groups: BTreeMap<GroupKey, Vec<BatchFile>> = BTreeMap::new();
        for (index, candidate) in candidates.iter().enumerate() {
            let path = candidate.absolute_path.clone();
            let parsed = parse_candidate_path(&path, root, kind);
            groups
                .entry(group_key(&path, &parsed, root))
                .or_default()
                .push(BatchFile {
                    index,
                    path,
                    parsed,
                });
        }

        let sem = Arc::new(Semaphore::new(self.max_concurrency));
        let mut join_set = JoinSet::new();

        for files in groups.into_values() {
            let permit = Arc::clone(&sem);
            let matcher = self.matcher.clone();
            let (root, kind) = (root.clone(), kind.clone());
            join_set.spawn(async move {
                let _acquired = permit.acquire().await;
                Self::match_group(&matcher, files, (&root, &kind), tv_provider).await
            });
        }

        let mut results: Vec<Option<Result<MatchResult, MatchError>>> =
            vec![None; candidates.len()];
        while let Some(joined) = join_set.join_next().await {
            if let Ok(group_results) = joined {
                for (idx, res) in group_results {
                    if let Some(slot) = results.get_mut(idx) {
                        *slot = Some(res);
                    }
                }
            }
        }

        results
            .into_iter()
            .map(|r| r.unwrap_or(Err(MatchError::Relay("matcher task failed".into()))))
            .collect()
    }
}

/// The `mydia_library::scan::CandidateMatcher` implementation provided by the
/// `metadata` slice and registered in `Services`. Matching runs through the
/// same `BatchMatcher` and the library's `FileIngest`/promotion path as an
/// unattended import run.
pub struct MetadataCandidateMatcher {
    batch: BatchMatcher,
    library: Library,
}

impl MetadataCandidateMatcher {
    pub fn new(metadata: Metadata, library: Library) -> Self {
        let batch = BatchMatcher::new(MetadataMatcher::new(metadata, library.clone()));
        Self { batch, library }
    }
}

/// A `LibraryPathDirectory` view of the one library path a scan is matching,
/// so the library's unattended ingest rules (cross-provider TV guard, provider
/// pin) can see its `tv_metadata_source`.
struct SinglePath(LibraryPathData);

#[async_trait]
impl mydia_library::hooks::LibraryPathDirectory for SinglePath {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(vec![self.0.clone()])
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok((self.0.id == id).then(|| self.0.clone()))
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| {
                if self.0.id == id.to_string() {
                    Some((*id, self.0.path.clone()))
                } else {
                    None
                }
            })
            .collect())
    }

    async fn roots_in(
        &self,
        _txn: &sea_orm::DatabaseTransaction,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, String> {
        self.roots(ids).await
    }
}

#[async_trait]
impl CandidateMatcher for MetadataCandidateMatcher {
    async fn match_and_ingest(
        &self,
        library_path: &LibraryPathData,
        candidates: Vec<OutstandingCandidate>,
    ) -> Result<usize, String> {
        let tv_provider = tv_provider_for_library(library_path);
        let results = self
            .batch
            .match_candidates(library_path, &candidates, tv_provider)
            .await;
        let mut outcomes = HashMap::with_capacity(candidates.len());
        for (candidate, result) in candidates.iter().zip(results) {
            outcomes.insert(
                candidate.id,
                outcome_for_candidate(candidate.id, candidate.media_type.as_deref(), result),
            );
        }
        let library = self
            .library
            .clone()
            .with_library_paths(Arc::new(SinglePath(library_path.clone())));
        library
            .ingest_candidate_matches(
                &outcomes,
                mydia_library::imports::IngestPolicy::Unattended,
                None,
            )
            .await
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// TVDB sends no popularity, so a show and its namesake with a year
    /// suffix score the same when the file names no year.
    #[test]
    fn a_tie_keeps_the_first_result() {
        let hit = |id: i64, title: &str, aired: &str| {
            SearchResult::from_api(
                &json!({"id": id, "name": title, "first_air_date": aired}),
                Some(MediaKind::TvShow),
            )
        };
        let results = [
            hit(1, "Lantern Harbor", "2002-09-20"),
            hit(2, "Lantern Harbor Lane", "2021-02-03"),
            hit(3, "Lantern Harbor (2017)", "2017-06-29"),
        ];
        let parsed = parse_candidate_path(
            "/tv/Lantern Harbor/Season 01/Lantern.Harbor.S01E01.mkv",
            "/tv",
            "series",
        );
        let matched = select_best_tv_match(&results, &parsed, "Lantern Harbor").unwrap();
        assert_eq!(matched.provider_id, "1");
    }
}
