//! Result deduplication, scoring and release ranking
//! (`Mydia.Indexers.ResultDedup`, `SearchScorer`, `ReleaseRanker`,
//! `RankingOptions`).
//!
//! The ranking pipeline mirrors `ReleaseRanker.rank_all/2`: drop invalid
//! releases, blocked tags, rejecting custom formats and too-fresh NZBs, apply
//! quality-profile limits and identity mismatches, score every survivor, drop
//! zero title matches, sort by the preference keys, then sink unenforced
//! violations and mismatches when the caller disables removal (manual search).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{DateTime, Duration, Utc};
use mydia_quality::custom_formats::{CompiledFormat, score_title as score_custom_formats};
use mydia_quality::standards::{QualityStandards, VALID_RESOLUTIONS, score_media_file};
use mydia_quality::{
    ASSUMED_RESOLUTION, AudioLanguagePolicy, MediaType, QualityProfileView, ReleaseLanguages,
    effective_resolution, from_quality,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::model::{SearchResult, SearchResultSource};
use crate::profile_limits;
use crate::release_identity::{IdentityVerdict, ReleaseIdentityTarget, check, parse_release_name};
use crate::release_validator::validate_release;

/// One ranked result (`Structs.RankedResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerRankedResult)]
pub struct RankedResult {
    pub result: SearchResult,
    pub score: f64,
    pub breakdown: ScoreBreakdown,
}

/// `Structs.ScoreBreakdown` in Elixir's field shape, so activity metadata and
/// the ranking API carry the same keys.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerScoreBreakdown)]
pub struct ScoreBreakdown {
    pub quality: f64,
    pub seeders: f64,
    pub size: f64,
    pub age: f64,
    pub title_match: f64,
    pub tag_bonus: f64,
    pub custom_format_score: i32,
    pub total: f64,
    pub seeder_penalty: f64,
    pub identity_penalty: f64,
    pub freeleech: f64,
    pub limit_violation: Option<String>,
    pub language_rank: usize,
    pub language_matches: usize,
    pub audio_languages: Vec<String>,
    pub audio_assumed: bool,
}

impl ScoreBreakdown {
    fn identity_tier(&self) -> u8 {
        u8::from(self.identity_penalty < 0.0)
    }
}

/// Scores plus the scorer's violations, kept out of the serialized breakdown
/// (Elixir returns `violations` beside the breakdown).
#[derive(Debug, Clone)]
pub struct ScoreOutcome {
    pub score: f64,
    pub breakdown: ScoreBreakdown,
    pub violations: Vec<String>,
}

/// `RankingOptions.build/1`'s input map.
#[derive(Debug, Clone, Default)]
pub struct RankingOptionsInput {
    pub quality_profile: Option<QualityProfileView>,
    pub custom_formats: Vec<CompiledFormat>,
    pub audio_policy: Option<AudioLanguagePolicy>,
    pub media_type: MediaType,
    pub min_seeders: Option<i64>,
    pub size_range: Option<(Option<i64>, Option<i64>)>,
    pub search_query: Option<String>,
    pub identity_target: Option<ReleaseIdentityTarget>,
    pub expected_season: Option<u32>,
    pub expected_episode: Option<u32>,
    pub blocked_tags: Vec<String>,
    pub preferred_tags: Vec<String>,
    pub episode_count: Option<u32>,
}

/// The options `ReleaseRanker.rank_all/2` consumes.
#[derive(Debug, Clone)]
pub struct RankingOptions {
    pub quality_profile: Option<QualityProfileView>,
    pub media_type: MediaType,
    pub min_seeders: i64,
    pub min_ratio: Option<f64>,
    pub size_range: Option<(Option<i64>, Option<i64>)>,
    pub preferred_qualities: Vec<String>,
    pub blocked_tags: Vec<String>,
    pub preferred_tags: Vec<String>,
    pub search_query: Option<String>,
    pub identity_target: Option<ReleaseIdentityTarget>,
    pub expected_season: Option<u32>,
    pub expected_episode: Option<u32>,
    pub min_post_age_minutes: Option<i64>,
    pub now: Option<DateTime<Utc>>,
    pub apply_profile_limits: bool,
    pub apply_identity_removal: bool,
    pub custom_formats: Vec<CompiledFormat>,
    pub audio_policy: Option<AudioLanguagePolicy>,
    pub episode_count: Option<u32>,
}

impl Default for RankingOptions {
    fn default() -> Self {
        Self {
            quality_profile: None,
            media_type: MediaType::Movie,
            min_seeders: 0,
            min_ratio: None,
            size_range: None,
            preferred_qualities: Vec::new(),
            blocked_tags: Vec::new(),
            preferred_tags: Vec::new(),
            search_query: None,
            identity_target: None,
            expected_season: None,
            expected_episode: None,
            min_post_age_minutes: None,
            now: None,
            apply_profile_limits: true,
            apply_identity_removal: true,
            custom_formats: Vec::new(),
            audio_policy: None,
            episode_count: None,
        }
    }
}

impl RankingOptions {
    /// `RankingOptions.build/1`.
    pub fn from_input(input: RankingOptionsInput) -> Self {
        let mut opts = Self {
            quality_profile: input.quality_profile,
            media_type: input.media_type,
            min_seeders: input.min_seeders.unwrap_or(0),
            min_ratio: None,
            size_range: input.size_range,
            preferred_qualities: Vec::new(),
            blocked_tags: input.blocked_tags,
            preferred_tags: input.preferred_tags,
            search_query: input.search_query,
            identity_target: input.identity_target,
            expected_season: input.expected_season,
            expected_episode: input.expected_episode,
            min_post_age_minutes: None,
            now: None,
            apply_profile_limits: true,
            apply_identity_removal: true,
            custom_formats: input.custom_formats,
            audio_policy: input.audio_policy,
            episode_count: input.episode_count,
        };

        if let Some(profile) = &opts.quality_profile
            && let Some(standards) = &profile.quality_standards
        {
            if let Some(resolutions) = &standards.preferred_resolutions
                && !resolutions.is_empty()
            {
                opts.preferred_qualities = sort_quality_desc(resolutions);
            }
            opts.min_ratio = standards.min_ratio;
            let (min, max) = standards.size_bounds(opts.media_type);
            if min.is_some() || max.is_some() {
                opts.size_range = Some((min, max));
            }
        }
        opts
    }
}

/// Profile resolutions sorted descending by quality, unknown ones last in
/// stable alphabetical order (`RankingOptions.sort_by_quality_desc/1`).
pub fn sort_quality_desc(resolutions: &[String]) -> Vec<String> {
    let mut out = resolutions.to_vec();
    out.sort_by(|a, b| {
        let index = |value: &str| VALID_RESOLUTIONS.iter().position(|r| *r == value);
        match (index(a), index(b)) {
            (Some(left), Some(right)) => right.cmp(&left),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => a.cmp(b),
        }
    });
    out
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

fn merge_duplicates(duplicates: Vec<SearchResult>) -> SearchResult {
    if let [single] = duplicates.as_slice() {
        return single.clone();
    }
    // Elixir's Enum.max_by/2 keeps the first of tied results.
    let mut best_index = 0;
    let mut best_key = (
        duplicates[0].seeders.unwrap_or(0),
        has_complete_metadata(&duplicates[0]),
    );
    for (index, result) in duplicates.iter().enumerate().skip(1) {
        let key = (result.seeders.unwrap_or(0), has_complete_metadata(result));
        if key > best_key {
            best_key = key;
            best_index = index;
        }
    }
    let mut best = duplicates[best_index].clone();
    let mut copies: HashMap<String, Vec<SearchResultSource>> = HashMap::new();
    for result in &duplicates {
        for source in result.sources() {
            copies
                .entry(source.indexer.clone())
                .or_default()
                .push(source);
        }
    }
    let mut sources: Vec<SearchResultSource> = copies
        .into_values()
        .filter_map(|mut copies| {
            if copies.is_empty() {
                return None;
            }
            let first_usable = copies.iter().position(|source| {
                crate::model::usable_info_url(source.info_url.as_deref()).is_some()
            });
            if let Some(index) = first_usable {
                Some(copies.swap_remove(index))
            } else {
                Some(copies.swap_remove(0))
            }
        })
        .collect();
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
    // Elixir's rank_all/2 call in rank_and_dedupe passes no `:media_type`, so
    // a TV-pattern release is not penalized as a movie identity mismatch on
    // `/search`; Episode is the non-movie media type (scoring without a
    // profile ignores it).
    let opts = RankingOptions {
        min_seeders,
        search_query: Some(query.to_owned()),
        media_type: MediaType::Episode,
        ..RankingOptions::default()
    };
    let mut ranked = rank_all(deduped, &opts);
    ranked.truncate(max_results);
    ranked.into_iter().map(|r| r.result).collect()
}

/// `ReleaseRanker.select_best_result/2`.
pub fn select_best_result(
    results: Vec<SearchResult>,
    opts: &RankingOptions,
) -> Option<RankedResult> {
    rank_all(results, opts).into_iter().next()
}

/// `ReleaseRanker.rank_all/2`.
pub fn rank_all(results: Vec<SearchResult>, opts: &RankingOptions) -> Vec<RankedResult> {
    let results = reject_invalid_releases(results);
    let results = filter_acceptable(results, opts);
    let results = profile_limits::reject(results, opts);
    let results = reject_identity_mismatches(results, opts);
    let mut ranked: Vec<RankedResult> = results
        .into_iter()
        .map(|result| {
            let outcome = score_result_with_options(&result, opts);
            RankedResult {
                score: outcome.breakdown.total,
                breakdown: outcome.breakdown,
                result,
            }
        })
        .collect();
    ranked = reject_zero_title_match(ranked, opts.search_query.as_deref());
    let preferred = &opts.preferred_qualities;
    ranked.sort_by(|left, right| {
        left.breakdown
            .identity_tier()
            .cmp(&right.breakdown.identity_tier())
            .then_with(|| {
                left.breakdown
                    .language_rank
                    .cmp(&right.breakdown.language_rank)
            })
            .then_with(|| {
                quality_preference_index(&left.result, preferred)
                    .cmp(&quality_preference_index(&right.result, preferred))
            })
            .then_with(|| {
                right
                    .breakdown
                    .language_matches
                    .cmp(&left.breakdown.language_matches)
            })
            .then_with(|| {
                right
                    .breakdown
                    .custom_format_score
                    .cmp(&left.breakdown.custom_format_score)
            })
            .then_with(|| {
                right
                    .score
                    .partial_cmp(&left.score)
                    .unwrap_or(Ordering::Equal)
            })
    });
    let ranked = sink_limit_violations(ranked, opts);
    sink_identity_mismatches(ranked, opts)
}

/// `ReleaseRanker.score_result_with_breakdown/2` with the full ranking options
/// (`explain/2`'s breakdown).
pub fn score_result_with_options(result: &SearchResult, opts: &RankingOptions) -> ScoreOutcome {
    // Size math (quality score and the breakdown's size component) sees a
    // season pack per episode; the result itself keeps its real size.
    let sized = profile_limits::per_episode_sized(result, opts.episode_count);
    let (quality_score, size_score, quality_violations) =
        if let Some(profile) = &opts.quality_profile {
            score_quality_with_size(&sized, profile, opts.media_type)
        } else {
            let (score, violations) = score_quality_without_profile(&sized);
            (score, 0.0, violations)
        };
    let (availability_score, penalty, availability_violations) = score_availability(result);
    let title_bonus = score_title_match(&result.title, opts.search_query.as_deref());
    let freeleech_bonus = opts
        .quality_profile
        .as_ref()
        .map_or(0.0, |profile| score_freeleech(result, profile));
    let combined =
        (quality_score * 0.6 + availability_score + title_bonus + freeleech_bonus) * penalty;
    let combined = round1(combined);

    let custom_format_score = score_custom_formats(&result.title, &opts.custom_formats).score;
    let tag_bonus = calculate_tag_bonus(&result.title, &opts.preferred_tags);
    let seeder_penalty = seeder_penalty(result, opts);
    let identity_penalty = identity_penalty(result, opts);
    let audio = audio_fields(result, opts);
    let limit_violation = profile_limits::violation(result, opts);
    let total = round2(combined + tag_bonus + seeder_penalty + identity_penalty);

    let mut violations = quality_violations;
    violations.extend(availability_violations);

    ScoreOutcome {
        score: combined,
        breakdown: ScoreBreakdown {
            quality: round2(quality_score),
            seeders: round2(availability_score),
            size: round2(size_score),
            age: 0.0,
            title_match: round2(title_bonus),
            tag_bonus: round2(tag_bonus),
            custom_format_score,
            total,
            seeder_penalty: round2(seeder_penalty),
            identity_penalty: round2(identity_penalty),
            freeleech: round2(freeleech_bonus * penalty),
            limit_violation,
            language_rank: audio.language_rank,
            language_matches: audio.language_matches,
            audio_languages: audio.languages,
            audio_assumed: audio.assumed,
        },
        violations,
    }
}

/// `ReleaseRanker.calculate_score_breakdown/2`.
pub fn calculate_score_breakdown(result: &SearchResult, opts: &RankingOptions) -> ScoreBreakdown {
    score_result_with_options(result, opts).breakdown
}

/// `SearchScorer.score_result_with_breakdown/2` without a profile (the
/// search-all path's public helper).
pub fn score_result(result: &SearchResult, search_query: Option<&str>) -> ScoreBreakdown {
    let opts = RankingOptions {
        search_query: search_query.map(str::to_owned),
        ..RankingOptions::default()
    };
    calculate_score_breakdown(result, &opts)
}

/// `SearchScorer.score_quality/3` with a profile: the release's quality score
/// on the file scale (used by grab delay's upgrade cutoff check too).
pub fn score_quality(
    result: &SearchResult,
    profile: &QualityProfileView,
    media_type: MediaType,
) -> (f64, Vec<String>) {
    let scored = score_quality_result(result, profile, media_type);
    (scored.score, scored.violations)
}

fn score_quality_with_size(
    result: &SearchResult,
    profile: &QualityProfileView,
    media_type: MediaType,
) -> (f64, f64, Vec<String>) {
    let scored = score_quality_result(result, profile, media_type);
    (scored.score, scored.breakdown.file_size, scored.violations)
}

fn score_quality_result(
    result: &SearchResult,
    profile: &QualityProfileView,
    media_type: MediaType,
) -> mydia_quality::standards::QualityScoreResult {
    let parsed = result.quality.clone().unwrap_or_default();
    #[allow(
        clippy::cast_sign_loss,
        reason = "SearchResult.size is a non-negative byte count"
    )]
    let size = Some(result.size.max(0) as u64);
    let mut attrs = from_quality(&parsed, size, media_type);
    if attrs.resolution.is_none() {
        attrs.resolution = Some(ASSUMED_RESOLUTION.to_owned());
    }
    score_media_file(profile.quality_standards.as_ref(), &attrs)
}

