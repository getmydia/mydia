use crate::candidate::{Candidate, Label, Zone};
use crate::token::Token;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlateKind {
    Plain,
    Language,
    Revision,
    Other,
}

const RECLAIMED_FALLBACK_CONFIDENCE: f64 = 0.3;

pub fn reclaim(
    per_token: Vec<(Token, Vec<Candidate>)>,
    boundary: Option<usize>,
) -> Vec<(Token, Vec<Candidate>)> {
    let split_idx = per_token
        .iter()
        .position(|(token, _)| !in_title_zone(token, boundary))
        .unwrap_or(per_token.len());
    let mut per_token = per_token;
    let rest = per_token.split_off(split_idx);
    let title_zone = per_token;

    let reclaimed_zone = if title_zone.len() == 1 && boundary.is_some() {
        let (token, cands) = &title_zone[0];
        match slate_kind(cands) {
            SlateKind::Language | SlateKind::Revision => {
                vec![(
                    token.clone(),
                    vec![reclaimed_candidate(max_confidence(cands) * 0.5)],
                )]
            }
            _ => vec![(token.clone(), cands.clone())],
        }
    } else {
        let kinds: Vec<SlateKind> = title_zone
            .iter()
            .map(|(_, cands)| slate_kind(cands))
            .collect();
        let anchor = rest.first();
        (0..title_zone.len())
            .map(|index| {
                let (token, cands) = &title_zone[index];
                let kind = kinds[index];
                let previous_kind = if index == 0 {
                    None
                } else {
                    Some(kinds[index - 1])
                };
                let next_entry = if index + 1 < title_zone.len() {
                    Some(&title_zone[index + 1])
                } else {
                    anchor
                };
                let next_cands = match kind {
                    SlateKind::Language if previous_kind != Some(SlateKind::Language) => next_entry
                        .and_then(|(_, next_cands)| {
                            if slate_kind(next_cands) == SlateKind::Plain {
                                Some(vec![reclaimed_candidate(neighbor_confidence(next_cands))])
                            } else {
                                None
                            }
                        }),
                    SlateKind::Revision if previous_kind != Some(SlateKind::Revision) => next_entry
                        .and_then(|(next_token, next_cands)| {
                            if slate_kind(next_cands) == SlateKind::Plain
                                && next_token.value.to_uppercase() != "REAL"
                            {
                                Some(vec![reclaimed_candidate(neighbor_confidence(next_cands))])
                            } else if next_cands.iter().any(|candidate| {
                                matches!(candidate.label, Label::Year | Label::EpisodeMarker)
                            }) {
                                Some(vec![reclaimed_candidate(max_confidence(cands) * 0.5)])
                            } else {
                                None
                            }
                        }),
                    _ => None,
                };
                (token.clone(), next_cands.unwrap_or_else(|| cands.clone()))
            })
            .collect()
    };

    let mut result = reclaimed_zone;
    result.extend(rest);
    result
}

pub fn title_word_tag(
    token: &Token,
    assignments: &[(Token, Candidate)],
    boundary: Option<usize>,
) -> bool {
    if boundary.is_none() {
        return false;
    }
    in_title_zone(token, boundary)
        && assignments.iter().any(|(other, candidate)| {
            candidate.label == Label::TitleCandidate
                && other.byte_offset > token.byte_offset
                && in_title_zone(other, boundary)
        })
}

fn in_title_zone(token: &Token, boundary: Option<usize>) -> bool {
    match boundary {
        None => true,
        Some(boundary) => token.byte_offset < boundary,
    }
}

fn slate_kind(cands: &[Candidate]) -> SlateKind {
    if cands.is_empty() {
        SlateKind::Plain
    } else if cands
        .iter()
        .any(|candidate| candidate.label == Label::TitleCandidate)
    {
        SlateKind::Plain
    } else if cands
        .iter()
        .all(|candidate| candidate.label == Label::Language)
    {
        SlateKind::Language
    } else if cands
        .iter()
        .all(|candidate| matches!(candidate.label, Label::Proper | Label::Repack))
    {
        SlateKind::Revision
    } else {
        SlateKind::Other
    }
}

fn reclaimed_candidate(confidence: f64) -> Candidate {
    Candidate {
        label: Label::TitleCandidate,
        value: None,
        confidence,
        zone: Some(Zone::Title),
    }
}

fn neighbor_confidence(cands: &[Candidate]) -> f64 {
    if cands.is_empty() {
        RECLAIMED_FALLBACK_CONFIDENCE
    } else {
        max_confidence(cands)
    }
}

fn max_confidence(cands: &[Candidate]) -> f64 {
    cands
        .iter()
        .map(|candidate| candidate.confidence)
        .fold(f64::NEG_INFINITY, f64::max)
}
