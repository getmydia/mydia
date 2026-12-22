#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

pub mod title_zone;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

use crate::candidate::{Candidate, Label};
use crate::config;
use crate::text;
use crate::title_assembler;
use crate::token::Token;
use crate::{EngineFlags, MediaType, TargetContext};

#[derive(Debug, Clone, PartialEq)]
pub struct QualityToken {
    pub label: Label,
    pub value: String,
    pub token: Token,
    pub confidence: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolverResult {
    pub r#type: MediaType,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episodes: Option<Vec<i32>>,
    pub quality_tokens: Vec<QualityToken>,
    pub release_group: Option<String>,
    pub language: Option<String>,
    pub all_tokens: Vec<Token>,
    pub field_confidence: BTreeMap<String, f64>,
    pub engine_flags: Option<EngineFlags>,
    pub binding_confidence: Option<f64>,
}

type Slate = (Token, Vec<Candidate>);
type TokenKey = (usize, usize);

const SINGLETON_LABELS: [Label; 9] = [
    Label::Year,
    Label::Resolution,
    Label::EpisodeMarker,
    Label::SeasonMarker,
    Label::Source,
    Label::Codec,
    Label::ReleaseGroup,
    Label::Language,
    Label::StreamingService,
];

const QUALITY_LABELS: [Label; 7] = [
    Label::Resolution,
    Label::Source,
    Label::Codec,
    Label::Hdr,
    Label::Audio,
    Label::Proper,
    Label::Repack,
];

const MULTI_QUALITY_LABELS: [Label; 2] = [Label::Audio, Label::Hdr];

const VOCAB_MIN_CONFIDENCE: f64 = 0.4;

static MARKER_SXXEYY: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^[Ss]([0-9]{1,3})(?:[-\s.]?[Ee]([0-9]{1,4}))?")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static MARKER_AXB: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^([0-9]{1,3})[xX]([0-9]{1,4})$")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static MARKER_SEASON_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^[Ss]([0-9]{1,3})$")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static MARKER_VERBOSE_SEASON: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^season$")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static MARKER_ABSOLUTE_EPISODE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^[Ee]([0-9]{2,4})$")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static ADDITIONAL_EPISODES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[Ee]([0-9]{1,4})(?:[-–][Ee]?([0-9]{1,4}))?").expect("static pattern")
});

static CONTINUATION_CHAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[Ee][0-9]{1,4}[-–][0-9]{1,4}((?:[-–][0-9]{1,4})+)").expect("static pattern")
});

static DIGITS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([0-9]{1,4})").expect("static pattern"));

static CONTINUATION_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[Ee][0-9]{1,4}(?:[-–][Ee]?[0-9]{1,4})?$").expect("static pattern")
});

static CONTINUATION_EPISODES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[Ee]([0-9]{1,4})(?:[-–][Ee]?([0-9]{1,4}))?$").expect("static pattern")
});

pub fn resolve(tokens: &[Token], target: Option<&TargetContext>) -> ResolverResult {
    let boundary = title_boundary_for(tokens);

    let per_token = per_token_best(tokens);
    let per_token = title_zone::reclaim(per_token, boundary);
    let (assignments, demoted_tokens) = resolve_singleton_conflicts(per_token);
    let assignments_map = group_assignments_by_token(&assignments);

    let (season, episodes, episode_token, episode_conf) =
        extract_episode_info(tokens, &assignments_map);

    let year_pick = pick_assignment(&assignments, Label::Year);
    let year_value = pick_year_value(year_pick);
    let year_confidence = pick_confidence(year_pick);

    let quality_tokens = collect_quality_tokens(&assignments, boundary);
    let release_group = pick_release_group(&assignments);
    let language = pick_language(&assignments);

    let inferred_type = infer_type(episode_token.as_ref(), year_pick);

    let (title_value, title_confidence) =
        assemble_title(tokens, &assignments_map, &demoted_tokens, boundary);

    let mut result = ResolverResult {
        r#type: inferred_type,
        title: title_value,
        year: year_value,
        season,
        episodes,
        quality_tokens,
        release_group,
        language,
        all_tokens: tokens.to_vec(),
        field_confidence: BTreeMap::new(),
        engine_flags: None,
        binding_confidence: None,
    };

    put_field_confidence(&mut result, "year", year_confidence);
    let season_conf = if episode_token.is_some() {
        episode_conf
    } else {
        None
    };
    put_field_confidence(&mut result, "season", season_conf);
    put_field_confidence(&mut result, "episodes", episode_conf);
    put_field_confidence(&mut result, "title", Some(title_confidence));
    apply_quality_confidence(&mut result);
    apply_release_group_confidence(&mut result, &assignments);
    apply_language_confidence(&mut result, &assignments);
    apply_target_binding(&mut result, target);

    result
}

