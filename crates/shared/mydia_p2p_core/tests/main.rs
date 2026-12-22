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
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]
mod support;

#[path = "dial_concurrency.rs"]
mod dial_concurrency;

#[path = "dial_merge.rs"]
mod dial_merge;

#[path = "hls_stream_cancel.rs"]
mod hls_stream_cancel;

#[path = "hls_stream_isolation.rs"]
mod hls_stream_isolation;

#[path = "hls_stream_truncated.rs"]
mod hls_stream_truncated;

#[path = "host_loopback.rs"]
mod host_loopback;

#[path = "host_shutdown.rs"]
mod host_shutdown;

#[path = "on_demand_dial.rs"]
mod on_demand_dial;

#[path = "read_media_refused.rs"]
mod read_media_refused;

#[path = "relay_wait.rs"]
mod relay_wait;

#[path = "request_concurrency.rs"]
mod request_concurrency;

#[path = "two_node_control.rs"]
mod two_node_control;

#[path = "two_node_peer_files.rs"]
mod two_node_peer_files;

#[path = "two_node_peer_sync.rs"]
mod two_node_peer_sync;

#[path = "wire_format.rs"]
mod wire_format;
