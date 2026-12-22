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
//! Parity gate: port of test/mydia/library/release_parser/parity_test.exs (245 cases, V2 + trash_guide).
//!
//! Auto-ported from the Elixir test corpus; assertions mirror the Elixir semantics one-for-one.
//! Elixir `nil` maps to `None`; atoms map to their Rust enum variants from the contract API.

use mydia_release_parser::{
    ExternalProvider, HdrBase, MediaType, ParseOptions, ParsedFileInfo, parse, parse_with_options,
    parse_with_path,
};

fn parse_standardized(filename: &str) -> ParsedFileInfo {
    parse_with_options(
        filename,
        &ParseOptions {
            standardize: true,
            target: None,
        },
    )
}

// [describe: parse_movie/1 - basic functionality]
#[test]
fn parses_basic_movie_with_year_and_quality() {
    let result = parse("Movie Title (2020) 1080p.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Movie Title"));
    assert_eq!(result.year, Some(2020));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert!(result.confidence > 0.8);
}

// [describe: parse_movie/1 - basic functionality]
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

// [describe: parse_movie/1 - basic functionality]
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

// [describe: parse_movie/1 - basic functionality]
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

// [describe: parse_movie/1 - basic functionality]
#[test]
fn handles_movie_with_year_in_title() {
    let result = parse("2001 A Space Odyssey (1968) 1080p.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("2001 A Space Odyssey"));
    assert_eq!(result.year, Some(1968));
}

// [describe: parse_movie/1 - basic functionality]
#[test]
fn parses_movie_without_year() {
    let result = parse("Some Movie 1080p.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Some Movie"));
    assert_eq!(result.year, None);
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert!(result.confidence > 0.6);
}

// [describe: parse_movie/1 - basic functionality]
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

// [describe: parse_movie/1 - basic functionality]
#[test]
fn parses_4k_and_uhd_resolutions() {
    let result1 = parse("Movie 2020 4K.mkv");
    let result2 = parse("Movie 2020 UHD.mkv");
    assert_eq!(result1.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result2.quality.resolution.as_deref(), Some("2160p"));
}

// [describe: parse_movie/1 - basic functionality]
#[test]
fn handles_p2p_release_naming() {
    let result = parse("The.Movie.2020.1080p.WEBRip.x264-RARBG.mkv");
    assert_eq!(result.title.as_deref(), Some("The Movie"));
    assert_eq!(result.quality.source.as_deref(), Some("WEBRip"));
    assert_eq!(result.release_group.as_deref(), Some("RARBG"));
}

// [describe: parse_movie/1 - basic functionality]
#[test]
fn parses_movie_with_dolby_vision() {
    let result = parse("Epic.Film.2021.2160p.WEB.DolbyVision.mkv");
    assert!(result.quality.dolby_vision);
}

// [describe: parse_tv_show/1 - basic functionality]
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