fn per_token_best(tokens: &[Token]) -> Vec<Slate> {
    tokens
        .iter()
        .map(|token| {
            let mut groups: Vec<(Label, Vec<Candidate>)> = Vec::new();
            for candidate in &token.candidates {
                match groups
                    .iter_mut()
                    .find(|(label, _)| *label == candidate.label)
                {
                    Some((_, group)) => group.push(candidate.clone()),
                    None => groups.push((candidate.label, vec![candidate.clone()])),
                }
            }
            let best: Vec<Candidate> = groups
                .into_iter()
                .map(|(_, group)| max_by_confidence(&group))
                .filter(|candidate| !drop_weak_vocab(candidate))
                .collect();
            (token.clone(), best)
        })
        .collect()
}

fn max_by_confidence(candidates: &[Candidate]) -> Candidate {
    let mut best: Option<&Candidate> = None;
    for candidate in candidates {
        if best.is_none_or(|current| candidate.confidence > current.confidence) {
            best = Some(candidate);
        }
    }
    best.cloned().unwrap_or(Candidate {
        label: Label::TitleCandidate,
        value: None,
        confidence: 0.0,
        zone: None,
    })
}

fn drop_weak_vocab(candidate: &Candidate) -> bool {
    matches!(
        candidate.label,
        Label::Source
            | Label::Codec
            | Label::Hdr
            | Label::Audio
            | Label::Language
            | Label::StreamingService
            | Label::ReleaseGroup
    ) && candidate.confidence < VOCAB_MIN_CONFIDENCE
}

fn resolve_singleton_conflicts(
    per_token: Vec<Slate>,
) -> (Vec<(Token, Candidate)>, HashMap<TokenKey, Vec<Candidate>>) {
    let mut per_token = per_token;
    let mut demoted: HashMap<TokenKey, Vec<Candidate>> = HashMap::new();

    for label in SINGLETON_LABELS {
        let contenders: Vec<(TokenKey, Candidate)> = per_token
            .iter()
            .filter_map(|(token, cands)| {
                cands
                    .iter()
                    .find(|candidate| candidate.label == label)
                    .map(|candidate| (token_key(token), candidate.clone()))
            })
            .collect();

        if contenders.len() <= 1 {
            continue;
        }

        let winner_idx = contenders.iter().enumerate().skip(1).fold(
            0usize,
            |best_idx, (idx, (_, candidate))| {
                let winner = &contenders[best_idx].1;
                let better = candidate.confidence > winner.confidence
                    || (candidate.confidence == winner.confidence
                        && tie_rank(candidate) > tie_rank(winner));
                if better { idx } else { best_idx }
            },
        );
        let losers: Vec<&(TokenKey, Candidate)> = contenders
            .iter()
            .enumerate()
            .filter(|(idx, _)| *idx != winner_idx)
            .map(|(_, pair)| pair)
            .collect();

        let loser_keys: HashSet<TokenKey> = losers.iter().map(|(key, _)| *key).collect();
        for (token, cands) in &mut per_token {
            if loser_keys.contains(&token_key(token)) {
                cands.retain(|candidate| candidate.label != label);
            }
        }
        for (key, candidate) in losers {
            demoted
                .entry(*key)
                .or_default()
                .insert(0, candidate.clone());
        }
    }

    let assignments = per_token
        .into_iter()
        .flat_map(|(token, cands)| {
            cands
                .into_iter()
                .map(move |candidate| (token.clone(), candidate))
        })
        .collect();
    (assignments, demoted)
}

