//! This crate's integration tests, built as one test binary (`integration`)
//! instead of one binary per file, which kept a full copy of the linked
//! dependencies per file on disk.
//!
//! Every `tests/*.rs` file is a module here, loaded with `#[path]` so its
//! `include_str!` paths stay relative to `tests/`. Shared helpers (`common`,
//! `support`) are declared once below and used as `use crate::common;`. A new
//! test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.
#![recursion_limit = "256"]

// Helpers shared by the test files, compiled once.
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]
mod common;

#[path = "entities.rs"]
mod entities;

#[path = "favorites.rs"]
mod favorites;

#[path = "fields.rs"]
mod fields;

#[path = "manage.rs"]
mod manage;

#[path = "playable.rs"]
mod playable;

#[path = "presets.rs"]
mod presets;

#[path = "sections.rs"]
mod sections;

#[path = "settings.rs"]
mod settings;

#[path = "smart_rules.rs"]
mod smart_rules;

#[path = "smart_space_cleanup.rs"]
mod smart_space_cleanup;

#[path = "smart_space_evaluator.rs"]
mod smart_space_evaluator;

#[path = "smart_space_keeps.rs"]
mod smart_space_keeps;

#[path = "smart_space_overrides.rs"]
mod smart_space_overrides;

#[path = "smart_space_restore.rs"]
mod smart_space_restore;
