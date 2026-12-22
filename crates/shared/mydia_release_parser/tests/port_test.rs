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
//! Port of test/mydia/library/release_parser_port_test.exs (V1 FileParser suite re-pointed at V3).
//!
//! Auto-ported from the Elixir test corpus; assertions mirror the Elixir semantics one-for-one.
//! Elixir `nil` maps to `None`; atoms map to their Rust enum variants from the contract API.

use mydia_release_parser::{HdrBase, MediaType, parse};

// [describe: parse/1 - movie filenames]
#[test]
fn parses_basic_movie_with_year_and_quality() {
    let result = parse("Movie Title (2020) 1080p.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Movie Title"));
    assert_eq!(result.year, Some(2020));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert!(result.confidence > 0.8);
}

// [describe: parse/1 - movie filenames]
#[test]
fn parses_scene_release_format() {
    let result = parse("Movie.Title.2020.2160p.BluRay.x265-GROUP.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Movie Title"));
    assert_eq!(result.year, Some(2020));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: parse/1 - movie filenames]
#[test]
fn parses_movie_with_hdr_format() {
    let result = parse("Awesome.Movie.2021.2160p.WEB-DL.HDR10.x265.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Awesome Movie"));
    assert_eq!(result.year, Some(2021));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
}

// [describe: parse/1 - movie filenames]
#[test]
fn parses_movie_with_audio_codec() {
    let result = parse("Great Film (2019) 1080p BluRay DTS-HD.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Great Film"));
    assert_eq!(result.year, Some(2019));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD"));
}

// [describe: parse/1 - movie filenames]
#[test]
fn handles_movie_with_year_in_title() {
    let result = parse("2001 A Space Odyssey (1968) 1080p.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("2001 A Space Odyssey"));
    assert_eq!(result.year, Some(1968));
}

// [describe: parse/1 - movie filenames]
#[test]
fn parses_movie_without_year() {
    let result = parse("Some Movie 1080p.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Some Movie"));
    assert_eq!(result.year, None);
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert!(result.confidence > 0.6);
}

// [describe: parse/1 - movie filenames]
#[test]
fn handles_various_separators() {
    let result1 = parse("Movie_Name_2020_1080p.mkv");
    let result2 = parse("Movie.Name.2020.1080p.mkv");
    let result3 = parse("Movie Name 2020 1080p.mkv");
    assert_eq!(result1.title.as_deref(), Some("Movie Name"));
    assert_eq!(result2.title.as_deref(), Some("Movie Name"));
    assert_eq!(result3.title.as_deref(), Some("Movie Name"));
    assert_eq!(result1.year, Some(2020));
    assert_eq!(result2.year, Some(2020));
    assert_eq!(result3.year, Some(2020));
}

// [describe: parse/1 - movie filenames]
#[test]
fn parses_4k_and_uhd_resolutions() {
    let result1 = parse("Movie 2020 4K.mkv");
    let result2 = parse("Movie 2020 UHD.mkv");
    assert_eq!(result1.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result2.quality.resolution.as_deref(), Some("2160p"));
}

// [describe: parse/1 - movie filenames]
#[test]
fn handles_p2p_release_naming() {
    let result = parse("The.Movie.2020.1080p.WEBRip.x264-RARBG.mkv");
    assert_eq!(result.title.as_deref(), Some("The Movie"));
    assert_eq!(result.quality.source.as_deref(), Some("WEBRip"));
    assert_eq!(result.release_group.as_deref(), Some("RARBG"));
}

