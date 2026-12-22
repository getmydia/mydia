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
    clippy::expect_used,
    reason = "test helpers: a setup failure must fail the test"
)]
mod common;

/// Finds the compiled Cardigann engine, as its own crate's tests do.
#[allow(dead_code, reason = "its pin helpers are for the engine crate's tests")]
#[path = "../../../shared/cardigann_engine/tests/support/mod.rs"]
mod cardigann_guest;

#[path = "adapters.rs"]
mod adapters;

#[path = "cardigann_auth.rs"]
mod cardigann_auth;

#[path = "cardigann_definitions.rs"]
mod cardigann_definitions;

#[path = "cardigann_engine.rs"]
mod cardigann_engine;

#[path = "cardigann_engine_api.rs"]
mod cardigann_engine_api;

#[path = "configs.rs"]
mod configs;

#[path = "date_filters.rs"]
mod date_filters;

#[path = "definitions.rs"]
mod definitions;

#[path = "download.rs"]
mod download;

#[path = "entities.rs"]
mod entities;

#[path = "health.rs"]
mod health;

#[path = "jobs.rs"]
mod jobs;

#[path = "manual.rs"]
mod manual;

#[path = "prowlarr_adapter.rs"]
mod prowlarr_adapter;

#[path = "prowlarr_delivery.rs"]
mod prowlarr_delivery;

#[path = "prowlarr_host.rs"]
mod prowlarr_host;

#[path = "prowlarr_journeys.rs"]
mod prowlarr_journeys;

#[path = "result.rs"]
mod result;

#[path = "selection.rs"]
mod selection;

#[path = "template.rs"]
mod template;

#[path = "upgrades.rs"]
mod upgrades;
