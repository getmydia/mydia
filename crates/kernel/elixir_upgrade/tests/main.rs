//! This crate's integration tests, built as one test binary (`integration`).
//! A new test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.

#[path = "comparison.rs"]
mod comparison;

#[path = "engine.rs"]
mod engine;

#[path = "large_library.rs"]
mod large_library;

#[path = "rebuild.rs"]
mod rebuild;

#[path = "releases.rs"]
mod releases;

#[path = "steps_captured.rs"]
mod steps_captured;

#[path = "steps_early.rs"]
mod steps_early;

#[path = "steps_late.rs"]
mod steps_late;

#[path = "steps_2026_09.rs"]
mod steps_2026_09;

#[path = "steps_2026_10.rs"]
mod steps_2026_10;

// Not in `support`, which the `dump` example shares and must use whole.
#[path = "support/compare.rs"]
mod compare;
#[path = "support/fixtures.rs"]
mod fixtures;
#[path = "support/step.rs"]
mod step;
mod support;
