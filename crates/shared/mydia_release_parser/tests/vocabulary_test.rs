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
//! Port of `test/mydia/library/release_parser/vocabulary_test.exs`.
//!
//! The Elixir `source_files/0` test asserts the eight `priv/release_parser/*.exs`
//! basenames and that they exist on disk. In the Rust crate the vocabulary is
//! embedded data owned by the parser agent, so the on-disk existence check is
//! replaced with a check against `source_files()`'s returned names (which may
//! be bare basenames or paths — we match on suffix).

use mydia_release_parser::candidate::Label;
use mydia_release_parser::vocabulary::{all, lookup, source_files};
use std::collections::HashSet;

#[test]
fn loads_entries_from_every_vocabulary_file() {
    let entries = all();
    let labels: HashSet<Label> = entries.iter().map(|e| e.label).collect();

    assert!(labels.contains(&Label::Codec));
    assert!(labels.contains(&Label::Source));
    assert!(labels.contains(&Label::Hdr));
    assert!(labels.contains(&Label::Audio));
    assert!(labels.contains(&Label::Language));
    assert!(labels.contains(&Label::StreamingService));
    assert!(labels.contains(&Label::ReleaseGroup));
}

#[test]
fn every_entry_is_a_vocabulary_entry() {
    // Rust is statically typed: `all()` returns `&[VocabularyEntry]`, so this
    // corresponds to Elixir's `Enum.all?(all(), &match?(%VocabularyEntry{}, &1))`.
    assert!(
        all()
            .iter()
            .all(|e| !e.canonical.is_empty() || !e.aliases.is_empty())
    );
}

#[test]
fn every_entry_has_at_least_one_alias_and_a_non_empty_canonical() {
    for entry in all() {
        assert!(!entry.aliases.is_empty(), "entry {entry:?} has no aliases");
        assert!(
            !entry.canonical.is_empty(),
            "entry {entry:?} has empty canonical"
        );
    }
}

#[test]
fn h264_and_avc_map_to_h_264_x264_stays_the_encoder_label() {
    for value in ["h264", "AVC"] {
        let entries = lookup(value);
        assert_eq!(entries.len(), 1, "lookup({value:?})");
        let entry = entries[0];
        assert_eq!(entry.canonical, "H.264");
        assert_eq!(entry.label, Label::Codec);
    }

    let entries = lookup("x264");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].canonical, "x264");
    assert_eq!(entries[0].label, Label::Codec);
}

#[test]
fn h265_and_hevc_map_to_h_265_x265_stays_the_encoder_label() {
    for value in ["h265", "HEVC"] {
        let entries = lookup(value);
        assert_eq!(entries.len(), 1, "lookup({value:?})");
        let entry = entries[0];
        assert_eq!(entry.canonical, "H.265");
        assert_eq!(entry.label, Label::Codec);
    }

    let entries = lookup("x265");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].canonical, "x265");
    assert_eq!(entries[0].label, Label::Codec);
}

#[test]
fn bluray_bluray_bluray_all_match_the_same_source_entry() {
    let results: Vec<&str> = ["BluRay", "BLURAY", "bluray", "BlUrAy"]
        .into_iter()
        .map(|value| {
            let entries = lookup(value);
            assert_eq!(entries.len(), 1, "lookup({value:?})");
            entries[0].canonical.as_str()
        })
        .collect();

    assert_eq!(results, vec!["BluRay", "BluRay", "BluRay", "BluRay"]);
}

#[test]
fn x265_x265_xhevc_variants_all_match() {
    for (value, canonical) in [
        ("x265", "x265"),
        ("X265", "x265"),
        ("HEVC", "H.265"),
        ("hevc", "H.265"),
    ] {
        let entries = lookup(value);
        assert_eq!(entries.len(), 1, "lookup({value:?})");
        assert_eq!(entries[0].canonical, canonical, "lookup({value:?})");
    }
}

#[test]
fn web_carries_a_large_negative_title_zone_bonus_madame_web_carve_out() {
    let entries = lookup("WEB");
    assert_eq!(entries.len(), 1);
    let entry = entries[0];
    assert_eq!(entry.label, Label::Source);
    assert!(entry.title_zone_bonus <= -0.5);
    assert!(entry.metadata_zone_bonus >= 0.0);
}

#[test]
fn ma_streaming_service_carries_a_strong_title_zone_penalty() {
    let entries = lookup("MA");
    assert_eq!(entries.len(), 1);
    let entry = entries[0];
    assert_eq!(entry.label, Label::StreamingService);
    assert!(entry.title_zone_bonus <= -0.5);
}

#[test]
fn lookup_returns_an_empty_list_for_an_unknown_token() {
    assert!(lookup("CompletelyMadeUpThing").is_empty());
    assert!(lookup("Frieren").is_empty());
}

#[test]
fn source_files_registers_every_vocabulary_file() {
    let files = source_files();

    for expected in [
        "codecs.exs",
        "sources.exs",
        "hdr.exs",
        "audio.exs",
        "languages.exs",
        "streaming_services.exs",
        "release_groups.exs",
        "revisions.exs",
    ] {
        assert!(
            files.iter().any(|f| f.ends_with(expected)),
            "expected {expected} to be registered in {files:?}"
        );
    }

    assert_eq!(
        files.len(),
        8,
        "expected the eight embedded vocabulary files"
    );
}
