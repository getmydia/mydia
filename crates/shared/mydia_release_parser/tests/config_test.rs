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
//! Port of `test/mydia/library/release_parser/config_test.exs`.
//!
//! The Elixir Config reads `Application.get_env(:mydia, :release_parser)`.
//! The Rust crate exposes fixed thresholds (`config::commit_threshold()` /
//! `config::suggest_threshold()`), so only the default assertions port.
//! The Elixir env-override cases (3 tests, out of 5) are not applicable and
//! are intentionally omitted:
//!   - commit_threshold reads from :mydia, :release_parser, :commit_threshold
//!   - commit_threshold falls back to default when the key is missing in config
//!   - suggest_threshold reads from :mydia, :release_parser, :suggest_threshold

use mydia_release_parser::config;

#[test]
fn commit_threshold_defaults_to_0_75() {
    assert_eq!(config::commit_threshold(), 0.75);
}

#[test]
fn suggest_threshold_defaults_to_0_50() {
    assert_eq!(config::suggest_threshold(), 0.50);
}