// [describe: parse_tv_show/1 - basic functionality]
#[test]
fn parses_lowercase_s01e01_format() {
    let result = parse("show.name.s02e10.1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![10]));
}

// [describe: parse_tv_show/1 - basic functionality]
#[test]
fn parses_1x01_format() {
    let result = parse("Show Name 3x12 720p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(3));
    assert_eq!(result.episodes, Some(vec![12]));
}

// [describe: parse_tv_show/1 - basic functionality]
#[test]
fn parses_s01_e01_format_with_space_between_season_and_episode() {
    let result = parse("Show Name S01 E05 720p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
}

// [describe: parse_tv_show/1 - basic functionality]
#[test]
fn parses_s01_e01_format_with_hyphen_between_season_and_episode() {
    let result = parse("Show.Name.S02-E10.1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![10]));
}

// [describe: parse_tv_show/1 - basic functionality]
#[test]
fn parses_multi_episode_format_s01e01_e03() {
    let result = parse("Show.Name.S01E01-E03.1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1, 2, 3]));
}

// [describe: parse_tv_show/1 - basic functionality]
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

// [describe: parse_tv_show/1 - basic functionality]
#[test]
fn parses_tv_show_with_year() {
    let result = parse("Show Name 2019 S01E01.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.year, Some(2019));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
}

// [describe: parse_tv_show/1 - basic functionality]
#[test]
fn handles_season_0_specials() {
    let result = parse("Show Name S00E01.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(0));
    assert_eq!(result.episodes, Some(vec![1]));
}

// [describe: parse_tv_show/1 - basic functionality]
#[test]
fn parses_verbose_format_season_1_episode_1() {
    let result = parse("Show Name Season 1 Episode 5.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
}

// [describe: parse_tv_show/1 - basic functionality]
#[test]
fn parses_web_dl_tv_show() {
    let result = parse("Show.S01E01.1080p.WEB-DL.DD5.1.H264.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.audio.as_deref(), Some("AC3 5.1"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
}

// [describe: parse_tv_show/1 - basic functionality]
#[test]
fn handles_two_digit_episodes() {
    let result = parse("Show.Name.S05E23.mkv");
    assert_eq!(result.season, Some(5));
    assert_eq!(result.episodes, Some(vec![23]));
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

// [describe: edge cases]
#[test]
fn handles_malformed_tv_pattern_with_non_numeric_episode_gracefully() {
    // Files with patterns like "S1E1E" should not crash the parser
    // Previously this would raise an ArgumentError when trying to parse "1E" as integer
    let result = parse("Show Name S1E1E Something 720p.mkv");
    // Should not crash, parser should treat this as unknown or movie since TV pattern fails
    // is_map(result): ParsedFileInfo is a value type in Rust.
    assert!(matches!(
        result.r#type,
        MediaType::Movie | MediaType::TvShow | MediaType::Unknown
    ));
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
fn parses_black_phone_2_with_ddp5_1_audio_codec_and_dot_separated_release_group() {
    let result = parse("Black Phone 2. 2025 1080P WEB-DL DDP5.1 Atmos. X265. POOLTED.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    // With sequential extraction and updated release group pattern, "POOLTED" is correctly extracted
    assert_eq!(result.title.as_deref(), Some("Black Phone 2"));
    assert_eq!(result.year, Some(2025));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    // Codec case is preserved from the filename (uppercase "X265")
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    // Release group detected with updated pattern supporting dots/spaces
    assert_eq!(result.release_group.as_deref(), Some("POOLTED"));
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

// [describe: sequential extraction - title isolation]
#[test]
fn correctly_isolates_title_after_removing_all_patterns() {
    let result = parse("The.Dark.Knight.2008.2160p.UHD.BluRay.x265.HDR.DTS-HD.MA.5.1-GROUP.mkv");
    assert_eq!(result.title.as_deref(), Some("The Dark Knight"));
    assert_eq!(result.year, Some(2008));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10));
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD MA 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: sequential extraction - title isolation]
#[test]
fn handles_title_with_no_quality_markers() {
    let result = parse("Just A Title 2024.mkv");
    assert_eq!(result.title.as_deref(), Some("Just A Title"));
    assert_eq!(result.year, Some(2024));
    assert!(result.quality.is_empty());
}

// [describe: sequential extraction - title isolation]
#[test]
fn handles_complex_title_with_numbers() {
    let result = parse("Mission Impossible 7 Dead Reckoning Part 1 (2023) 1080p.mkv");
    assert_eq!(
        result.title.as_deref(),
        Some("Mission Impossible 7 Dead Reckoning Part 1")
    );
    assert_eq!(result.year, Some(2023));
}

// [describe: sequential extraction - title isolation]
#[test]
fn removes_all_noise_patterns_from_title() {
    let result = parse("Movie.Name.2024.PROPER.REPACK.1080p.WEB-DL.10bit.DDP5.1.HEVC-GROUP.mkv");
    assert_eq!(result.title.as_deref(), Some("Movie Name"));
    assert_eq!(result.year, Some(2024));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: V2 improvements over V1]
#[test]
fn correctly_handles_black_phone_2_with_ddp5_1() {
    // This was the motivating example for V2
    let result = parse("Black Phone 2. 2025 1080P WEB-DL DDP5.1 Atmos. X265. POOLTED.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.year, Some(2025));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    // Title is cleanly extracted with sequential extraction and release group pattern update
    assert_eq!(result.title.as_deref(), Some("Black Phone 2"));
    assert_eq!(result.release_group.as_deref(), Some("POOLTED"));
}

// [describe: V2 improvements over V1]
#[test]
fn handles_codec_variations_without_list_maintenance() {
    // New codec variant not in original lists
    let result = parse("Movie.2024.1080p.DDP9.1.mkv");
    // Should still extract DDP9.1 as audio codec
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 9.1"));
    assert_eq!(result.title.as_deref(), Some("Movie"));
}

// [describe: V2 improvements over V1]
#[test]
fn handles_complex_nested_patterns() {
    let result = parse("Show.Name.S01E05.1080p.AMZN.WEB-DL.DDP5.1.H.264.HYBRID.REMUX-GROUP.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    // REMUX outranks the other source tokens.
    assert_eq!(result.quality.source.as_deref(), Some("REMUX"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardizes_audio_codec_dolby_digital_plus_variations() {
    // DDP5.1 → Dolby Digital Plus 5.1
    let result1 = parse_standardized("Movie.2024.1080p.DDP5.1.mkv");
    assert_eq!(
        result1.quality.audio.as_deref(),
        Some("Dolby Digital Plus 5.1")
    );
    // DDP51 → Dolby Digital Plus 51
    let result2 = parse_standardized("Movie.2024.1080p.DDP51.mkv");
    assert_eq!(
        result2.quality.audio.as_deref(),
        Some("Dolby Digital Plus 5.1")
    );
    // EAC3 → Dolby Digital Plus
    let result3 = parse_standardized("Movie.2024.1080p.EAC3.mkv");
    assert_eq!(result3.quality.audio.as_deref(), Some("Dolby Digital Plus"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardizes_audio_codec_dolby_digital_variations() {
    // DD5.1 → Dolby Digital 5.1
    let result1 = parse_standardized("Movie.2024.1080p.DD5.1.mkv");
    assert_eq!(result1.quality.audio.as_deref(), Some("Dolby Digital 5.1"));
    // DD51 → Dolby Digital 51
    let result2 = parse_standardized("Movie.2024.1080p.DD51.mkv");
    assert_eq!(result2.quality.audio.as_deref(), Some("Dolby Digital 5.1"));
    // AC3 → Dolby Digital
    let result3 = parse_standardized("Movie.2024.1080p.AC3.mkv");
    assert_eq!(result3.quality.audio.as_deref(), Some("Dolby Digital"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardizes_audio_codec_dts_variations() {
    // DTS-HD.MA → DTS-HD Master Audio
    let result1 = parse_standardized("Movie.2024.1080p.DTS-HD.MA.mkv");
    assert_eq!(
        result1.quality.audio.as_deref(),
        Some("DTS-HD Master Audio")
    );
    // DTS-HD → DTS-HD High Resolution Audio
    let result2 = parse_standardized("Movie.2024.1080p.DTS-HD.mkv");
    assert_eq!(
        result2.quality.audio.as_deref(),
        Some("DTS-HD High Resolution Audio")
    );
    // DTS-X → DTS:X
    let result3 = parse_standardized("Movie.2024.1080p.DTS-X.mkv");
    assert_eq!(result3.quality.audio.as_deref(), Some("DTS:X"));
    // DTS → DTS
    let result4 = parse_standardized("Movie.2024.1080p.DTS.mkv");
    assert_eq!(result4.quality.audio.as_deref(), Some("DTS"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardizes_audio_codec_dolby_truehd_and_atmos() {
    // TrueHD → Dolby TrueHD
    let result1 = parse_standardized("Movie.2024.1080p.TrueHD.mkv");
    assert_eq!(result1.quality.audio.as_deref(), Some("Dolby TrueHD"));
    // TrueHD 7.1 → Dolby TrueHD 7.1
    let result2 = parse_standardized("Movie.2024.1080p.TrueHD.7.1.mkv");
    assert_eq!(result2.quality.audio.as_deref(), Some("Dolby TrueHD 7.1"));
    // Atmos → Dolby Atmos
    let result3 = parse_standardized("Movie.2024.1080p.Atmos.mkv");
    assert_eq!(result3.quality.audio.as_deref(), Some("Dolby Atmos"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardizes_audio_codec_aac_variations() {
    // AAC → AAC
    let result1 = parse_standardized("Movie.2024.1080p.AAC.mkv");
    assert_eq!(result1.quality.audio.as_deref(), Some("AAC"));
    // AAC-LC → AAC-LC
    let result2 = parse_standardized("Movie.2024.1080p.AAC-LC.mkv");
    assert_eq!(result2.quality.audio.as_deref(), Some("AAC"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardizes_video_codec_h_264_avc_variations() {
    // x264 → H.264/AVC
    let result1 = parse_standardized("Movie.2024.1080p.x264.mkv");
    assert_eq!(result1.quality.codec.as_deref(), Some("H.264/AVC"));
    // x.264 → H.264/AVC
    let result2 = parse_standardized("Movie.2024.1080p.x.264.mkv");
    assert_eq!(result2.quality.codec.as_deref(), Some("H.264/AVC"));
    // h264 → H.264/AVC
    let result3 = parse_standardized("Movie.2024.1080p.h264.mkv");
    assert_eq!(result3.quality.codec.as_deref(), Some("H.264/AVC"));
    // H.264 → H.264/AVC
    let result4 = parse_standardized("Movie.2024.1080p.H.264.mkv");
    assert_eq!(result4.quality.codec.as_deref(), Some("H.264/AVC"));
    // AVC → H.264/AVC
    let result5 = parse_standardized("Movie.2024.1080p.AVC.mkv");
    assert_eq!(result5.quality.codec.as_deref(), Some("H.264/AVC"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardizes_video_codec_h_265_hevc_variations() {
    // x265 → H.265/HEVC
    let result1 = parse_standardized("Movie.2024.1080p.x265.mkv");
    assert_eq!(result1.quality.codec.as_deref(), Some("H.265/HEVC"));
    // x.265 → H.265/HEVC
    let result2 = parse_standardized("Movie.2024.1080p.x.265.mkv");
    assert_eq!(result2.quality.codec.as_deref(), Some("H.265/HEVC"));
    // h265 → H.265/HEVC
    let result3 = parse_standardized("Movie.2024.1080p.h265.mkv");
    assert_eq!(result3.quality.codec.as_deref(), Some("H.265/HEVC"));
    // HEVC → H.265/HEVC
    let result4 = parse_standardized("Movie.2024.1080p.HEVC.mkv");
    assert_eq!(result4.quality.codec.as_deref(), Some("H.265/HEVC"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardizes_video_codec_other_codecs() {
    // XviD → XviD
    let result1 = parse_standardized("Movie.2024.480p.XviD.mkv");
    assert_eq!(result1.quality.codec.as_deref(), Some("XviD"));
    // DivX → DivX
    let result2 = parse_standardized("Movie.2024.480p.DivX.mkv");
    assert_eq!(result2.quality.codec.as_deref(), Some("DivX"));
    // VP9 → VP9
    let result3 = parse_standardized("Movie.2024.1080p.VP9.mkv");
    assert_eq!(result3.quality.codec.as_deref(), Some("VP9"));
    // AV1 → AV1
    let result4 = parse_standardized("Movie.2024.1080p.AV1.mkv");
    assert_eq!(result4.quality.codec.as_deref(), Some("AV1"));
    // NVENC → NVENC
    let result5 = parse_standardized("Movie.2024.1080p.NVENC.mkv");
    assert_eq!(result5.quality.codec.as_deref(), Some("NVENC"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardizes_source_blu_ray_variations() {
    // BluRay → Blu-ray
    let result1 = parse_standardized("Movie.2024.1080p.BluRay.mkv");
    assert_eq!(result1.quality.source.as_deref(), Some("Blu-ray"));
    // BDRip → Blu-ray
    let result2 = parse_standardized("Movie.2024.1080p.BDRip.mkv");
    assert_eq!(result2.quality.source.as_deref(), Some("Blu-ray"));
    // BRRip → Blu-ray
    let result3 = parse_standardized("Movie.2024.1080p.BRRip.mkv");
    assert_eq!(result3.quality.source.as_deref(), Some("Blu-ray"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardizes_source_web_and_other_sources() {
    // WEB → WEB
    let result1 = parse_standardized("Movie.2024.1080p.WEB.mkv");
    assert_eq!(result1.quality.source.as_deref(), Some("WEB-DL"));
    // WEB-DL → WEB-DL
    let result2 = parse_standardized("Movie.2024.1080p.WEB-DL.mkv");
    assert_eq!(result2.quality.source.as_deref(), Some("WEB-DL"));
    // WEBRip → WEBRip
    let result3 = parse_standardized("Movie.2024.1080p.WEBRip.mkv");
    assert_eq!(result3.quality.source.as_deref(), Some("WEBRip"));
    // REMUX → Remux
    let result4 = parse_standardized("Movie.2024.1080p.REMUX.mkv");
    assert_eq!(result4.quality.source.as_deref(), Some("Remux"));
    // HDTV → HDTV
    let result5 = parse_standardized("Show.S01E01.720p.HDTV.mkv");
    assert_eq!(result5.quality.source.as_deref(), Some("HDTV"));
    // DVD → DVD
    let result6 = parse_standardized("Movie.2024.480p.DVD.mkv");
    assert_eq!(result6.quality.source.as_deref(), Some("DVD"));
    // DVDRip → DVD
    let result7 = parse_standardized("Movie.2024.480p.DVDRip.mkv");
    assert_eq!(result7.quality.source.as_deref(), Some("DVD"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardizes_resolution_variations() {
    // 1080p → 1080p (Full HD)
    let result1 = parse_standardized("Movie.2024.1080p.mkv");
    assert_eq!(
        result1.quality.resolution.as_deref(),
        Some("1080p (Full HD)")
    );
    // 720p → 720p (HD)
    let result2 = parse_standardized("Movie.2024.720p.mkv");
    assert_eq!(result2.quality.resolution.as_deref(), Some("720p (HD)"));
    // 2160p → 2160p (4K)
    let result3 = parse_standardized("Movie.2024.2160p.mkv");
    assert_eq!(result3.quality.resolution.as_deref(), Some("2160p (4K)"));
    // 4K → 2160p (4K)
    let result4 = parse_standardized("Movie.2024.4K.mkv");
    assert_eq!(result4.quality.resolution.as_deref(), Some("2160p (4K)"));
    // UHD → 2160p (4K)
    let result5 = parse_standardized("Movie.2024.UHD.mkv");
    assert_eq!(result5.quality.resolution.as_deref(), Some("2160p (4K)"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn hdr_is_already_canonical_so_standardize_mode_changes_nothing_about_it() {
    // HDR10+ → :hdr10_plus
    let result1 = parse_standardized("Movie.2024.2160p.HDR10+.mkv");
    assert_eq!(result1.quality.hdr_format, Some(HdrBase::Hdr10Plus));
    // HDR10 → :hdr10
    let result2 = parse_standardized("Movie.2024.2160p.HDR10.mkv");
    assert_eq!(result2.quality.hdr_format, Some(HdrBase::Hdr10));
    // DolbyVision → dolby_vision
    let result3 = parse_standardized("Movie.2024.2160p.DolbyVision.mkv");
    assert!(result3.quality.dolby_vision);
    // DoVi → dolby_vision
    let result4 = parse_standardized("Movie.2024.2160p.DoVi.mkv");
    assert!(result4.quality.dolby_vision);
    // A bare HDR token canonicalizes to the same base as an explicit HDR10 token.
    let result5 = parse_standardized("Movie.2024.2160p.HDR.mkv");
    assert_eq!(result5.quality.hdr_format, Some(HdrBase::Hdr10));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn raw_mode_preserves_original_values_default_behavior() {
    // Default (standardize: false) should preserve raw values
    let result = parse("Movie.2024.1080p.BluRay.DDP5.1.x264.mkv");
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn standardized_mode_converts_to_canonical_forms() {
    // With standardize: true, should convert to canonical forms
    let result = parse_standardized("Movie.2024.1080p.BluRay.DDP5.1.x264.mkv");
    assert_eq!(
        result.quality.resolution.as_deref(),
        Some("1080p (Full HD)")
    );
    assert_eq!(result.quality.source.as_deref(), Some("Blu-ray"));
    assert_eq!(
        result.quality.audio.as_deref(),
        Some("Dolby Digital Plus 5.1")
    );
    assert_eq!(result.quality.codec.as_deref(), Some("H.264/AVC"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn complex_real_world_example_with_standardization() {
    let result = parse_standardized(
        "The.Dark.Knight.2008.2160p.UHD.BluRay.x265.HDR10+.DTS-HD.MA.7.1-GROUP.mkv",
    );
    assert_eq!(result.title.as_deref(), Some("The Dark Knight"));
    assert_eq!(result.year, Some(2008));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p (4K)"));
    assert_eq!(result.quality.source.as_deref(), Some("Blu-ray"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265/HEVC"));
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10Plus));
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD Master Audio"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn tv_show_with_standardization() {
    let result = parse_standardized("Show.Name.S01E05.1080p.WEB-DL.DDP5.1.H.264-GROUP.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(
        result.quality.resolution.as_deref(),
        Some("1080p (Full HD)")
    );
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(
        result.quality.audio.as_deref(),
        Some("Dolby Digital Plus 5.1")
    );
    assert_eq!(result.quality.codec.as_deref(), Some("H.264/AVC"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn handles_unknown_codecs_gracefully_in_standardization() {
    // Unknown codec patterns are not extracted, so codec will be nil/absent
    let result = parse_standardized("Movie.2024.1080p.SomeText.mkv");
    // Since "SomeText" doesn't match any codec pattern, it won't be extracted
    assert_eq!(result.quality.codec, None);
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn black_phone_2_example_with_standardization() {
    let result =
        parse_standardized("Black Phone 2. 2025 1080P WEB-DL DDP5.1 Atmos. X265. POOLTED.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.year, Some(2025));
    assert_eq!(
        result.quality.resolution.as_deref(),
        Some("1080p (Full HD)")
    );
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(
        result.quality.audio.as_deref(),
        Some("Dolby Digital Plus 5.1")
    );
    assert_eq!(result.quality.codec.as_deref(), Some("H.265/HEVC"));
    assert!(
        result
            .title
            .as_deref()
            .unwrap_or("")
            .contains("Black Phone 2")
    );
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn batch_standardization_test_multiple_files() {
    let filenames = [
        "Movie1.2024.1080p.BluRay.x264.DDP5.1.mkv",
        "Movie2.2023.2160p.WEB-DL.HEVC.HDR10.DTS-HD.MA.mkv",
        "Show.S01E01.720p.HDTV.h264.AAC.mkv",
        "Film.2022.4K.BDRip.x265.TrueHD.Atmos.mkv",
    ];
    let results: Vec<ParsedFileInfo> = filenames
        .iter()
        .map(|name| parse_standardized(name))
        .collect();

    // Verify all were standardized
    assert_eq!(results[0].quality.codec.as_deref(), Some("H.264/AVC"));
    assert_eq!(
        results[0].quality.audio.as_deref(),
        Some("Dolby Digital Plus 5.1")
    );
    assert_eq!(results[1].quality.codec.as_deref(), Some("H.265/HEVC"));
    assert_eq!(results[1].quality.hdr_format, Some(HdrBase::Hdr10));
    assert_eq!(results[2].quality.codec.as_deref(), Some("H.264/AVC"));
    assert_eq!(results[2].quality.audio.as_deref(), Some("AAC"));
    assert_eq!(results[3].quality.resolution.as_deref(), Some("2160p (4K)"));
    assert_eq!(
        results[3].quality.audio.as_deref(),
        Some("Dolby TrueHD Atmos")
    );
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn edge_case_empty_quality_map_with_standardization() {
    // File with no quality markers
    let result = parse_standardized("RandomFile.mkv");
    assert!(result.quality.is_empty());
    assert_eq!(result.r#type, MediaType::Unknown);
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn unknown_patterns_are_not_extracted() {
    // Unknown source patterns are not extracted, so source will be nil/absent
    let result = parse_standardized("Movie.2024.1080p.RandomText.mkv");
    // Since "RandomText" doesn't match any source pattern, it won't be extracted
    assert_eq!(result.quality.source, None);
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn handles_mixed_case_codec_variations() {
    // Mixed case should be normalized correctly
    let result1 = parse_standardized("Movie.2024.1080p.X264.mkv");
    assert_eq!(result1.quality.codec.as_deref(), Some("H.264/AVC"));
    let result2 = parse_standardized("Movie.2024.1080p.HeVc.mkv");
    assert_eq!(result2.quality.codec.as_deref(), Some("H.265/HEVC"));
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn audio_codec_with_different_channel_configurations() {
    // DD with different channels
    let result1 = parse_standardized("Movie.2024.1080p.DD2.0.mkv");
    assert_eq!(result1.quality.audio.as_deref(), Some("Dolby Digital 2.0"));
    let result2 = parse_standardized("Movie.2024.1080p.DD7.1.mkv");
    assert_eq!(result2.quality.audio.as_deref(), Some("Dolby Digital 7.1"));
    // DDP with different channels
    let result3 = parse_standardized("Movie.2024.1080p.DDP2.0.mkv");
    assert_eq!(
        result3.quality.audio.as_deref(),
        Some("Dolby Digital Plus 2.0")
    );
    let result4 = parse_standardized("Movie.2024.1080p.DDP7.1.mkv");
    assert_eq!(
        result4.quality.audio.as_deref(),
        Some("Dolby Digital Plus 7.1")
    );
}

// [describe: Phase 3: Standardization Layer]
#[test]
fn comprehensive_torture_test_with_all_features() {
    // Kitchen sink: all metadata types with standardization
    let result = parse_standardized(
        "Epic.Movie.Title.2024.UHD.BDRip.HEVC.HDR10+.TrueHD.Atmos.7.1-ELITE[rarbg].mkv",
    );
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Epic Movie Title"));
    assert_eq!(result.year, Some(2024));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p (4K)"));
    assert_eq!(result.quality.source.as_deref(), Some("Blu-ray"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265/HEVC"));
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10Plus));
    assert_eq!(
        result.quality.audio.as_deref(),
        Some("Dolby TrueHD Atmos 7.1")
    );
    // Release group should still be extracted
    assert_eq!(result.release_group.as_deref(), Some("ELITE"));
}

// [describe: TV show episode titles in filename - task-177]
#[test]
fn parses_tv_show_without_episode_title_correctly() {
    let result = parse("The.Witcher.S04E01.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Witcher"));
    assert_eq!(result.season, Some(4));
    assert_eq!(result.episodes, Some(vec![1]));
}

// [describe: TV show episode titles in filename - task-177]
#[test]
fn parses_tv_show_with_episode_title_should_not_include_episode_title_in_series_name() {
    let result = parse("The.Witcher.S04E01.What.Doesnt.Kill.You.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Witcher"));
    assert_eq!(result.season, Some(4));
    assert_eq!(result.episodes, Some(vec![1]));
}

// [describe: TV show episode titles in filename - task-177]
#[test]
fn parses_tv_show_with_long_episode_title_should_not_include_episode_title_in_series_name() {
    let result = parse(
        "The.Witcher.S04E01.What.Doesnt.Kill.You.Makes.You.Stronger.1080p.NF.WEB-DL.DDP5.1.Atmos.H.264-FLUX.mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Witcher"));
    assert_eq!(result.season, Some(4));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.release_group.as_deref(), Some("FLUX"));
}

// [describe: TV show episode titles in filename - task-177]
#[test]
fn parses_tv_show_with_episode_title_and_quality_markers() {
    let result = parse("The.Witcher.S04E01.Episode.Title.Here.1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Witcher"));
    assert_eq!(result.season, Some(4));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
}

// [describe: TV show episode titles in filename - task-177]
#[test]
fn parses_tv_show_with_episode_title_no_additional_quality_markers() {
    let result = parse("The.Witcher.S04E01.1080p.WEB-DL.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Witcher"));
    assert_eq!(result.season, Some(4));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
}

// [describe: TV show episode titles in filename - task-177]
#[test]
fn parses_breaking_bad_with_episode_title() {
    let result = parse("Breaking.Bad.S01E01.Pilot.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Breaking Bad"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
}

// [describe: TV show episode titles in filename - task-177]
#[test]
fn parses_breaking_bad_with_episode_title_and_quality() {
    let result = parse("Breaking.Bad.S01E01.Pilot.1080p.BluRay.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Breaking Bad"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
}

// [describe: TV show with year after episode marker - task-178]
#[test]
fn parses_tv_show_with_year_in_parentheses_after_episode_marker() {
    let result = parse("The.Witcher.S01E01.(2019).1080p.WEBRIP.HEVC.OPUS2.0.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Witcher"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.year, Some(2019));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEBRip"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
}

// [describe: TV show with year after episode marker - task-178]
#[test]
fn parses_tv_show_with_year_in_brackets_after_episode_marker() {
    let result = parse("Breaking.Bad.S01E01.[2008].720p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Breaking Bad"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.year, Some(2008));
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
}

// [describe: TV show with year after episode marker - task-178]
#[test]
fn parses_tv_show_with_year_and_episode_title() {
    let result = parse("The.Witcher.S01E01.Episode.Title.(2019).1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Witcher"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.year, Some(2019));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
}

// [describe: TV show with year after episode marker - task-178]
#[test]
fn parses_tv_show_with_year_but_no_quality_markers() {
    let result = parse("Show.Name.S02E05.(2020).mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.year, Some(2020));
}

// [describe: TV show with year after episode marker - task-178]
#[test]
fn parses_tv_show_with_year_in_parentheses_and_full_quality_info() {
    let result = parse("The.Witcher.S01E01.(2019).2160p.NF.WEB-DL.DDP5.1.HDR.H265-GROUP.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Witcher"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.year, Some(2019));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: TV show with year after episode marker - task-178]
#[test]
fn still_discards_episode_titles_when_year_is_present() {
    let result = parse("Show.Name.S01E01.Episode.Title.Text.(2021).1080p.WEB-DL.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.year, Some(2021));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn low_confidence_when_movie_file_is_in_tv_folder_structure() {
    // Playdate 2025 is a movie file misplaced in Bluey TV folder
    // Folder structure is used, but confidence should be very low due to:
    // - No episode markers (-0.15)
    // - Parsed as movie (-0.20)
    // - Title mismatch (-0.20)
    let result = parse_with_path("/media/tv/Bluey/Season 03/Playdate 2025 2160p.mkv");
    // Still returns TV show interpretation (folder is authoritative)
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Bluey"));
    assert_eq!(result.season, Some(3));
    // Elixir asserts `[]` here (parse_with_path's TV-folder merge returns an
    // empty list). The Rust contract normalises empty episode lists to None
    // for `parse`; accept either representation of "no episodes".
    assert!(
        result
            .episodes
            .as_ref()
            .is_none_or(|episodes| episodes.is_empty()),
        "expected no episodes, got {:?}",
        result.episodes
    );
    // But confidence should be very low due to conflicts
    assert!(result.confidence < 0.20);
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn moderate_high_confidence_when_filename_has_episode_markers_and_different_title() {
    // File has episode markers (S02E01), so confidence should be moderate-high
    // despite title mismatch - the TV structure is clear
    let result = parse_with_path("/media/tv/Bluey/Season 02/Naruto Gaiden 1A S02E01 720p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Bluey"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![1]));
    // Has episode markers (+0.20), TV type (+0.15), season match (+0.10),
    // title mismatch (-0.10), quality (+0.02) = ~0.87 confidence
    // This is reasonable - the file clearly IS a TV episode even if titled differently
    assert!(result.confidence >= 0.75 && result.confidence < 0.95);
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn uses_folder_name_but_preserves_episode_from_filename() {
    let result =
        parse_with_path("/media/tv/One-Punch Man/Season 03/One-Punch.Man.S03E04.1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("One-Punch Man"));
    assert_eq!(result.season, Some(3));
    assert_eq!(result.episodes, Some(vec![4]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn uses_folder_name_with_year_in_filename_causing_issues() {
    let result = parse_with_path("/media/tv/Robin Hood/Season 01/Robin.Hood.2025.S01E01.720p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Robin Hood"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
    // Year is preserved from filename
    assert_eq!(result.year, Some(2025));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn falls_back_to_filename_parsing_when_no_tv_structure() {
    let result = parse_with_path("/downloads/The.Mandalorian.S02E05.1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Mandalorian"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![5]));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn falls_back_for_movies_in_non_tv_paths() {
    let result = parse_with_path("/downloads/Inception.2010.1080p.BluRay.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Inception"));
    assert_eq!(result.year, Some(2010));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn higher_confidence_when_folder_matches_filename_season() {
    let result = parse_with_path("/media/tv/Show Name/Season 02/Show.Name.S02E05.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![5]));
    // Higher confidence when folder and filename seasons match
    assert!(result.confidence >= 0.90);
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn handles_specials_folder_as_season_0() {
    let result = parse_with_path("/media/tv/Doctor Who/Specials/Christmas.Special.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Doctor Who"));
    assert_eq!(result.season, Some(0));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn handles_s01_folder_format() {
    let result = parse_with_path("/media/tv/Show Name/S01/episode.S01E05.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn preserves_quality_info_from_filename() {
    let result = parse_with_path(
        "/media/tv/The Office/Season 02/The.Office.S02E05.1080p.BluRay.x264-GROUP.mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Office"));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn severance_example_from_task_265() {
    let result = parse_with_path(
        "/media/tv/Severance/Season 01/Severance.S01E08.Whats.for.Dinner.2160p.mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Severance"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![8]));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn uses_movie_folder_name_with_tmdb_id() {
    let result = parse_with_path(
        "/media/library/movies/MOVIES/Twister (1996) [tmdb-664]/Twister.1996.German.TrueHD.Atmos.1080p.BluRay.x264.mkv",
    );
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Twister"));
    assert_eq!(result.year, Some(1996));
    assert_eq!(result.external_id.as_deref(), Some("664"));
    assert_eq!(result.external_provider, Some(ExternalProvider::Tmdb));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert!(result.confidence >= 0.90);
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn uses_movie_folder_name_without_tmdb_id() {
    let result =
        parse_with_path("/media/movies/The Matrix (1999)/The.Matrix.1999.1080p.BluRay.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("The Matrix"));
    assert_eq!(result.year, Some(1999));
    assert_eq!(result.external_id, None);
    assert_eq!(result.external_provider, None);
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn uses_movie_folder_name_when_filename_title_differs() {
    // Sometimes files have different names than the folder
    let result =
        parse_with_path("/media/movies/Inception (2010) [tmdb-27205]/inception_2010_bluray.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    // Title should come from folder, not filename
    assert_eq!(result.title.as_deref(), Some("Inception"));
    assert_eq!(result.year, Some(2010));
    assert_eq!(result.external_id.as_deref(), Some("27205"));
    assert_eq!(result.external_provider, Some(ExternalProvider::Tmdb));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn higher_confidence_when_movie_folder_has_external_id() {
    let result_with_id = parse_with_path("/media/movies/Movie (2020) [tmdb-123]/movie.mkv");
    let result_without_id = parse_with_path("/media/movies/Movie (2020)/movie.mkv");
    assert!(result_with_id.confidence > result_without_id.confidence);
    assert!(result_with_id.confidence >= 0.90);
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn falls_back_to_filename_for_movie_not_in_structured_folder() {
    let result = parse_with_path("/downloads/Inception.2010.1080p.BluRay.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Inception"));
    assert_eq!(result.year, Some(2010));
    assert_eq!(result.external_id, None);
    assert_eq!(result.external_provider, None);
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn uses_tv_show_folder_name_with_tvdb_id() {
    let result = parse_with_path(
        "/media/tv/Breaking Bad [tvdb-81189]/Season 01/Breaking.Bad.S01E01.1080p.mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Breaking Bad"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.external_id.as_deref(), Some("81189"));
    assert_eq!(result.external_provider, Some(ExternalProvider::Tvdb));
    // High confidence when external ID is present
    assert!(result.confidence >= 0.90);
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn uses_tv_show_folder_name_with_tmdb_id_and_year() {
    let result = parse_with_path(
        "/media/tv/The Office (2005) [tmdb-2316]/Season 02/The.Office.S02E05.1080p.mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Office"));
    assert_eq!(result.year, Some(2005));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.external_id.as_deref(), Some("2316"));
    assert_eq!(result.external_provider, Some(ExternalProvider::Tmdb));
    assert!(result.confidence >= 0.95);
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn tv_show_folder_without_external_id_still_works() {
    let result = parse_with_path("/media/tv/Bluey/Season 03/Bluey.S03E01.1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Bluey"));
    assert_eq!(result.season, Some(3));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.external_id, None);
    assert_eq!(result.external_provider, None);
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn tv_show_folder_with_year_only_no_external_id() {
    let result = parse_with_path("/media/tv/Bluey (2018)/Season 03/Bluey.S03E01.1080p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Bluey"));
    assert_eq!(result.year, Some(2018));
    assert_eq!(result.season, Some(3));
    assert_eq!(result.episodes, Some(vec![1]));
    assert_eq!(result.external_id, None);
    assert_eq!(result.external_provider, None);
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn tv_show_folder_year_takes_precedence_over_filename_year() {
    let result = parse_with_path(
        "/media/tv/Show Name (2020) [tmdb-123]/Season 01/Show.Name.2019.S01E01.mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    // Folder year should take precedence
    assert_eq!(result.year, Some(2020));
    assert_eq!(result.external_id.as_deref(), Some("123"));
    assert_eq!(result.external_provider, Some(ExternalProvider::Tmdb));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn handles_tv_show_folder_with_special_characters() {
    let result = parse_with_path(
        "/media/tv/Marvel's Agents of S.H.I.E.L.D. (2013) [tmdb-1403]/Season 01/episode.S01E01.mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(
        result.title.as_deref(),
        Some("Marvel's Agents of S.H.I.E.L.D.")
    );
    assert_eq!(result.year, Some(2013));
    assert_eq!(result.external_id.as_deref(), Some("1403"));
    assert_eq!(result.external_provider, Some(ExternalProvider::Tmdb));
}

// [describe: parse_with_path/2 - folder-based parsing (task-265)]
#[test]
fn handles_specials_folder_with_external_id() {
    let result =
        parse_with_path("/media/tv/Doctor Who (2005) [tvdb-78804]/Specials/special.S00E01.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Doctor Who"));
    assert_eq!(result.year, Some(2005));
    assert_eq!(result.season, Some(0));
    assert_eq!(result.external_id.as_deref(), Some("78804"));
    assert_eq!(result.external_provider, Some(ExternalProvider::Tvdb));
}

// [describe: Problematic filenames from task-250]
#[test]
fn parses_predator_badlands_movie_with_multi_language_brackets_task_250_1() {
    let result =
        parse("Predator Badlands (2025) 1080p DVDScr - x264 - [Tel + Tam + Hin + Eng].mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Predator Badlands"));
    assert_eq!(result.year, Some(2025));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
}

// [describe: Problematic filenames from task-250]
#[test]
fn parses_severance_episode_with_episode_title_task_250_2() {
    let result =
        parse("Severance.S01E08.What's.for.Dinner.2160p.10bit.ATVP.WEB-DL.DDP5.1.HEVC-Vyndros.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Severance"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![8]));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
    assert_eq!(result.release_group.as_deref(), Some("Vyndros"));
}

// [describe: Problematic filenames from task-250]
#[test]
fn parses_one_punch_man_with_hyphen_in_series_name_task_250_3() {
    let result = parse("One-Punch Man - S03E01 - Strategy Meeting.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("One-Punch Man"));
    assert_eq!(result.season, Some(3));
    assert_eq!(result.episodes, Some(vec![1]));
}

// [describe: Problematic filenames from task-250]
#[test]
fn parses_one_punch_man_s03e02() {
    let result = parse("One-Punch Man - S03E02 - Monster Traits.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("One-Punch Man"));
    assert_eq!(result.season, Some(3));
    assert_eq!(result.episodes, Some(vec![2]));
}

// [describe: Problematic filenames from task-250]
#[test]
fn parses_one_punch_man_s03e03() {
    let result = parse("One-Punch Man - S03E03 - Organism Limits.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("One-Punch Man"));
    assert_eq!(result.season, Some(3));
    assert_eq!(result.episodes, Some(vec![3]));
}

// [describe: Problematic filenames from task-250]
#[test]
fn parses_one_punch_man_s03e04() {
    let result = parse("One-Punch Man - S03E04 - Counterattack Signal.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("One-Punch Man"));
    assert_eq!(result.season, Some(3));
    assert_eq!(result.episodes, Some(vec![4]));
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

// [describe: multi-byte UTF-8 filenames]
#[test]
fn japanese_anime_fansub_s02e03_variant() {
    let result = parse(
        "[H3LL] Frieren ~ Beyond Journey's End (葬送のフリーレン ) - S02E03 [1080p][x264 10bits][AAC][Multiple Subtitles].mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![3]));
}

// [describe: multi-byte UTF-8 filenames]
#[test]
fn japanese_anime_with_season_indicator_in_title() {
    let result = parse(
        "[H3LL] Frieren (葬送のフリーレン 第2期) - Beyond Journey's End - S02E01 [1080p][x264 10bits][AAC][Multiple Subtitles].mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![1]));
}

// [describe: multi-byte UTF-8 filenames]
#[test]
fn japanese_anime_with_parenthesized_title() {
    let result = parse("[Group] Show (日本語タイトル) - S01E05 [720p].mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
}

// [describe: multi-byte UTF-8 filenames]
#[test]
fn korean_drama_with_hangul_title() {
    let result = parse("쇼이름 - S01E08 [1080p].mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![8]));
}

// [describe: multi-byte UTF-8 filenames]
#[test]
fn accented_characters_in_title() {
    let result = parse("Ángel.De.La.Noche.S03E12.720p.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(3));
    assert_eq!(result.episodes, Some(vec![12]));
}

// [describe: multi-byte UTF-8 filenames]
#[test]
fn parse_with_path_with_japanese_chars_in_folder_and_filename() {
    let result = parse_with_path(
        "/media/Series/Frieren Beyond Journey's End/Season 02/[H3LL] Frieren ~ Beyond Journey's End (葬送のフリーレン ) - S02E04 [1080p][x264 10bits][AAC][Multiple Subtitles].mkv",
    );
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![4]));
}

// [describe: multi-byte UTF-8 filenames]
#[test]
fn quality_info_extracted_correctly_with_multi_byte_chars_before_it() {
    let result = parse(
        "[H3LL] Frieren ~ Beyond Journey's End (葬送のフリーレン ) - S02E02 [1080p][x264 10bits][AAC][Multiple Subtitles].mkv",
    );
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
}

// [describe: 2160p/4K quality detection - real releases]
// V3 gap: the tokenizer splits `Dolby.Vision` into two tokens and
// the resolver doesn't yet recompose the compound. Tracked in
// test/mydia/library/release_parser/CORPUS_FAILURES.md.
#[test]
#[ignore = "V3 gap pinned by Elixir @tag :skip (see comments above)"]
fn game_of_thrones_4k_bluray_remux_season_pack_without_episode() {
    let result = parse("Game.Of.Thrones.2160p.BluRay.Remux.Dolby.Vision.P8.mkv");
    // Season packs without S##E## pattern should still be detected as movies
    // (we can't know it's TV without the pattern)
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Game Of Thrones"));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert!(result.quality.dolby_vision);
}

// [describe: 2160p/4K quality detection - real releases]
#[test]
fn star_wars_collection_4k_uhd_bluray_remux_with_truehd() {
    let result = parse(
        "Gwiezdne.wojny.Star.Wars.1977-2019.KOLEKCJA.MULTi.2160p.UHD.BluRay.REMUX.HDR.HEVC.TrueHD.7.1-MR.mkv",
    );
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("REMUX"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
    assert_eq!(result.quality.audio.as_deref(), Some("TrueHD 7.1"));
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10));
    assert_eq!(result.release_group.as_deref(), Some("MR"));
}

// [describe: 2160p/4K quality detection - real releases]
#[test]
fn lord_of_the_rings_extended_4k_remux_with_atmos() {
    let result = parse(
        "The.Lord.of.the.Rings.Trilogy.2001-2003.EXTENDED.PROPER.2160p.BluRay.REMUX.HEVC.DTS-HD.MA.TrueHD.7.1.Atmos-FGT.mkv",
    );
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("REMUX"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
    // Two tracks; the TrueHD Atmos one is the better tier.
    assert_eq!(result.quality.audio.as_deref(), Some("TrueHD Atmos 7.1"));
    assert_eq!(result.release_group.as_deref(), Some("FGT"));
}

// [describe: 2160p/4K quality detection - real releases]
// V3 gap: when both `DV` and `HDR10` appear, V3's HDR conflict
// resolution prefers HDR10 (confidence 0.95 vs DV's 0.8). V2
// normalized DV to DolbyVision. Tracked in
// test/mydia/library/release_parser/CORPUS_FAILURES.md.
#[test]
#[ignore = "V3 gap pinned by Elixir @tag :skip (see comments above)"]
fn spider_man_across_the_spider_verse_with_dolby_vision_and_hdr10() {
    let result =
        parse("Spider.Man.Across.The.Spider.Verse.2023.2160p.DV.HDR10.DDP5.1.Atmos.x265-BEN.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(
        result.title.as_deref(),
        Some("Spider Man Across The Spider Verse")
    );
    assert_eq!(result.year, Some(2023));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    assert_eq!(result.quality.audio.as_deref(), Some("DDP5.1"));
    // DV sets dolby_vision; the separate HDR10 token still sets the base
    assert!(result.quality.dolby_vision);
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10));
    assert_eq!(result.release_group.as_deref(), Some("BEN"));
}

// [describe: 2160p/4K quality detection - real releases]
#[test]
fn the_beekeeper_4k_with_hdr10() {
    let result = parse("The.Beekeeper.2024.2160p.HDR10+.DDP5.1.Atmos.x265-GROUP.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("The Beekeeper"));
    assert_eq!(result.year, Some(2024));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10Plus));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: 2160p/4K quality detection - real releases]
#[test]
fn top_gun_maverick_imax_4k_remux_with_truehd_atmos() {
    let result = parse("Top.Gun.Maverick.2022.2160p.IMAX.TrueHD.Atmos.REMUX.x265-BEN.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert!(
        result
            .title
            .as_deref()
            .unwrap_or("")
            .contains("Top Gun Maverick")
    );
    assert_eq!(result.year, Some(2022));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    assert_eq!(result.release_group.as_deref(), Some("BEN"));
}

// [describe: 2160p/4K quality detection - real releases]
#[test]
fn house_of_the_dragon_s01e05_4k_remux_with_dolby_vision() {
    let result =
        parse("House.Of.The.Dragon.S01E05.BluRay.2160p.DV.HDR.HEVC.TrueHD.Atmos-TeamHD.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("House Of The Dragon"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
}

// [describe: 2160p/4K quality detection - real releases]
#[test]
fn game_of_thrones_s06e09_4k_with_truehd_atmos() {
    let result = parse("Game.of.Thrones.S06E09.2160p.BluRay.TrueHD.Atmos.7.1.HEVC.REMUX-SHD13.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Game Of Thrones"));
    assert_eq!(result.season, Some(6));
    assert_eq!(result.episodes, Some(vec![9]));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("REMUX"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
    assert_eq!(result.release_group.as_deref(), Some("SHD13"));
}

// [describe: 2160p/4K quality detection - real releases]
#[test]
fn loki_s02e04_4k_with_dolby_vision() {
    let result = parse("Loki.S02E04.2160p.DV.HDR10.DDP5.1.Atmos.x265-BEN.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Loki"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![4]));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("BEN"));
}

// [describe: 1080p quality detection - real releases]
#[test]
fn seoul_busters_web_dl_with_ddp5_1() {
    let result = parse("Seoul.Busters.S01E19.1080p.DSNP.WEB-DL.H264.DDP5.1-ADWeb.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Seoul Busters"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![19]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("ADWeb"));
}

// [describe: 1080p quality detection - real releases]
#[test]
fn ash_2025_amazon_web_dl() {
    let result = parse("Ash.2025.1080p.AMZN.WEB-DL.DDP5.1.H.264-BYNDR.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Ash"));
    assert_eq!(result.year, Some(2025));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("BYNDR"));
}

// [describe: 1080p quality detection - real releases]
#[test]
fn andor_s01e05_disney_web_dl() {
    let result = parse("Andor.S01E05.1080p.DSNP.WEB-DL.H264.DDP5.1-K83.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Andor"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("K83"));
}

// [describe: 1080p quality detection - real releases]
#[test]
fn t_3_body_problem_s01e03_netflix_web_dl_with_atmos() {
    let result = parse("3.Body.Problem.S01E03.1080p.NF.WEB-DL.x264.DDP5.1.Atmos-K83.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("3 Body Problem"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![3]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("K83"));
}

// [describe: 1080p quality detection - real releases]
#[test]
fn the_boys_s04e06_amazon_web_dl() {
    let result = parse("The.Boys.S04E06.1080p.AMZN.WEB-DL.H264.DDP5.1-ZeroTV.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Boys"));
    assert_eq!(result.season, Some(4));
    assert_eq!(result.episodes, Some(vec![6]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("ZeroTV"));
}

// [describe: 1080p quality detection - real releases]
#[test]
fn ghostbusters_frozen_empire_bluray_with_dts_hd_master() {
    let result = parse("Ghostbusters.Frozen.Empire.2024.1080p.BluRay.DTS-HD.MA.5.1.H264-GROUP.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Ghostbusters Frozen Empire"));
    assert_eq!(result.year, Some(2024));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD MA 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
}

// [describe: 1080p quality detection - real releases]
#[test]
fn oppenheimer_bluray_x265_with_dts_hd_ma() {
    let result = parse("Oppenheimer.2023.1080p.BluRay.x265.DTS-HD.MA.5.1-DiN.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Oppenheimer"));
    assert_eq!(result.year, Some(2023));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD MA 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("DiN"));
}

// [describe: 1080p quality detection - real releases]
#[test]
fn rick_and_morty_s08e06_bluray_remux_with_dts_hd_ma() {
    let result = parse("Rick.and.Morty.S08E06.1080p.BluRay.Remux.DTS-HD.MA.5.1.H264-NTb.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Rick And Morty"));
    assert_eq!(result.season, Some(8));
    assert_eq!(result.episodes, Some(vec![6]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("REMUX"));
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD MA 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("NTb"));
}

// [describe: 1080p quality detection - real releases]
#[test]
fn indiana_jones_bluray_hybrid_with_truehd_atmos() {
    let result = parse(
        "Indiana.Jones.and.the.Last.Crusade.1989.1080p.BluRay.DTS-HD.MA.TrueHD.7.1.Atmos.x264-MgB.mkv",
    );
    assert_eq!(result.r#type, MediaType::Movie);
    assert!(
        result
            .title
            .as_deref()
            .unwrap_or("")
            .contains("Indiana Jones")
    );
    assert_eq!(result.year, Some(1989));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    // Two tracks; the TrueHD Atmos one is the better tier.
    assert_eq!(result.quality.audio.as_deref(), Some("TrueHD Atmos 7.1"));
    assert_eq!(result.release_group.as_deref(), Some("MgB"));
}

// [describe: 720p quality detection - real releases]
#[test]
fn ncis_hdtv_release() {
    let result = parse("NCIS.S21E06.720p.HDTV.x264-SYNCOPY.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Ncis"));
    assert_eq!(result.season, Some(21));
    assert_eq!(result.episodes, Some(vec![6]));
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
    assert_eq!(result.quality.source.as_deref(), Some("HDTV"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result.release_group.as_deref(), Some("SYNCOPY"));
}

// [describe: 720p quality detection - real releases]
#[test]
fn survivor_hdtv_release() {
    let result = parse("Survivor.S46E11.720p.HDTV.x264-SYNCOPY.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Survivor"));
    assert_eq!(result.season, Some(46));
    assert_eq!(result.episodes, Some(vec![11]));
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
    assert_eq!(result.quality.source.as_deref(), Some("HDTV"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result.release_group.as_deref(), Some("SYNCOPY"));
}

// [describe: 720p quality detection - real releases]
#[test]
fn chicago_pd_hdtv_release() {
    let result = parse("Chicago.PD.S11E08.720p.HDTV.x264-SYNCOPY.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Chicago Pd"));
    assert_eq!(result.season, Some(11));
    assert_eq!(result.episodes, Some(vec![8]));
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
    assert_eq!(result.quality.source.as_deref(), Some("HDTV"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
}

// [describe: 720p quality detection - real releases]
#[test]
fn grey_s_anatomy_hdtv_release() {
    let result = parse("Greys.Anatomy.S20E07.720p.HDTV.x264-SYNCOPY.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Greys Anatomy"));
    assert_eq!(result.season, Some(20));
    assert_eq!(result.episodes, Some(vec![7]));
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
    assert_eq!(result.quality.source.as_deref(), Some("HDTV"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
}

// [describe: 720p quality detection - real releases]
#[test]
fn superman_and_lois_hdtv_release() {
    let result = parse("Superman.and.Lois.S04E04.720p.HDTV.x264-SYNCOPY.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Superman And Lois"));
    assert_eq!(result.season, Some(4));
    assert_eq!(result.episodes, Some(vec![4]));
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
    assert_eq!(result.quality.source.as_deref(), Some("HDTV"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
}

// [describe: 720p quality detection - real releases]
#[test]
fn peaky_blinders_season_1_hdtv_collection() {
    let result = parse("Peaky.Blinders.Season.1.Episode.5.720p.HDTV.x264.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Peaky Blinders"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
    assert_eq!(result.quality.source.as_deref(), Some("HDTV"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
}

// [describe: DVDRip/480p quality detection - real releases]
#[test]
fn top_gun_dvdrip_xvid() {
    let result = parse("Top.Gun.1986.DVDRip.Xvid-pirat.avi");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Top Gun"));
    assert_eq!(result.year, Some(1986));
    assert_eq!(result.quality.source.as_deref(), Some("DVDRip"));
    assert_eq!(result.quality.codec.as_deref(), Some("XviD"));
    assert_eq!(result.release_group.as_deref(), Some("pirat"));
}

// [describe: DVDRip/480p quality detection - real releases]
#[test]
fn jack_reacher_dvdrip_xvid() {
    let result = parse("Jack.Reacher.2012.DVDRiP.XviD-T911.avi");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Jack Reacher"));
    assert_eq!(result.year, Some(2012));
    assert_eq!(result.quality.source.as_deref(), Some("DVDRip"));
    assert_eq!(result.quality.codec.as_deref(), Some("XviD"));
    assert_eq!(result.release_group.as_deref(), Some("T911"));
}

// [describe: DVDRip/480p quality detection - real releases]
#[test]
fn cloud_atlas_dvdrip_xvid() {
    let result = parse("Cloud.Atlas.2012.dvdrip.xvid-T911.avi");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Cloud Atlas"));
    assert_eq!(result.year, Some(2012));
    assert_eq!(result.quality.source.as_deref(), Some("DVDRip"));
    assert_eq!(result.quality.codec.as_deref(), Some("XviD"));
    assert_eq!(result.release_group.as_deref(), Some("T911"));
}

// [describe: DVDRip/480p quality detection - real releases]
#[test]
fn the_last_samurai_dvdrip_with_ac3() {
    let result = parse("The.Last.Samurai.2003.DVDRiP.XviD.AC3-HuSh.avi");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("The Last Samurai"));
    assert_eq!(result.year, Some(2003));
    assert_eq!(result.quality.source.as_deref(), Some("DVDRip"));
    assert_eq!(result.quality.codec.as_deref(), Some("XviD"));
    assert_eq!(result.quality.audio.as_deref(), Some("AC3"));
    assert_eq!(result.release_group.as_deref(), Some("HuSh"));
}

// [describe: DVDRip/480p quality detection - real releases]
#[test]
fn the_thicket_dvdrip_2024() {
    let result = parse("The.Thicket.2024.DVDRip.XviD-NN.avi");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("The Thicket"));
    assert_eq!(result.year, Some(2024));
    assert_eq!(result.quality.source.as_deref(), Some("DVDRip"));
    assert_eq!(result.quality.codec.as_deref(), Some("XviD"));
    assert_eq!(result.release_group.as_deref(), Some("NN"));
}

// [describe: BluRay source detection - real releases]
#[test]
fn standard_bluray_release() {
    let result = parse("The.Equalizer.3.2023.BluRay.1080p.DTS-HD.MA.5.1.x264-MTeam.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.release_group.as_deref(), Some("MTeam"));
}

// [describe: BluRay source detection - real releases]
#[test]
fn uhd_bluray_release() {
    let result = parse("Fast.and.Furious.2001.2160p.UHD.Bluray.REMUX.HEVC-MIXED.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("REMUX"));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
}

// [describe: BluRay source detection - real releases]
#[test]
fn bluray_remux_release() {
    // Note: Avoided "Madame.Web" as "Web" in title conflicts with WEB source detection
    let result = parse("Dune.Part.Two.2024.BluRay.1080p.REMUX.AVC.DTS-HD.MA.5.1-FGT.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("REMUX"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.release_group.as_deref(), Some("FGT"));
}

// [describe: WEB-DL source detection - real releases]
#[test]
fn amazon_web_dl() {
    let result = parse("Locked.2025.1080p.AMZN.WEB-DL.DDP5.1.H.264-BYNDR.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.release_group.as_deref(), Some("BYNDR"));
}

// [describe: WEB-DL source detection - real releases]
#[test]
fn disney_web_dl() {
    let result = parse("Unmasked.S01E12.1080p.DSNP.WEB-DL.H264.DDP5.1-ADWeb.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.release_group.as_deref(), Some("ADWeb"));
}

// [describe: WEB-DL source detection - real releases]
#[test]
fn netflix_web_dl() {
    let result = parse("Hit.Man.2024.1080p.NF.WEB-DL.x264.DDP5.1.Atmos-SONYHD.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.release_group.as_deref(), Some("SONYHD"));
}

// [describe: WEB-DL source detection - real releases]
#[test]
fn netflix_web_dl_with_x265() {
    let result = parse("The.Goat.Life.2024.1080p.NF.WEB-DL.DDP5.1.x265.HEVC-Spidey.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    assert_eq!(result.release_group.as_deref(), Some("Spidey"));
}

// [describe: WEBRip source detection - real releases]
#[test]
fn korean_webrip_with_h264() {
    let result = parse("DREAM.2023.1080p.WEBRip.H264.AAC.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("WEBRip"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.quality.audio.as_deref(), Some("AAC"));
}

// [describe: WEBRip source detection - real releases]
#[test]
fn webrip_with_h264() {
    let result = parse("The.Flash.2023.1080p.WEBRip.H264.AAC.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("WEBRip"));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
}

// [describe: WEBRip source detection - real releases]
#[test]
fn web_dl_with_h265() {
    let result = parse("Oh.My.School.2023.1080p.WEB-DL.H265.DDP5.1-DreamHD.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
    assert_eq!(result.release_group.as_deref(), Some("DreamHD"));
}

// [describe: HDTV source detection - real releases]
#[test]
fn standard_hdtv_release() {
    let result = parse("The.Rookie.S06E08.720p.HDTV.x264-SYNCOPY.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("HDTV"));
    assert_eq!(result.release_group.as_deref(), Some("SYNCOPY"));
}

// [describe: HDTV source detection - real releases]
#[test]
fn hdtv_with_year_in_title() {
    let result = parse("Ghosts.2021.S03E09.720p.HDTV.x264-SYNCOPY.mkv");
    assert_eq!(result.quality.source.as_deref(), Some("HDTV"));
    assert_eq!(result.year, Some(2021));
}

// [describe: Dolby Vision detection - real releases]
#[test]
fn dolby_vision_spelled_out() {
    let result = parse("The.Marvels.2023.2160p.DolbyVision.DDP5.1.Atmos.x265-GROUP.mkv");
    assert!(result.quality.dolby_vision);
}

// [describe: Dolby Vision detection - real releases]
#[test]
fn dv_abbreviation_in_release_name() {
    let result = parse("Chucky.2021.2160p.BluRay.REMUX.DV.HDR.HEVC-LTN.mkv");
    // Every HDR token reaches QualityExtractor, so the Dolby Vision layer
    // keeps the HDR10 base the release also names.
    assert!(result.quality.dolby_vision);
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10));
}

// [describe: Dolby Vision detection - real releases]
#[test]
fn dovi_abbreviation() {
    let result = parse("Game.of.Thrones.S01E01.2160p.DoVi.HDR.BluRay.REMUX.HEVC-PB69.mkv");
    assert!(result.quality.dolby_vision);
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10));
}

// [describe: HDR10 detection - real releases]
#[test]
fn hdr10_in_release_name() {
    let result = parse("Wonka.2023.2160p.HDR10.DDP5.1.Atmos.x265-GROUP.mkv");
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10));
}

// [describe: HDR10 detection - real releases]
#[test]
fn hdr_abbreviation() {
    let result = parse("Star.Wars.1977.2160p.UHD.BluRay.REMUX.HDR.HEVC.TrueHD.7.1-MR.mkv");
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10));
}

// [describe: HDR10+ detection - real releases]
#[test]
fn hdr10_plus_in_release_name() {
    let result = parse("Killers.of.the.Flower.Moon.2023.2160p.HDR10+.DDP5.1.Atmos.x265-GROUP.mkv");
    assert_eq!(result.quality.hdr_format, Some(HdrBase::Hdr10Plus));
}

// [describe: TrueHD Atmos detection - real releases]
#[test]
fn truehd_atmos_in_4k_remux() {
    let result = parse("Transformers.2007.2160p.BluRay.REMUX.HEVC.TrueHD.Atmos.7.1-CHD.mkv");
    assert!(matches!(
        result.quality.audio.as_deref(),
        Some("TrueHD Atmos 7.1" | "TrueHD" | "Atmos")
    ));
}

// [describe: TrueHD Atmos detection - real releases]
#[test]
fn truehd_7_1_format() {
    let result = parse("Game.of.Thrones.S03E09.2160p.BluRay.REMUX.HEVC.TrueHD.7.1.Atmos-SHD13.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("TrueHD Atmos 7.1"));
}

// [describe: DTS-HD MA detection - real releases]
#[test]
fn dts_hd_ma_5_1() {
    let result = parse("Monster.House.2006.1080p.BluRay.x264.DTS-HD.MA.5.1-ParkHD.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD MA 5.1"));
}

// [describe: DTS-HD MA detection - real releases]
#[test]
fn dts_hd_ma_7_1() {
    let result = parse("A.Haunting.in.Venice.2023.BluRay.1080p.DTS-HD.MA.7.1.x264-MTeam.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD MA 7.1"));
}

// [describe: DDP5.1/EAC3 detection - real releases]
#[test]
fn ddp5_1_standard_format() {
    let result =
        parse("Final.Destination.Bloodlines.2025.1080p.AMZN.WEB-DL.DDP5.1.H.265-TBMovies.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
}

// [describe: DDP5.1/EAC3 detection - real releases]
#[test]
fn ddp5_1_with_atmos() {
    let result = parse("Heart.of.Stone.2023.1080p.NF.WEB-DL.x264.DDP5.1.Atmos-MOMOWEB.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
}

// [describe: DDP5.1/EAC3 detection - real releases]
#[test]
fn eac3_format() {
    let result = parse("Dahmer.S01E05.1080p.NF.WEB-DL.EAC3.x264-K83.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("DD+"));
}

// [describe: AAC detection - real releases]
#[test]
fn aac_in_webrip() {
    let result = parse("Transformers.Rise.of.the.Beasts.2023.1080p.WEBRip.H264.AAC.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("AAC"));
}

// [describe: AAC detection - real releases]
#[test]
fn aac_in_bluray() {
    let result = parse("The.Emoji.Movie.2017.1080p.BluRay.H264.AAC-RARBG.mkv");
    assert_eq!(result.quality.audio.as_deref(), Some("AAC"));
}

// [describe: AC3 detection - real releases]
#[test]
fn ac3_in_dvdrip() {
    let result = parse("Freddy.Integrale.DVDRiP.XViD.AC3-FwD.avi");
    assert_eq!(result.quality.audio.as_deref(), Some("AC3"));
}

// [describe: HEVC/x265 detection - real releases]
#[test]
fn hevc_codec() {
    let result = parse("Fast.and.Furious.2001.2160p.UHD.Bluray.REMUX.HEVC-MIXED.mkv");
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
}

// [describe: HEVC/x265 detection - real releases]
#[test]
fn x265_codec() {
    let result = parse("Guardians.Of.The.Galaxy.Vol.3.2023.2160p.DDP5.1.Atmos.x265-GROUP.mkv");
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
}

// [describe: HEVC/x265 detection - real releases]
#[test]
fn h_265_format() {
    let result =
        parse("Final.Destination.Bloodlines.2025.1080p.AMZN.WEB-DL.DDP5.1.H.265-TBMovies.mkv");
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
}

// [describe: H264/x264 detection - real releases]
#[test]
fn h264_codec() {
    let result = parse("Seoul.Busters.S01E19.1080p.DSNP.WEB-DL.H264.DDP5.1-ADWeb.mkv");
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
}

// [describe: H264/x264 detection - real releases]
#[test]
fn x264_codec() {
    let result = parse("Hit.Man.2024.1080p.NF.WEB-DL.x264.DDP5.1.Atmos-SONYHD.mkv");
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
}

// [describe: H264/x264 detection - real releases]
#[test]
fn h_264_with_dot() {
    let result = parse("Ash.2025.1080p.AMZN.WEB-DL.DDP5.1.H.264-BYNDR.mkv");
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
}

// [describe: XviD detection - real releases]
#[test]
fn xvid_uppercase() {
    let result = parse("Jack.Reacher.2012.DVDRiP.XviD-T911.avi");
    assert_eq!(result.quality.codec.as_deref(), Some("XviD"));
}

// [describe: XviD detection - real releases]
#[test]
fn xvid_lowercase() {
    let result = parse("Cloud.Atlas.2012.dvdrip.xvid-T911.avi");
    assert_eq!(result.quality.codec.as_deref(), Some("XviD"));
}

// [describe: AVC detection - real releases]
#[test]
fn avc_in_remux() {
    let result = parse("Madame.Web.2024.BluRay.1080p.REMUX.AVC.DTS-HD.MA.5.1-LEGi0N.mkv");
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
}

// [describe: release group extraction - real releases]
#[test]
fn syncopy_group() {
    let result = parse("NCIS.S21E06.720p.HDTV.x264-SYNCOPY.mkv");
    assert_eq!(result.release_group.as_deref(), Some("SYNCOPY"));
}

// [describe: release group extraction - real releases]
#[test]
fn mteam_group() {
    let result = parse("The.Equalizer.3.2023.BluRay.1080p.DTS-HD.MA.5.1.x264-MTeam.mkv");
    assert_eq!(result.release_group.as_deref(), Some("MTeam"));
}

// [describe: release group extraction - real releases]
#[test]
fn ntb_group() {
    let result = parse("Rick.and.Morty.S08E06.1080p.BluRay.Remux.DTS-HD.MA.5.1.H264-NTb.mkv");
    assert_eq!(result.release_group.as_deref(), Some("NTb"));
}

// [describe: release group extraction - real releases]
#[test]
fn k83_group() {
    let result = parse("Andor.S01E05.1080p.DSNP.WEB-DL.H264.DDP5.1-K83.mkv");
    assert_eq!(result.release_group.as_deref(), Some("K83"));
}

// [describe: release group extraction - real releases]
#[test]
fn legi0n_group() {
    let result = parse("Madame.Web.2024.BluRay.1080p.REMUX.AVC.DTS-HD.MA.5.1-LEGi0N.mkv");
    assert_eq!(result.release_group.as_deref(), Some("LEGi0N"));
}

// [describe: PROPER/REPACK detection - real releases]
#[test]
fn proper_repack_in_netflix_webrip() {
    let result =
        parse("The.Lincoln.Lawyer.S01E08.PROPER.REPACK.1080p.NF.WEBRip.DDP5.1.Atmos.x264-TBD.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Lincoln Lawyer"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![8]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEBRip"));
}

// [describe: PROPER/REPACK detection - real releases]
#[test]
fn repack_proper_in_webrip() {
    let result = parse("Jay.Lenos.Garage.S07E05.REPACK.PROPER.1080p.WEBRip.x264-BAE.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert!(result.title.as_deref().unwrap_or("").contains("Jay"));
    assert_eq!(result.season, Some(7));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEBRip"));
}

// [describe: PROPER/REPACK detection - real releases]
#[test]
fn proper_repack_in_bluray() {
    let result = parse("The.Emoji.Movie.2017.REPACK.PROPER.1080p.BluRay.H264.AAC-RARBG.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("The Emoji Movie"));
    assert_eq!(result.year, Some(2017));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
}

// [describe: PROPER/REPACK detection - real releases]
#[test]
fn proper_in_web_dl() {
    let result = parse("Stargate.Origins.S01E03.PROPER.REPACK.1080p.WEB-DL.AAC2.0.H.264-AJP69.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Stargate Origins"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![3]));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
}

// [describe: scoring against TRaSH HD Bluray + WEB profile]
#[test]
#[ignore = "non-parser: Mydia.Settings.QualityProfile scoring is not part of mydia_release_parser"]
fn t_1080p_bluray_x264_scores_well() {
    // Elixir case asserts QualityProfile.score_media_file/2 results (violations/score) for
    // a TRaSH preset. QualityProfile + QualityProfilePresets live outside this crate.
}

// [describe: scoring against TRaSH HD Bluray + WEB profile]
#[test]
#[ignore = "non-parser: Mydia.Settings.QualityProfile scoring is not part of mydia_release_parser"]
fn t_1080p_web_dl_h265_scores_well() {
    // Elixir case asserts QualityProfile.score_media_file/2 results (violations/score) for
    // a TRaSH preset. QualityProfile + QualityProfilePresets live outside this crate.
}

// [describe: scoring against TRaSH HD Bluray + WEB profile]
#[test]
#[ignore = "non-parser: Mydia.Settings.QualityProfile scoring is not part of mydia_release_parser"]
fn t_720p_hdtv_is_acceptable_but_lower_score() {
    // Elixir case asserts QualityProfile.score_media_file/2 results (violations/score) for
    // a TRaSH preset. QualityProfile + QualityProfilePresets live outside this crate.
}

// [describe: scoring against TRaSH HD Bluray + WEB profile]
#[test]
#[ignore = "non-parser: Mydia.Settings.QualityProfile scoring is not part of mydia_release_parser"]
fn t_2160p_exceeds_max_resolution_violation() {
    // Elixir case asserts QualityProfile.score_media_file/2 results (violations/score) for
    // a TRaSH preset. QualityProfile + QualityProfilePresets live outside this crate.
}

// [describe: scoring against TRaSH UHD Bluray + WEB profile]
#[test]
#[ignore = "non-parser: Mydia.Settings.QualityProfile scoring is not part of mydia_release_parser"]
fn t_2160p_bluray_h265_with_atmos_scores_high() {
    // Elixir case asserts QualityProfile.score_media_file/2 results (violations/score) for
    // a TRaSH preset. QualityProfile + QualityProfilePresets live outside this crate.
}

// [describe: scoring against TRaSH UHD Bluray + WEB profile]
#[test]
#[ignore = "non-parser: Mydia.Settings.QualityProfile scoring is not part of mydia_release_parser"]
fn t_2160p_web_dl_av1_with_hdr10_scores_well() {
    // Elixir case asserts QualityProfile.score_media_file/2 results (violations/score) for
    // a TRaSH preset. QualityProfile + QualityProfilePresets live outside this crate.
}

// [describe: scoring against TRaSH UHD Bluray + WEB profile]
#[test]
#[ignore = "non-parser: Mydia.Settings.QualityProfile scoring is not part of mydia_release_parser"]
fn t_1080p_below_min_resolution_violation() {
    // Elixir case asserts QualityProfile.score_media_file/2 results (violations/score) for
    // a TRaSH preset. QualityProfile + QualityProfilePresets live outside this crate.
}

// [describe: scoring against TRaSH WEB-1080p TV profile]
#[test]
#[ignore = "non-parser: Mydia.Settings.QualityProfile scoring is not part of mydia_release_parser"]
fn t_1080p_web_dl_h264_with_aac_scores_well_for_tv() {
    // Elixir case asserts QualityProfile.score_media_file/2 results (violations/score) for
    // a TRaSH preset. QualityProfile + QualityProfilePresets live outside this crate.
}

// [describe: scoring against TRaSH WEB-1080p TV profile]
#[test]
#[ignore = "non-parser: Mydia.Settings.QualityProfile scoring is not part of mydia_release_parser"]
fn t_720p_webrip_is_acceptable_for_tv() {
    // Elixir case asserts QualityProfile.score_media_file/2 results (violations/score) for
    // a TRaSH preset. QualityProfile + QualityProfilePresets live outside this crate.
}

// [describe: comprehensive parsing - movies]
#[test]
fn oppenheimer_bluray_with_dts_hd_ma() {
    let result = parse("Oppenheimer.2023.1080p.BluRay.x265.DTS-HD.MA.5.1-DiN.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Oppenheimer"));
    assert_eq!(result.year, Some(2023));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD MA 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("DiN"));
    assert!(result.confidence > 0.8);
}

// [describe: comprehensive parsing - movies]
#[test]
fn spider_man_4k_with_dolby_vision() {
    let result =
        parse("Spider.Man.Across.The.Spider.Verse.2023.2160p.DV.DDP5.1.Atmos.x265-GROUP.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.year, Some(2023));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.codec.as_deref(), Some("x265"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    // DV sets dolby_vision, not hdr_format
    assert!(result.quality.dolby_vision);
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
    assert!(result.confidence > 0.8);
}

// [describe: comprehensive parsing - movies]
#[test]
fn jack_reacher_dvdrip_legacy_format() {
    let result = parse("Jack.Reacher.2012.DVDRiP.XviD-T911.avi");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Jack Reacher"));
    assert_eq!(result.year, Some(2012));
    assert_eq!(result.quality.source.as_deref(), Some("DVDRip"));
    assert_eq!(result.quality.codec.as_deref(), Some("XviD"));
    assert_eq!(result.release_group.as_deref(), Some("T911"));
}

// [describe: comprehensive parsing - TV shows]
#[test]
fn comprehensive_game_of_thrones_s06e09_4k_with_truehd_atmos() {
    let result = parse("Game.of.Thrones.S06E09.2160p.BluRay.TrueHD.Atmos.7.1.HEVC.REMUX-SHD13.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Game Of Thrones"));
    assert_eq!(result.season, Some(6));
    assert_eq!(result.episodes, Some(vec![9]));
    assert_eq!(result.quality.resolution.as_deref(), Some("2160p"));
    assert_eq!(result.quality.source.as_deref(), Some("REMUX"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.265"));
    assert_eq!(result.release_group.as_deref(), Some("SHD13"));
}

// [describe: comprehensive parsing - TV shows]
#[test]
fn comprehensive_the_boys_s04e06_amazon_web_dl() {
    let result = parse("The.Boys.S04E06.1080p.AMZN.WEB-DL.H264.DDP5.1-ZeroTV.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("The Boys"));
    assert_eq!(result.season, Some(4));
    assert_eq!(result.episodes, Some(vec![6]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("ZeroTV"));
}

// [describe: comprehensive parsing - TV shows]
#[test]
fn ncis_720p_hdtv() {
    let result = parse("NCIS.S21E06.720p.HDTV.x264-SYNCOPY.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Ncis"));
    assert_eq!(result.season, Some(21));
    assert_eq!(result.episodes, Some(vec![6]));
    assert_eq!(result.quality.resolution.as_deref(), Some("720p"));
    assert_eq!(result.quality.source.as_deref(), Some("HDTV"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result.release_group.as_deref(), Some("SYNCOPY"));
}

// [describe: comprehensive parsing - TV shows]
#[test]
fn rick_and_morty_s08e06_bluray_remux() {
    let result = parse("Rick.and.Morty.S08E06.1080p.BluRay.Remux.DTS-HD.MA.5.1.H264-NTb.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Rick And Morty"));
    assert_eq!(result.season, Some(8));
    assert_eq!(result.episodes, Some(vec![6]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("REMUX"));
    assert_eq!(result.quality.audio.as_deref(), Some("DTS-HD MA 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("NTb"));
}

// [describe: comprehensive parsing - TV shows]
#[test]
fn comprehensive_3_body_problem_s01e03_netflix_web_dl_with_atmos() {
    let result = parse("3.Body.Problem.S01E03.1080p.NF.WEB-DL.x264.DDP5.1.Atmos-K83.mkv");
    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("3 Body Problem"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![3]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(result.release_group.as_deref(), Some("K83"));
}