fn score_quality_without_profile(result: &SearchResult) -> (f64, Vec<String>) {
    let is_nzb = result.download_protocol.as_deref() == Some("nzb");
    let quality_score = if is_nzb {
        let completion = result.nzb_completion.unwrap_or(1.0);
        (completion * 100.0).min(100.0)
    } else {
        result
            .seeders
            .map_or(0.0, |seeders| (seeders as f64).min(100.0))
    };
    (quality_score, Vec::new())
}

fn score_availability(result: &SearchResult) -> (f64, f64, Vec<String>) {
    let is_nzb = result.download_protocol.as_deref() == Some("nzb");
    if is_nzb {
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
    }
}

fn score_freeleech(result: &SearchResult, profile: &QualityProfileView) -> f64 {
    let prefer = profile
        .quality_standards
        .as_ref()
        .is_some_and(QualityStandards::prefers_freeleech);
    if !prefer {
        return 0.0;
    }
    result
        .terms
        .as_ref()
        .and_then(|terms| terms.download_volume_factor)
        .map_or(0.0, |factor| (1.0 - factor.clamp(0.0, 1.0)) * 10.0)
}

fn seeder_penalty(result: &SearchResult, opts: &RankingOptions) -> f64 {
    let Some(seeders) = result.seeders else {
        return 0.0;
    };
    let seeder_part = if seeders >= opts.min_seeders {
        0.0
    } else {
        -5.0
    };
    let ratio_part = match opts.min_ratio {
        Some(min_ratio) if !meets_ratio_minimum(seeders, result.leechers, min_ratio) => -5.0,
        _ => 0.0,
    };
    seeder_part + ratio_part
}

