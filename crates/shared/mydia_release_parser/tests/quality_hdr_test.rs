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
//! Port of `test/mydia/library/release_parser/quality_hdr_test.exs`.

use mydia_release_parser::{HdrBase, parse};

fn hdr(title: &str) -> (Option<HdrBase>, bool) {
    let q = parse(title).quality;
    (q.hdr_format, q.dolby_vision)
}

#[test]
fn dolby_vision_keeps_its_hdr_base() {
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.DDP5.1.Atmos.DV.HDR.H.265-GRP"),
        (Some(HdrBase::Hdr10), true)
    );
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.DV.HDR10.H.265-GRP"),
        (Some(HdrBase::Hdr10), true)
    );
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.DV.HDR10+.H.265-GRP"),
        (Some(HdrBase::Hdr10Plus), true)
    );
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.DV.HDR10Plus.H.265-GRP"),
        (Some(HdrBase::Hdr10Plus), true)
    );
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.BluRay.HDR10.DoVi.x265-GRP"),
        (Some(HdrBase::Hdr10), true)
    );
}

#[test]
fn single_tokens() {
    assert_eq!(
        hdr("Fake.Show.S01E01.2160p.HLG.WEB-DL.H.265-GRP"),
        (Some(HdrBase::Hlg), false)
    );
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.DV.H.265-GRP"),
        (None, true)
    );
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.HDR.H.265-GRP"),
        (Some(HdrBase::Hdr10), false)
    );
    assert_eq!(hdr("Fake.Movie.2020.1080p.BluRay.x264-GRP"), (None, false));
}

#[test]
fn the_first_base_token_wins() {
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.HDR10+.HDR10.DV.H.265-GRP"),
        (Some(HdrBase::Hdr10Plus), true)
    );
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.HLG.HDR10.H.265-GRP"),
        (Some(HdrBase::Hlg), false)
    );
}

#[test]
fn spaced_and_separated_spellings() {
    assert_eq!(
        hdr("Fake Movie 2020 2160p WEB-DL DV HDR10 PLUS DDP5 1 H265-GRP"),
        (Some(HdrBase::Hdr10Plus), true)
    );

    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.DV.HDR10.PLUS.H.265-GRP"),
        (Some(HdrBase::Hdr10Plus), true)
    );
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.HDR10-PLUS.H.265-GRP"),
        (Some(HdrBase::Hdr10Plus), false)
    );
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.HDR10_PLUS.H.265-GRP"),
        (Some(HdrBase::Hdr10Plus), false)
    );
    assert_eq!(
        hdr("Fake.Movie.2020.2160p.WEB-DL.HDR10PLUS.H.265-GRP"),
        (Some(HdrBase::Hdr10Plus), false)
    );
    assert_eq!(
        hdr("Fake Movie 2020 [HEVC, HDR10, Dolby Vision, WEB-DL 2160p]"),
        (Some(HdrBase::Hdr10), true)
    );
    assert_eq!(
        hdr("Fake Movie 2020 2160p WEB-DL (HDR10, DV) H 265-GRP"),
        (Some(HdrBase::Hdr10), true)
    );
}

#[test]
fn hdr_words_in_the_title_are_not_read_as_hdr() {
    assert_eq!(
        hdr("Dv.Hdr.Fake.Story.2020.1080p.BluRay.x264-GRP"),
        (None, false)
    );
    assert_eq!(
        hdr("The.Dv.Files.S01E01.1080p.WEB-DL.H.264-GRP"),
        (None, false)
    );
    assert_eq!(
        hdr("Dolby.Vision.Story.2020.1080p.BluRay.x264-GRP"),
        (None, false)
    );
}

#[test]
fn hdr10_and_plus_in_the_title_are_not_hdr10_plus() {
    let parsed = parse("Hdr10.Plus.Something.2020.1080p.BluRay.x264-GRP");
    assert_eq!(
        (parsed.quality.hdr_format, parsed.quality.dolby_vision),
        (None, false)
    );
    assert_eq!(parsed.title.as_deref(), Some("Plus Something"));
    assert_eq!(parsed.year, Some(2020));
}

#[test]
fn an_hdr_word_closing_the_title_zone_is_a_tag() {
    let parsed = parse("Fake.Hdr.2020.1080p.BluRay.x264-GRP");
    assert_eq!(parsed.quality.hdr_format, Some(HdrBase::Hdr10));
    assert_eq!(parsed.title.as_deref(), Some("Fake"));
}
