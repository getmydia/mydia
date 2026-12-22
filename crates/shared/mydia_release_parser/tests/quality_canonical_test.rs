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
//! Port of `test/mydia/library/release_parser/quality_canonical_test.exs`.

use mydia_release_parser::{ParseOptions, Quality, parse, parse_with_options};

fn q(title: &str) -> Quality {
    parse(title).quality
}

fn std(title: &str) -> Quality {
    parse_with_options(
        title,
        &ParseOptions {
            standardize: true,
            target: None,
        },
    )
    .quality
}

#[test]
fn bdrip_and_brrip_fold_into_bluray() {
    assert_eq!(
        q("Fake.Movie.2020.1080p.BDRip.x264-GRP").source.as_deref(),
        Some("BluRay")
    );
    assert_eq!(
        q("Fake.Movie.2020.720p.BRRip.x264-GRP").source.as_deref(),
        Some("BluRay")
    );
    assert_eq!(
        q("Fake.Movie.2020.1080p.Bluray.x264-GRP").source.as_deref(),
        Some("BluRay")
    );
}

#[test]
fn bare_web_reads_as_web_dl_and_web_rip_as_webrip() {
    assert_eq!(
        q("Fake.Show.S01E01.1080p.WEB.H264-GRP").source.as_deref(),
        Some("WEB-DL")
    );
    assert_eq!(
        q("Fake.Show.S01E01.1080p.WEB-Rip.x264-GRP")
            .source
            .as_deref(),
        Some("WEBRip")
    );
}

#[test]
fn proper_and_repack_count_only_as_whole_words() {
    assert!(q("Fake.Movie.2020.PROPER.1080p.BluRay.x264-GRP").proper);
    assert!(q("Fake.Movie.2020.REPACK.1080p.BluRay.x264-GRP").repack);
    assert!(!q("Fake.Movie.Improperly.Named.2020.1080p.BluRay.x264-GRP").proper);
    assert!(!q("Fake.Movie.Repacker.Name.2020.1080p.BluRay.x264-GRP").repack);
}

#[test]
fn resolution_aliases_normalise() {
    assert_eq!(
        q("Fake.Movie.2020.4K.UHD.BluRay.x265-GRP")
            .resolution
            .as_deref(),
        Some("2160p")
    );
    assert_eq!(
        q("Fake.Movie.2020.1440p.WEB-DL.x264-GRP")
            .resolution
            .as_deref(),
        Some("1080p")
    );
    assert_eq!(
        q("Fake.Show.S01E01.1080i.HDTV.MPEG2-GRP")
            .resolution
            .as_deref(),
        Some("1080p")
    );
}

#[test]
fn codec_spellings_normalise_keeping_the_encoder_format_split() {
    assert_eq!(
        q("Fake.Movie.2020.1080p.BluRay.REMUX.AVC-GRP")
            .codec
            .as_deref(),
        Some("H.264")
    );
    assert_eq!(
        q("Fake.Movie.2020.2160p.WEB-DL.HEVC-GRP").codec.as_deref(),
        Some("H.265")
    );
    assert_eq!(
        q("Fake.Movie.2020.1080p.WEB-DL.H264-GRP").codec.as_deref(),
        Some("H.264")
    );
    assert_eq!(
        q("Fake.Movie.2020.1080p.BluRay.x264-GRP").codec.as_deref(),
        Some("x264")
    );
}

