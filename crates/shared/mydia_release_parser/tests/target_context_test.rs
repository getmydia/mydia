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
//! Port of the portable parts of
//! `test/mydia/library/release_parser/target_context_test.exs`.
//!
//! The Elixir suite builds `%Mydia.Media.MediaItem{}` / `%Episode{}` /
//! `%MediaMetadata{}` Ecto structs and calls `TargetContext.from_media_item/1`.
//! This crate has no DB/media feature dependencies, so the `from_media_item`
//! tests are adapted here to the contract's pure constructors:
//!   - `TargetContext::new(media_type, title)` + public field assignment,
//!   - `TargetContext::alt_titles(title, original_title, metadata_alt_titles)`.
//!
//! The `known_seasons` dedupe/sort normalization lived in `from_media_item`'s
//! `extract_known_seasons/1`; there is no episodes normalization helper in the
//! contract API, so the caller-supplied sorted/deduped construction is checked
//! instead. The two `from_media_item` error cases (unpreloaded `:episodes`,
//! unknown `media_item.type`) are omitted — they are Ecto-specific.

use mydia_release_parser::MediaType;
use mydia_release_parser::target_context::{ExternalIds, TargetContext};

#[test]
fn new_builds_a_context_with_empty_defaults() {
    let ctx = TargetContext::new(MediaType::TvShow, "Frieren");

    assert_eq!(ctx.media_type, MediaType::TvShow);
    assert_eq!(ctx.title, "Frieren");
    assert_eq!(ctx.year, None);
    assert!(ctx.alt_titles.is_empty());
    assert!(ctx.known_seasons.is_empty());
    assert_eq!(ctx.external_ids, ExternalIds::default());
}

#[test]
fn fully_populated_tv_show_context_preserves_fields() {
    // Equivalent of the Elixir `from_media_item` case for a fully-preloaded
    // tv_show MediaItem: type/title/year/known seasons/alt titles/external ids.
    let ctx = TargetContext {
        media_type: MediaType::TvShow,
        title: "Frieren".to_string(),
        year: Some(2023),
        alt_titles: vec!["葬送のフリーレン".to_string()],
        known_seasons: vec![1, 2],
        external_ids: ExternalIds {
            tmdb: Some(209_867),
            tvdb: Some(424_285),
            imdb: Some("tt22248376".to_string()),
        },
    };

    assert_eq!(ctx.media_type, MediaType::TvShow);
    assert_eq!(ctx.title, "Frieren");
    assert_eq!(ctx.year, Some(2023));
    assert_eq!(ctx.known_seasons, vec![1, 2]);
    assert!(ctx.alt_titles.contains(&"葬送のフリーレン".to_string()));
    assert_eq!(
        ctx.external_ids,
        ExternalIds {
            tmdb: Some(209_867),
            tvdb: Some(424_285),
            imdb: Some("tt22248376".to_string()),
        }
    );
}

#[test]
fn movie_type_maps_correctly() {
    let mut ctx = TargetContext::new(MediaType::Movie, "Dune Part Two");
    ctx.year = Some(2024);

    assert_eq!(ctx.media_type, MediaType::Movie);
    assert_eq!(ctx.year, Some(2024));
    assert!(ctx.known_seasons.is_empty());
}

#[test]
fn known_seasons_are_stored_sorted_and_deduplicated_by_the_caller() {
    // Episodes [3, 1, 2, 1, 3, 2] -> [1, 2, 3] in Elixir's from_media_item.
    // There is no episodes helper in the contract API; verify the context
    // carries the normalized season list as supplied.
    let mut ctx = TargetContext::new(MediaType::TvShow, "X");
    ctx.known_seasons = vec![1, 2, 3];

    assert_eq!(ctx.known_seasons, vec![1, 2, 3]);
}

#[test]
fn alt_titles_exclude_the_primary_title_and_duplicates() {
    let alt_titles = TargetContext::alt_titles(
        "Frieren",
        Some("Frieren"),
        &[
            "Frieren".to_string(),
            "葬送のフリーレン".to_string(),
            "Sousou no Frieren".to_string(),
        ],
    );

    assert!(!alt_titles.contains(&"Frieren".to_string()));
    assert!(alt_titles.contains(&"葬送のフリーレン".to_string()));
    assert!(alt_titles.contains(&"Sousou no Frieren".to_string()));
}

#[test]
fn tolerates_no_metadata_original_title_year_and_external_ids() {
    let ctx = TargetContext::new(MediaType::TvShow, "Show");

    assert_eq!(ctx.title, "Show");
    assert_eq!(ctx.year, None);
    assert!(ctx.alt_titles.is_empty());
    assert_eq!(
        ctx.external_ids,
        ExternalIds {
            tmdb: None,
            tvdb: None,
            imdb: None,
        }
    );
}

#[test]
fn title_defaults_to_empty_string_when_given_empty() {
    let ctx = TargetContext::new(MediaType::Movie, "");

    assert_eq!(ctx.title, "");
}

#[test]
fn alt_titles_returns_original_and_stored_alternatives_never_the_title_itself() {
    let alt_titles = TargetContext::alt_titles(
        "The Lantern and Ash",
        Some("La Lanterne et la Cendre"),
        &[
            "Starfall: The Lantern and Ash".to_string(),
            "The Lantern and Ash".to_string(),
        ],
    );

    assert_eq!(
        alt_titles,
        vec![
            "La Lanterne et la Cendre".to_string(),
            "Starfall: The Lantern and Ash".to_string(),
        ]
    );
}

#[test]
fn alt_titles_needs_no_preloads() {
    assert!(TargetContext::alt_titles("Glass Harbor", None, &[]).is_empty());
}
