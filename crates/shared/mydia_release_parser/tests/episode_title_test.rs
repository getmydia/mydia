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
//! Port of `test/mydia/library/release_parser/episode_title_test.exs`.

use mydia_release_parser::episode_title::extract;

fn extract_str(input: &str) -> Option<String> {
    extract(Some(input))
}

#[test]
fn recovers_a_dash_separated_episode_title() {
    assert_eq!(
        extract_str("On joue! avec Biscuit et Cassonade (2022) - S04E03 - La chorale.mkv")
            .as_deref(),
        Some("La chorale")
    );
}

#[test]
fn keeps_accented_multi_word_titles_intact() {
    assert_eq!(
        extract_str("Show (2022) - S04E01 - La soirée pyjama.mkv").as_deref(),
        Some("La soirée pyjama")
    );
}

#[test]
fn returns_none_for_a_scene_release_carrying_no_title() {
    assert_eq!(extract_str("Show.S04E01.1080p.WEB-DL.x264-GROUP.mkv"), None);
}

#[test]
fn stops_at_the_first_release_metadata_token() {
    assert_eq!(
        extract_str("Show - S04E01 - La chorale - 1080p.WEB-DL.mkv").as_deref(),
        Some("La chorale")
    );
}

#[test]
fn returns_none_when_nothing_follows_the_marker() {
    assert_eq!(extract_str("Show - S04E01.mkv"), None);
}

#[test]
fn returns_none_when_there_is_no_episode_marker() {
    assert_eq!(extract_str("Some Movie (2019) 1080p.mkv"), None);
}

#[test]
fn returns_none_for_none_input() {
    assert_eq!(extract(None), None);
}

#[test]
fn drops_a_residual_episode_fragment_when_dot_splits_the_marker() {
    assert_eq!(
        extract_str("Show.S04.E01.Title.mkv").as_deref(),
        Some("Title")
    );
}

#[test]
fn drops_a_residual_episode_fragment_when_whitespace_splits_the_marker() {
    assert_eq!(
        extract_str("Show S04 E01 - Title.mkv").as_deref(),
        Some("Title")
    );
}

#[test]
fn drops_a_residual_fragment_from_a_multi_episode_marker() {
    assert_eq!(
        extract_str("Show.S02E05.E06.Title.mkv").as_deref(),
        Some("Title")
    );
}

#[test]
fn keeps_a_trailing_exclamation_mark_that_belongs_to_the_title() {
    assert_eq!(
        extract_str("Show - S04E01 - Surprise!.mkv").as_deref(),
        Some("Surprise!")
    );
}

#[test]
fn keeps_a_trailing_question_mark_that_belongs_to_the_title() {
    assert_eq!(
        extract_str("Show - S04E01 - Who Are You?.mkv").as_deref(),
        Some("Who Are You?")
    );
}

#[test]
fn returns_none_when_only_punctuation_follows_the_marker() {
    assert_eq!(extract_str("Show - S04E01 - !!!.mkv"), None);
}
