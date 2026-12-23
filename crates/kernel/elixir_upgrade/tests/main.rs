//! This crate's integration tests, built as one test binary (`integration`).
//! A new test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.

#[path = "comparison.rs"]
mod comparison;

#[path = "engine.rs"]
mod engine;

#[path = "rebuild.rs"]
mod rebuild;

#[path = "releases.rs"]
mod releases;

// Not in `support`, which the `dump` example shares and must use whole.
#[path = "support/compare.rs"]
mod compare;
#[path = "support/fixtures.rs"]
mod fixtures;
mod support;