fn tie_rank(candidate: &Candidate) -> u8 {
    u8::from(candidate.label == Label::Source && candidate.value.as_deref() == Some("REMUX"))
}

fn build_assignments_map(assignments: &[(Token, Candidate)]) -> HashMap<TokenKey, Vec<Candidate>> {
    let mut map: HashMap<TokenKey, Vec<Candidate>> = HashMap::new();
    for (token, candidate) in assignments {
        map.entry(token_key(token))
            .or_default()
            .insert(0, candidate.clone());
    }
    map
}

fn group_assignments_by_token(
    assignments: &[(Token, Candidate)],
) -> HashMap<TokenKey, Vec<Candidate>> {
    build_assignments_map(assignments)
}

fn extract_episode_info(
    tokens: &[Token],
    assignments_map: &HashMap<TokenKey, Vec<Candidate>>,
) -> (Option<i32>, Option<Vec<i32>>, Option<Token>, Option<f64>) {
    let marker = tokens.iter().find(|token| {
        assignments_map
            .get(&token_key(token))
            .is_some_and(|cands| cands.iter().any(|c| c.label == Label::EpisodeMarker))
    });

    let Some(token) = marker else {
        return season_only(tokens, assignments_map);
    };

    let parsed = parse_episode_marker(&token.value);
    let (season, episodes) =
        if parsed.0.is_none() && matches!(&parsed.1, Some(list) if list.is_empty()) {
            verbose_season_extract(tokens, token)
        } else {
            parsed
        };
    let extended = extend_with_adjacent(tokens, token, episodes);
    let marker_cand = assignments_map
        .get(&token_key(token))
        .and_then(|cands| cands.iter().find(|c| c.label == Label::EpisodeMarker));
    let confidence = marker_cand.map_or(0.95, |candidate| candidate.confidence);
    (season, extended, Some(token.clone()), Some(confidence))
}

fn verbose_season_extract(tokens: &[Token], marker: &Token) -> (Option<i32>, Option<Vec<i32>>) {
    let start = tokens
        .iter()
        .position(|token| token_key(token) == token_key(marker))
        .map_or(tokens.len(), |idx| idx + 1);
    let after_marker = &tokens[start.min(tokens.len())..];
    let Some((season_token, rest)) = after_marker.split_first() else {
        return (None, None);
    };
    let Some(season) = parse_i32_full(&season_token.value) else {
        return (None, None);
    };
    let episodes = verbose_episode_extract(rest).unwrap_or_default();
    (Some(season), Some(episodes))
}

fn verbose_episode_extract(rest: &[Token]) -> Option<Vec<i32>> {
    let word = rest.first()?;
    let ep_token = rest.get(1)?;
    if word.value.to_lowercase() != "episode" {
        return None;
    }
    let bytes = ep_token.value.as_bytes();
    let mut end = 0usize;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == 0 {
        return None;
    }
    if end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
        return None;
    }
    let digits = &ep_token.value[..end];
    let value = digits.parse::<i32>().ok()?;
    Some(vec![value])
}

fn season_only(
    tokens: &[Token],
    assignments_map: &HashMap<TokenKey, Vec<Candidate>>,
) -> (Option<i32>, Option<Vec<i32>>, Option<Token>, Option<f64>) {
    let season_token = tokens.iter().find(|token| {
        assignments_map
            .get(&token_key(token))
            .is_some_and(|cands| cands.iter().any(|c| c.label == Label::SeasonMarker))
    });
    let Some(token) = season_token else {
        return (None, None, None, None);
    };
    let (season, episodes) = parse_episode_marker(&token.value);
    if season.is_none() && episodes.is_none() {
        return (None, None, None, None);
    }
    (season, episodes, Some(token.clone()), Some(0.9))
}

