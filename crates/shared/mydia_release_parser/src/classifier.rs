use std::collections::HashSet;

use crate::candidate::{Candidate, Label, Zone};
use crate::token::{BracketContext, Token};
use crate::tokenizer::Anchors;
use crate::vocabulary;
use crate::vocabulary_entry::VocabularyEntry;

const TITLE_FALLBACK_MAX_CONFIDENCE: f64 = 0.6;
const TITLE_FALLBACK_MIN_CONFIDENCE: f64 = 0.15;

const CAM_TITLE_WORDS: [&str; 4] = ["SCREENER", "WORKPRINT", "TELECINE", "TELESYNC"];

pub fn classify(tokens: &[Token], anchors: &Anchors) -> Vec<Token> {
    let boundary = title_boundary(anchors);
    let total_tokens = tokens.len();
    let tag_groups = tag_groups(tokens, anchors);

    let mut classified: Vec<Token> = tokens
        .iter()
        .enumerate()
        .map(|(index, token)| {
            let zone = zone_for(token, boundary);
            let candidates = candidates_for(token, anchors, zone, index, total_tokens, &tag_groups);
            Token {
                candidates,
                ..token.clone()
            }
        })
        .collect();

    classified = demote_episode_title_sources(classified);
    classified
}

fn demote_episode_title_sources(tokens: Vec<Token>) -> Vec<Token> {
    let Some(marker_idx) = tokens.iter().position(episode_marker) else {
        return tokens;
    };
    let mut tokens = tokens;
    let rest: Vec<Token> = tokens.drain(marker_idx + 1..).collect();
    let marker = tokens.remove(marker_idx);
    let span_len = rest
        .iter()
        .position(|token| !(token.candidates.is_empty() || cam_title_word(token)))
        .unwrap_or(rest.len());
    let mut iter = rest.into_iter();
    let span: Vec<Token> = iter.by_ref().take(span_len).collect();
    let tail: Vec<Token> = iter.collect();
    let span = demote_cam_title_words(span);
    tokens.push(marker);
    tokens.extend(span);
    tokens.extend(tail);
    tokens
}

fn demote_cam_title_words(span: Vec<Token>) -> Vec<Token> {
    if span.iter().any(|token| token.candidates.is_empty()) {
        span.into_iter().map(demote_cam_title_word).collect()
    } else {
        span
    }
}

fn demote_cam_title_word(token: Token) -> Token {
    if cam_title_word(&token) && token.value.to_uppercase() != token.value {
        Token {
            candidates: Vec::new(),
            ..token
        }
    } else {
        token
    }
}

fn cam_title_word(token: &Token) -> bool {
    if token.candidates.is_empty() {
        return false;
    }
    CAM_TITLE_WORDS.contains(&token.value.to_uppercase().as_str())
        && token
            .candidates
            .iter()
            .all(|candidate| candidate.label == Label::Source)
}

fn episode_marker(token: &Token) -> bool {
    token
        .candidates
        .iter()
        .any(|candidate| candidate.label == Label::EpisodeMarker)
}

fn candidates_for(
    token: &Token,
    anchors: &Anchors,
    zone: Zone,
    index: usize,
    total: usize,
    tag_groups: &HashSet<(usize, usize)>,
) -> Vec<Candidate> {
    let mut anchor_candidates = anchor_candidates(token, anchors, zone);
    let tag_group = tag_groups.contains(&token_key(token));
    let vocab_candidates = vocab_candidates(token, zone, tag_group);
    anchor_candidates.extend(vocab_candidates);
    if anchor_candidates.is_empty() {
        if zone == Zone::Title {
            vec![title_fallback_candidate(index, total)]
        } else {
            Vec::new()
        }
    } else {
        anchor_candidates
    }
}

fn anchor_candidates(token: &Token, anchors: &Anchors, zone: Zone) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for (anchor_pos, label, confidence) in [
        (anchors.year, Label::Year, 0.95),
        (anchors.resolution, Label::Resolution, 0.98),
        (anchors.episode_marker, Label::EpisodeMarker, 0.98),
    ] {
        if let Some(pos) = anchor_pos {
            if token.byte_offset <= pos && pos < token.byte_offset + token.byte_length {
                candidates.push(Candidate::new(label, confidence, Some(zone), None));
            }
        }
    }
    candidates
}

fn vocab_candidates(token: &Token, zone: Zone, tag_group: bool) -> Vec<Candidate> {
    let value = token.value.as_str();
    let entries = {
        let direct = vocabulary::lookup(value);
        if direct.is_empty() {
            let stripped = strip_trailing_punct(value);
            let stripped_entries = vocabulary::lookup(&stripped);
            or_disc_count(stripped_entries, value)
        } else {
            direct
        }
    };
    entries
        .into_iter()
        .map(|entry| candidate_from_entry(entry, zone, tag_group))
        .collect()
}

