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
//! Port of `test/mydia/library/release_parser/tokenizer_test.exs`.
//!
//! Elixir byte offsets map directly to Rust `usize` byte offsets; round-trip
//! checks slice the source string with `&input[offset..offset + length]`.

use mydia_release_parser::token::BracketContext;
use mydia_release_parser::tokenizer::{Anchors, anchor_positions, title_boundary, tokenize};

fn token_values(tokens: &[mydia_release_parser::token::Token]) -> Vec<&str> {
    tokens.iter().map(|t| t.value.as_str()).collect()
}

fn slice<'a>(input: &'a str, offset: usize, length: usize) -> &'a str {
    &input[offset..offset + length]
}

#[test]
fn splits_on_dots_underscores_and_spaces() {
    let tokens = tokenize("Show.Name_S01E01 1080p");
    assert_eq!(
        token_values(&tokens),
        vec!["Show", "Name", "S01E01", "1080p"]
    );
}

#[test]
fn a_double_quote_separates_only_past_the_title_boundary() {
    let input = r#"Fake Show "Nick" S01E01 DVDRip."XviD"-GRP"#;
    let tokens = tokenize(input);

    assert_eq!(
        token_values(&tokens),
        vec![
            "Fake",
            "Show",
            r#""Nick""#,
            "S01E01",
            "DVDRip",
            "XviD",
            "-GRP"
        ]
    );

    for token in &tokens {
        assert_eq!(
            slice(input, token.byte_offset, token.byte_length),
            token.value
        );
    }
}

#[test]
fn drops_common_extensions() {
    let tokens = tokenize("Movie.2024.mkv");
    assert_eq!(token_values(&tokens), vec!["Movie", "2024"]);

    let tokens = tokenize("Movie.2024.mp4");
    assert_eq!(token_values(&tokens), vec!["Movie", "2024"]);
}

#[test]
fn every_token_byte_offset_and_length_slices_back_to_its_value() {
    let input = "Show.Name.S01E01.1080p.WEB-DL.x264";
    let tokens = tokenize(input);

    for token in &tokens {
        let got = slice(input, token.byte_offset, token.byte_length);
        assert_eq!(got, token.value, "token {token:?} doesn't round-trip");
    }
}

#[test]
fn bracket_tokens_carry_bracket_context() {
    let tokens = tokenize("[Group] Show Name (2024)");
    let group = tokens.iter().find(|t| t.value == "Group").unwrap();
    assert_eq!(group.bracket_context, Some(BracketContext::Bracket));

    let year = tokens.iter().find(|t| t.value == "2024").unwrap();
    assert_eq!(year.bracket_context, Some(BracketContext::Paren));
}

#[test]
fn tokens_outside_brackets_have_none_bracket_context() {
    let tokens = tokenize("Show Name");
    assert!(tokens.iter().all(|t| t.bracket_context.is_none()));
}

#[test]
fn brace_tokens_carry_brace_context() {
    let tokens = tokenize("Show {Director's Cut}");
    let cut = tokens.iter().find(|t| t.value == "Cut").unwrap();
    assert_eq!(cut.bracket_context, Some(BracketContext::Brace));
}

#[test]
fn splits_web_dl_into_web_and_dl_with_correct_byte_offsets() {
    let input = "Show.S01E01.1080p.WEB-DL.x264";
    let tokens = tokenize(input);
    let values = token_values(&tokens);
    assert!(values.contains(&"WEB"));
    assert!(values.contains(&"DL"));

    let web = tokens.iter().find(|t| t.value == "WEB").unwrap();
    let dl = tokens.iter().find(|t| t.value == "DL").unwrap();

    assert_eq!(slice(input, web.byte_offset, web.byte_length), "WEB");
    assert_eq!(slice(input, dl.byte_offset, dl.byte_length), "DL");
}

#[test]
fn non_compound_dashes_stay_unsplit() {
    let tokens = tokenize("Spider-Man.2002.1080p.mkv");
    let values = token_values(&tokens);
    assert!(values.contains(&"Spider-Man"));
    assert!(!values.contains(&"Spider"));
    assert!(!values.contains(&"Man"));
}

#[test]
fn h_264_splits_into_h_and_264() {
    let tokens = tokenize("Show.S01E01.H-264.mkv");
    let values = token_values(&tokens);
    assert!(values.contains(&"H"));
    assert!(values.contains(&"264"));
}

#[test]
fn dts_hd_splits() {
    let tokens = tokenize("Movie.2024.DTS-HD.MA.5.1.mkv");
    let values = token_values(&tokens);
    assert!(values.contains(&"DTS"));
    assert!(values.contains(&"HD"));
}

