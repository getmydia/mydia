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
//! Port of `test/mydia/library/release_parser_test.exs` (facade
//! `parse/1`, target binding, `standardize`, `parse_with_path/2`, site
//! branding prefixes, media-type inference, vocabulary words in titles).
//!
//! The Elixir `parse/2` keyword options map to `ParseOptions { standardize,
//! target }` and `parse_with_options` / `parse_with_path_options`.

use mydia_release_parser::target_context::TargetContext;
use mydia_release_parser::{
    ExternalProvider, MediaType, ParseOptions, ParsedFileInfo, parse, parse_with_options,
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

fn parse_with_target(filename: &str, target: &TargetContext) -> ParsedFileInfo {
    parse_with_options(
        filename,
        &ParseOptions {
            standardize: false,
            target: Some(target),
        },
    )
}

fn tv_target(title: &str, year: Option<i32>, seasons: &[i32]) -> TargetContext {
    let mut target = TargetContext::new(MediaType::TvShow, title);
    target.year = year;
    target.known_seasons = seasons.to_vec();
    target
}

#[test]
fn parse_movie_release_name() {
    let result: ParsedFileInfo = parse("Movie.Name.2020.1080p.BluRay.x264-GROUP.mkv");

    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Movie Name"));
    assert_eq!(result.year, Some(2020));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result.release_group.as_deref(), Some("GROUP"));
    assert!(result.confidence > 0.8);
}

#[test]
fn parse_tv_show_release_name() {
    let result = parse("Show.Name.S01E05.1080p.WEB-DL.mkv");

    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("WEB-DL"));
}

#[test]
fn parse_verbose_season_n_episode_m_release_name_with_trailing_punctuation() {
    // Regression for the Off Campus PrimeWire-style filenames: the parser
    // must extract both season and episode (not nil) so MediaImport can
    // match each file to its episode without crashing.
    let result = parse("Off Campus (2026) Season 1 Episode 1- The Deal - PrimeWire.mp4");

    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Off Campus"));
    assert_eq!(result.year, Some(2026));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
}

#[test]
fn exposes_field_confidence_as_a_non_empty_map() {
    let result = parse("Movie.Name.2020.1080p.BluRay.mkv");

    let field_confidence = result
        .field_confidence
        .as_ref()
        .expect("field_confidence map");
    assert!(field_confidence.get("year").is_some());
    assert!(field_confidence.get("resolution").is_some());
}

#[test]
fn exposes_engine_flags_as_none_when_no_signals_are_raised() {
    let result = parse("Movie.Name.2020.1080p.BluRay.mkv");
    assert_eq!(result.engine_flags, None);
}

#[test]
fn parse_with_target_locks_title_type_year_and_reports_binding_confidence() {
    let target = tv_target("Severance", Some(2022), &[1, 2]);

    let result = parse_with_target("Random.Name.S02E04.1080p.mkv", &target);

    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Severance"));
    assert_eq!(result.year, Some(2022));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![4]));

    let field_confidence = result
        .field_confidence
        .as_ref()
        .expect("field_confidence map");
    assert!(field_confidence.get("binding").is_some());
}

#[test]
fn parse_with_target_raises_binding_suspect_flag_when_parsed_title_disagrees() {
    let target = tv_target("Severance", Some(2022), &[1, 2]);

    let result = parse_with_target("Bluey.S02E04.1080p.mkv", &target);

    let flags = result.engine_flags.expect("engine flags");
    assert!(flags.binding_suspect);
    assert_eq!(flags.parsed_title_unbound.as_deref(), Some("Bluey"));
}

#[test]
fn parse_with_target_raises_season_out_of_range_when_parsed_season_is_not_known() {
    let target = tv_target("Severance", Some(2022), &[1]);

    let result = parse_with_target("Severance.S05E04.1080p.mkv", &target);

    let flags = result.engine_flags.expect("engine flags");
    assert!(flags.season_out_of_range);
}

#[test]
fn parse_standardize_false_keeps_raw_token_values() {
    let result = parse("Movie.2020.1080p.BluRay.x264.DDP5.1.mkv");

    assert_eq!(result.quality.resolution.as_deref(), Some("1080p"));
    assert_eq!(result.quality.source.as_deref(), Some("BluRay"));
    assert_eq!(result.quality.codec.as_deref(), Some("x264"));
    assert_eq!(result.quality.audio.as_deref(), Some("DD+ 5.1"));
}

#[test]
fn parse_standardize_true_returns_canonical_forms_matching_v2_output() {
    let result = parse_standardized("Movie.2020.1080p.BluRay.x264.DDP5.1.mkv");

    assert_eq!(
        result.quality.resolution.as_deref(),
        Some("1080p (Full HD)")
    );
    assert_eq!(result.quality.source.as_deref(), Some("Blu-ray"));
    assert_eq!(result.quality.codec.as_deref(), Some("H.264/AVC"));
    assert_eq!(
        result.quality.audio.as_deref(),
        Some("Dolby Digital Plus 5.1")
    );
}

