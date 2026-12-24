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
mod common;

#[path = "api.rs"]
mod api;

#[path = "delivery.rs"]
mod delivery;

#[path = "entities.rs"]
mod entities;

#[path = "fill.rs"]
mod fill;

#[path = "format.rs"]
mod format;

#[path = "graphql.rs"]
mod graphql;

#[path = "image_track.rs"]
mod image_track;

#[path = "jobs.rs"]
mod jobs;

#[path = "manage_api.rs"]
mod manage_api;

#[path = "providers_api.rs"]
mod providers_api;

#[path = "search.rs"]
mod search;

#[path = "sidecars.rs"]
mod sidecars;

#[path = "subtitle_hash.rs"]
mod subtitle_hash;

#[path = "window.rs"]
mod window;
