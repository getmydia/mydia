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
//! Port of `test/mydia/library/release_parser/quality_resolution_test.exs`.

use mydia_release_parser::parse;

fn resolution(title: &str) -> Option<String> {
    parse(title).quality.resolution
}

#[test]
fn glued_and_odd_resolutions() {
    assert_eq!(
        resolution("Fake.Movie.2020.HD1080p.BluRay.x264-GRP").as_deref(),
        Some("1080p")
    );
    assert_eq!(
        resolution("Fake.Movie.2020.camrip.360p.x264-GRP").as_deref(),
        Some("360p")
    );
    assert_eq!(
        resolution("Fake.Show.S01E01.540p.WEB-DL.x264-GRP").as_deref(),
        Some("540p")
    );
}

#[test]
fn a_source_glued_to_its_resolution_anchors_the_title_zone() {
    let result = parse("Fake.Show.S01E02.Bluray1080p");
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));

    let result = parse("Fake.Movie.HD720p.x264-GRP");
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
    assert_eq!(result.title.as_deref(), Some("Fake Movie"));
}

#[test]
fn proper_and_repack() {
    let proper = parse("Fake.Show.S01E01.PROPER.1080p.WEB-DL.x264-GRP");
    assert!(proper.quality.proper);
    assert!(!proper.quality.repack);
    assert_eq!(proper.title.as_deref(), Some("Fake Show"));

    let repack = parse("Fake.Show.S01E01.REPACK.720p.HDTV.x264-GRP");
    assert!(repack.quality.repack);
    assert_eq!(repack.season, Some(1));
    assert_eq!(repack.episodes, Some(vec![1]));
}

#[test]
fn a_revision_flag_dash_joined_between_codec_and_group() {
    let result = parse("Fake.Show.S02E01.WS.PDTV.x264-REPACK-GRP");
    assert!(result.quality.repack);
    assert_eq!(result.release_group.as_deref(), Some("GRP"));
}

#[test]
fn standardize_keeps_the_revision_flags() {
    let quality = mydia_release_parser::parse_with_options(
        "Fake.Show.S01E01.PROPER.720p.HDTV.x264-GRP",
        &mydia_release_parser::ParseOptions {
            standardize: true,
            target: None,
        },
    )
    .quality;

    assert!(quality.proper);
}

#[test]
fn a_revision_tag_closing_the_title_zone_is_a_tag_not_a_title_word() {
    let result = parse("Fake.Movie.PROPER.1080p.BluRay.x264-GRP");
    assert!(result.quality.proper);
    assert_eq!(result.title.as_deref(), Some("Fake Movie"));

    let result = parse("Fake.Movie.PROPER.REAL.RERIP.1080p.BluRay.x264-GRP");
    assert!(result.quality.proper);
    assert!(result.quality.repack);
}

#[test]
fn a_title_word_proper_stays_in_the_title_and_sets_nothing() {
    let result = parse("The.Proper.Way.2020.1080p.WEB-DL.x264-GRP");
    assert!(!result.quality.proper);
    assert_eq!(result.title.as_deref(), Some("The Proper Way"));
    assert_eq!(result.year, Some(2020));

    let result = parse("Repack.2020.720p.HDTV.x264-GRP");
    assert!(!result.quality.repack);
    assert_eq!(result.title.as_deref(), Some("Repack"));
}

#[test]
fn a_revision_word_directly_before_the_year_or_episode_marker_is_a_title_word() {
    let result = parse("The.Last.Proper.2020.1080p.BluRay.x264-GRP");
    assert!(!result.quality.proper);
    assert_eq!(result.title.as_deref(), Some("The Last Proper"));
    assert_eq!(result.year, Some(2020));

    let result = parse("Fake.Show.Repack.S01E01.720p.HDTV.x264-GRP");
    assert!(!result.quality.repack);
    assert_eq!(result.title.as_deref(), Some("Fake Show Repack"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));

    // Scene names put the flag after the anchor.
    let result = parse("Fake.Show.S01E01.PROPER.720p.HDTV.x264-GRP");
    assert!(result.quality.proper);
    assert_eq!(result.title.as_deref(), Some("Fake Show"));
}

#[test]
fn an_episode_title_opening_with_proper_sets_the_flag() {
    // QualityParser reads `Proper` anywhere as the flag, and an episode title
    // cannot be told from a tag here, so parity wins.
    let result = parse("Fake.Show.S01E01.Proper.Noun.720p.HDTV.x264-GRP");
    assert!(result.quality.proper);
    assert_eq!(result.title.as_deref(), Some("Fake Show"));
}

#[test]
fn a_standalone_rerip_is_a_repack() {
    let result = parse("Fake.Movie.2020.RERIP.1080p.BluRay.x264-GRP");
    assert!(result.quality.repack);
    assert!(!result.quality.proper);
    assert_eq!(result.title.as_deref(), Some("Fake Movie"));
    assert_eq!(result.year, Some(2020));
}

#[test]
fn a_revision_tag_leaves_type_and_confidence_alone() {
    let plain = parse("Fake.Movie.2020.720p.HDTV.x264-GRP");
    let tagged = parse("Fake.Movie.2020.REPACK.720p.HDTV.x264-GRP");

    assert!(tagged.quality.repack);
    assert_eq!(tagged.r#type, plain.r#type);
    assert_eq!(tagged.title, plain.title);
    assert_eq!(tagged.confidence, plain.confidence);
    assert_eq!(tagged.release_group.as_deref(), Some("GRP"));
}