fn parse_episode_marker(value: &str) -> (Option<i32>, Option<Vec<i32>>) {
    if let Some(result) = parse_sxxexx(value) {
        return result;
    }
    if let Some(result) = parse_axb(value) {
        return result;
    }
    if let Some(result) = parse_season_only(value) {
        return result;
    }
    if let Some(result) = parse_verbose_season(value) {
        return result;
    }
    if let Some(result) = parse_absolute_episode(value) {
        return result;
    }
    (None, None)
}

fn parse_verbose_season(value: &str) -> Option<(Option<i32>, Option<Vec<i32>>)> {
    MARKER_VERBOSE_SEASON
        .is_match(value)
        .then_some((None, Some(Vec::new())))
}

fn parse_sxxexx(value: &str) -> Option<(Option<i32>, Option<Vec<i32>>)> {
    let captures = MARKER_SXXEYY.captures(value)?;
    let season_str = captures.get(1)?;
    let season = season_str.as_str().parse::<i32>().ok()?;
    let Some(ep_str) = captures.get(2) else {
        return Some((Some(season), Some(Vec::new())));
    };
    let first_ep = ep_str.as_str().parse::<i32>().ok()?;
    let rest = additional_episodes(value);
    let mut episodes = vec![first_ep];
    episodes.extend(rest);
    Some((Some(season), Some(dedupe_sorted(episodes))))
}

fn parse_axb(value: &str) -> Option<(Option<i32>, Option<Vec<i32>>)> {
    let captures = MARKER_AXB.captures(value)?;
    let season = captures.get(1)?.as_str().parse::<i32>().ok()?;
    let episode = captures.get(2)?.as_str().parse::<i32>().ok()?;
    Some((Some(season), Some(vec![episode])))
}

fn parse_season_only(value: &str) -> Option<(Option<i32>, Option<Vec<i32>>)> {
    let captures = MARKER_SEASON_ONLY.captures(value)?;
    let season = captures.get(1)?.as_str().parse::<i32>().ok()?;
    Some((Some(season), Some(Vec::new())))
}

fn parse_absolute_episode(value: &str) -> Option<(Option<i32>, Option<Vec<i32>>)> {
    let captures = MARKER_ABSOLUTE_EPISODE.captures(value)?;
    let episode = captures.get(1)?.as_str().parse::<i32>().ok()?;
    Some((Some(1), Some(vec![episode])))
}

fn additional_episodes(value: &str) -> Vec<i32> {
    let mut result = Vec::new();
    for (index, captures) in ADDITIONAL_EPISODES.captures_iter(value).enumerate() {
        let Some(start_match) = captures.get(1) else {
            continue;
        };
        match captures.get(2) {
            Some(end_match) => {
                let expanded = range_expand(start_match.as_str(), end_match.as_str());
                if index == 0 {
                    result.extend(expanded.into_iter().skip(1));
                } else {
                    result.extend(expanded);
                }
            }
            None => {
                if index != 0 {
                    if let Ok(ep) = start_match.as_str().parse::<i32>() {
                        result.push(ep);
                    }
                }
            }
        }
    }
    result.extend(continuation_chain(value));
    result
}

fn continuation_chain(value: &str) -> Vec<i32> {
    let Some(captures) = CONTINUATION_CHAIN.captures(value) else {
        return Vec::new();
    };
    let Some(tail) = captures.get(1) else {
        return Vec::new();
    };
    DIGITS
        .captures_iter(tail.as_str())
        .filter_map(|captures| captures.get(1).and_then(|m| m.as_str().parse::<i32>().ok()))
        .collect()
}

fn range_expand(start: &str, end: &str) -> Vec<i32> {
    let start_val = start.parse::<i32>().unwrap_or_default();
    let end_val = end.parse::<i32>().unwrap_or_default();
    if start_val <= end_val {
        (start_val..=end_val).collect()
    } else {
        vec![start_val]
    }
}