#[test]
fn empty_filename_does_not_crash() {
    let result: ParsedFileInfo = parse("");
    assert_eq!(result.r#type, MediaType::Unknown);
    assert_eq!(result.confidence, 0.0);
}

#[test]
fn extension_only_filename_returns_unknown() {
    let result = parse(".mkv");
    assert_eq!(result.r#type, MediaType::Unknown);
}

#[test]
fn full_path_input_still_produces_a_result_with_basename_used() {
    let result = parse("/media/movies/Movie Title (2020) 1080p.mkv");
    assert_eq!(result.title.as_deref(), Some("Movie Title"));
    assert_eq!(result.year, Some(2020));
}

#[test]
fn empty_quality_struct_when_no_quality_info() {
    let result = parse("randomfile.mkv");
    assert!(result.quality.is_empty());
}

#[test]
fn parse_with_path_tv_folder_structure_folder_title_takes_precedence() {
    let result = parse_with_path("/media/tv/Severance/Season 1/Severance.S01E03.mkv");

    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Severance"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![3]));
}

#[test]
fn parse_with_path_movie_folder_structure_folder_title_takes_precedence() {
    let result = parse_with_path("/media/movies/Twister (1996) [tmdb-664]/Twister.1996.1080p.mkv");

    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Twister"));
    assert_eq!(result.year, Some(1996));
    assert_eq!(result.external_id.as_deref(), Some("664"));
    assert_eq!(result.external_provider, Some(ExternalProvider::Tmdb));
}

#[test]
fn parse_with_path_falls_back_to_filename_when_no_folder_structure() {
    let result = parse_with_path("/downloads/Movie.Name.2020.1080p.mkv");
    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Movie Name"));
    assert_eq!(result.year, Some(2020));
}

#[test]
fn strips_a_www_host_prefix_from_a_tv_release() {
    // Regression: a title of this exact shape was returned by a live search.
    // The prefix was folded into the show title as "Www Sitename Org Example
    // Show", whose Jaro distance to the expected title was 0.40, below
    // ReleaseRanker's 0.7 threshold. Every 1080p and 2160p candidate was
    // hard-rejected as a title mismatch and a 360p XviD was grabbed instead.
    // Names are anonymised; the shape is what matters.
    let result = parse(
        "www.SiteName.org    -    Example Show 2024 S02E01 Episode Title 1080p ATVP WEB-DL DDP5 1 Atmos H 264-GRP",
    );

    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Example Show"));
    assert_eq!(result.year, Some(2024));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![1]));
}

#[test]
fn strips_the_prefix_from_the_2160p_variant_of_the_same_release() {
    let result = parse(
        "www.SiteName.org    -    Example Show 2024 S02E01 Episode Title 2160p ATVP WEB-DL DDP5 1 Atmos DV HDR10Plus H 265-GRP",
    );

    assert_eq!(result.title.as_deref(), Some("Example Show"));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![1]));
}

#[test]
fn strips_a_bracketed_site_prefix() {
    let result = parse("[ www.Torrenting.org ] Movie.Name.2020.1080p.BluRay.x264-GRP");

    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.title.as_deref(), Some("Movie Name"));
    assert_eq!(result.year, Some(2020));
}

#[test]
fn strips_a_fullwidth_bracketed_site_prefix() {
    let result =
        parse("【高清影视之家发布 www.example.com】Movie.Name.2020.1080p.AMZN.WEB-DL.H.264-GRP");

    assert_eq!(result.title.as_deref(), Some("Movie Name"));
    assert_eq!(result.year, Some(2020));
}

#[test]
fn strips_a_dotted_site_prefix_with_no_separator() {
    let result = parse("www.1TamilMV.world - Movie.Name.2020.1080p.BluRay.x264");

    assert_eq!(result.title.as_deref(), Some("Movie Name"));
    assert_eq!(result.year, Some(2020));
}

#[test]
fn does_not_raise_on_invalid_utf8_bytes_in_the_filename() {
    // Elixir passes a raw binary with <<0xFF>>; the Rust facade takes &str,
    // so the closest representable input is the lossy UTF-8 conversion.
    let bytes = b"Movie.Name.2020.1080p\xff.mkv";
    let bad = String::from_utf8_lossy(bytes).into_owned();

    let result: ParsedFileInfo = parse(&bad);

    assert!(result.title.is_some() || result.year.is_some());
}

#[test]
fn leaves_a_title_that_merely_contains_www_alone() {
    // Only a leading site prefix is stripped. A title is never emptied.
    let result = parse("Movie.Name.2020.1080p.BluRay.x264-GRP");
    assert_eq!(result.title.as_deref(), Some("Movie Name"));
}

