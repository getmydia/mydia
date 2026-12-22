//! This crate's integration tests, built as one test binary (`integration`)
//! instead of one binary per file, which kept a full copy of the linked
//! dependencies per file on disk.
//!
//! Every `tests/*.rs` file is a module here, loaded with `#[path]` so its
//! `include_str!` paths stay relative to `tests/`. Shared helpers (`common`,
//! `support`) are declared once below and used as `use crate::common;`. A new
//! test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.

#[path = "entities.rs"]
mod entities;

#[path = "frame_token.rs"]
mod frame_token;

#[path = "hooks.rs"]
mod hooks;

#[path = "jobs.rs"]
mod jobs;

#[path = "net_gate.rs"]
mod net_gate;

#[path = "platform.rs"]
mod platform;

#[path = "renamed.rs"]
mod renamed;

#[path = "wasm_runtime.rs"]
mod wasm_runtime;