fn candidate_from_entry(entry: &VocabularyEntry, zone: Zone, tag_group: bool) -> Candidate {
    let bonus = if tag_group && entry.label == Label::Source {
        0.0
    } else {
        zone_bonus(entry, zone)
    };
    Candidate {
        label: entry.label,
        value: Some(entry.canonical.clone()),
        confidence: clamp(entry.confidence + bonus),
        zone: Some(zone),
    }
}

fn or_disc_count(
    entries: Vec<&'static VocabularyEntry>,
    value: &str,
) -> Vec<&'static VocabularyEntry> {
    if entries.is_empty() {
        let stripped = strip_disc_count(value);
        vocabulary::lookup(&stripped)
            .into_iter()
            .filter(|entry| entry.label == Label::Source)
            .collect()
    } else {
        entries
    }
}

fn strip_disc_count(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut digit_end = 0usize;
    while digit_end < bytes.len() && digit_end < 2 && bytes[digit_end].is_ascii_digit() {
        digit_end += 1;
    }
    if digit_end == 0 {
        return value.to_string();
    }
    let starts_dvd = |idx: usize| {
        idx + 3 <= bytes.len() && value.as_bytes()[idx..idx + 3].eq_ignore_ascii_case(b"dvd")
    };
    if starts_dvd(digit_end) {
        return value[digit_end..].to_string();
    }
    if digit_end < bytes.len()
        && matches!(bytes[digit_end], b'x' | b'X')
        && starts_dvd(digit_end + 1)
    {
        return value[digit_end + 1..].to_string();
    }
    value.to_string()
}

fn tag_groups(tokens: &[Token], anchors: &Anchors) -> HashSet<(usize, usize)> {
    let mut groups: HashSet<(usize, usize)> = HashSet::new();
    let filtered: Vec<&Token> = tokens
        .iter()
        .filter(|token| token.bracket_offset.is_some_and(|offset| offset != 0))
        .collect();
    let mut chunks: Vec<Vec<&Token>> = Vec::new();
    for token in filtered {
        match chunks.last_mut() {
            Some(chunk)
                if chunk.last().and_then(|last| last.bracket_offset) == token.bracket_offset =>
            {
                chunk.push(token);
            }
            _ => chunks.push(vec![token]),
        }
    }
    for chunk in chunks {
        if chunk.len() == 1 {
            if chunk[0].bracket_context == Some(BracketContext::Bracket) {
                groups.insert(token_key(chunk[0]));
            }
        } else if chunk.len() >= 2 && resolution_anchor(chunk[1], anchors) {
            groups.insert(token_key(chunk[0]));
        }
    }
    groups
}

fn resolution_anchor(token: &Token, anchors: &Anchors) -> bool {
    anchors
        .resolution
        .is_some_and(|pos| token.byte_offset <= pos && pos < token.byte_offset + token.byte_length)
}

fn token_key(token: &Token) -> (usize, usize) {
    (token.byte_offset, token.byte_length)
}

fn strip_trailing_punct(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b'+' | b'!' | b'?' | b'\'' | b',') {
        end -= 1;
    }
    value[..end].to_string()
}

fn zone_bonus(entry: &VocabularyEntry, zone: Zone) -> f64 {
    match zone {
        Zone::Title => entry.title_zone_bonus,
        Zone::Metadata => entry.metadata_zone_bonus,
        Zone::Anywhere => 0.0,
    }
}

fn zone_for(token: &Token, boundary: Option<usize>) -> Zone {
    match boundary {
        Some(boundary) if token.byte_offset < boundary => Zone::Title,
        Some(_) => Zone::Metadata,
        None => Zone::Title,
    }
}

fn title_boundary(anchors: &Anchors) -> Option<usize> {
    [anchors.year, anchors.resolution, anchors.episode_marker]
        .into_iter()
        .flatten()
        .min()
}

fn title_fallback_candidate(index: usize, total: usize) -> Candidate {
    let confidence = if total > 1 {
        let ratio = index as f64 / (total - 1) as f64;
        let span = TITLE_FALLBACK_MAX_CONFIDENCE - TITLE_FALLBACK_MIN_CONFIDENCE;
        clamp(TITLE_FALLBACK_MAX_CONFIDENCE - ratio * span)
    } else {
        TITLE_FALLBACK_MAX_CONFIDENCE
    };
    Candidate {
        label: Label::TitleCandidate,
        value: None,
        confidence,
        zone: Some(Zone::Title),
    }
}

fn clamp(confidence: f64) -> f64 {
    confidence.clamp(0.0, 1.0)
}
