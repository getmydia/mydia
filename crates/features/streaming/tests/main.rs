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
mod support;

#[path = "candidates.rs"]
mod candidates;

#[path = "dashboard.rs"]
mod dashboard;

#[path = "direct.rs"]
mod direct;

#[path = "downloads.rs"]
mod downloads;

#[path = "entities.rs"]
mod entities;

#[path = "graphql_playback.rs"]
mod graphql_playback;

#[path = "hls_args.rs"]
mod hls_args;

#[path = "hls_session.rs"]
mod hls_session;

#[path = "hwaccel.rs"]
mod hwaccel;

#[path = "playback.rs"]
mod playback;

#[path = "player_web.rs"]
mod player_web;

#[path = "remux.rs"]
mod remux;

#[path = "thumbnail_generation.rs"]
mod thumbnail_generation;
