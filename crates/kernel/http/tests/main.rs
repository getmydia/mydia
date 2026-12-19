//! This crate's integration tests, built as one test binary (`integration`)
//! instead of one binary per file, which kept a full copy of the linked
//! dependencies per file on disk.
//!
//! Every `tests/*.rs` file is a module here, loaded with `#[path]` so its
//! `include_str!` paths stay relative to `tests/`. Shared helpers (`common`,
//! `support`) are declared once below and used as `use crate::common;`. A new
//! test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.

#[path = "auth.rs"]
mod auth;

#[path = "media_auth.rs"]
mod media_auth;

#[path = "router.rs"]
mod router;

#[path = "services.rs"]
mod services;

#[path = "sse.rs"]
mod sse;