#[test]
fn japanese_filename_byte_offsets_round_trip() {
    let input = "葬送のフリーレン.S02E04.1080p.WEB-DL.x265.mkv";
    let stripped = "葬送のフリーレン.S02E04.1080p.WEB-DL.x265";
    let tokens = tokenize(input);

    for token in &tokens {
        assert_eq!(
            slice(stripped, token.byte_offset, token.byte_length),
            token.value,
            "round-trip failed for {token:?}"
        );
    }

    assert!(tokens.iter().any(|t| t.value == "葬送のフリーレン"));
}

#[test]
fn korean_filename_round_trips() {
    let input = "오징어게임.S01E01.1080p.mkv";
    let stripped = "오징어게임.S01E01.1080p";
    let tokens = tokenize(input);

    for token in &tokens {
        assert_eq!(
            slice(stripped, token.byte_offset, token.byte_length),
            token.value
        );
    }
}

#[test]
fn cyrillic_filename_round_trips() {
    let input = "Сериал.S01E01.1080p.mkv";
    let stripped = "Сериал.S01E01.1080p";
    let tokens = tokenize(input);

    for token in &tokens {
        assert_eq!(
            slice(stripped, token.byte_offset, token.byte_length),
            token.value
        );
    }
}

#[test]
fn accented_latin_round_trips() {
    let input = "Pokémon.Café.2024.1080p.mkv";
    let stripped = "Pokémon.Café.2024.1080p";
    let tokens = tokenize(input);

    for token in &tokens {
        assert_eq!(
            slice(stripped, token.byte_offset, token.byte_length),
            token.value
        );
    }
}

#[test]
fn identifies_s01e01_as_episode_anchor() {
    let anchors = anchor_positions("Show.Name.S01E01.1080p.mkv");
    let stripped = "Show.Name.S01E01.1080p";
    assert_eq!(
        slice(stripped, anchors.episode_marker.unwrap(), 6),
        "S01E01"
    );
}

#[test]
fn identifies_1080p_as_resolution_anchor() {
    let anchors = anchor_positions("Movie.2024.1080p.mkv");
    let stripped = "Movie.2024.1080p";
    assert_eq!(slice(stripped, anchors.resolution.unwrap(), 5), "1080p");
}

#[test]
fn identifies_2024_as_year_anchor_when_no_episode_marker_present() {
    let anchors = anchor_positions("Movie.Title.2024.1080p.mkv");
    let stripped = "Movie.Title.2024.1080p";
    assert_eq!(slice(stripped, anchors.year.unwrap(), 4), "2024");
}

#[test]
fn title_boundary_equals_min_position_when_resolution_beats_episode() {
    let input = "1080p.Movie.Title.2020.mkv";
    let anchors = anchor_positions(input);
    let boundary = title_boundary(&anchors, input);
    assert_eq!(boundary, 0);
}

#[test]
fn year_inside_tv_title_is_not_picked_up_as_year_anchor_2001_carve_out() {
    let input = "2001 A Space Odyssey S01E01 1080p";
    let anchors = anchor_positions(input);

    assert_eq!(anchors.year, None);
    assert!(anchors.episode_marker.is_some());
}

#[test]
fn year_stays_an_anchor_when_episode_marker_is_later() {
    let input = "Show Name S01E01 2024 1080p";
    let anchors = anchor_positions(input);
    // year position is after the episode marker — but that's not the
    // carve-out case; carve-out only triggers when year < episode.
    assert!(anchors.year.is_some());
}

#[test]
fn no_anchors_title_boundary_is_full_input_length_without_extension() {
    let input = "Just Some Title.mkv";
    let anchors = anchor_positions(input);
    assert_eq!(anchors, Anchors::default());

    let boundary = title_boundary(&anchors, input);
    assert_eq!(boundary, "Just Some Title".len());
}

#[test]
fn one_x_01_style_episode_marker() {
    let input = "Show Name 1x05 720p";
    let anchors = anchor_positions(input);
    assert_eq!(slice(input, anchors.episode_marker.unwrap(), 4), "1x05");
}

#[test]
fn s01_alone_season_only_as_episode_anchor() {
    let input = "Show.Name.S01.1080p";
    let anchors = anchor_positions(input);
    assert_eq!(slice(input, anchors.episode_marker.unwrap(), 3), "S01");
}

#[test]
fn empty_input_produces_no_tokens() {
    assert!(tokenize("").is_empty());
}

#[test]
fn single_token_with_no_separators() {
    let tokens = tokenize("Movie");
    assert_eq!(tokens.len(), 1);
    let token = &tokens[0];
    assert_eq!(token.value, "Movie");
    assert_eq!(token.byte_offset, 0);
    assert_eq!(token.byte_length, 5);
}

#[test]
fn leading_and_trailing_separators_do_not_produce_empty_tokens() {
    let tokens = tokenize("...Show.Name...");
    assert_eq!(token_values(&tokens), vec!["Show", "Name"]);
}

#[test]
fn adjacent_separators_do_not_produce_empty_tokens() {
    let tokens = tokenize("Show....Name");
    assert_eq!(token_values(&tokens), vec!["Show", "Name"]);
}