fn extend_with_adjacent(
    tokens: &[Token],
    marker: &Token,
    episodes: Option<Vec<i32>>,
) -> Option<Vec<i32>> {
    let start = tokens
        .iter()
        .position(|token| token_key(token) == token_key(marker))
        .map_or(tokens.len(), |idx| idx + 1);
    let after_marker = &tokens[start.min(tokens.len())..];
    let extra: Vec<i32> = after_marker
        .iter()
        .take_while(|token| CONTINUATION_TOKEN.is_match(&token.value))
        .flat_map(continuation_episodes)
        .collect();
    match episodes {
        None => None,
        Some(list) if list.is_empty() && extra.is_empty() => Some(Vec::new()),
        Some(list) => {
            let mut combined = list;
            combined.extend(extra);
            Some(dedupe_sorted(combined))
        }
    }
}

fn continuation_episodes(token: &Token) -> Vec<i32> {
    let Some(captures) = CONTINUATION_EPISODES.captures(&token.value) else {
        return Vec::new();
    };
    let Some(single) = captures.get(1) else {
        return Vec::new();
    };
    if let Some(end) = captures.get(2) {
        range_expand(single.as_str(), end.as_str())
    } else {
        single
            .as_str()
            .parse::<i32>()
            .map(|ep| vec![ep])
            .unwrap_or_default()
    }
}

fn dedupe_sorted(mut list: Vec<i32>) -> Vec<i32> {
    list.sort_unstable();
    list.dedup();
    list
}

fn infer_type(episode_token: Option<&Token>, year_pick: Option<&(Token, Candidate)>) -> MediaType {
    if episode_token.is_some() {
        MediaType::TvShow
    } else if year_pick.is_some() {
        MediaType::Movie
    } else {
        MediaType::Unknown
    }
}

fn assemble_title(
    tokens: &[Token],
    assignments_map: &HashMap<TokenKey, Vec<Candidate>>,
    demoted_tokens: &HashMap<TokenKey, Vec<Candidate>>,
    boundary: Option<usize>,
) -> (Option<String>, f64) {
    let title_tokens: Vec<Token> = tokens
        .iter()
        .filter(|token| {
            let cands = assignments_map
                .get(&token_key(token))
                .map_or(&[][..], Vec::as_slice);
            title_token(cands)
        })
        .cloned()
        .collect();

    let title_value = title_assembler::assemble(&title_tokens, boundary);
    let confidence = if title_value.is_none() {
        0.0
    } else if title_tokens.is_empty() {
        0.5
    } else {
        mean_title_confidence(&title_tokens, assignments_map, demoted_tokens)
    };
    (title_value, confidence)
}

fn title_token(cands: &[Candidate]) -> bool {
    if cands.is_empty() {
        return true;
    }
    max_by_confidence(cands).label == Label::TitleCandidate
}

fn mean_title_confidence(
    title_tokens: &[Token],
    assignments_map: &HashMap<TokenKey, Vec<Candidate>>,
    demoted_tokens: &HashMap<TokenKey, Vec<Candidate>>,
) -> f64 {
    let confidences: Vec<f64> = title_tokens
        .iter()
        .map(|token| match assignments_map.get(&token_key(token)) {
            None => degraded_confidence(demoted_tokens, token),
            Some(cands) if cands.is_empty() => degraded_confidence(demoted_tokens, token),
            Some(cands) => cands
                .iter()
                .map(|candidate| candidate.confidence)
                .fold(f64::NEG_INFINITY, f64::max),
        })
        .collect();
    if confidences.is_empty() {
        0.5
    } else {
        let sum: f64 = confidences.iter().sum();
        sum / confidences.len() as f64
    }
}

fn degraded_confidence(demoted_tokens: &HashMap<TokenKey, Vec<Candidate>>, token: &Token) -> f64 {
    match demoted_tokens.get(&token_key(token)) {
        Some(candidates) => match candidates.first() {
            Some(candidate) => candidate.confidence * 0.5,
            None => 0.3,
        },
        None => 0.3,
    }
}