#[test]
fn audio_uses_the_scorers_labels_with_channels() {
    assert_eq!(
        q("Fake.Movie.2020.1080p.AMZN.WEB-DL.DDP2.0.H.264-GRP")
            .audio
            .as_deref(),
        Some("DD+ 2.0")
    );
    assert_eq!(
        q("Fake.Movie.2020.1080p.BluRay.DD5.1.x264-GRP")
            .audio
            .as_deref(),
        Some("AC3 5.1")
    );
    assert_eq!(
        q("Fake.Movie.2020.1080p.BluRay.DTS-HD.MA.5.1.x264-GRP")
            .audio
            .as_deref(),
        Some("DTS-HD MA 5.1")
    );
    assert_eq!(
        q("Fake.Movie.2020.1080p.BluRay.DTS-X.x264-GRP")
            .audio
            .as_deref(),
        Some("DTS:X")
    );
    assert_eq!(
        q("Fake.Movie.2020.1080p.BluRay.TrueHD.7.1.x264-GRP")
            .audio
            .as_deref(),
        Some("TrueHD 7.1")
    );
}

#[test]
fn two_digit_channel_strings_read_as_n_m() {
    assert_eq!(
        q("Fake.Movie.2020.1080p.BluRay.DD51.x264-GRP")
            .audio
            .as_deref(),
        Some("AC3 5.1")
    );
    assert_eq!(
        q("Fake.Movie.2020.1080p.WEB-DL.DDP51.H.264-GRP")
            .audio
            .as_deref(),
        Some("DD+ 5.1")
    );
}

#[test]
fn spaced_h_264_reads_as_h_264() {
    assert_eq!(
        q("Fake.Movie.2020 1080p BluRay H 264-GRP").codec.as_deref(),
        Some("H.264")
    );
}

#[test]
fn standardize_bare_web_displays_as_web_dl() {
    assert_eq!(
        std("Fake.Show.S01E01.1080p.WEB.H264-GRP").source.as_deref(),
        Some("WEB-DL")
    );
}

#[test]
fn standardize_1440p_and_1080i_display_as_full_hd() {
    assert_eq!(
        std("Fake.Movie.2020.1440p.WEB-DL.x264-GRP")
            .resolution
            .as_deref(),
        Some("1080p (Full HD)")
    );
    assert_eq!(
        std("Fake.Show.S01E01.1080i.HDTV.MPEG2-GRP")
            .resolution
            .as_deref(),
        Some("1080p (Full HD)")
    );
}

#[test]
fn standardize_every_resolution_under_720p_displays_as_sd() {
    assert_eq!(
        std("Fake.Movie.2020.360p.WEB-DL.x264-GRP")
            .resolution
            .as_deref(),
        Some("360p (SD)")
    );
    assert_eq!(
        std("Fake.Movie.2020.480p.WEB-DL.x264-GRP")
            .resolution
            .as_deref(),
        Some("480p (SD)")
    );
    assert_eq!(
        std("Fake.Show.S01E01.540p.WEB-DL.x264-GRP")
            .resolution
            .as_deref(),
        Some("540p (SD)")
    );
    assert_eq!(
        std("Fake.Movie.2020.576p.WEB-DL.x264-GRP")
            .resolution
            .as_deref(),
        Some("576p (SD)")
    );
}

#[test]
fn standardize_aac_lc_displays_as_aac_with_channels() {
    assert_eq!(
        std("Fake.Movie.2020.1080p.BluRay.AAC-LC.2.0.x264-GRP")
            .audio
            .as_deref(),
        Some("AAC 2.0")
    );
}

#[test]
fn standardize_dd_plus_displays_as_dolby_digital_plus() {
    assert_eq!(
        std("Fake.Movie.2020.1080p.WEB-DL.DD+.5.1.H.264-GRP")
            .audio
            .as_deref(),
        Some("Dolby Digital Plus 5.1")
    );
}

#[test]
fn standardize_full_projection() {
    let std = std("Fake.Movie.2020.2160p.BDRip.DDP5.1.HEVC-GRP");

    assert_eq!(std.source.as_deref(), Some("Blu-ray"));
    assert_eq!(std.audio.as_deref(), Some("Dolby Digital Plus 5.1"));
    assert_eq!(std.codec.as_deref(), Some("H.265/HEVC"));
    assert_eq!(std.resolution.as_deref(), Some("2160p (4K)"));
}
