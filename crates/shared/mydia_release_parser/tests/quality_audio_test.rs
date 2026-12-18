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
//! Port of `test/mydia/library/release_parser/quality_audio_test.exs`.

use mydia_release_parser::parse;

fn audio(title: &str) -> Option<String> {
    parse(title).quality.audio
}

#[test]
fn fused_and_spaced_channel_forms() {
    assert_eq!(
        audio("Fake.Movie.2020.1080p.WEB-DL.AAC5.1.H.264-GRP").as_deref(),
        Some("AAC 5.1")
    );
    assert_eq!(
        audio("Fake Movie 2020 1080p WEB-DL AAC2 0 H 264-GRP").as_deref(),
        Some("AAC 2.0")
    );
    assert_eq!(
        audio("Fake Movie 2020 1080p BluRay DD 5 1 x264-GRP").as_deref(),
        Some("AC3 5.1")
    );
    assert_eq!(
        audio("Fake.Movie.2020.1080p.WEB-DL.AAC.2.0.H.264-GRP").as_deref(),
        Some("AAC 2.0")
    );
}

#[test]
fn glued_dd_plus_channels() {
    assert_eq!(
        audio("Fake.Movie.2020.1080p.WEB-DL.DD+5.1.H.264-GRP").as_deref(),
        Some("DD+ 5.1")
    );
}

#[test]
fn atmos() {
    assert_eq!(
        audio("Fake.Movie.2020.1080p.BluRay.TrueHD.7.1.Atmos.x264-GRP").as_deref(),
        Some("TrueHD Atmos 7.1")
    );
    assert_eq!(
        audio("Fake.Movie.2020.2160p.BluRay.Atmos.TrueHD.7.1.x265-GRP").as_deref(),
        Some("TrueHD Atmos 7.1")
    );
    assert_eq!(
        audio("Fake.Movie.2020.2160p.WEB-DL.DDP5.1.Atmos.H.265-GRP").as_deref(),
        Some("DD+ 5.1")
    );
}

#[test]
fn e_ac_3_spellings() {
    assert_eq!(
        audio("Fake.Show.S01E01.1080p.WEB-DL.EAC3.H.264-GRP").as_deref(),
        Some("DD+")
    );
    assert_eq!(
        audio("Fake.Show.S01E01.1080p.WEB-DL.E-AC-3.H.264-GRP").as_deref(),
        Some("DD+")
    );
    assert_eq!(
        audio("Fake.Show.S01E01.1080p.WEB-DL.E-AC3.H.264-GRP").as_deref(),
        Some("DD+")
    );
}

#[test]
fn lossy_web_codecs() {
    assert_eq!(
        audio("Fake.Movie.2020.1080p.WEBRip.VP9.Vorbis-GRP").as_deref(),
        Some("Vorbis")
    );
    assert_eq!(
        audio("Fake.Movie.2020.1080p.WEBRip.VP9.Opus-GRP").as_deref(),
        Some("Opus")
    );
}

#[test]
fn hdts_is_not_dts_audio() {
    assert_eq!(audio("Fake.Movie.2020.HDTS.x264-GRP"), None);
}

#[test]
fn an_audio_word_in_the_title_is_not_a_track() {
    assert_eq!(audio("Fake.Dts.Story.2020.1080p.WEB-DL.H.264-GRP"), None);
    assert_eq!(
        audio("Fake.Flac.Story.2020.1080p.WEB-DL.AAC2.0.H.264-GRP").as_deref(),
        Some("AAC 2.0")
    );
}

#[test]
fn an_audio_tag_ending_the_title_zone_is_still_a_track() {
    assert_eq!(
        audio("Fake.Story.EXTENDED.German.DTS.720p.BluRay.x264-GRP").as_deref(),
        Some("DTS")
    );
}

#[test]
fn several_tracks_report_the_best_tier() {
    assert_eq!(
        audio("Fake Movie (2017) [BDRemux 1080p AVC ES DTS 5.1 - EN DTS-HD MA 7.1 Subs]")
            .as_deref(),
        Some("DTS-HD MA 7.1")
    );

    assert_eq!(
        audio("Fake.Movie.2016.2160p.UHDRemux.HEVC.Dual.AC3.5.1-TrueHD.5.1.Sub").as_deref(),
        Some("TrueHD 5.1")
    );

    assert_eq!(
        audio("Fake Show S02 (2009)[BDRemux 1080p AVC Esp DD2.0,Ing DTS-HD5.1,Cat DD2.0 Subs]")
            .as_deref(),
        Some("DTS-HD 5.1")
    );

    assert_eq!(
        audio("Fake Show S02 (2009)[BDRemux 1080p AVC Esp.DD2.0,Ing.DD2.0,Subs]").as_deref(),
        Some("AC3 2.0")
    );
}

#[test]
fn dts_shorthands() {
    assert_eq!(
        audio("Fake.Movie.2013.1080p.BluRay.REMUX.AVC.DTS-MA.5.1-GRP").as_deref(),
        Some("DTS-HD MA 5.1")
    );
    assert_eq!(
        audio("Fake.Movie.2013.1080p.BluRay.REMUX.AVC.DTS-HD.MA5.1-GRP").as_deref(),
        Some("DTS-HD MA 5.1")
    );
    assert_eq!(
        audio("Fake.Movie.2008.1080p.BluRay.AVC.DTS-HR.MA.5.1-GRP").as_deref(),
        Some("DTS-HD MA 5.1")
    );
    assert_eq!(
        audio("Fake.Show.S20E13.1080p.BluRay.DTS-ES.5.1.x264-GRP").as_deref(),
        Some("DTS 5.1")
    );
    assert_eq!(
        audio("Fake.Show.2009.S01.1080p.BluRay.DTS5.1.x264-GRP").as_deref(),
        Some("DTS 5.1")
    );
    assert_eq!(
        audio("Fake Show - S01E01 - Ep [HEVC 4k DTSHD-MA-6ch]").as_deref(),
        Some("DTS-HD MA")
    );
}

#[test]
fn audio_dash_joined_to_other_metadata() {
    assert_eq!(
        audio("[Grp] Fake Show - 01 [BD][720p-AAC][0601BED4]").as_deref(),
        Some("AAC")
    );
    assert_eq!(
        audio("Fake.Show.S03E01.DUAL.XviD.Bluray.AC3-REPACK.-GRP").as_deref(),
        Some("AC3")
    );
    assert_eq!(
        audio("Fake.Movie.1994.German.AC3D.DL.720p.BluRay.x264-GRP").as_deref(),
        Some("AC3")
    );
    assert_eq!(
        audio("Fake.Movie.2024.German.EAC3D.DL.2160p.WEB.HEVC-GRP").as_deref(),
        Some("DD+")
    );
}
