//! This crate's integration tests, built as one test binary (`integration`)
//! instead of one binary per file, which kept a full copy of the linked
//! dependencies per file on disk.
//!
//! Every `tests/*.rs` file is a module here, loaded with `#[path]` so its
//! `include_str!` paths stay relative to `tests/`. Shared helpers (`common`,
//! `support`) are declared once below and used as `use crate::common;`. A new
//! test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.

// Helpers shared by the test files, compiled once.
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]
mod common;

#[path = "api.rs"]
mod api;

#[path = "entities.rs"]
mod entities;

#[path = "ignores.rs"]
mod ignores;

#[path = "jobs.rs"]
mod jobs;

#[path = "matcher.rs"]
mod matcher;

#[path = "nfo.rs"]
mod nfo;

#[path = "relay.rs"]
mod relay;

#[path = "remote_filter.rs"]
mod remote_filter;
