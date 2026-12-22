//! This crate's integration tests, built as one test binary (`integration`)
//! instead of one binary per file, which kept a full copy of the linked
//! dependencies per file on disk.
//!
//! Every `tests/*.rs` file is a module here, loaded with `#[path]` so its
//! `include_str!` paths stay relative to `tests/`. Shared helpers (`common`,
//! `support`) are declared once below and used as `use crate::common;`. A new
//! test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.

#[path = "classifier_test.rs"]
mod classifier_test;

#[path = "config_test.rs"]
mod config_test;

#[path = "corpus_test.rs"]
mod corpus_test;

#[path = "downloads_corpus_test.rs"]
mod downloads_corpus_test;

#[path = "episode_title_test.rs"]
mod episode_title_test;

#[path = "parity_test.rs"]
mod parity_test;

#[path = "port_test.rs"]
mod port_test;

#[path = "quality_audio_test.rs"]
mod quality_audio_test;

#[path = "quality_canonical_test.rs"]
mod quality_canonical_test;

#[path = "quality_codec_test.rs"]
mod quality_codec_test;

#[path = "quality_extractor_test.rs"]
mod quality_extractor_test;

#[path = "quality_hdr_test.rs"]
mod quality_hdr_test;

#[path = "quality_resolution_test.rs"]
mod quality_resolution_test;

#[path = "quality_source_test.rs"]
mod quality_source_test;

#[path = "release_parser_test.rs"]
mod release_parser_test;

#[path = "resolver_test.rs"]
mod resolver_test;

#[path = "target_context_test.rs"]
mod target_context_test;

#[path = "title_assembler_test.rs"]
mod title_assembler_test;

#[path = "tokenizer_test.rs"]
mod tokenizer_test;

#[path = "vocabulary_test.rs"]
mod vocabulary_test;