fn meets_ratio_minimum(seeders: i64, leechers: Option<i64>, min_ratio: f64) -> bool {
    let leechers = leechers.unwrap_or(0);
    let total = seeders + leechers;
    if total == 0 {
        true
    } else {
        (seeders as f64 / total as f64) >= min_ratio
    }
}

fn identity_penalty(result: &SearchResult, opts: &RankingOptions) -> f64 {
    const IDENTITY_PENALTY: f64 = -1000.0;
    if opts.media_type == MediaType::Movie {
        let parsed = parse_release_name(&result.title);
        if parsed.title.is_some() && (parsed.season.is_some() || !parsed.episodes.is_empty()) {
            return IDENTITY_PENALTY;
        }
        return 0.0;
    }
    if opts.expected_season.is_none() && opts.expected_episode.is_none() {
        return 0.0;
    }
    let parsed = parse_release_name(&result.title);
    if parsed.title.is_none() {
        return 0.0;
    }
    let season_ok = opts
        .expected_season
        .is_none_or(|expected| parsed.season == i32::try_from(expected).ok());
    let episode_ok = opts
        .expected_episode
        .is_none_or(|expected| parsed.primary_episode() == i32::try_from(expected).ok());
    if season_ok && episode_ok {
        0.0
    } else {
        IDENTITY_PENALTY
    }
}

