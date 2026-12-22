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
//! Port of `test/mydia/library/release_parser/quality_extractor_test.exs`.

use mydia_release_parser::classifier::classify;
use mydia_release_parser::quality_extractor::{extract, extract_quality_tokens};
use mydia_release_parser::resolver::resolve;
use mydia_release_parser::tokenizer::{anchor_positions, tokenize};
use mydia_release_parser::{ParseOptions, parse, parse_with_options};

fn parse_standardized(filename: &str) -> mydia_release_parser::ParsedFileInfo {
    parse_with_options(
        filename,
        &ParseOptions {
            standardize: true,
            target: None,
        },
    )
}

#[test]
fn extracts_resolution_source_codec_audio_from_a_typical_filename() {
    let result = parse("Movie.2020.1080p.BluRay.x264.DDP5.1.mkv");

    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
}

#[test]
fn normalizes_resolution_casing_1080p_uppercase_to_lowercase() {
    let result = parse("Movie.2020.1080P.mkv");
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
}

#[test]
fn pulls_plain_resolution_out_of_a_compound_token_2160p_nvenc() {
    let result = parse("Movie (2020) BDRip 2160p-NVENC 10 bit.mkv");
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
}

#[test]
fn rejoins_web_into_web_dl_when_followed_by_dl() {
    let result = parse("Show.S01E01.1080p.WEB-DL.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
}

#[test]
fn rejoins_dts_hd_ma_across_split_tokens() {
    let result = parse("Movie.2020.1080p.DTS-HD.MA.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD MA"));
}

#[test]
fn rejoins_dts_x_across_split_tokens() {
    let result = parse("Movie.2020.1080p.DTS-X.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("DTS:X"));
}

#[test]
fn standardize_mode_canonicalizes_codec() {
    let result = parse_standardized("Movie.2020.1080p.x264.mkv");
    assert_eq!(result.quality.codec.as_deref(), Some("H.264/AVC"));

    let result = parse_standardized("Movie.2020.1080p.x265.mkv");
    assert_eq!(result.quality.codec.as_deref(), Some("H.265/HEVC"));
}

#[test]
fn standardize_mode_canonicalizes_audio() {
    let result = parse_standardized("Movie.2020.1080p.DDP5.1.mkv");
    assert_eq!(
        result.quality.audio.as_deref(),
        Some("Dolby Digital Plus 5.1")
    );

    let result = parse_standardized("Movie.2020.1080p.AC3.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("Dolby Digital"));
}

#[test]
fn standardize_mode_canonicalizes_source() {
    let result = parse_standardized("Movie.2020.1080p.BluRay.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("Blu-ray"));
}

#[test]
fn standardize_mode_canonicalizes_resolution() {
    let result = parse_standardized("Movie.2020.2160p.mkv");
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p (4K)"));

    let result = parse_standardized("Movie.2020.4K.mkv");
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p (4K)"));
}

#[test]
fn standardize_mode_detects_dolby_vision() {
    let result = parse_standardized("Movie.2020.2160p.DoVi.mkv");
    assert!(result.quality.dolby_vision);
    assert_eq!(result.quality.hdr_format, None);
}

#[test]
fn accepts_resolver_result_map_with_all_tokens() {
    let input = "Movie.2020.1080p.AAC.mkv";

    let tokens = tokenize(input);
    let anchors = anchor_positions(input);
    let classified = classify(&tokens, &anchors);
    let resolver_result = resolve(&classified, None);

    // Elixir's `extract(resolver_result, [])` opts list means standardize=false.
    let quality = extract(&resolver_result, false);

    assert_eq!(quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(quality.audio.as_deref(), Some("AAC"));
}

#[test]
fn accepts_plain_quality_tokens_list_legacy_shape() {
    // No all_tokens — should still return a Quality with at least
    // the basic values intact.
    let quality = extract_quality_tokens(&[], &[], false);

    assert_eq!(quality.resolution, None);
    assert_eq!(quality.source, None);
    assert_eq!(quality.audio, None);
}
