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
//! Port of `test/mydia/library/release_parser/quality_codec_test.exs`.

use mydia_release_parser::parse;

fn codec(input: &str) -> Option<String> {
    parse(input).quality.codec
}

#[test]
fn codec_before_a_dashed_multi_part_group() {
    let parsed = parse("Fake.Show.S01E01.1080p.WEB.x264-Some-Group");
    assert_eq!(parsed.quality.codec.as_deref(), Some("x264"));
    assert_eq!(parsed.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(parsed.release_group.as_deref(), Some("Some-Group"));
}

#[test]
fn codec_before_a_bracketed_group() {
    let parsed = parse("Fake.Movie.2020.1080p.BluRay.x264-[GRP]");
    assert_eq!(parsed.quality.codec.as_deref(), Some("x264"));
    assert_eq!(parsed.release_group.as_deref(), Some("GRP"));
}

#[test]
fn space_separated_h_264() {
    assert_eq!(
        codec("Fake Movie 2020 1080p WEB-DL AAC2 0 H 264-GRP").as_deref(),
        Some("H.264")
    );
}

#[test]
fn space_separated_x_264_and_x_265() {
    assert_eq!(
        codec("Fake Movie 2020 1080p BluRay x 264-GRP").as_deref(),
        Some("x264")
    );
    assert_eq!(
        codec("Fake Movie 2020 2160p BluRay x 265-GRP").as_deref(),
        Some("x265")
    );
}

#[test]
fn a_reposters_tag_after_the_group_is_not_the_group() {
    let parsed = parse("Fake.Show.S01E01.720p.HDTV.x264-GRP-RP");
    assert_eq!(parsed.quality.codec.as_deref(), Some("x264"));
    assert_eq!(parsed.release_group.as_deref(), Some("GRP"));

    let parsed = parse("Fake.Show.S01E01.1080p.AMZN.WEB-DL.DDP5.1.H.264-GRP-xpost");
    assert_eq!(parsed.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(parsed.release_group.as_deref(), Some("GRP"));
}

#[test]
fn a_dash_run_of_language_and_audio_tags_after_the_codec_is_not_a_group() {
    let parsed = parse("Fake-Words-Movie-(1990)-[DVDRip]-H264-Fra-Ac3-2-0-Eng-5-1");
    assert_eq!(parsed.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(parsed.release_group, None);
}

#[test]
fn a_bracketed_bit_depth_after_the_codec_is_not_a_group() {
    let parsed = parse("Fake Movie 2020 1080p HEVC-[10bit]");
    assert_eq!(parsed.quality.codec.as_deref(), Some("H.265"));
    assert_eq!(parsed.release_group, None);
}

#[test]
fn reposter_tags_are_dropped_without_a_codec_before_the_group() {
    assert_eq!(
        parse("Fake.Movie.2020.1080p.BluRay-GRP-RP")
            .release_group
            .as_deref(),
        Some("GRP")
    );
}

#[test]
fn a_codec_word_inside_a_hyphenated_title_route_264() {
    let parsed = parse("Route-264.2019.1080p.BluRay.x264-GRP");
    assert_eq!(parsed.title.as_deref(), Some("Route-264"));
    assert_eq!(parsed.quality.codec.as_deref(), Some("x264"));
}

#[test]
fn a_codec_word_inside_a_hyphenated_title_project_av1() {
    let parsed = parse("Project-AV1.2021.1080p.WEB-DL.x264-GRP");
    assert_eq!(parsed.title.as_deref(), Some("Project-AV1"));
    assert_eq!(parsed.quality.codec.as_deref(), Some("x264"));
}

#[test]
fn a_codec_word_inside_a_hyphenated_title_agent_xvid() {
    let parsed = parse("Agent-Xvid.S01E02.1080p.WEB-DL.x264-GRP");
    assert_eq!(parsed.title.as_deref(), Some("Agent-Xvid"));
    assert_eq!(parsed.quality.codec.as_deref(), Some("x264"));
}

#[test]
fn a_codec_word_inside_a_hyphenated_title_avc_station() {
    let parsed = parse("Avc-Station.2019.1080p.BluRay.x265-GRP");
    assert_eq!(parsed.title.as_deref(), Some("Avc-Station"));
    assert_eq!(parsed.quality.codec.as_deref(), Some("x265"));
}

#[test]
fn a_codec_word_inside_a_hyphenated_title_code_hevc() {
    let parsed = parse("Code-Hevc.2020.1080p.WEB-DL.H.264-GRP");
    assert_eq!(parsed.title.as_deref(), Some("Code-Hevc"));
    assert_eq!(parsed.quality.codec.as_deref(), Some("H.264"));
}

#[test]
fn codec_dash_joined_to_a_bit_depth_audio_or_group_word() {
    assert_eq!(
        codec("[Fakesub] Some Show - 05 [WebRip 1080p HEVC-10bit AAC]").as_deref(),
        Some("H.265")
    );

    assert_eq!(
        codec("[Fakesub]_Some_Show_07_(1280x720_x264-AAC)_[6B7FD717]").as_deref(),
        Some("x264")
    );

    assert_eq!(
        codec("Some Show E76 2024 08 08 1080p WEB H264-GRP96 [TAG]").as_deref(),
        Some("H.264")
    );
}

#[test]
fn codec_in_a_comma_separated_tag_list() {
    assert_eq!(
        codec("Fake Movie 2025 [HEVC, HDR10, WEB-DL 2160p] [Hybrid]").as_deref(),
        Some("H.265")
    );
}

#[test]
fn dotted_h_264_before_a_group_that_the_pre_pass_leaves_alone() {
    assert_eq!(
        codec("Fake.Show.S01E09.1080p.WEB-DL.H.264-GRP (Some Note, Multi-Subs)").as_deref(),
        Some("H.264")
    );
}

#[test]
fn codec_dash_joined_after_a_source_the_vocabulary_does_not_know() {
    assert_eq!(
        codec("Some Show (Season 1) (2022) WEB-DLRip-AVC Ukr Eng").as_deref(),
        Some("H.264")
    );
}

#[test]
fn a_quoted_codec() {
    let parsed = parse(r#"Fake.Show.Inc.S03E19.DVDRip."XviD"-GRP"#);
    assert_eq!(parsed.quality.codec.as_deref(), Some("XviD"));
    assert_eq!(parsed.quality.source.as_deref(), Some("DVDRip"));
    assert_eq!(parsed.release_group.as_deref(), Some("GRP"));
}

#[test]
fn a_quoted_title_word_renders_as_before() {
    // The tokenizer keeps title-zone quotes (see tokenizer_test.rs); the title
    // assembler has always trimmed them from the rendered title.
    assert_eq!(
        parse(r#"Fake Show "Nick" S01E01 720p HDTV x264-GRP"#)
            .title
            .as_deref(),
        Some("Fake Show Nick")
    );
}
