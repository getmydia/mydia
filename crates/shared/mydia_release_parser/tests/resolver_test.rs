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
//! Port of `test/mydia/library/release_parser/resolver_test.exs`.

use mydia_release_parser::MediaType;
use mydia_release_parser::candidate::Label;
use mydia_release_parser::classifier::classify;
use mydia_release_parser::config;
use mydia_release_parser::resolver::{ResolverResult, resolve};
use mydia_release_parser::target_context::{ExternalIds, TargetContext};
use mydia_release_parser::tokenizer::{anchor_positions, tokenize};

fn resolve_input(input: &str, target: Option<&TargetContext>) -> ResolverResult {
    let tokens = tokenize(input);
    let anchors = anchor_positions(input);
    let classified = classify(&tokens, &anchors);
    resolve(&classified, target)
}

fn confidence(result: &ResolverResult, field: &str) -> f64 {
    result
        .field_confidence
        .get(field)
        .copied()
        .unwrap_or_else(|| {
            panic!(
                "missing field_confidence {field:?}: {:?}",
                result.field_confidence
            )
        })
}

fn target(media_type: MediaType, title: &str, year: Option<i32>, seasons: &[i32]) -> TargetContext {
    let mut ctx = TargetContext::new(media_type, title);
    ctx.year = year;
    ctx.known_seasons = seasons.to_vec();
    ctx.alt_titles = Vec::new();
    ctx.external_ids = ExternalIds::default();
    ctx
}

#[test]
fn show_name_s01e01_1080p_x264_produces_type_title_season_episodes_quality() {
    let result = resolve_input("Show.Name.S01E01.1080p.x264", None);

    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));

    assert!(
        result
            .quality_tokens
            .iter()
            .any(|entry| entry.label == Label::Resolution && entry.value == "1080p")
    );
    assert!(
        result
            .quality_tokens
            .iter()
            .any(|entry| entry.label == Label::Codec && entry.value == "x264")
    );

    assert!(confidence(&result, "title") >= 0.5);
    assert!(confidence(&result, "season") >= 0.8);
    assert!(confidence(&result, "resolution") >= 0.8);
    assert!(confidence(&result, "codec") >= 0.8);
}

#[test]
fn s01e01e02e03_produces_episodes_1_2_3() {
    let result = resolve_input("Show.Name.S01E01E02E03.1080p", None);
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1, 2, 3]));
}

#[test]
fn s01e01_e03_produces_episodes_1_2_3() {
    let result = resolve_input("Show.Name.S01E01-E03.1080p", None);
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1, 2, 3]));
}

#[test]
fn one_x_05_produces_season_1_episodes_5() {
    let result = resolve_input("Show.Name.1x05.1080p", None);
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![5]));
}

#[test]
fn verbose_season_n_episode_m_produces_season_and_episodes() {
    let result = resolve_input("Off Campus (2026) Season 1 Episode 1 The Deal", None);
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
}

#[test]
fn verbose_season_n_episode_m_with_trailing_punctuation_still_extracts_episode() {
    // Regression: filenames like "Season 1 Episode 1- The Deal - PrimeWire.mp4"
    // leave a trailing dash on the episode-number token. The episode integer
    // must still be parsed instead of falling through to nil and crashing
    // downstream import code.
    let result = resolve_input(
        "Off Campus (2026) Season 1 Episode 1- The Deal - PrimeWire",
        None,
    );
    assert_eq!(result.season, Some(1));
    assert_eq!(result.episodes, Some(vec![1]));
}

