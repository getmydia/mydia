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
#[path = "support/own_redis.rs"]
mod own_redis;
mod support;

#[path = "backup_api.rs"]
mod backup_api;

#[path = "backup_rules.rs"]
mod backup_rules;

#[path = "bandit.rs"]
mod bandit;

#[path = "cache.rs"]
mod cache;

#[path = "cache_layer.rs"]
mod cache_layer;

#[path = "compression.rs"]
mod compression;

#[path = "config.rs"]
mod config;

#[path = "crashes.rs"]
mod crashes;

#[path = "dashboard.rs"]
mod dashboard;

#[path = "db.rs"]
mod db;

#[path = "errors_dashboard.rs"]
mod errors_dashboard;

#[path = "etf.rs"]
mod etf;

#[path = "feedback.rs"]
mod feedback;

#[path = "music_openlibrary.rs"]
mod music_openlibrary;

#[path = "ops.rs"]
mod ops;

#[path = "pairing.rs"]
mod pairing;

#[path = "player_logs_ingest.rs"]
mod player_logs_ingest;

#[path = "player_logs_query.rs"]
mod player_logs_query;

#[path = "subtitles.rs"]
mod subtitles;

#[path = "tmdb.rs"]
mod tmdb;

#[path = "tvdb.rs"]
mod tvdb;

#[path = "update_check.rs"]
mod update_check;

#[path = "upstream.rs"]
mod upstream;