#[derive(Debug, Clone, Default)]
struct AudioFields {
    languages: Vec<String>,
    assumed: bool,
    language_rank: usize,
    language_matches: usize,
}

fn audio_fields(result: &SearchResult, opts: &RankingOptions) -> AudioFields {
    let original = opts
        .audio_policy
        .as_ref()
        .and_then(|policy| policy.original_language.as_deref());
    let detected = ReleaseLanguages::detect(Some(&result.title), original);
    let (language_rank, language_matches) = opts.audio_policy.as_ref().map_or((0, 0), |policy| {
        (
            policy.rank(&detected.languages),
            policy.matches(&detected.languages),
        )
    });
    AudioFields {
        languages: detected.languages,
        assumed: detected.assumed,
        language_rank,
        language_matches,
    }
}

fn calculate_tag_bonus(title: &str, preferred_tags: &[String]) -> f64 {
    if preferred_tags.is_empty() {
        return 0.0;
    }
    let upper = title.to_uppercase();
    let matches = preferred_tags
        .iter()
        .filter(|tag| upper.contains(&tag.to_uppercase()))
        .count();
    matches as f64 * 10.0
}

fn reject_invalid_releases(results: Vec<SearchResult>) -> Vec<SearchResult> {
    results
        .into_iter()
        .filter(|result| match validate_release(&result.title) {
            Ok(()) => true,
            Err(reason) => {
                tracing::warn!(
                    title = %result.title,
                    reason,
                    "[ReleaseRanker] Filtered out (invalid release)"
                );
                false
            }
        })
        .collect()
}

