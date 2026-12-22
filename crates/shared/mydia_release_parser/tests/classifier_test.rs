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
//! Port of `test/mydia/library/release_parser/classifier_test.exs`.

use mydia_release_parser::candidate::{Candidate, Label, Zone};
use mydia_release_parser::classifier::classify;
use mydia_release_parser::token::Token;
use mydia_release_parser::tokenizer::{anchor_positions, tokenize};

fn classify_input(input: &str) -> Vec<Token> {
    let tokens = tokenize(input);
    let anchors = anchor_positions(input);
    classify(&tokens, &anchors)
}

fn find_token<'a>(tokens: &'a [Token], value: &str) -> &'a Token {
    tokens.iter().find(|t| t.value == value).unwrap_or_else(|| {
        panic!(
            "no token with value {value:?} in {:?}",
            token_values(tokens)
        )
    })
}

fn token_values(tokens: &[Token]) -> Vec<&str> {
    tokens.iter().map(|t| t.value.as_str()).collect()
}

fn labels(token: &Token) -> Vec<Label> {
    token.candidates.iter().map(|c| c.label).collect()
}

fn candidate<'a>(token: &'a Token, label: Label) -> Option<&'a Candidate> {
    token.candidates.iter().find(|c| c.label == label)
}

#[test]
fn x265_token_produces_a_codec_candidate_with_canonical_x265() {
    let tokens = classify_input("Show.S01E01.1080p.x265");
    let x265 = find_token(&tokens, "x265");
    let codec = candidate(x265, Label::Codec).expect("expected a codec candidate");

    assert_eq!(codec.value.as_deref(), Some("x265"));
    assert!(codec.confidence >= 0.85);
}

#[test]
fn h_265_format_aliases_map_to_the_same_canonical() {
    for input in ["Show.S01E01.1080p.h265", "Show.S01E01.1080p.HEVC"] {
        let tokens = classify_input(input);
        let codec_token = tokens
            .iter()
            .find(|t| candidate(t, Label::Codec).is_some())
            .expect("expected a token with a codec candidate");
        let codec = candidate(codec_token, Label::Codec).unwrap();
        assert_eq!(codec.value.as_deref(), Some("H.265"), "failed for {input}");
    }
}

#[test]
fn case_insensitive_bluray_and_bluray_classify_identically() {
    let tokens_lc = classify_input("Show.S01E01.1080p.bluray");
    let tokens_uc = classify_input("Show.S01E01.1080p.BLURAY");

    let lc = candidate(find_token(&tokens_lc, "bluray"), Label::Source).unwrap();
    let uc = candidate(find_token(&tokens_uc, "BLURAY"), Label::Source).unwrap();

    assert_eq!(lc.value.as_deref(), Some("BluRay"));
    assert_eq!(uc.value.as_deref(), Some("BluRay"));
    assert_eq!(lc.confidence, uc.confidence);
}

#[test]
fn web_after_a_resolution_anchor_wins_as_source_in_metadata_zone() {
    let tokens = classify_input("Black.Phone.2.2025.1080p.WEB-DL.x265");
    // WEB is split out from WEB-DL by the tokenizer's compound-dash rule.
    let web = find_token(&tokens, "WEB");
    let source = candidate(web, Label::Source).unwrap();

    assert_eq!(source.zone, Some(Zone::Metadata));
    assert!(
        source.confidence >= 0.85,
        "WEB in metadata zone should have high source confidence, got {}",
        source.confidence
    );
}

#[test]
fn web_before_any_anchor_madame_web_case_gets_title_zone_penalty() {
    // No anchors at all, so every token is in the title zone.
    let tokens = classify_input("Madame.Web");
    let web = find_token(&tokens, "Web");
    let source = candidate(web, Label::Source).unwrap();

    assert_eq!(source.zone, Some(Zone::Title));
    assert!(
        source.confidence <= 0.3,
        "WEB in title zone should be heavily penalized, got {}",
        source.confidence
    );
}

#[test]
fn madame_web_with_a_year_still_leaves_web_in_title_zone() {
    // `Web` sits at byte offset 7, before the year anchor at offset 11.
    let tokens = classify_input("Madame.Web.2024.1080p");
    let web = find_token(&tokens, "Web");
    let source = candidate(web, Label::Source).unwrap();

    assert_eq!(source.zone, Some(Zone::Title));
    assert!(source.confidence <= 0.3);
}