// [describe: parse/1 - movie filenames]
#[test]
fn parses_movie_with_dolby_vision() {
    let result = parse("Epic.Film.2021.2160p.WEB.DolbyVision.mkv");
    assert!(result.quality.dolby_vision);
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_standard_s01e01_format() {
    let result = parse("Show Name S01E05 720p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
    assert!(result.confidence > 0.8);
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_lowercase_s01e01_format() {
    let result = parse("show.name.s02e10.1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![10]));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_1x01_format() {
    let result = parse("Show Name 3x12 720p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(3));
    assert_eq!(result.episodes, Some(vec![12]));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_s01_e01_format_with_space_between_season_and_episode() {
    let result = parse("Show Name S01 E05 720p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_s01_e01_format_with_hyphen_between_season_and_episode() {
    let result = parse("Show.Name.S02-E10.1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![10]));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_multi_episode_format_s01e01_e03() {
    let result = parse("Show.Name.S01E01-E03.1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1, 2, 3]));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_tv_show_with_quality_and_codec() {
    let result = parse("Great.Show.S02E08.1080p.WEB.H264-GROUP.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Great Show"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![8]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_tv_show_with_year() {
    let result = parse("Show Name 2019 S01E01.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.year, Some(2019));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn handles_season_0_specials() {
    let result = parse("Show Name S00E01.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(0));
    assert_eq!(result.episodes, Some(vec![1]));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_verbose_format_season_1_episode_1() {
    let result = parse("Show Name Season 1 Episode 5.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_web_dl_tv_show() {
    let result = parse("Show.S01E01.1080p.WEB-DL.DD5.1.H264.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.audio.as_deref(), Some("AC3 5.1"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn handles_two_digit_episodes() {
    let result = parse("Show.Name.S05E23.mkv");
    assert_eq!(result.season, Some(5));
    assert_eq!(result.episodes, Some(vec![23]));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_anime_absolute_episode_numbering_e2() {
    let result = parse("Show Name - E18 - Episode Title.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![18]));
    assert!(result.confidence > 0.8);
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_anime_absolute_episode_numbering_e3() {
    let result = parse(
        "Let This Grieving Soul Retire! - E018 - I Want to Soak It Up in the Hot Springs.mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    // ReleaseParser strips trailing ASCII punctuation (including "!")
    // from every title token; this is pre-existing behavior unrelated
    // to the FileParser->ReleaseParser port, not something changed
    // here. FileParser kept the "!" because it built titles by
    // splitting the whole string on whitespace rather than
    // reconstructing from individually-cleaned tokens.
    assert_eq!(
        result.title.as_deref(),
        Some("Let This Grieving Soul Retire")
    );
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![18]));
    assert!(result.confidence > 0.8);
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_anime_absolute_episode_numbering_e4() {
    let result = parse("Long Running Show - E1234 - Title.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Long Running Show"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1234]));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn does_not_match_eac3_encoder_as_episode() {
    let result = parse("Show - S01E05 - Title - h264 EAC3 - NTb.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
    // Should not match "EAC3" as E03
    assert_ne!(result.episodes, Some(vec![3]));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn does_not_match_ethel_group_name_as_episode() {
    let result = parse("Show - S01E04 - Title - h264 EAC3 - ETHEL.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![4]));
    // Should not match "ETHEL" as E04
    assert_ne!(result.episodes, Some(vec![4, 4]));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_anime_with_quality_markers() {
    let result =
        parse("Anime Show - E020 - Title - x264 AAC[JA] [EN+AR+DE+ES+FR+IT+PT+RU] - skyanime.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Anime Show"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![20]));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result.quality.audio.as_deref(), Some("AAC"));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_ghosts_us_s05e05() {
    let result = parse("Ghosts (US) - S05E05 - T-Daddy - h264 EAC3 - NTb.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    // ReleaseParser now reconstructs "(US)" as a paren-wrapped run
    // (FileParser lost the parens entirely, treating "(US)" as
    // ordinary text and losing the delimiters at the tokenizer
    // level). Case comes from ReleaseParser's smart_capitalize, which
    // title-cases an all-uppercase short token, giving "(Us)" rather
    // than FileParser's whole-word String.capitalize("(US)") == "(us)".
    assert_eq!(result.title.as_deref(), Some("Ghosts (Us)"));
    assert_eq!(result.season, Some(5));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+"));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_ghosts_us_s05e04() {
    let result =
        parse("Ghosts (US) - S05E04 - Bring Your Daughter to Work Day - h264 EAC3 - ETHEL.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    // See the "Ghosts (US) S05E05" test above for why this is
    // "(Us)" rather than FileParser's "(us)".
    assert_eq!(result.title.as_deref(), Some("Ghosts (Us)"));
    assert_eq!(result.season, Some(5));
    assert_eq!(result.episodes, Some(vec![4]));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+"));
}

// [describe: parse/1 - tv show filenames]
#[test]
fn parses_tv_show_with_parentheses_in_title() {
    let result = parse("Show Name (US) S01E01.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    // See the "Ghosts (US) S05E05" test above for why this is
    // "(Us)" rather than FileParser's "(us)".
    assert_eq!(result.title.as_deref(), Some("Show Name (Us)"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
}

// [describe: parse/1 - auto-detection]
#[test]
fn automatically_detects_tv_show() {
    let result = parse("Show Name S01E01.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
}

// [describe: parse/1 - auto-detection]
#[test]
fn automatically_detects_movie() {
    let result = parse("Movie Name (2020).mkv");
    assert_eq!(result.r#type, MediaType::Movie);
}

// [describe: parse/1 - auto-detection]
#[test]
fn includes_original_filename_in_result() {
    let result = parse("Movie.Name.2020.mkv");
    assert_eq!(result.original_filename, "Movie.Name.2020.mkv");
}

// [describe: parse/1 - auto-detection]
#[test]
fn returns_unknown_for_ambiguous_files() {
    let result = parse("randomfile.mkv");
    assert_eq!(result.r#type, MediaType::Unknown);
    assert!(result.confidence < 0.5);
}

// [describe: edge cases]
#[test]
fn handles_file_with_full_path() {
    let result = parse("/media/movies/Movie Title (2020) 1080p.mkv");
    assert_eq!(result.title.as_deref(), Some("Movie Title"));
    assert_eq!(result.year, Some(2020));
}

// [describe: edge cases]
#[test]
fn handles_complex_movie_title_with_special_chars() {
    let result = parse("Movie: The Beginning (2020) 1080p.mkv");
    assert!(result.title.as_deref().unwrap_or("").contains("Movie"));
    assert_eq!(result.year, Some(2020));
}

// [describe: edge cases]
#[test]
fn handles_tv_show_with_dots_as_separators() {
    let result = parse("My.Great.Show.S01E01.720p.mkv");
    assert_eq!(result.title.as_deref(), Some("My Great Show"));
    assert_eq!(result.season, Some(1));
}

// [describe: edge cases]
#[test]
fn handles_mixed_case() {
    let result = parse("ThE.MoViE.2020.1080P.mkv");
    assert_eq!(result.title.as_deref(), Some("The Movie"));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
}

// [describe: edge cases]
#[test]
fn handles_bdrip_source() {
    let result = parse("Movie 2020 1080p BDRip.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
}

// [describe: edge cases]
#[test]
fn handles_hdtv_source() {
    let result = parse("Show S01E01 720p HDTV.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("HDTV"));
}

// [describe: edge cases]
#[test]
fn handles_xvid_codec() {
    let result = parse("Old Movie 2005 DVDRip XviD.avi");
    assert_eq!(result.quality.source.as_deref(), Some("DVDRip"));
    assert_eq!(result.quality.codec.as_deref(), Some("XviD"));
}

// [describe: edge cases]
#[test]
fn handles_av1_codec() {
    let result = parse("Modern Movie 2023 1080p AV1.mkv");
    assert_eq!(result.quality.codec.as_deref(), Some("AV1"));
}

// [describe: edge cases]
#[test]
fn handles_hdr10_format() {
    let result = parse("Movie 2021 2160p HDR10+.mkv");
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10Plus));
}

// [describe: edge cases]
#[test]
fn handles_atmos_audio() {
    let result = parse("Movie 2020 1080p Atmos.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("Atmos"));
}

// [describe: edge cases]
#[test]
fn handles_truehd_audio() {
    let result = parse("Movie 2020 1080p TrueHD.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("TrueHD"));
}

// [describe: edge cases]
#[test]
fn handles_ddp5_1_audio_codec() {
    let result = parse("Movie 2020 1080p WEB-DL DDP5.1 Atmos.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.title.as_deref(), Some("Movie"));
    assert_eq!(result.year, Some(2020));
}

// [describe: edge cases]
#[test]
fn parses_movie_with_multiple_quality_markers() {
    let result =
        parse("Epic.Movie.2021.2160p.UHD.BluRay.HDR10.DolbyVision.TrueHD.Atmos.7.1.x265.mkv");
    assert_eq!(result.title.as_deref(), Some("Epic Movie"));
    assert_eq!(result.year, Some(2021));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    // Should pick up at least some of these
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
}

// [describe: edge cases]
#[test]
fn handles_empty_or_very_short_filenames_gracefully() {
    let result = parse("a.mkv");
    assert_eq!(result.r#type, MediaType::Unknown);
    assert!(result.confidence < 0.5);
}

// [describe: edge cases]
#[test]
fn handles_movie_with_brackets_instead_of_parentheses_for_year() {
    let result = parse("Movie Title [2020] 1080p.mkv");
    assert_eq!(result.title.as_deref(), Some("Movie Title"));
    assert_eq!(result.year, Some(2020));
}

// [describe: edge cases]
#[test]
fn handles_year_in_filename_without_parentheses() {
    let result = parse("Movie Title 2020 1080p.mkv");
    assert_eq!(result.title.as_deref(), Some("Movie Title"));
    assert_eq!(result.year, Some(2020));
}

// [describe: confidence scoring]
#[test]
fn high_confidence_for_well_formed_movie_name() {
    let result = parse("Movie Title (2020) 1080p BluRay.mkv");
    assert!(result.confidence > 0.85);
}

// [describe: confidence scoring]
#[test]
fn medium_confidence_for_movie_without_year() {
    let result = parse("Movie Title 1080p.mkv");
    assert!(result.confidence > 0.6);
    assert!(result.confidence < 0.85);
}

// [describe: confidence scoring]
#[test]
fn lower_confidence_for_minimal_information() {
    let result = parse("movie.mkv");
    assert!(result.confidence < 0.7);
}

// [describe: confidence scoring]
#[test]
fn high_confidence_for_tv_show_with_season_episode() {
    let result = parse("Show Name S01E01 1080p.mkv");
    assert!(result.confidence > 0.85);
}

// [describe: real-world examples]
#[test]
fn parses_sonarr_radarr_style_naming() {
    let result = parse("The.Mandalorian.S02E05.1080p.WEB.H264-GLHF.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Mandalorian"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.release_group.as_deref(), Some("GLHF"));
}

// [describe: real-world examples]
#[test]
fn parses_plex_style_naming() {
    let result = parse("Inception (2010)/Inception (2010) - 1080p.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Inception"));
    assert_eq!(result.year, Some(2010));
}

// [describe: real-world examples]
#[test]
fn parses_common_torrent_naming() {
    let result = parse("Breaking.Bad.S05E16.1080p.BluRay.x264-ROVERS[rarbg].mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Breaking Bad"));
    assert_eq!(result.season, Some(5));
    assert_eq!(result.episodes, Some(vec![16]));
}

// [describe: real-world examples]
#[test]
fn parses_4k_remux() {
    let result = parse("Avatar.2009.2160p.UHD.BluRay.REMUX.HDR.HEVC.Atmos-FGT.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Avatar"));
    assert_eq!(result.year, Some(2009));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("REMUX"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
    assert_eq!(result.quality.audio.as_deref(), Some("Atmos"));
}

// [describe: real-world examples]
#[test]
fn parses_movie_with_10_bit_pattern_with_space() {
    let result = parse("The Matrix Reloaded (2003) BDRip 2160p-NVENC 10 bit [HDR].mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("The Matrix Reloaded"));
    assert_eq!(result.year, Some(2003));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
}

// [describe: real-world examples]
#[test]
fn parses_movie_with_10bit_pattern_no_space() {
    let result = parse("Inception (2010) 1080p BluRay 10bit x265.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Inception"));
    assert_eq!(result.year, Some(2010));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
}

// [describe: real-world examples]
#[test]
fn parses_movie_with_8_bit_pattern() {
    let result = parse("Movie Title 2020 1080p WEB-DL 8 bit x264.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Movie Title"));
    assert_eq!(result.year, Some(2020));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
}

// [describe: real-world examples]
#[test]
fn parses_movie_with_nvenc_codec() {
    let result = parse("Test Movie (2021) 1080p-NVENC.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Test Movie"));
    assert_eq!(result.year, Some(2021));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
}

// [describe: real-world examples]
#[test]
fn parses_movie_with_vmaf_quality_metric() {
    let result = parse("Dune.Part.Two.2024.HDR.BluRay.2160p.x265.7.1.aac.VMAF96-Rosy.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Dune Part Two"));
    assert_eq!(result.year, Some(2024));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10));
    // Audio codec case is preserved from the filename (lowercase "aac")
    assert_eq!(result.quality.audio.as_deref(), Some("AAC"));
    assert_eq!(result.release_group.as_deref(), Some("Rosy"));
}

// [describe: real-world examples]
#[test]
fn parses_black_phone_2_with_ddp5_1_audio_codec() {
    let result = parse("Black Phone 2. 2025 1080P WEB-DL DDP5.1 Atmos. X265. POOLTED.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    // FileParser left "POOLTED" in the title because it only
    // recognized a release group with a standard hyphen prefix
    // (-POOLTED). ReleaseParser's trailing-release-group detection
    // also accepts a dot/space separator before a final all-caps
    // token, so it correctly pulls "POOLTED" out as the release
    // group instead, producing a cleaner title.
    assert_eq!(result.title.as_deref(), Some("Black Phone 2"));
    assert_eq!(result.release_group.as_deref(), Some("POOLTED"));
    assert_eq!(result.year, Some(2025));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    // Codec case is preserved from the filename (uppercase "X265")
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_audio_codec_variations_with_dots() {
    // DD5.1 with dot
    let result1 = parse("Movie.2024.1080p.DD5.1.mkv");
    assert_eq!(result1.quality.audio.as_deref(), Some("AC3 5.1"));
    assert_eq!(result1.title.as_deref(), Some("Movie"));
    // DDP5.1 with dot
    let result2 = parse("Movie.2024.1080p.DDP5.1.mkv");
    assert_eq!(result2.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result2.title.as_deref(), Some("Movie"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_audio_codec_variations_without_dots() {
    // DD51 without dot
    let result1 = parse("Movie.2024.1080p.DD51.mkv");
    assert_eq!(result1.quality.audio.as_deref(), Some("AC3 5.1"));
    assert_eq!(result1.title.as_deref(), Some("Movie"));
    // DDP51 without dot
    let result2 = parse("Movie.2024.1080p.DDP51.mkv");
    assert_eq!(result2.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result2.title.as_deref(), Some("Movie"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_eac3_audio_codec_alternative_name_for_ddp() {
    let result = parse("Movie.2024.1080p.EAC3.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("DD+"));
    assert_eq!(result.title.as_deref(), Some("Movie"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_dd_audio_codec() {
    let result = parse("Movie.2024.1080p.DD+.mkv");
    // DD+ is parsed as "DD" since + is normalized away
    assert_eq!(result.quality.audio.as_deref(), Some("DD+"));
    // The + character is normalized to space and removed during title cleaning
    assert_eq!(result.title.as_deref(), Some("Movie"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_truehd_with_channel_specification() {
    let result = parse("Movie.2024.1080p.TrueHD.7.1.mkv");
    // TrueHD pattern captures the full string including channel spec
    assert_eq!(result.quality.audio.as_deref(), Some("TrueHD 7.1"));
    assert_eq!(result.title.as_deref(), Some("Movie"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_dts_variants() {
    // DTS-HD
    let result1 = parse("Movie.2024.1080p.DTS-HD.mkv");
    assert_eq!(result1.quality.audio.as_deref(), Some("DTS-HD"));
    // DTS-HD.MA
    let result2 = parse("Movie.2024.1080p.DTS-HD.MA.mkv");
    assert_eq!(result2.quality.audio.as_deref(), Some("DTS-HD MA"));
    // DTS-X
    let result3 = parse("Movie.2024.1080p.DTS-X.mkv");
    assert_eq!(result3.quality.audio.as_deref(), Some("DTS:X"));
    // Plain DTS
    let result4 = parse("Movie.2024.1080p.DTS.mkv");
    assert_eq!(result4.quality.audio.as_deref(), Some("DTS"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_video_codec_variations_with_dots() {
    // x.264 - dots are normalized to spaces, then restored to dots
    let result1 = parse("Movie.2024.1080p.x.264.mkv");
    assert_eq!(result1.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result1.title.as_deref(), Some("Movie"));
    // H.264 - dots are normalized to spaces, then restored to dots
    let result2 = parse("Movie.2024.1080p.H.264.mkv");
    assert_eq!(result2.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result2.title.as_deref(), Some("Movie"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_video_codec_variations_without_dots() {
    // x264
    let result1 = parse("Movie.2024.1080p.x264.mkv");
    assert_eq!(result1.quality.codec.as_deref(), Some("x264"));
    // h264
    let result2 = parse("Movie.2024.1080p.h264.mkv");
    assert_eq!(result2.quality.codec.as_deref(), Some("H.264"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_x265_and_h265_variations() {
    let result1 = parse("Movie.2024.1080p.x265.mkv");
    assert_eq!(result1.quality.codec.as_deref(), Some("x265"));
    let result2 = parse("Movie.2024.1080p.h265.mkv");
    assert_eq!(result2.quality.codec.as_deref(), Some("H.265"));
    // x.265 - dots are normalized to spaces, then restored to dots
    let result3 = parse("Movie.2024.1080p.x.265.mkv");
    assert_eq!(result3.quality.codec.as_deref(), Some("x265"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_hevc_and_avc_codec_names() {
    let result1 = parse("Movie.2024.1080p.HEVC.mkv");
    assert_eq!(result1.quality.codec.as_deref(), Some("H.265"));
    let result2 = parse("Movie.2024.1080p.AVC.mkv");
    assert_eq!(result2.quality.codec.as_deref(), Some("H.264"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_resolution_pattern_variations() {
    // Lowercase p
    let result1 = parse("Movie.2024.1080p.mkv");
    assert_eq!(result1.quality.resolution.as_deref(), Some("1080p"));
    // Uppercase P - normalized to lowercase
    let result2 = parse("Movie.2024.1080P.mkv");
    assert_eq!(result2.quality.resolution.as_deref(), Some("1080p"));
    // 4K, 8K, UHD
    let result3 = parse("Movie.2024.4K.mkv");
    assert_eq!(result3.quality.resolution.as_deref(), Some("2160p"));
    let result4 = parse("Movie.2024.UHD.mkv");
    assert_eq!(result4.quality.resolution.as_deref(), Some("2160p"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_source_pattern_variations() {
    // WEB
    let result1 = parse("Movie.2024.1080p.WEB.mkv");
    assert_eq!(result1.quality.source.as_deref(), Some("WEB-DL"));
    // WEB-DL
    let result2 = parse("Movie.2024.1080p.WEB-DL.mkv");
    assert_eq!(result2.quality.source.as_deref(), Some("WEB-DL"));
    // WEBRip
    let result3 = parse("Movie.2024.1080p.WEBRip.mkv");
    assert_eq!(result3.quality.source.as_deref(), Some("WEBRip"));
    // DVD
    let result4 = parse("Movie.2024.480p.DVD.mkv");
    assert_eq!(result4.quality.source.as_deref(), Some("DVD"));
    // DVDRip
    let result5 = parse("Movie.2024.480p.DVDRip.mkv");
    assert_eq!(result5.quality.source.as_deref(), Some("DVDRip"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn complex_real_world_example_with_multiple_variations() {
    let result = parse("The.Matrix.1999.1080p.BluRay.x.264.DTS-HD.MA.5.1-GROUP.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("The Matrix"));
    assert_eq!(result.year, Some(1999));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD MA 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_ddp7_1_audio_codec() {
    let result = parse("Movie.2024.1080p.DDP7.1.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 7.1"));
    assert_eq!(result.title.as_deref(), Some("Movie"));
}

// [describe: codec variations - Phase 1 regex patterns]
#[test]
fn handles_aac_variations() {
    let result1 = parse("Movie.2024.1080p.AAC.mkv");
    assert_eq!(result1.quality.audio.as_deref(), Some("AAC"));
    let result2 = parse("Movie.2024.1080p.AAC-LC.mkv");
    assert_eq!(result2.quality.audio.as_deref(), Some("AAC"));
}

// [describe: multi-byte UTF-8 filenames]
#[test]
fn japanese_anime_fansub_with_kanji_katakana_before_sxxexx() {
    let result = parse(
        "[H3LL] Frieren ~ Beyond Journey's End (葬送のフリーレン ) - S02E02 [1080p][x264 10bits][AAC][Multiple Subtitles].mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![2]));
}
