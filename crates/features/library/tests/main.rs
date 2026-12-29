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
mod common;

#[path = "add_defaults.rs"]
mod add_defaults;

#[path = "analysis_jobs.rs"]
mod analysis_jobs;

#[path = "age_column.rs"]
mod age_column;

#[path = "auto_search.rs"]
mod auto_search;

#[path = "calendar.rs"]
mod calendar;

#[path = "candidate_ids.rs"]
mod candidate_ids;

#[path = "database_health_check.rs"]
mod database_health_check;

#[path = "delete.rs"]
mod delete;

#[path = "detail.rs"]
mod detail;

#[path = "duplicates.rs"]
mod duplicates;

#[path = "entities.rs"]
mod entities;

#[path = "episode_titles.rs"]
mod episode_titles;

#[path = "export_and_posters.rs"]
mod export_and_posters;

#[path = "find_file.rs"]
mod find_file;

#[path = "fix_match.rs"]
mod fix_match;

#[path = "graphql_browse.rs"]
mod graphql_browse;

#[path = "graphql_discovery.rs"]
mod graphql_discovery;

#[path = "graphql_lists.rs"]
mod graphql_lists;

#[path = "health_hooks.rs"]
mod health_hooks;

#[path = "home.rs"]
mod home;

#[path = "imports.rs"]
mod imports;

#[path = "item_actions.rs"]
mod item_actions;
#[path = "item_settings.rs"]
mod item_settings;

#[path = "library.rs"]
mod library;

#[path = "listing.rs"]
mod listing;

#[path = "maintenance.rs"]
mod maintenance;

#[path = "media_import.rs"]
mod media_import;

#[path = "media_match.rs"]
mod media_match;

#[path = "media_rematch.rs"]
mod media_rematch;

#[path = "metrics.rs"]
mod metrics;

#[path = "repair_jobs.rs"]
mod repair_jobs;

#[path = "rescan.rs"]
mod rescan;
#[path = "scan.rs"]
mod scan;

#[path = "segments_detection.rs"]
mod segments_detection;

#[path = "storage.rs"]
mod storage;

#[path = "trash.rs"]
mod trash;

#[path = "trickplay.rs"]
mod trickplay;

#[path = "upgrades.rs"]
mod upgrades;
