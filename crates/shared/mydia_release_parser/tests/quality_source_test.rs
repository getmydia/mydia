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
//! Port of `test/mydia/library/release_parser/quality_source_test.exs`.
//!
//! The "Mydia's own renamer tag with a revision flag" section called
//! `Mydia.Library.FileNamer` to build TRaSH-style filenames. FileNamer is a
//! non-parser module not present in this crate, so its output format for the
//! exact fixtures used here is reproduced by local test helpers
//! (`renamer_movie_filename` / `renamer_episode_filename`); every
//! `ReleaseParser.parse` assertion is kept.

use mydia_release_parser::episode_title::extract;
use mydia_release_parser::parse;

fn source(title: &str) -> Option<String> {
    parse(title).quality.source
}

fn assert_source(input: &str, expected: &str) {
    assert_eq!(source(input).as_deref(), Some(expected), "input: {input}");
}

fn extract_str(input: &str) -> Option<String> {
    extract(Some(input))
}

/// Stand-in for `FileNamer.generate_movie_filename/3` covering the fixed
/// fixture shape used below (codec x264, no audio, no HDR, release group GRP).
fn renamer_movie_filename(
    title: &str,
    year: i32,
    source: &str,
    resolution: &str,
    proper: bool,
    repack: bool,
) -> String {
    let mut tag = format!("{source}-{resolution}");
    if proper {
        tag.push_str("-Proper");
    }
    if repack {
        tag.push_str("-Repack");
    }
    format!("{title} ({year}) [{tag}] [x264]-GRP.mkv")
}

/// Stand-in for `FileNamer.generate_episode_filename/4` covering the fixed
/// fixture shape used below (codec x264, no audio, no HDR, release group GRP).
fn renamer_episode_filename(
    title: &str,
    year: i32,
    season: i32,
    episode: i32,
    episode_title: &str,
    source: &str,
    resolution: &str,
    proper: bool,
    repack: bool,
) -> String {
    let mut tag = format!("{source}-{resolution}");
    if proper {
        tag.push_str("-Proper");
    }
    if repack {
        tag.push_str("-Repack");
    }
    format!("{title} ({year}) - S{season:02}E{episode:02} - {episode_title} [{tag}] [x264]-GRP.mkv")
}

#[test]
fn cam_tier_long_forms() {
    assert_source("Fake.Movie.2020.CAM.x264-GRP", "CAM");
    assert_source("Fake.Movie.2020.HDCAM.x264-GRP", "CAM");
    assert_source("Fake.Movie.2020.camrip.360p.x264-GRP", "CAM");
    assert_source("Fake.Movie.2020.HDTS.x264-GRP", "Telesync");
    assert_source("Fake.Movie.2020.Telesync.x264-GRP", "Telesync");
    assert_source("Fake.Movie.2020.PDVD.x264-GRP", "Telesync");
    assert_source("Fake.Movie.2020.HDTC.x264-GRP", "Telecine");
    assert_source("Fake.Movie.2020.DVDScr.x264-GRP", "Screener");
    assert_source("Fake.Movie.2020.Workprint.x264-GRP", "Workprint");
}

#[test]
fn delimited_short_forms_count_group_position_and_leading_ones_do_not() {
    assert_source("Fake.Movie.2020.TS.x264-GRP", "Telesync");
    assert_source("Fake Movie 2020 [TC] x264-GRP", "Telecine");
    assert_ne!(
        source("Fake.Movie.2020.1080p.x264-TS").as_deref(),
        Some("Telesync")
    );
    assert_ne!(
        source("Ts.Fake.Show.2021.1080p.x264-GRP").as_deref(),
        Some("Telesync")
    );
}

#[test]
fn title_words_are_not_sources() {
    assert_eq!(source("Some.Web.Show.2024.1080p.x264-GRP"), None);
    assert_source("The.Cam.Story.2020.1080p.BluRay.x264-GRP", "BluRay");

    // cam-tier letters inside ordinary words ("ghoSTS", "waTChmaker",
    // "sCAMpers") once read as Telesync, Telecine and CAM
    assert_eq!(source("Fake.Ghosts.of.Lights.2020.1080p.x264-GRP"), None);
    assert_eq!(
        source("The.Watchmaker.Scampers.2020.2160p.HDR.x265-GRP"),
        None
    );

    let parsed = parse("The.Screener.2020.1080p.x264-GRP");
    assert_eq!(parsed.quality.source, None);
    assert_eq!(parsed.title.as_deref(), Some("The Screener"));
}

