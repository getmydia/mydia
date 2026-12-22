//! Gates the engine on the VPN while torrents are tunneled
//! (`Mydia.Downloads.BuiltIn.VpnGate`).
//!
//! The engine runs only while the tunnel is up with a readable address and
//! the torrent side of the leak check passed, listening on that address and
//! the forwarded port. Every other state stops it with the VPN's reason.

use std::time::Duration;

use mydia_events::vpn::VpnStatusChanged;
use mydia_vpn::status::{LeakResult, PortState, StatusSnapshot, VpnState};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;

use super::engine::{Engine, Target};
use super::status::BlockReason;

/// The status is read again this often even without an event, so a missed one
/// cannot leave the engine running on a dead tunnel.
const RECHECK: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Start(Target),
    Stop(BlockReason),
}

/// What the engine should do for a VPN status (`VpnGate.apply_status/2`).
/// Only an exact [`LeakResult::Ok`] counts as passed.
#[must_use]
pub fn decide(status: &StatusSnapshot, default_port: u16) -> Decision {
    if let VpnState::Up {
        tunnel_ip, netns, ..
    } = &status.vpn
        && !tunnel_ip.trim().is_empty()
        && status.leak.torrent == LeakResult::Ok
    {
        let port = match &status.port {
            Some(PortState::Forwarded { port, .. }) => *port,
            Some(PortState::Failed { last, .. }) => *last,
            Some(PortState::Static(_)) | None => default_port,
        };
        return Decision::Start(Target {
            port,
            listen_ip: Some(tunnel_ip.clone()),
            netns: *netns,
        });
    }
    Decision::Stop(
        status
            .torrent_blocking_reason()
            .map_or_else(BlockReason::vpn_connecting, BlockReason::Vpn),
    )
}

/// Follows `status` until the engine is gone or the event bus closes, which
/// stops the engine: without events there is no telling whether the tunnel
/// still holds.
pub async fn run(
    engine: Engine,
    default_port: u16,
    status: impl Fn() -> StatusSnapshot + Send,
    mut events: Receiver<VpnStatusChanged>,
) {
    loop {
        let result = match decide(&status(), default_port) {
            Decision::Start(target) => engine.start(target).await,
            Decision::Stop(reason) => engine.stop(reason).await,
        };
        if result.is_err() {
            return;
        }
        match tokio::time::timeout(RECHECK, events.recv()).await {
            Err(_) | Ok(Ok(_) | Err(RecvError::Lagged(_))) => {}
            Ok(Err(RecvError::Closed)) => {
                let _ = engine.stop(BlockReason::vpn_connecting()).await;
                return;
            }
        }
    }
}