fn filter_acceptable(results: Vec<SearchResult>, opts: &RankingOptions) -> Vec<SearchResult> {
    let now = opts.now.unwrap_or_else(Utc::now);
    results
        .into_iter()
        .filter(|result| {
            if let Some(tag) = blocking_tag(&result.title, &opts.blocked_tags) {
                tracing::info!(title = %result.title, tag = %tag, "[ReleaseRanker] Filtered out (blocked tag)");
                return false;
            }
            if let Some(name) = rejecting_format(&result.title, &opts.custom_formats) {
                tracing::info!(title = %result.title, format = %name, "[ReleaseRanker] Filtered out (custom format)");
                return false;
            }
            if !meets_post_age_minimum(result, opts.min_post_age_minutes, now) {
                tracing::info!(title = %result.title, "[ReleaseRanker] Filtered out (NZB posted too recently)");
                return false;
            }
            true
        })
        .collect()
}

fn blocking_tag(title: &str, blocked_tags: &[String]) -> Option<String> {
    let lower = title.to_lowercase();
    blocked_tags
        .iter()
        .find(|tag| lower.contains(&tag.to_lowercase()))
        .cloned()
}

fn rejecting_format(title: &str, custom_formats: &[CompiledFormat]) -> Option<String> {
    custom_formats
        .iter()
        .find(|format| format.reject && format.matches(title))
        .map(|format| format.name.clone())
}

