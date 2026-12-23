//! This crate's integration tests, built as one test binary (`integration`).
//! A new test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.

#[path = "engine.rs"]
mod engine;

#[path = "rebuild.rs"]
mod rebuild;

mod support;