#[test]
fn movie_title_2024_2160p_bluray_x265_produces_movie_year_quality() {
    let result = resolve_input("Movie.Title.2024.2160p.BluRay.x265", None);

    assert_eq!(result.r#type, MediaType::Movie);
    assert_eq!(result.year, Some(2024));
    assert_eq!(result.title.as_deref(), Some("Movie Title"));
    assert_eq!(result.season, None);
    assert_eq!(result.episodes, None);

    assert!(
        result
            .quality_tokens
            .iter()
            .any(|e| e.label == Label::Resolution && e.value == "2160p")
    );
    assert!(
        result
            .quality_tokens
            .iter()
            .any(|e| e.label == Label::Source && e.value == "BluRay")
    );
    assert!(
        result
            .quality_tokens
            .iter()
            .any(|e| e.label == Label::Codec && e.value == "x265")
    );
}

#[test]
fn no_anchors_at_all_is_unknown() {
    let result = resolve_input("Random.Release.Name", None);
    assert_eq!(result.r#type, MediaType::Unknown);
}

#[test]
fn black_phone_2_title_includes_number_and_source_is_web_dl() {
    let result = resolve_input("Black.Phone.2.2025.1080p.WEB-DL.x265", None);

    assert_eq!(result.title.as_deref(), Some("Black Phone 2"));
    assert_eq!(result.year, Some(2025));

    assert!(
        result
            .quality_tokens
            .iter()
            .any(|e| e.label == Label::Source && e.value == "WEB")
    );
}

#[test]
fn madame_web_web_stays_in_title_not_classified_as_source() {
    let result = resolve_input("Madame.Web.2024.1080p", None);

    assert_eq!(result.title.as_deref(), Some("Madame Web"));
    assert_eq!(result.year, Some(2024));
    assert!(
        !result
            .quality_tokens
            .iter()
            .any(|e| e.label == Label::Source)
    );
}

#[test]
fn bound_target_locks_type_title_year_and_parses_season_episodes() {
    let ctx = target(MediaType::TvShow, "Frieren", Some(2023), &[1, 2]);
    let result = resolve_input("Frieren.S02E04.1080p.x265", Some(&ctx));

    assert_eq!(result.r#type, MediaType::TvShow);
    assert_eq!(result.title.as_deref(), Some("Frieren"));
    assert_eq!(result.year, Some(2023));
    assert_eq!(result.season, Some(2));
    assert_eq!(result.episodes, Some(vec![4]));
    let binding = result
        .binding_confidence
        .expect("binding_confidence present");
    assert!(binding >= 0.5);
}

#[test]
fn season_out_of_range_with_bound_target_adds_engine_flag_and_lowers_season_confidence() {
    let ctx = target(MediaType::TvShow, "Frieren", Some(2023), &[1, 2]);
    let result = resolve_input("Frieren.S03E01.1080p", Some(&ctx));

    assert_eq!(result.season, Some(3));
    assert!(
        result
            .engine_flags
            .as_ref()
            .is_some_and(|flags| flags.season_out_of_range)
    );
    assert!(confidence(&result, "season") <= config::suggest_threshold());
}

#[test]
fn bound_title_disagreement_flags_binding_suspect() {
    let ctx = target(MediaType::TvShow, "Severance", Some(2022), &[1]);
    let result = resolve_input("Random.Other.Show.S01E01.1080p", Some(&ctx));

    assert_eq!(result.title.as_deref(), Some("Severance"));
    let binding = result
        .binding_confidence
        .expect("binding_confidence present");
    assert!(binding < 0.5);
    let flags = result.engine_flags.expect("engine flags present");
    assert!(flags.binding_suspect);
    assert!(flags.parsed_title_unbound.is_some());
}

#[test]
fn binding_confidence_preserves_title_diagnostic_when_binding_is_wrong() {
    let ctx = target(MediaType::TvShow, "Severance", Some(2022), &[1]);
    let result = resolve_input("Random.Other.Show.S01E01.1080p", Some(&ctx));

    // field_confidence.title is NOT clamped to 1.0 — it's the parser's
    // actual confidence in the title from the tokens.
    assert_ne!(result.field_confidence.get("title").copied(), Some(1.0));
}

#[test]
fn target_with_no_year_leaves_year_none_if_input_has_none() {
    let ctx = target(MediaType::Movie, "Sample Movie", None, &[]);
    let result = resolve_input("Sample.Movie.1080p", Some(&ctx));

    assert_eq!(result.title.as_deref(), Some("Sample Movie"));
    assert_eq!(result.year, None);
}

#[test]
fn target_year_overrides_parsed_year() {
    let ctx = target(MediaType::Movie, "Sample Movie", Some(2024), &[]);
    let result = resolve_input("Sample.Movie.1999.1080p", Some(&ctx));

    assert_eq!(result.year, Some(2024));
    assert_eq!(confidence(&result, "year"), 1.0);
}

#[test]
fn two_year_like_tokens_highest_confidence_wins() {
    // Both 2001 and 2024 look like years. The classifier only marks the
    // first match as :year (per Tokenizer.anchor_positions); but if both
    // had year candidates the highest confidence would win.
    let result = resolve_input("Movie.2001.2024.1080p", None);
    assert!(matches!(result.year, Some(2001 | 2024)));
}

#[test]
fn field_confidence_is_always_a_map_possibly_empty() {
    let result = resolve_input("Show.Name.S01E01.1080p.x264", None);
    // BTreeMap is always a map; the Elixir assertion is `is_map(...)`.
    let _ = &result.field_confidence;
    assert!(result.field_confidence.contains_key("title"));
}

#[test]
fn unset_fields_do_not_appear_in_field_confidence() {
    let result = resolve_input("Random.Words", None);
    assert!(!result.field_confidence.contains_key("year"));
    assert!(!result.field_confidence.contains_key("season"));
}

#[test]
fn spanish_vocab_token_is_classified_as_language() {
    let result = resolve_input("Movie.Title.2024.SPANISH.1080p.x265", None);

    // We don't require language to surface as a top-level field unless
    // the vocab classifies it; the test asserts the resolver doesn't
    // crash and emits the canonical when it does.
    if let Some(language) = &result.language {
        assert!(!language.is_empty());
        assert!(result.field_confidence.contains_key("language"));
    }
}

#[test]
fn a_language_word_followed_by_a_title_word_stays_in_the_title() {
    let result = resolve_input("The.Italian.Harbor.2031.1080p.WEB-DL.x264", None);

    assert_eq!(result.title.as_deref(), Some("The Italian Harbor"));
    assert_eq!(result.language, None);
}

#[test]
fn a_leading_language_word_followed_by_a_title_word_stays_in_the_title() {
    let result = resolve_input("French.Harbor.2031.1080p.WEB-DL.x264", None);

    assert_eq!(result.title.as_deref(), Some("French Harbor"));
    assert_eq!(result.language, None);
}

#[test]
fn a_tv_title_starting_with_multi_keeps_it() {
    let result = resolve_input("Multi.Season.Show.S01.COMPLETE.1080p.WEB-DL.x264", None);

    assert_eq!(result.title.as_deref(), Some("Multi Season Show"));
    assert_eq!(result.season, Some(1));
    assert_eq!(result.language, None);
}

#[test]
fn an_audio_word_inside_the_title_stays_a_tag_but_is_not_reported_as_a_track() {
    let result = resolve_input("Quiet.Opus.Harbor.2031.1080p.WEB-DL.x264", None);

    assert_eq!(result.title.as_deref(), Some("Quiet Harbor"));
    assert!(
        !result
            .quality_tokens
            .iter()
            .any(|e| e.label == Label::Audio)
    );
}

#[test]
fn a_vocab_word_that_ends_the_title_zone_stays_a_tag_even_before_a_year() {
    assert_eq!(
        resolve_input("Quiet.Opus.2031.1080p.WEB-DL.x264", None)
            .title
            .as_deref(),
        Some("Quiet")
    );

    let result = resolve_input("Der.Film.Lantern.German.2031.PAL.DVDR", None);
    assert_eq!(result.title.as_deref(), Some("Der Film Lantern"));
    assert_eq!(result.language.as_deref(), Some("German"));
}

#[test]
fn a_quality_word_next_to_a_title_word_does_not_leak_release_noise_into_the_title() {
    let result = resolve_input("Series.10910.hdtv-lol", None);

    assert!(!result.title.as_deref().unwrap_or("").contains("Hdtv"));
}

#[test]
fn a_title_zone_word_does_not_displace_a_metadata_zone_tag_of_its_label() {
    let result = resolve_input("The.Italian.Harbor.2031.FRENCH.1080p.WEB-DL.x264", None);

    assert_eq!(result.title.as_deref(), Some("The Italian Harbor"));
    assert_eq!(result.language.as_deref(), Some("French"));
}

#[test]
fn a_tag_at_the_end_of_the_title_zone_stays_a_tag() {
    let result = resolve_input("Show.Name.S01.FRENCH.1080p.WEB-DL.x264", None);

    assert_eq!(result.title.as_deref(), Some("Show Name"));
    assert_eq!(result.language.as_deref(), Some("French"));
}

#[test]
fn a_tag_after_the_year_stays_a_tag() {
    let result = resolve_input("Movie.Name.2031.GERMAN.1080p.WEB-DL.x264", None);

    assert_eq!(result.title.as_deref(), Some("Movie Name"));
    assert_eq!(result.language.as_deref(), Some("German"));
}

#[test]
fn a_run_of_tags_stays_tags_even_when_a_stray_word_follows_it() {
    let result = resolve_input("Movie.Name.MULTi.BluRay.x264.GRP", None);

    assert!(!result.title.as_deref().unwrap_or("").contains("Multi"));
    assert!(!result.title.as_deref().unwrap_or("").contains("BluRay"));
    assert_eq!(result.language.as_deref(), Some("Multi"));
}

#[test]
fn a_single_vocab_word_that_is_the_whole_title_is_the_title() {
    let result = resolve_input("French.2031.1080p.WEB-DL.x264", None);

    assert_eq!(result.title.as_deref(), Some("French"));
    assert_eq!(result.language, None);
}

#[test]
fn a_lone_vocab_word_with_no_anchor_is_not_reclaimed() {
    let result = resolve_input("FRENCH", None);

    assert_eq!(result.title, None);
    assert_eq!(result.language.as_deref(), Some("French"));
}

#[test]
fn empty_token_list_returns_unknown_without_crashing() {
    let result = resolve(&[], None);
    assert_eq!(result.r#type, MediaType::Unknown);
    assert_eq!(result.title, None);
    assert_eq!(result.year, None);
    assert_eq!(result.season, None);
    assert_eq!(result.episodes, None);

    // BTreeMap is always a map; the Elixir assertion is `is_map(...)`.
    let _ = &result.field_confidence;
}