#[test]
fn cam_tier_short_form_counts_only_in_capitals_in_an_episode_title() {
    let title = "Fake.Show.S02E03.Cam.and.Mitch.1080p.x264-GRP";
    let parsed = parse(title);
    assert_eq!(parsed.quality.source, None);
    assert_eq!(parsed.title.as_deref(), Some("Fake Show"));
    assert_eq!(parsed.season, Some(2));
    assert_eq!(parsed.episodes, Some(vec![3]));
    assert_eq!(extract_str(title).as_deref(), Some("Cam and Mitch"));

    let title = "Fake.Show.S01E04.Tc.Talk.720p.x264-GRP";
    assert_eq!(source(title), None);
    assert_eq!(extract_str(title).as_deref(), Some("Tc Talk"));
}

#[test]
fn cam_tier_long_form_beside_another_title_word_is_a_title_word() {
    let title = "Fake.Show.S01E04.The.Screener.720p.x264-GRP";
    let parsed = parse(title);
    assert_eq!(parsed.quality.source, None);
    assert_eq!(parsed.title.as_deref(), Some("Fake Show"));
    assert_eq!(parsed.season, Some(1));
    assert_eq!(parsed.episodes, Some(vec![4]));
    assert_eq!(extract_str(title).as_deref(), Some("The Screener"));

    assert_eq!(
        source("Fake.Show.S01E04.Telecine.Night.720p.x264-GRP"),
        None
    );
    assert_eq!(
        source("Fake.Show.S01E04.Workprint.Blues.720p.x264-GRP"),
        None
    );
}

#[test]
fn cam_tier_a_tag_after_the_marker_still_counts() {
    assert_source("Fake.Show.S01E04.Screener.720p.x264-GRP", "Screener");
    assert_source("Fake.Show.S01E04.SCREENER.Some.Title.x264-GRP", "Screener");
    assert_source("Fake.Show.S01E04.720p.TS.x264-GRP", "Telesync");
}

#[test]
fn cam_tier_capitalised_short_forms_and_long_forms_still_count_in_a_movie() {
    assert_source("Fake.Movie.2020.CAM.x264-GRP", "CAM");
    assert_source("Fake.Movie.2020.TS.x264-GRP", "Telesync");
    assert_source("Fake.Movie.2020.SCREENER.x264-GRP", "Screener");
    assert_source("Fake.Movie.2020.Screener.x264-GRP", "Screener");
    assert_eq!(source("Fake.Movie.2020.cam.x264-GRP"), None);
}

#[test]
fn an_explicit_good_source_outranks_a_cam_tier_token() {
    assert_source("Fake.Movie.2020.HDTS.1080p.WEB-DL.x264-GRP", "WEB-DL");
    assert_source("Fake.Movie.2020.DVD.PDVD.x264-GRP", "DVD");
}

#[test]
fn tv_sources() {
    assert_source("Fake.Show.S01E01.PDTV.x264-GRP", "PDTV");
    assert_source("Fake.Show.S01E01.SDTV.x264-GRP", "SDTV");
    assert_source("Fake.Show.S01E01.HDTV.x264-GRP", "HDTV");
}

#[test]
fn remux_beats_bluray() {
    assert_source(
        "Fake.Movie.2020.1080p.BluRay.REMUX.AVC.DTS-HD.MA.5.1-GRP",
        "REMUX",
    );
    assert_source("Fake.Movie.2020.2160p.UHD.BluRay.Remux.HEVC-GRP", "REMUX");
}

#[test]
fn lowercase_and_hyphenated_sources() {
    assert_source("Fake.Movie.2020-1080p-bluray.mkv", "BluRay");
    assert_source("fake.movie.2020.1080p.webrip.x264-grp", "WEBRip");
}

#[test]
fn spellings_glued_into_one_word() {
    assert_source("Fake.Movie.2020.1080p.WebDL.x264-GRP", "WEB-DL");
    assert_source("Fake.Show.S01E01.1080p.Blu-Ray.DTS.x264-GRP", "BluRay");
    assert_source("Fake Movie (2020) [BDRemux 1080p AVC]", "REMUX");
    assert_source("Fake Movie (2020) [UHDRemux 2160p HDR]", "REMUX");
    assert_source("Fake.Movie.2020.1080p.UHDBDRip.x265-GRP", "BluRay");
    assert_source("Fake.Movie.2020.720p.MBluRay.x264-GRP", "BluRay");
    assert_source("Fake.Movie.2020.PAL.DVDR-GRP", "DVD");
    assert_source("Fake.Movie.2020.DVD9.NTSC", "DVD");
}

#[test]
fn a_source_glued_to_its_resolution_as_sonarr_names_files() {
    assert_source("Fake Show - S01E01 - Pilot [HDTV-720p]", "HDTV");
    assert_source("Fake.Show.S01E01.Pilot.[WEBDL-1080p].mkv", "WEB-DL");
    assert_source("Fake Movie (2020) [Bluray-1080p].mkv", "BluRay");
    assert_source("Fake Movie (2020) [Remux-2160p HDR]", "REMUX");
    assert_source("Fake.Show.S01E01.Bluray1080p", "BluRay");
    assert_source("Fake Show - S01E01 - Pilot [WEB-DL-1080p]", "WEB-DL");
}

