#![allow(
    clippy::cast_precision_loss,
    clippy::collapsible_if,
    clippy::doc_markdown,
    clippy::expect_used,
    clippy::float_cmp,
    clippy::needless_lifetimes,
    clippy::panic,
    clippy::redundant_closure,
    clippy::redundant_closure_for_method_calls,
    clippy::ref_option,
    clippy::similar_names,
    clippy::too_many_arguments,
    clippy::unwrap_used,
    reason = "ported Elixir golden tests: assertions, fixtures and literal floats"
)]
//! Port of `test/mydia/library/release_parser/title_assembler_test.exs`.
//!
//! Elixir's `:infinity` boundary maps to `None`; a numeric boundary maps to
//! `Some(offset)`. `assemble` returns `Option<String>`.

use mydia_release_parser::title_assembler::assemble;
use mydia_release_parser::token::Token;

fn token(value: &str, offset: usize) -> Token {
    Token {
        value: value.to_string(),
        byte_offset: offset,
        byte_length: value.len(),
        bracket_context: None,
        bracket_offset: None,
        candidates: Vec::new(),
    }
}

fn assemble_infinity(tokens: &[Token]) -> Option<String> {
    assemble(tokens, None)
}

#[test]
fn joins_multiple_tokens_with_single_spaces() {
    let tokens = [token("Show", 0), token("Name", 5)];
    assert_eq!(assemble_infinity(&tokens).as_deref(), Some("Show Name"));
}

#[test]
fn lowercase_tokens_become_title_case() {
    let tokens = [token("show", 0), token("name", 5)];
    assert_eq!(assemble_infinity(&tokens).as_deref(), Some("Show Name"));
}

#[test]
fn normalizes_mixed_case_tokens_to_title_case_matches_v2_smart_capitalize() {
    // V2's smart_capitalize/1 normalizes `iPhone` to `Iphone` via
    // `String.capitalize/1` and we preserve V2's behavior for parity.
    let tokens = [token("iPhone", 0), token("App", 7)];
    assert_eq!(assemble_infinity(&tokens).as_deref(), Some("Iphone App"));
}

#[test]
fn drops_tokens_past_the_title_boundary() {
    let tokens = [token("Show", 0), token("Name", 5), token("S01E01", 10)];
    assert_eq!(assemble(&tokens, Some(10)).as_deref(), Some("Show Name"));
}

#[test]
fn returns_none_when_no_tokens_are_within_the_boundary() {
    let tokens = [token("S01E01", 0)];
    assert_eq!(assemble(&tokens, Some(0)), None);
}

#[test]
fn returns_none_for_empty_token_list() {
    assert_eq!(assemble_infinity(&[]), None);
}

#[test]
fn strips_leading_and_trailing_ascii_punctuation() {
    let tokens = [token("-show-", 0), token(".name.", 7)];
    assert_eq!(assemble_infinity(&tokens).as_deref(), Some("Show Name"));
}

#[test]
fn preserves_multibyte_token_values() {
    let tokens = [token("葬送のフリーレン", 0)];
    assert_eq!(
        assemble_infinity(&tokens).as_deref(),
        Some("葬送のフリーレン")
    );
}

#[test]
fn digit_only_tokens_stay_as_digits() {
    let tokens = [token("Black", 0), token("Phone", 6), token("2", 12)];
    assert_eq!(assemble_infinity(&tokens).as_deref(), Some("Black Phone 2"));
}

#[test]
fn single_token_at_byte_offset_zero_still_in_title_zone_with_infinity() {
    let tokens = [token("Single", 0)];
    assert_eq!(assemble_infinity(&tokens).as_deref(), Some("Single"));
}

#[test]
fn all_uppercase_words_are_title_cased_matches_v2() {
    // V2's smart_capitalize/1 lowers all-upper to title-case via
    // `String.capitalize/1`. We preserve V2's behavior for parity.
    let tokens = [token("MOVIE", 0)];
    assert_eq!(assemble_infinity(&tokens).as_deref(), Some("Movie"));
}

#[test]
fn fully_lowercase_word_with_no_upper_is_title_cased() {
    let tokens = [token("madame", 0), token("web", 7)];
    assert_eq!(assemble_infinity(&tokens).as_deref(), Some("Madame Web"));
}

#[test]
fn punctuation_only_token_is_dropped() {
    let tokens = [token("-", 0), token("show", 2)];
    assert_eq!(assemble_infinity(&tokens).as_deref(), Some("Show"));
}
