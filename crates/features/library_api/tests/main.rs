//! This crate's integration tests, built as one test binary (`integration`)
//! instead of one binary per file, which kept a full copy of the linked
//! dependencies per file on disk.
//!
//! Every `tests/*.rs` file is a module here, loaded with `#[path]` so its
//! `include_str!` paths stay relative to `tests/`. Shared helpers (`common`,
//! `support`) are declared once below and used as `use crate::common;`. A new
//! test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.

#[path = "add.rs"]
mod add;

#[path = "clock.rs"]
mod clock;

#[path = "downloads.rs"]
mod downloads;

#[path = "entities.rs"]
mod entities;

#[path = "late_revisions.rs"]
mod late_revisions;

#[path = "lookup.rs"]
mod lookup;

#[path = "revisions.rs"]
mod revisions;

#[path = "sdl.rs"]
mod sdl;

#[path = "search.rs"]
mod search;

#[path = "upgrade_finalize.rs"]
mod upgrade_finalize;

#[path = "uncommitted_revisions.rs"]
mod uncommitted_revisions;
