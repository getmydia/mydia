//! The tests of the benchmark, on invented releases and local servers.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::float_cmp,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

#[path = "matcher.rs"]
mod matcher;
#[path = "metrics.rs"]
mod metrics;
#[path = "release.rs"]
mod release;
