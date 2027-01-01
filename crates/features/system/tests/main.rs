//! This crate's integration tests, built as one test binary (`integration`)
//! instead of one binary per file, which kept a full copy of the linked
//! dependencies per file on disk.
//!
//! Every `tests/*.rs` file is a module here, loaded with `#[path]` so its
//! `include_str!` paths stay relative to `tests/`. Shared helpers (`common`,
//! `support`) are declared once below and used as `use crate::common;`. A new
//! test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.

#[path = "activity.rs"]
mod activity;

#[path = "browser.rs"]
mod browser;

#[path = "changelog.rs"]
mod changelog;

#[path = "crash_reporter.rs"]
mod crash_reporter;

#[path = "entities.rs"]
mod entities;

#[path = "errors.rs"]
mod errors;

#[path = "feedback.rs"]
mod feedback;

#[path = "graphql.rs"]
mod graphql;

#[path = "health_alerts.rs"]
mod health_alerts;

#[path = "jobs.rs"]
mod jobs;

#[path = "jobs_admin.rs"]
mod jobs_admin;

#[path = "metrics.rs"]
mod metrics;

#[path = "resource_decisions.rs"]
mod resource_decisions;

// The fake releases hold shell scripts.
#[cfg(unix)]
#[path = "self_update.rs"]
mod self_update;

#[path = "stats.rs"]
mod stats;

#[path = "status.rs"]
mod status;

#[path = "tools.rs"]
mod tools;
