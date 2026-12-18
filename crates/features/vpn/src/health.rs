//! The VPN's observations for the fatal health alerts
//! (`Mydia.Health.Alerts.Observations.vpn_down/2` and `vpn_config_moved/1`),
//! served to the `system` slice through its `VpnHealthSource` hook.

use async_trait::async_trait;
use mydia_system::hooks::{VpnHealthSource, VpnObservation, VpnObservations};

use crate::config::VpnWarning;
use crate::preflight::PreflightReason;
use crate::status::{self, StatusSnapshot};

/// The VPN form lives on its row in Admin, Settings.
const FIX_PATH: &str = "/admin/settings#vpn-settings-row";

/// Reads [`status::current`] for the health-alert watcher.
#[derive(Debug, Default, Clone, Copy)]
pub struct VpnHealth;

#[async_trait]
impl VpnHealthSource for VpnHealth {
    async fn observations(&self) -> Result<VpnObservations, String> {
        Ok(observations_for(&status::current()))
    }
}

/// The observations for `status`.
///
/// `vpn_down` is the VPN's own blocking reason; a capability the container
/// lacks (`Preflight.reasons/0`) skips the grace period. Elixir suppresses it
/// when the built-in torrent client is blocked by the same reason (that alert
/// names the cause); there is no built-in client here, so it always stands.
pub fn observations_for(status: &StatusSnapshot) -> VpnObservations {
    let down = status.blocking_reason().map(|reason| VpnObservation {
        title: "The built-in VPN is not working".to_owned(),
        detail: status::describe(&reason),
        fix_path: FIX_PATH.to_owned(),
        immediate: PreflightReason::ALL
            .iter()
            .any(|known| known.code() == reason.code),
    });
    // VPN keys left under built_in_torrent in the YAML file are ignored, so
    // the VPN the operator configured there is not running.
    let moved: Vec<String> = status
        .warnings
        .iter()
        .filter(|warning| matches!(warning, VpnWarning::MovedConfigKey { .. }))
        .map(status::describe_warning)
        .collect();
    let config_moved = (!moved.is_empty()).then(|| VpnObservation {
        title: "VPN settings in the YAML file are ignored".to_owned(),
        detail: moved.join(" "),
        fix_path: FIX_PATH.to_owned(),
        immediate: false,
    });
    VpnObservations { down, config_moved }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, reason = "test code")]

    use super::*;
    use crate::status::{LeakResult, LeakStatus, Reason, VpnState};

    #[test]
    fn off_and_healthy_are_clear() {
        assert_eq!(
            observations_for(&StatusSnapshot::default()),
            VpnObservations::default()
        );
        let up = StatusSnapshot {
            vpn: VpnState::Up {
                provider: None,
                public_ip: "203.0.113.9".to_owned(),
                tunnel_ip: "10.0.0.2".to_owned(),
                netns: None,
            },
            leak: LeakStatus {
                torrent: LeakResult::Skipped,
                proxy: LeakResult::Ok,
            },
            ..StatusSnapshot::default()
        };
        assert_eq!(observations_for(&up), VpnObservations::default());
    }

    #[test]
    fn a_down_tunnel_alerts_with_the_status_copy_after_the_grace_period() {
        let status = StatusSnapshot {
            vpn: VpnState::Down(Reason::new("vpn_down")),
            ..StatusSnapshot::default()
        };
        let down = observations_for(&status).down.expect("alert");
        assert_eq!(down.title, "The built-in VPN is not working");
        assert_eq!(
            down.detail,
            "The VPN tunnel is down. Torrents are stopped until it returns."
        );
        assert_eq!(down.fix_path, "/admin/settings#vpn-settings-row");
        assert!(!down.immediate);
    }

    #[test]
    fn a_missing_capability_skips_the_grace_period() {
        let status = StatusSnapshot {
            vpn: VpnState::Down(Reason::new("missing_net_admin")),
            ..StatusSnapshot::default()
        };
        assert!(observations_for(&status).down.expect("alert").immediate);
    }

    #[test]
    fn a_failed_leak_check_side_alerts() {
        let status = StatusSnapshot {
            vpn: VpnState::Up {
                provider: None,
                public_ip: "203.0.113.9".to_owned(),
                tunnel_ip: "10.0.0.2".to_owned(),
                netns: None,
            },
            leak: LeakStatus {
                torrent: LeakResult::Skipped,
                proxy: LeakResult::Error(Reason::new("proxy_leak_detected")),
            },
            ..StatusSnapshot::default()
        };
        let down = observations_for(&status).down.expect("alert");
        assert_eq!(
            down.detail,
            "Proxy leak check failed; requests that use the built-in VPN are refused."
        );
    }

    #[test]
    fn moved_yaml_keys_alert_joined_by_a_space_and_other_warnings_do_not() {
        let status = StatusSnapshot {
            warnings: vec![
                VpnWarning::MovedConfigKey {
                    old: "provider".to_owned(),
                    new: "provider".to_owned(),
                },
                VpnWarning::ReservedVariable("DNS_ADDRESS".to_owned()),
                VpnWarning::MovedConfigKey {
                    old: "type".to_owned(),
                    new: "type".to_owned(),
                },
            ],
            ..StatusSnapshot::default()
        };
        let moved = observations_for(&status).config_moved.expect("alert");
        assert_eq!(moved.title, "VPN settings in the YAML file are ignored");
        assert_eq!(
            moved.detail,
            "built_in_torrent.provider moved to vpn.provider in the YAML file. \
             built_in_torrent.type moved to vpn.type in the YAML file."
        );
        assert!(!moved.immediate);
        let only_reserved = StatusSnapshot {
            warnings: vec![VpnWarning::ReservedVariable("DNS_ADDRESS".to_owned())],
            ..StatusSnapshot::default()
        };
        assert!(observations_for(&only_reserved).config_moved.is_none());
    }
}
