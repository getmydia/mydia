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

#[path = "activity.rs"]
mod activity;

#[path = "adapters.rs"]
mod adapters;

#[path = "built_in_config.rs"]
mod built_in_config;

#[path = "built_in_engine.rs"]
mod built_in_engine;

#[path = "built_in_manager.rs"]
mod built_in_manager;

#[path = "built_in_policies.rs"]
mod built_in_policies;

#[path = "client_removal.rs"]
mod client_removal;

#[path = "debrid.rs"]
mod debrid;

#[path = "entities.rs"]
mod entities;

#[path = "external_torrents.rs"]
mod external_torrents;

#[path = "grab.rs"]
mod grab;

#[path = "grab_counts.rs"]
mod grab_counts;

#[path = "grab_recency.rs"]
mod grab_recency;

#[path = "health.rs"]
mod health;

#[path = "history.rs"]
mod history;

#[path = "import_jobs.rs"]
mod import_jobs;

#[path = "importer.rs"]
mod importer;

#[path = "manual.rs"]
mod manual;

#[path = "metrics.rs"]
mod metrics;

#[path = "monitor.rs"]
mod monitor;

#[path = "queue.rs"]
mod queue;

#[path = "rematch.rs"]
mod rematch;

#[path = "service.rs"]
mod service;

#[path = "torrent_fetch.rs"]
mod torrent_fetch;

#[path = "torrent_removal.rs"]
mod torrent_removal;

#[path = "untracked.rs"]
mod untracked;

#[path = "upgrades.rs"]
mod upgrades;

#[path = "settled_releases.rs"]
mod settled_releases;
