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

#[path = "admin_api.rs"]
mod admin_api;

#[path = "avatar.rs"]
mod avatar;

#[path = "crypto.rs"]
mod crypto;

#[path = "entities.rs"]
mod entities;

#[path = "graphql.rs"]
mod graphql;

#[path = "guest_role.rs"]
mod guest_role;

#[path = "media_token.rs"]
mod media_token;

#[path = "oidc.rs"]
mod oidc;

#[path = "passkeys.rs"]
mod passkeys;

#[path = "session.rs"]
mod session;

#[path = "themes.rs"]
mod themes;

#[path = "two_factor.rs"]
mod two_factor;

#[path = "users.rs"]
mod users;
