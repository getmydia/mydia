//! This crate's integration tests, built as one test binary (`integration`)
//! instead of one binary per file, which kept a full copy of the linked
//! dependencies per file on disk.
//!
//! Every `tests/*.rs` file is a module here, loaded with `#[path]` so its
//! `include_str!` paths stay relative to `tests/`. Shared helpers (`common`,
//! `support`) are declared once below and used as `use crate::common;`. A new
//! test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.

/// Held by every test that sets the VPN's state, which the whole process
/// shares: `cargo test` runs the tests of a binary side by side.
pub struct VpnState {
    _alone: tokio::sync::MutexGuard<'static, ()>,
}

impl VpnState {
    /// The VPN as it is before it starts.
    pub async fn down() -> Self {
        static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let alone = ALONE.lock().await;
        mydia_net::vpn::reset();
        Self { _alone: alone }
    }
}

impl Drop for VpnState {
    fn drop(&mut self) {
        mydia_net::vpn::reset();
    }
}

#[path = "client.rs"]
mod client;

#[path = "download.rs"]
mod download;

#[path = "gate.rs"]
mod gate;

#[path = "tunnel_dns.rs"]
mod tunnel_dns;
