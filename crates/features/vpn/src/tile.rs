//! How the built-in VPN's status reads on the admin pages
//! (`MydiaWeb.VpnStatusComponents` and `VpnComponents`), shared by the VPN row
//! on Admin Settings and the built-in torrent client's panel.

use serde::Serialize;
use utoipa::ToSchema;

use crate::providers;
use crate::status::{self, LeakResult, Reason, StatusSnapshot, VpnState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VpnTileState {
    Off,
    Connecting,
    Connected,
    Down,
}

/// The tunnel's state in one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct VpnTile {
    pub state: VpnTileState,
    /// The provider's display name.
    pub provider: Option<String>,
    pub public_ip: Option<String>,
    /// Why it is down.
    pub detail: Option<String>,
}

/// `vpn_tile/1`: up with a failed leak check side reads as down, with that
/// side's reason.
#[must_use]
pub fn tile(status: &StatusSnapshot) -> VpnTile {
    let plain = |state| VpnTile {
        state,
        provider: None,
        public_ip: None,
        detail: None,
    };
    let down = |reason: &Reason| VpnTile {
        detail: Some(status::describe(reason)),
        ..plain(VpnTileState::Down)
    };
    match &status.vpn {
        VpnState::Off => plain(VpnTileState::Off),
        VpnState::Connecting => plain(VpnTileState::Connecting),
        VpnState::Down(reason) => down(reason),
        VpnState::Up {
            provider,
            public_ip,
            ..
        } => match status.blocking_reason() {
            Some(reason) => down(&reason),
            None => VpnTile {
                provider: provider.as_ref().map(|name| {
                    providers::get(name)
                        .map_or_else(|| name.clone(), |provider| provider.label.to_owned())
                }),
                public_ip: Some(public_ip.clone()).filter(|ip| !ip.is_empty()),
                ..plain(VpnTileState::Connected)
            },
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VpnLeakState {
    Pending,
    Verified,
    /// Mydia could not reach the relay directly, so only the VPN's public
    /// address was compared.
    VerifiedPublicOnly,
    NotTunneled,
    Failed,
}

/// One side of the leak check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct VpnLeak {
    pub state: VpnLeakState,
    /// Why it failed.
    pub detail: Option<String>,
}

/// `VpnComponents.leak_text/1`.
#[must_use]
pub fn leak(result: &LeakResult) -> VpnLeak {
    let (state, detail) = match result {
        LeakResult::Pending => (VpnLeakState::Pending, None),
        LeakResult::Ok => (VpnLeakState::Verified, None),
        LeakResult::DirectUnreachable => (VpnLeakState::VerifiedPublicOnly, None),
        LeakResult::Skipped => (VpnLeakState::NotTunneled, None),
        LeakResult::Error(reason) => (VpnLeakState::Failed, Some(status::describe(reason))),
    };
    VpnLeak { state, detail }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::LeakStatus;

    fn up(proxy: LeakResult) -> StatusSnapshot {
        StatusSnapshot {
            expected_up_by: None,
            vpn: VpnState::Up {
                provider: Some("protonvpn".to_owned()),
                public_ip: "203.0.113.9".to_owned(),
                tunnel_ip: "10.0.0.2".to_owned(),
                netns: None,
            },
            port: None,
            leak: LeakStatus {
                torrent: LeakResult::Skipped,
                proxy,
            },
            warnings: Vec::new(),
        }
    }

    #[test]
    fn a_connected_tunnel_names_its_provider_and_address() {
        let tile = tile(&up(LeakResult::Ok));
        assert_eq!(tile.state, VpnTileState::Connected);
        assert_eq!(tile.provider.as_deref(), Some("Proton VPN"));
        assert_eq!(tile.public_ip.as_deref(), Some("203.0.113.9"));
    }

    #[test]
    fn a_failed_leak_check_reads_as_down_with_its_reason() {
        let failed = LeakResult::Error(Reason::new("proxy_leak_detected"));
        let tile = tile(&up(failed.clone()));
        assert_eq!(tile.state, VpnTileState::Down);
        let why = "Proxy leak check failed; requests that use the built-in VPN are refused.";
        assert_eq!(tile.detail.as_deref(), Some(why));
        assert_eq!(
            leak(&failed),
            VpnLeak {
                state: VpnLeakState::Failed,
                detail: Some(why.to_owned())
            }
        );
    }
}