#[test]
fn year_token_gets_a_year_candidate() {
    let tokens = classify_input("Movie.2024.1080p.x265");
    let year = find_token(&tokens, "2024");
    assert!(candidate(year, Label::Year).is_some());
}

#[test]
fn resolution_token_gets_a_resolution_candidate() {
    let tokens = classify_input("Movie.2024.1080p.x265");
    let res = find_token(&tokens, "1080p");
    assert!(candidate(res, Label::Resolution).is_some());
}

#[test]
fn s01e01_token_gets_an_episode_marker_candidate() {
    let tokens = classify_input("Show.Name.S01E01.1080p.WEB-DL.x264");
    let ep = find_token(&tokens, "S01E01");
    assert!(candidate(ep, Label::EpisodeMarker).is_some());
}

#[test]
fn unmatched_title_zone_tokens_get_title_candidate() {
    let tokens = classify_input("Show.Name.S01E01.1080p.WEB-DL.x264");

    let show = find_token(&tokens, "Show");
    let name = find_token(&tokens, "Name");

    assert!(labels(show).contains(&Label::TitleCandidate));
    assert!(labels(name).contains(&Label::TitleCandidate));
}

#[test]
fn title_candidate_confidence_decays_toward_the_metadata_zone() {
    let tokens = classify_input("Show.Name.S01E01.1080p");
    let show = find_token(&tokens, "Show");
    let name = find_token(&tokens, "Name");

    let show_conf = candidate(show, Label::TitleCandidate).unwrap().confidence;
    let name_conf = candidate(name, Label::TitleCandidate).unwrap().confidence;

    assert!(
        show_conf > name_conf,
        "expected earlier title token to score higher: {show_conf} vs {name_conf}"
    );
}

#[test]
fn metadata_zone_tokens_with_no_vocab_match_get_no_candidates() {
    let tokens = classify_input("Show.Name.2024.SomeRandomTag");
    let tag = find_token(&tokens, "SomeRandomTag");

    assert!(tag.candidates.is_empty());
}

#[test]
fn black_phone_2_phone_stays_a_title_candidate_and_web_resolves_as_source() {
    let tokens = classify_input("Black.Phone.2.2025.1080p.WEB-DL.x265");

    let phone = find_token(&tokens, "Phone");
    assert!(labels(phone).contains(&Label::TitleCandidate));

    let web = find_token(&tokens, "WEB");
    let web_source = candidate(web, Label::Source).unwrap();
    assert_eq!(web_source.zone, Some(Zone::Metadata));
    assert!(web_source.confidence >= 0.85);
}

#[test]
fn show_name_s01e01_1080p_web_dl_x264_produces_expected_labels() {
    let tokens = classify_input("Show.Name.S01E01.1080p.WEB-DL.x264.mkv");

    assert!(candidate(find_token(&tokens, "S01E01"), Label::EpisodeMarker).is_some());
    assert!(candidate(find_token(&tokens, "1080p"), Label::Resolution).is_some());
    let web_source = candidate(find_token(&tokens, "WEB"), Label::Source).unwrap();
    assert!(web_source.confidence >= 0.85);
    assert_eq!(
        candidate(find_token(&tokens, "x264"), Label::Codec)
            .unwrap()
            .value
            .as_deref(),
        Some("x264")
    );
}

#[test]
fn every_emitted_candidate_has_confidence_in_zero_to_one() {
    let tokens = classify_input("Show.Name.S01E01.2024.1080p.WEB-DL.HDR.x265-RARBG");

    for token in &tokens {
        for candidate in &token.candidates {
            assert!(candidate.confidence >= 0.0);
            assert!(candidate.confidence <= 1.0);
        }
    }
}

#[test]
fn hdr10_token_is_recognized_via_vocabulary() {
    let tokens = classify_input("Movie.2024.2160p.HDR10.x265");
    let hdr_token = find_token(&tokens, "HDR10");
    let hdr = candidate(hdr_token, Label::Hdr).unwrap();

    assert_eq!(hdr.value.as_deref(), Some("HDR10"));
    assert!(hdr.confidence >= 0.8);
}

#[test]
fn hdr10_plus_token_preserved_as_single_token_and_matches_vocab() {
    // `+` is not a tokenizer separator, so HDR10+ stays whole.
    let tokens = classify_input("Movie.2024.2160p.HDR10+.x265");
    let hdr_token = find_token(&tokens, "HDR10+");
    let hdr = candidate(hdr_token, Label::Hdr).unwrap();

    assert_eq!(hdr.value.as_deref(), Some("HDR10+"));
}
