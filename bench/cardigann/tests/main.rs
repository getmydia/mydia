//! The tests of the benchmark, on invented releases and local servers.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::float_cmp,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

mod common;

#[path = "cli.rs"]
mod cli;
#[path = "corpus.rs"]
mod corpus;
#[path = "engines.rs"]
mod engines;
#[path = "matcher.rs"]
mod matcher;
#[path = "metrics.rs"]
mod metrics;
#[path = "oracle.rs"]
mod oracle;
#[path = "redact.rs"]
mod redact;
#[path = "release.rs"]
mod release;
#[path = "report.rs"]
mod report;
#[path = "runner.rs"]
mod runner;
#[path = "support.rs"]
mod support;
