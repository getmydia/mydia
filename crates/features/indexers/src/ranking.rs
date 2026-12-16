//! Result deduplication and release scoring/ranking
//! (`Mydia.Indexers.ResultDedup`, `ReleaseRanker`, `SearchScorer`).

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::model::{SearchResult, SearchResultSource};

/// Ranked result with score breakdown (`Structs.RankedResult` +
/// `Structs.ScoreBreakdown`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerRankedResult)]
pub struct RankedResult {
    pub result: SearchResult,
    pub score: f64,
    pub breakdown: ScoreBreakdown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerScoreBreakdown)]
#[allow(
    clippy::struct_field_names,
    reason = "Elixir's breakdown keys are the API contract"
)]
pub struct ScoreBreakdown {
    pub quality_score: f64,
    pub seeder_score: f64,
    pub title_bonus: f64,
    pub freeleech_bonus: f64,
    pub zero_seeder_penalty: f64,
    pub total: f64,
    pub violations: Vec<String>,
}

/// Ranking options relevant to `search_all`/manual search.
#[derive(Debug, Clone, Default)]
pub struct RankOptions {
    pub min_seeders: i64,
    pub search_query: Option<String>,
}

static HASH_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)urn:btih:([a-f0-9]{40})").ok());
static NON_ALNUM_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").ok());

/// `ResultDedup.deduplicate/1`.
pub fn deduplicate(results: Vec<SearchResult>) -> Vec<SearchResult> {
    let mut groups: Vec<(Key, Vec<SearchResult>)> = Vec::new();
    let mut index: HashMap<Key, usize> = HashMap::new();
    for result in results {
        let key = dedup_key(&result);
        if let Some(&i) = index.get(&key) {
            groups[i].1.push(result);
        } else {
            index.insert(key.clone(), groups.len());
            groups.push((key, vec![result]));
        }
    }
    groups
        .into_iter()
        .map(|(_, group)| merge_duplicates(group))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    protocol: Option<String>,
    hash: Option<String>,
    normalized_title: String,
}

fn dedup_key(result: &SearchResult) -> Key {
    Key {
        protocol: result.download_protocol.clone(),
        hash: extract_hash(&result.download_url),
        normalized_title: normalize_title(&result.title),
    }
}

fn extract_hash(url: &str) -> Option<String> {
    let re = HASH_RE.as_ref()?;
    re.captures(url)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_lowercase())
}

fn normalize_title(title: &str) -> String {
    let lower = title.to_lowercase();
    NON_ALNUM_RE
        .as_ref()
        .map(|re| re.replace_all(&lower, "").into_owned())
        .unwrap_or(lower)
}

fn merge_duplicates(mut duplicates: Vec<SearchResult>) -> SearchResult {
    if duplicates.len() == 1 {
        return duplicates.remove(0);
    }
    let best_index = duplicates
        .iter()
        .enumerate()
        .max_by_key(|(_, result)| (result.seeders.unwrap_or(0), has_complete_metadata(result)))
        .map(|(i, _)| i)
        .unwrap_or(0);
    let mut best = duplicates.remove(best_index);
    let mut all_sources = vec![best.clone()];
    all_sources.extend(duplicates);
    let mut by_indexer: HashMap<String, SearchResultSource> = HashMap::new();
    for result in all_sources {
        for source in result.sources() {
            let entry = by_indexer.get(&source.indexer);
            match entry {
                None => {
                    by_indexer.insert(source.indexer.clone(), source);
                }
                Some(existing) if existing.info_url.is_none() && source.info_url.is_some() => {
                    by_indexer.insert(source.indexer.clone(), source);
                }
                _ => {}
            }
        }
    }
    let mut sources: Vec<SearchResultSource> = by_indexer.into_values().collect();
    sources.sort_by(|a, b| a.indexer.cmp(&b.indexer));
    best.sources = sources;
    best
}

fn has_complete_metadata(result: &SearchResult) -> bool {
    result
        .quality
        .as_ref()
        .is_some_and(|q| q.resolution.is_some() && q.source.is_some())
}

fn filter_by_seeders(results: Vec<SearchResult>, min_seeders: i64) -> Vec<SearchResult> {
    if min_seeders <= 0 {
        return results;
    }
    results
        .into_iter()
        .filter(|result| result.seeders.is_none_or(|seeders| seeders >= min_seeders))
        .collect()
}

/// `Indexers.rank_and_dedupe/3`.
pub fn rank_and_dedupe(
    results: Vec<SearchResult>,
    query: &str,
    min_seeders: i64,
    max_results: usize,
    should_deduplicate: bool,
) -> Vec<SearchResult> {
    let filtered = filter_by_seeders(results, min_seeders);
    let deduped = if should_deduplicate {
        deduplicate(filtered)
    } else {
        filtered
    };
    let mut ranked = rank_all(
        deduped,
        &RankOptions {
            min_seeders,
            search_query: Some(query.to_owned()),
        },
    );
    ranked.truncate(max_results);
    ranked.into_iter().map(|r| r.result).collect()
}

/// `ReleaseRanker.rank_all/2` without a quality profile (the search-all path).
pub fn rank_all(results: Vec<SearchResult>, opts: &RankOptions) -> Vec<RankedResult> {
    let mut ranked: Vec<RankedResult> = results
        .into_iter()
        .map(|result| {
            let breakdown = score_result(&result, opts.search_query.as_deref());
            RankedResult {
                score: breakdown.total,
                breakdown,
                result,
            }
        })
        .collect();
    // Stable descending sort by score, then seeder preference.
    ranked.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.result
                    .seeders
                    .unwrap_or(0)
                    .cmp(&a.result.seeders.unwrap_or(0))
            })
    });
    ranked
}