fn put_field_confidence(result: &mut ResolverResult, field: &str, value: Option<f64>) {
    if let Some(value) = value {
        result.field_confidence.insert(field.to_string(), value);
    }
}

fn apply_quality_confidence(result: &mut ResolverResult) {
    let entries: Vec<(String, f64)> = result
        .quality_tokens
        .iter()
        .filter(|entry| !matches!(entry.label, Label::Proper | Label::Repack))
        .filter_map(|entry| {
            let key = match entry.label {
                Label::Resolution => "resolution",
                Label::Source => "source",
                Label::Codec => "codec",
                Label::Hdr => "hdr_format",
                Label::Audio => "audio",
                _ => return None,
            };
            Some((key.to_string(), entry.confidence))
        })
        .collect();
    for (key, confidence) in entries {
        result.field_confidence.insert(key, confidence);
    }
}

fn apply_release_group_confidence(result: &mut ResolverResult, assignments: &[(Token, Candidate)]) {
    if result.release_group.is_none() {
        return;
    }
    if let Some((_, candidate)) = pick_assignment(assignments, Label::ReleaseGroup) {
        result
            .field_confidence
            .insert("release_group".to_string(), candidate.confidence);
    }
}

fn apply_language_confidence(result: &mut ResolverResult, assignments: &[(Token, Candidate)]) {
    if result.language.is_none() {
        return;
    }
    if let Some((_, candidate)) = pick_assignment(assignments, Label::Language) {
        result
            .field_confidence
            .insert("language".to_string(), candidate.confidence);
    }
}

fn pick_assignment(
    assignments: &[(Token, Candidate)],
    label: Label,
) -> Option<&(Token, Candidate)> {
    let mut best: Option<&(Token, Candidate)> = None;
    for pair in assignments {
        if pair.1.label != label {
            continue;
        }
        if best.is_none_or(|current| pair.1.confidence > current.1.confidence) {
            best = Some(pair);
        }
    }
    best
}

fn pick_year_value(pick: Option<&(Token, Candidate)>) -> Option<i32> {
    let (token, _) = pick?;
    parse_leading_i32(&token.value)
}

fn pick_confidence(pick: Option<&(Token, Candidate)>) -> Option<f64> {
    pick.map(|(_, candidate)| candidate.confidence)
}

fn collect_quality_tokens(
    assignments: &[(Token, Candidate)],
    boundary: Option<usize>,
) -> Vec<QualityToken> {
    let mut result = Vec::new();
    for label in QUALITY_LABELS {
        let entries: Vec<&(Token, Candidate)> = assignments
            .iter()
            .filter(|(_, candidate)| candidate.label == label)
            .collect();
        if entries.is_empty() {
            continue;
        }
        if MULTI_QUALITY_LABELS.contains(&label) {
            let filtered: Vec<&(Token, Candidate)> = entries
                .into_iter()
                .filter(|(token, _)| !title_zone::title_word_tag(token, assignments, boundary))
                .collect();
            result.extend(filtered.into_iter().map(to_quality_entry));
        } else {
            let best =
                entries
                    .into_iter()
                    .fold(None, |best: Option<&(Token, Candidate)>, entry| {
                        if best.is_none_or(|current| entry.1.confidence > current.1.confidence) {
                            Some(entry)
                        } else {
                            best
                        }
                    });
            if let Some(entry) = best {
                result.push(to_quality_entry(entry));
            }
        }
    }
    result
}

fn to_quality_entry(entry: &(Token, Candidate)) -> QualityToken {
    let (token, candidate) = entry;
    QualityToken {
        label: candidate.label,
        value: candidate
            .value
            .clone()
            .unwrap_or_else(|| token.value.clone()),
        token: token.clone(),
        confidence: candidate.confidence,
    }
}