#[test]
fn renamer_tag_with_a_revision_flag_a_movie() {
    for (source, resolution, proper, repack) in [
        ("BluRay", "1080p", true, false),
        ("HDTV", "720p", false, true),
        ("BluRay", "2160p", true, true),
        ("WEB-DL", "1080p", false, true),
    ] {
        let name = renamer_movie_filename("Fake Movie", 2020, source, resolution, proper, repack);

        let parsed = parse(&name);
        assert_eq!(parsed.quality.source.as_deref(), Some(source), "{name}");
        assert_eq!(
            parsed.quality.resolution.as_deref(),
            Some(resolution),
            "{name}"
        );
        assert_eq!(
            (parsed.quality.proper, parsed.quality.repack),
            (proper, repack),
            "{name}"
        );
        assert_eq!(parsed.title.as_deref(), Some("Fake Movie"), "{name}");
        assert_eq!(parsed.year, Some(2020), "{name}");
    }
}

#[test]
fn renamer_tag_with_a_revision_flag_an_episode() {
    let name = renamer_episode_filename(
        "Fake Show",
        2019,
        1,
        2,
        "Some Episode",
        "HDTV",
        "720p",
        true,
        false,
    );

    assert!(name.contains("[HDTV-720p-Proper]"), "{name}");
    let parsed = parse(&name);
    assert_eq!(
        (
            parsed.quality.source.as_deref(),
            parsed.quality.resolution.as_deref()
        ),
        (Some("HDTV"), Some("720p")),
        "{name}"
    );
    assert_eq!(
        (parsed.quality.proper, parsed.quality.repack),
        (true, false),
        "{name}"
    );
    assert_eq!(parsed.title.as_deref(), Some("Fake Show"), "{name}");
    assert_eq!(parsed.season, Some(1), "{name}");
    assert_eq!(parsed.episodes, Some(vec![2]), "{name}");
}

