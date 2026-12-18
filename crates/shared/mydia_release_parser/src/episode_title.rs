#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

use crate::candidate::Label;
use crate::classifier;
use crate::token::Token;
use crate::tokenizer;

static MARKER_FRAGMENT: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"\A[SE]?[0-9]{1,4}\z")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static BARE_PUNCTUATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\A[\s\-_.,:;!?'"]+\z"#).expect("static pattern"));

pub fn extract(filename: Option<&str>) -> Option<String> {
    let filename = filename?;
    let anchors = tokenizer::anchor_positions(filename);
    let tokens = tokenizer::tokenize(filename);
    let classified = classifier::classify(&tokens, &anchors);
    let marker_idx = classified.iter().position(marker)?;
    let rest = &classified[marker_idx + 1..];
    let first_non_marker = rest
        .iter()
        .position(|token| !marker(token))
        .unwrap_or(rest.len());
    let rest = &rest[first_non_marker..];
    let first_non_fragment = rest
        .iter()
        .position(|token| !marker_fragment(token))
        .unwrap_or(rest.len());
    let rest = &rest[first_non_fragment..];
    let title_tokens: Vec<&Token> = rest
        .iter()
        .take_while(|token| unclassified(token))
        .collect();
    render(&title_tokens)
}

fn marker(token: &Token) -> bool {
    token
        .candidates
        .iter()
        .any(|candidate| matches!(candidate.label, Label::EpisodeMarker | Label::SeasonMarker))
}

fn marker_fragment(token: &Token) -> bool {
    MARKER_FRAGMENT.is_match(&token.value)
}

fn unclassified(token: &Token) -> bool {
    token.candidates.is_empty()
}

fn render(tokens: &[&Token]) -> Option<String> {
    if tokens.is_empty() {
        return None;
    }
    let mut start = 0usize;
    while start < tokens.len() && bare_punctuation(tokens[start]) {
        start += 1;
    }
    let mut end = tokens.len();
    while end > start && bare_punctuation(tokens[end - 1]) {
        end -= 1;
    }
    if start == end {
        return None;
    }
    let joined = tokens[start..end]
        .iter()
        .map(|token| token.value.as_str())
        .collect::<Vec<&str>>()
        .join(" ");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn bare_punctuation(token: &Token) -> bool {
    BARE_PUNCTUATION.is_match(&token.value)
}