fn pick_release_group(assignments: &[(Token, Candidate)]) -> Option<String> {
    let pick = pick_assignment(assignments, Label::ReleaseGroup)?;
    match &pick.1.value {
        Some(value) => Some(value.clone()),
        None => Some(pick.0.value.clone()),
    }
}

fn pick_language(assignments: &[(Token, Candidate)]) -> Option<String> {
    let pick = pick_assignment(assignments, Label::Language)?;
    match &pick.1.value {
        Some(value) => Some(value.clone()),
        None => Some(pick.0.value.clone()),
    }
}

fn title_boundary_for(tokens: &[Token]) -> Option<usize> {
    let anchors: Vec<usize> = tokens
        .iter()
        .flat_map(|token| {
            token
                .candidates
                .iter()
                .filter(|candidate| {
                    matches!(
                        candidate.label,
                        Label::Year | Label::Resolution | Label::EpisodeMarker
                    )
                })
                .map(move |_| token.byte_offset)
        })
        .collect();
    anchors.into_iter().min()
}

fn apply_target_binding(result: &mut ResolverResult, target: Option<&TargetContext>) {
    let Some(target) = target else {
        return;
    };
    let parsed_title_unbound = result.title.clone();
    let locked_year = target.year.or(result.year);
    result.r#type = target.media_type;
    result.title = Some(target.title.clone());
    result.year = locked_year;

    let binding_confidence = compute_binding_confidence(parsed_title_unbound.as_deref(), target);
    let mut flags = result.engine_flags.take().unwrap_or_default();
    if binding_confidence < 0.5 {
        flags.binding_suspect = true;
        flags.parsed_title_unbound = parsed_title_unbound;
    }
    let out_of_range = season_out_of_range(result.season, &target.known_seasons);
    if out_of_range {
        flags.season_out_of_range = true;
    }
    result.engine_flags = if !flags.binding_suspect
        && flags.parsed_title_unbound.is_none()
        && !flags.season_out_of_range
    {
        None
    } else {
        Some(flags)
    };

    if out_of_range {
        let suggest = config::suggest_threshold();
        let current = result
            .field_confidence
            .get("season")
            .copied()
            .map_or(suggest, |value| value.min(suggest));
        result
            .field_confidence
            .insert("season".to_string(), current);
    }
    if target.year.is_some() {
        result.field_confidence.insert("year".to_string(), 1.0);
    }
    result.binding_confidence = Some(binding_confidence);
}

fn compute_binding_confidence(parsed_title: Option<&str>, target: &TargetContext) -> f64 {
    let Some(parsed_title) = parsed_title else {
        return 0.0;
    };
    let targets: Vec<&str> = std::iter::once(target.title.as_str())
        .chain(target.alt_titles.iter().map(String::as_str))
        .filter(|title| !title.is_empty())
        .collect();
    if targets.is_empty() {
        return 0.0;
    }
    targets
        .into_iter()
        .map(|title| text::title_similarity(parsed_title, title))
        .fold(f64::NEG_INFINITY, f64::max)
}

fn season_out_of_range(season: Option<i32>, known_seasons: &[i32]) -> bool {
    match season {
        None => false,
        Some(_) if known_seasons.is_empty() => false,
        Some(season) => !known_seasons.contains(&season),
    }
}

fn parse_leading_i32(value: &str) -> Option<i32> {
    let bytes = value.as_bytes();
    let mut index = 0usize;
    if index < bytes.len() && matches!(bytes[index], b'+' | b'-') {
        index += 1;
    }
    let digit_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == digit_start {
        return None;
    }
    value[..index].parse::<i32>().ok()
}

fn parse_i32_full(value: &str) -> Option<i32> {
    if value.is_empty() {
        return None;
    }
    let bytes = value.as_bytes();
    let mut index = 0usize;
    if matches!(bytes[0], b'+' | b'-') {
        index += 1;
    }
    let digit_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == digit_start || index != bytes.len() {
        return None;
    }
    value.parse::<i32>().ok()
}

fn token_key(token: &Token) -> TokenKey {
    (token.byte_offset, token.byte_length)
}