#[test]
fn a_source_dash_glued_to_its_codec() {
    let parsed = parse("Fake Show (Season 1) (2019) BDRip-AVC Eng");
    assert_eq!(parsed.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(parsed.quality.codec.as_deref(), Some("H.264"));
    assert_source("Fake Show (Season 1) (2018) WEBRip-AVC Eng", "WEBRip");
}

#[test]
fn a_resolution_glued_to_a_non_source_word_does_not_split_it() {
    let parsed = parse("Fake Show Pilot-720p");
    assert_eq!(parsed.quality.source, None);
    assert_eq!(parsed.title.as_deref(), Some("Fake Show"));
}

#[test]
fn web_dl_variant_a_number_before_it_so_the_title_zone_runs_through_it() {
    let parsed = parse("Fake.Show.1.WEB-DL.720p.Complete.Latino.GRP");
    assert_eq!(parsed.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(parsed.title.as_deref(), Some("Fake Show 1"));
}

#[test]
fn web_dl_variant_dash_joined_to_the_episode_marker_and_the_resolution() {
    let parsed = parse("Fake Show S1E1-WEB-DL-1080p-NZBgeek");
    assert_eq!(parsed.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(parsed.season, Some(1));
    assert_eq!(parsed.episodes, Some(vec![1]));
    assert_source("Fake Show S1-E1-WEB-DL-1080p-NZBgeek", "WEB-DL");
    assert_source("fake.show.s03e16.h264.720p-web-handbrake.mkv", "WEB-DL");
}

#[test]
fn web_dl_variant_rip_and_mux_suffixes_which_quality_parser_also_reads_as_web_dl() {
    assert_source("Fake.Movie.2020.WEB-DLRip.AVC.AC3.EN-GRP", "WEB-DL");
    assert_source("Fake Show (Season 1) (2022) WEB-DLRip-AVC Eng", "WEB-DL");
    assert_source(
        "Fake.Show.6x10.Some.Episode.ITA.ENG.720p.WEB-DLMux.H.264-GRP",
        "WEB-DL",
    );
    assert_source(
        "Fake.Movie.[2021].1080p.WEB-HDRip.Dual.Audio.x264.AAC-GRP",
        "WEB-DL",
    );
}

#[test]
fn web_dl_variant_bracketed_in_the_title_zone_of_an_anchorless_anime_name() {
    assert_source(
        "[Grp] Fake Show - 07 [Site][WEB-DL][1080p][AVC AAC][MP4]",
        "WEB-DL",
    );
    assert_source(
        "[Grp] 偽の番組 Fake Show - 07 [Site][WEB-DL][1080p][AVC AAC]",
        "WEB-DL",
    );
    assert_source(
        "[Grp] Fake Show: 30 [Web][MKV][h264][720p][AAC 2.0]",
        "WEB-DL",
    );
    assert_source(
        "[Grp] Fake Show - 01-17 (WEB 1080p x264 10-bit AAC) [Dual-Audio]",
        "WEB-DL",
    );
}

#[test]
fn web_dl_variant_bracketed_with_a_group_dash_joined_to_it() {
    assert_source(
        "Fake Show [2022] [S01E13] [PL] [720p] [WEB-DL-GRP] [x264] ",
        "WEB-DL",
    );
}

#[test]
fn web_dl_variant_web_as_a_title_word_is_still_not_a_source() {
    let parsed = parse("Fake.Web.Story.2020.1080p.BluRay.x264-GRP");
    assert_eq!(parsed.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(parsed.title.as_deref(), Some("Fake Web Story"));

    assert_eq!(source("[Grp] Fake Show (Spider Web) - 01 [1080p]"), None);
    assert_eq!(source("[Grp] Fake Show [Web Story] - 01 [1080p]"), None);

    let parsed = parse("Fake Show (Web) 2020 1080p BluRay x264-GRP");
    assert_eq!(parsed.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(parsed.title.as_deref(), Some("Fake Show (Web)"));
}

#[test]
fn web_dl_variant_a_lone_parenthesised_scene_abbreviation_in_the_title_stays_a_title_word() {
    let parsed = parse("Fake Movie (TS) 2020 1080p x264-GRP");
    assert_eq!(parsed.quality.source, None);
    assert_eq!(parsed.title.as_deref(), Some("Fake Movie (Ts)"));
    assert_source("Fake.Show.S01E01.Spider-Web.720p.HDTV.x264-GRP", "HDTV");
}

#[test]
fn webrip_variant_web_rip_split_by_zero_width_spaces() {
    let parsed = parse(
        "Fake.Show.\u{200B}S07E11.\u{200B}WEB Rip.\u{200B}XviD.\u{200B}Grp-\u{200B}CZ.\u{200B}EN",
    );

    assert_eq!(parsed.quality.source.as_deref(), Some("WEBRip"));
    assert_eq!(parsed.quality.codec.as_deref(), Some("XviD"));
    assert_eq!(parsed.season, Some(7));
    assert_eq!(parsed.episodes, Some(vec![11]));
    assert_eq!(parsed.title.as_deref(), Some("Fake Show"));
}

#[test]
fn webrip_variant_bracketed_in_the_title_zone_of_an_anchorless_anime_name() {
    assert_source(
        "[Grp-Raws][Fake Show 偽の番組][1008][Site][WEB-RIP][CHT][1080p][MKV]",
        "WEBRip",
    );
}

#[test]
fn other_spellings_a_leading_group_tag_ending_in_remux_is_a_fansub_group_not_a_remux() {
    let parsed = parse("[GRP-Remux].Fake.Show.X.21.720p.[76EA1C53].mkv");
    assert_ne!(parsed.quality.source.as_deref(), Some("REMUX"));
    assert_eq!(parsed.title.as_deref(), Some("GRP-Remux Fake Show X 21"));
}

#[test]
fn other_spellings_a_padded_or_multi_word_leading_group_tag_ending_in_remux_is_not_a_remux() {
    for title in [
        "[ GRP-Remux ] Fake Show - 21 [720p]",
        "[Some Subs-Remux] Fake Show - 21 [720p]",
    ] {
        assert_ne!(
            parse(title).quality.source.as_deref(),
            Some("REMUX"),
            "{title}"
        );
    }
}

#[test]
fn other_spellings_a_codec_in_a_non_leading_bracket_still_splits() {
    let parsed = parse("[Grp] Fake Show - 07 (1280x720 x264-AAC)");
    assert_eq!(parsed.quality.codec.as_deref(), Some("x264"));
}

#[test]
fn other_spellings_a_disc_count_before_a_dvd() {
    assert_source("Fake.Movie.2000.2DVD5", "DVD");
    assert_source("Fake.Movie.2020.PAL.2xDVD9", "DVD");
}

#[test]
fn other_spellings_uhd_downscaled_to_bd_and_a_disc_size_before_bluray() {
    let parsed = parse("Fake.Movie.2012.German.DL.1080p.UHD2BD.x264-GRP");
    assert_eq!(parsed.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(parsed.quality.resolution.as_deref(), Some("1080p"));

    let parsed = parse("Fake.Movie.2008.Directors.Cut.UHD.BD66.Blu-ray");
    assert_eq!(parsed.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(parsed.release_group, None);
}

#[test]
fn other_spellings_a_group_named_ray_is_still_a_group() {
    let parsed = parse("Fake.Movie.2020.1080p.WEB-DL.x264-RAY");
    assert_eq!(parsed.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(parsed.release_group.as_deref(), Some("RAY"));
}