fn meets_post_age_minimum(
    result: &SearchResult,
    min_post_age_minutes: Option<i64>,
    now: DateTime<Utc>,
) -> bool {
    let Some(minutes) = min_post_age_minutes.filter(|minutes| *minutes > 0) else {
        return true;
    };
    if result.download_protocol.as_deref() != Some("nzb") {
        return true;
    }
    let Some(posted) = result.usenet_date else {
        return true;
    };
    let cutoff = now - Duration::minutes(minutes);
    posted <= cutoff
}

fn reject_identity_mismatches(
    results: Vec<SearchResult>,
    opts: &RankingOptions,
) -> Vec<SearchResult> {
    if !opts.apply_identity_removal {
        return results;
    }
    let Some(target) = opts.identity_target.as_ref() else {
        return results;
    };
    results
        .into_iter()
        .filter(|result| {
            if let Some(reason) = crate::release_identity::mismatch_reason(&result.title, target) {
                tracing::info!(title = %result.title, reason, "[ReleaseRanker] Filtered out");
                false
            } else {
                true
            }
        })
        .collect()
}

fn reject_zero_title_match(
    ranked: Vec<RankedResult>,
    search_query: Option<&str>,
) -> Vec<RankedResult> {
    let Some(query) = search_query.filter(|query| !query.is_empty()) else {
        return ranked;
    };
    let _ = query;
    ranked
        .into_iter()
        .filter(|entry| {
            if entry.breakdown.title_match > 0.0 {
                true
            } else {
                tracing::info!(title = %entry.result.title, "[ReleaseRanker] Filtered out (zero title match)");
                false
            }
        })
        .collect()
}

fn quality_preference_index(result: &SearchResult, preferred: &[String]) -> usize {
    if preferred.is_empty() {
        return 0;
    }
    let resolution = effective_resolution(result.quality.as_ref());
    preferred
        .iter()
        .position(|candidate| candidate == resolution)
        .unwrap_or(999)
}

fn sink_limit_violations(ranked: Vec<RankedResult>, opts: &RankingOptions) -> Vec<RankedResult> {
    if profile_limits::enforced(opts) {
        return ranked;
    }
    let (clean, violating): (Vec<_>, Vec<_>) = ranked
        .into_iter()
        .partition(|entry| entry.breakdown.limit_violation.is_none());
    clean.into_iter().chain(violating).collect()
}

fn sink_identity_mismatches(ranked: Vec<RankedResult>, opts: &RankingOptions) -> Vec<RankedResult> {
    let Some(target) = opts.identity_target.as_ref() else {
        return ranked;
    };
    if opts.apply_identity_removal {
        return ranked;
    }
    let (matches, mismatches): (Vec<_>, Vec<_>) = ranked.into_iter().partition(|entry| {
        crate::release_identity::mismatch_reason(&entry.result.title, target).is_none()
    });
    matches.into_iter().chain(mismatches).collect()
}

/// `ReleaseRanker.build_filter_stats/2`: the `filter_stats` activity payload.
pub fn build_filter_stats(results: &[SearchResult], opts: &RankingOptions) -> Value {
    let scored = score_all_with_reasons(results, opts);
    let mut rejection_counts: HashMap<String, usize> = HashMap::new();
    for row in &scored {
        if let Some(reason) = &row.rejection_reason {
            let prefix = reason.split(':').next().unwrap_or("unknown").to_owned();
            *rejection_counts.entry(prefix).or_insert(0) += 1;
        }
    }
    let details: Vec<Value> = scored.iter().take(10).map(filter_stat_row).collect();
    json!({
        "total_results": results.len(),
        "rejection_counts": rejection_counts,
        "results": details,
    })
}

#[derive(Debug, Clone)]
struct ScoredRow {
    title: String,
    seeders: Option<i64>,
    size_mb: f64,
    resolution: Option<String>,
    status: &'static str,
    rejection_reason: Option<String>,
    score: f64,
    custom_format_score: i32,
    seeder_penalty: f64,
    identity_penalty: f64,
    audio: AudioFields,
}