/// `SearchScorer.score_result_with_breakdown/2` without a profile.
pub fn score_result(result: &SearchResult, search_query: Option<&str>) -> ScoreBreakdown {
    let is_nzb = result.download_protocol.as_deref() == Some("nzb");
    let quality_score = if is_nzb {
        let completion = result.nzb_completion.unwrap_or(1.0);
        (completion * 100.0).min(100.0)
    } else {
        result
            .seeders
            .map_or(0.0, |seeders| (seeders as f64).min(100.0))
    };
    let (availability_score, penalty, violations) = if is_nzb {
        let completion = result.nzb_completion.unwrap_or(1.0);
        let completion_score = completion * 30.0;
        let grabs_score = result.nzb_grabs.map_or(0.0, |grabs| {
            if grabs <= 0 {
                0.0
            } else {
                ((grabs as f64 + 1.0).log10() * 2.0).min(5.0)
            }
        });
        (completion_score + grabs_score, 1.0, Vec::new())
    } else {
        match result.seeders {
            None => (
                0.0,
                0.7,
                vec!["No seeders (30% penalty applied)".to_owned()],
            ),
            Some(0) => (
                0.0,
                0.7,
                vec!["No seeders (30% penalty applied)".to_owned()],
            ),
            Some(seeders) => (((seeders as f64 + 1.0).log10() * 10.0), 1.0, Vec::new()),
        }
    };
    let title_bonus = score_title_match(&result.title, search_query);
    let freeleech_bonus = 0.0;
    let combined =
        (quality_score * 0.6 + availability_score + title_bonus + freeleech_bonus) * penalty;
    let round1 = |v: f64| (v * 10.0).round() / 10.0;
    let total = round1(combined);
    ScoreBreakdown {
        quality_score: round1(quality_score),
        seeder_score: round1(availability_score),
        title_bonus: round1(title_bonus),
        freeleech_bonus: round1(freeleech_bonus * penalty),
        zero_seeder_penalty: penalty,
        total,
        violations,
    }
}

/// `SearchScorer.score_title_match/2`.
pub fn score_title_match(title: &str, query: Option<&str>) -> f64 {
    let Some(query) = query.filter(|q| !q.is_empty()) else {
        return 0.0;
    };
    let query_words = normalize_words(query);
    if query_words.is_empty() {
        return 0.0;
    }
    let title_words = normalize_words(title);
    let matched = query_words
        .iter()
        .filter(|query_word| {
            title_words.iter().any(|title_word| {
                title_word == *query_word
                    || title_word.starts_with(query_word.as_str())
                    || query_word.starts_with(title_word.as_str())
            })
        })
        .count();
    let match_ratio = matched as f64 / query_words.len() as f64;
    let significant_query = filter_common_words(&query_words);
    let significant_title = filter_common_words(&title_words);
    let starts_with_bonus = match (significant_query.first(), significant_title.first()) {
        (Some(a), Some(b)) if a == b => 5.0,
        _ => 0.0,
    };
    let extra_words = title_words
        .iter()
        .filter(|word| !query_words.contains(word) && !is_quality_or_episode_word(word))
        .count();
    let extra_penalty = (extra_words as f64 * 2.0).min(10.0);
    let base_bonus = match_ratio * 15.0;
    let raw = (base_bonus + starts_with_bonus - extra_penalty).max(0.0);
    raw / 2.0
}

fn normalize_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace(['.', '_', '-'], " ")
        .split_whitespace()
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

fn filter_common_words(words: &[String]) -> Vec<String> {
    const COMMON: &[&str] = &[
        "the", "a", "an", "of", "and", "or", "in", "on", "at", "to", "for",
    ];
    words
        .iter()
        .filter(|w| !COMMON.contains(&w.as_str()))
        .cloned()
        .collect()
}

fn is_quality_or_episode_word(word: &str) -> bool {
    const QUALITY_WORDS: &[&str] = &[
        "2160p",
        "1080p",
        "720p",
        "480p",
        "4k",
        "uhd",
        "hd",
        "sd",
        "x264",
        "x265",
        "h264",
        "h265",
        "hevc",
        "avc",
        "av1",
        "bluray",
        "bdrip",
        "brrip",
        "webrip",
        "webdl",
        "web",
        "hdtv",
        "hdrip",
        "dvdrip",
        "remux",
        "proper",
        "repack",
        "dts",
        "atmos",
        "truehd",
        "dolby",
        "aac",
        "ac3",
        "flac",
        "ddp",
        "ddp5",
        "hdr",
        "hdr10",
        "dolbyvision",
        "dv",
        "nf",
        "amzn",
        "atvp",
    ];
    if QUALITY_WORDS.contains(&word) {
        return true;
    }
    static EPISODE_RE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(?i)^(s\d+e?\d*|e\d+|\d{3,4}p)$").ok());
    static YEAR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^(19|20)\d{2}$").ok());
    if let Some(re) = EPISODE_RE.as_ref()
        && re.is_match(word)
    {
        return true;
    }
    if let Some(re) = YEAR_RE.as_ref()
        && re.is_match(word)
    {
        return true;
    }
    false
}