#[test]
fn does_not_empty_the_title_when_the_name_is_nothing_but_a_site_tag() {
    let result = parse("www.UIndex.org");
    assert_ne!(result.title.as_deref(), Some(""));
}

#[test]
fn does_not_eat_a_title_word_that_follows_the_host_on_a_dot() {
    // The domain-label run is greedy, so `.The` looked like another label and
    // the space after it satisfied the boundary check, leaving "Matrix".
    // Only an unambiguous boundary (a bracket, a separator glyph, or a bare
    // www.domain.tld before whitespace) may be stripped.
    for title in [
        "www.example.com.The Sample Film.1999.1080p",
        "www.example.com.The Sample Film 1999 1080p BluRay x264",
    ] {
        let result = parse(title);

        assert!(
            result.title.as_deref().unwrap_or("").contains("The Sample"),
            "leading article was eaten: {:?}",
            result.title
        );
        assert_eq!(result.year, Some(1999));
    }
}

#[test]
fn leaves_a_run_on_dotted_domain_alone_rather_than_eating_the_title() {
    // No delimiter separates the domain from the release, so the labels are
    // indistinguishable from title words. Declining to strip is the safe
    // failure: the title survives intact, just uncleaned.
    let result = parse("www.Site.org.Movie.Name.2020.1080p.BluRay.x264");

    assert!(result.title.as_deref().unwrap_or("").contains("Movie Name"));
    assert_eq!(result.year, Some(2020));
}

#[test]
fn strips_a_prefix_separated_only_by_whitespace() {
    let result = parse("www.Torrenting.org Movie.Name.2020.1080p.BluRay.x264");

    assert_eq!(result.title.as_deref(), Some("Movie Name"));
    assert_eq!(result.year, Some(2020));
}

#[test]
fn an_episode_marker_overrides_a_locked_movie_type_back_to_tv_show() {
    // The cond has two clauses that can produce `:tv_show`: `type == :tv_show`
    // (already set by the resolver whenever it found an episode/season
    // marker) and, only reached when the first clause fails, the
    // `season != nil or episodes != nil` clause below it. Every marker form
    // the resolver recognizes pairs a non-nil `episodes` with a non-nil
    // `season` (explicit, or defaulted to season 1 for bare absolute
    // numbering like "E05", see `Resolver.parse_absolute_episode/1`), so
    // the resolver itself already infers `:tv_show` before this cond ever
    // runs. Reaching the second clause therefore requires locking `type`
    // away from `:tv_show` via `:target`, as a caller does when it already
    // (wrongly) believes the file is a movie.
    let target = TargetContext::new(MediaType::Movie, "Invented Feature");

    let result = parse_with_target("Fictional.Show.E05.1080p.WEB-DL.mkv", &target);

    assert_eq!(result.r#type, MediaType::TvShow);
    assert!(result.season.is_some());
    assert_eq!(result.episodes, Some(vec![5]));
}

#[test]
fn a_release_with_neither_season_nor_episodes_is_not_a_tv_show() {
    let result = parse("Invented.Feature.2021.1080p.BluRay.mkv");

    assert_ne!(result.r#type, MediaType::TvShow);
}

#[test]
fn keeps_a_language_word_that_is_part_of_the_title() {
    for (input, title) in [
        (
            "The.Italian.Harbor.2031.1080p.WEB-DL.x264-GROUP",
            "The Italian Harbor",
        ),
        (
            "French.Harbor.2031.1080p.WEB-DL.x264-GROUP",
            "French Harbor",
        ),
        (
            "German.Lantern.2031.1080p.WEB-DL.x264-GROUP",
            "German Lantern",
        ),
        ("Multi.Harbor.2031.1080p.WEB-DL.x264-GROUP", "Multi Harbor"),
        ("French.2031.1080p.WEB-DL.x264-GROUP", "French"),
    ] {
        assert_eq!(parse(input).title.as_deref(), Some(title), "{input}");
    }
}

#[test]
fn keeps_a_language_word_leading_a_tv_title() {
    let result = parse("Spanish.Ember.S01E01.1080p.WEB-DL.x264-GROUP");
    assert_eq!(result.title.as_deref(), Some("Spanish Ember"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));

    let result = parse("Multi Season Show.S01.COMPLETE.1080p.WEB-DL.x264-GROUP");
    assert_eq!(result.title.as_deref(), Some("Multi Season Show"));
    assert_eq!(result.season, Some(1));
}

#[test]
fn still_strips_a_language_tag_outside_the_title() {
    let result = parse("Show.Name.S01.FRENCH.1080p.WEB-DL.x264-GROUP");
    assert_eq!(result.title.as_deref(), Some("Show Name"));

    let result = parse("Movie.Name.2031.GERMAN.1080p.WEB-DL.x264-GROUP");
    assert_eq!(result.title.as_deref(), Some("Movie Name"));
}