fn score_all_with_reasons(results: &[SearchResult], opts: &RankingOptions) -> Vec<ScoredRow> {
    let mut rows: Vec<ScoredRow> = results
        .iter()
        .map(|result| {
            let audio = audio_fields(result, opts);
            let size_mb = round1(result.size as f64 / 1_048_576.0);
            let resolution = result
                .quality
                .as_ref()
                .and_then(|quality| quality.resolution.clone());
            if let Some(reason) = get_rejection_reason(result, opts) {
                ScoredRow {
                    title: result.title.clone(),
                    seeders: result.seeders,
                    size_mb,
                    resolution,
                    status: "rejected",
                    rejection_reason: Some(reason),
                    score: 0.0,
                    custom_format_score: 0,
                    seeder_penalty: 0.0,
                    identity_penalty: 0.0,
                    audio,
                }
            } else {
                let breakdown = calculate_score_breakdown(result, opts);
                ScoredRow {
                    title: result.title.clone(),
                    seeders: result.seeders,
                    size_mb,
                    resolution,
                    status: "accepted",
                    rejection_reason: None,
                    score: breakdown.total,
                    custom_format_score: breakdown.custom_format_score,
                    seeder_penalty: breakdown.seeder_penalty,
                    identity_penalty: breakdown.identity_penalty,
                    audio,
                }
            }
        })
        .collect();

    let tier = |row: &ScoredRow| -> u8 { u8::from(row.identity_penalty < 0.0) };
    rows.sort_by(|left, right| {
        tier(left)
            .cmp(&tier(right))
            .then_with(|| left.audio.language_rank.cmp(&right.audio.language_rank))
            .then_with(|| {
                right
                    .audio
                    .language_matches
                    .cmp(&left.audio.language_matches)
            })
            .then_with(|| right.custom_format_score.cmp(&left.custom_format_score))
            .then_with(|| {
                right
                    .score
                    .partial_cmp(&left.score)
                    .unwrap_or(Ordering::Equal)
            })
    });
    rows
}

fn get_rejection_reason(result: &SearchResult, opts: &RankingOptions) -> Option<String> {
    if let Err(reason) = validate_release(&result.title) {
        return Some(format!("invalid: {reason}"));
    }
    if let Some(tag) = blocking_tag(&result.title, &opts.blocked_tags) {
        return Some(format!("blocked_tag: {tag}"));
    }
    if let Some(name) = rejecting_format(&result.title, &opts.custom_formats) {
        return Some(format!("custom_format: {name}"));
    }
    if profile_limits::enforced(opts)
        && let Some(limit) = profile_limits::violation(result, opts)
    {
        return Some(limit);
    }
    if let Some(target) = opts.identity_target.as_ref()
        && let Some(reason) = crate::release_identity::mismatch_reason(&result.title, target)
    {
        return Some(reason.to_owned());
    }
    None
}

fn filter_stat_row(row: &ScoredRow) -> Value {
    let mut object = serde_json::Map::new();
    object.insert("title".to_owned(), json!(row.title));
    object.insert("score".to_owned(), json!(row.score));
    object.insert("seeders".to_owned(), json!(row.seeders));
    object.insert("size_mb".to_owned(), json!(row.size_mb));
    object.insert("resolution".to_owned(), json!(row.resolution));
    object.insert("status".to_owned(), json!(row.status));
    object.insert("audio_languages".to_owned(), json!(row.audio.languages));
    object.insert("audio_assumed".to_owned(), json!(row.audio.assumed));
    object.insert("language_rank".to_owned(), json!(row.audio.language_rank));
    if let Some(reason) = &row.rejection_reason {
        object.insert("rejection_reason".to_owned(), json!(reason));
    }
    if row.status == "accepted" {
        let penalized = row.seeder_penalty < 0.0 || row.identity_penalty < 0.0;
        object.insert("penalized".to_owned(), json!(penalized));
        object.insert(
            "penalties".to_owned(),
            json!({
                "seeder_penalty": row.seeder_penalty,
                "identity_penalty": row.identity_penalty,
            }),
        );
    }
    Value::Object(object)
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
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

/// `ReleaseRanker.reject_identity_mismatches` exposed for the shared selection
/// path's tests (identical to the private stage).
#[allow(
    dead_code,
    reason = "kept for tests and callers ranking identity directly"
)]
pub fn identity_matches(result: &SearchResult, target: &ReleaseIdentityTarget) -> bool {
    matches!(check(&result.title, target), IdentityVerdict::Match)
}
