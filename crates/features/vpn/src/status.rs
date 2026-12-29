//! The built-in VPN's state (`Mydia.Vpn.Status`): written by the gate, read by
//! the proxy routing and the manager's logs.

use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Instant;

use chrono::{DateTime, Utc};

use crate::config::VpnWarning;
use mydia_events::EventBus;
use mydia_events::vpn::VpnStatusChanged;
use mydia_net::vpn;

/// The identity of the VPN's network namespace (`(major, minor, inode)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetnsId {
    pub major: u64,
    pub minor: u64,
    pub inode: u64,
}

/// An internal VPN reason: a stable code and optionally a detail (a log line,
/// a message, a list of rejected keys, a POSIX error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub code: String,
    pub detail: Option<String>,
}

impl Reason {
    pub fn new(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: None,
        }
    }

    pub fn with_detail(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            detail: Some(detail.into()),
        }
    }
}

/// The tunnel state (`Status.vpn`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum VpnState {
    #[default]
    Off,
    Connecting,
    Up {
        provider: Option<String>,
        public_ip: String,
        tunnel_ip: String,
        netns: Option<NetnsId>,
    },
    Down(Reason),
}

/// One side of the leak check (`Status.leak`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeakResult {
    Pending,
    Ok,
    DirectUnreachable,
    Skipped,
    Error(Reason),
}

/// The leak check results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeakStatus {
    pub torrent: LeakResult,
    pub proxy: LeakResult,
}

impl Default for LeakStatus {
    fn default() -> Self {
        Self {
            torrent: LeakResult::Pending,
            proxy: LeakResult::Pending,
        }
    }
}

/// The listen port the gate chose (`Status.port`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortState {
    Forwarded { port: u16, since: DateTime<Utc> },
    Static(u16),
    Failed { reason: Reason, last: u16 },
}

/// The whole status (`Mydia.Vpn.Status`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusSnapshot {
    pub vpn: VpnState,
    pub port: Option<PortState>,
    pub leak: LeakStatus,
    pub warnings: Vec<VpnWarning>,
    /// While the tunnel has not come up yet, when it should have. Only for
    /// choosing log levels ([`StatusSnapshot::starting`]).
    pub expected_up_by: Option<Instant>,
}

static STATUS: OnceLock<Mutex<StatusSnapshot>> = OnceLock::new();
static EVENTS: OnceLock<EventBus> = OnceLock::new();

fn status_lock() -> &'static Mutex<StatusSnapshot> {
    STATUS.get_or_init(|| Mutex::new(StatusSnapshot::default()))
}

/// Publishes [`VpnStatusChanged`] on `events` whenever the status changes.
pub fn publish_on(events: EventBus) {
    let _ = EVENTS.set(events);
}

fn notify_status_changed() {
    if let Some(events) = EVENTS.get() {
        events.publish(VpnStatusChanged);
    }
}

fn replace_status(parts: StatusSnapshot) -> bool {
    let mut guard = status_lock().lock().unwrap_or_else(PoisonError::into_inner);
    if *guard == parts {
        return false;
    }
    *guard = parts;
    true
}

/// The current status.
pub fn current() -> StatusSnapshot {
    status_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Replaces the status fields (`Status.merge/2`).
pub fn merge(parts: StatusSnapshot) {
    if replace_status(parts) {
        notify_status_changed();
    }
}

/// Sets the warnings carried on the status.
pub fn set_warnings(warnings: Vec<VpnWarning>) {
    let changed = {
        let mut guard = status_lock().lock().unwrap_or_else(PoisonError::into_inner);
        if guard.warnings == warnings {
            false
        } else {
            guard.warnings = warnings;
            true
        }
    };
    if changed {
        notify_status_changed();
    }
}

/// Clears the status (tests and shutdown).
#[doc(hidden)]
pub fn reset() {
    if replace_status(StatusSnapshot::default()) {
        notify_status_changed();
    }
}

impl StatusSnapshot {
    /// Why the VPN is not fully working, or `None`: the tunnel's own state
    /// first, then a failed leak check side, torrent before proxy.
    pub fn blocking_reason(&self) -> Option<Reason> {
        self.tunnel_reason()
            .or_else(|| side_reason(&self.leak.torrent))
            .or_else(|| side_reason(&self.leak.proxy))
    }

    /// Why torrents may not use the tunnel right now, or `None`.
    pub fn torrent_blocking_reason(&self) -> Option<Reason> {
        if self.vpn == VpnState::Off {
            return Some(Reason::new("vpn_connecting"));
        }
        self.tunnel_reason()
            .or_else(|| side_blocking(&self.leak.torrent))
    }

    /// Why requests may not use gluetun's proxy right now, or `None`.
    pub fn proxy_blocking_reason(&self) -> Option<Reason> {
        if self.vpn == VpnState::Off {
            return Some(Reason::new("vpn_connecting"));
        }
        self.tunnel_reason()
            .or_else(|| side_blocking(&self.leak.proxy))
    }

    /// Whether the proxy may carry requests: the tunnel up and its leak check
    /// passed.
    pub fn proxy_ready(&self) -> bool {
        matches!(self.vpn, VpnState::Up { .. }) && passed(&self.leak.proxy)
    }

    /// Whether the VPN is still within its startup grace period, when a tunnel
    /// that is not up is no problem to report. Decides log levels only: what
    /// may use the tunnel follows the blocking reasons.
    pub fn starting(&self) -> bool {
        self.expected_up_by
            .is_some_and(|deadline| Instant::now() < deadline)
    }

    fn tunnel_reason(&self) -> Option<Reason> {
        match &self.vpn {
            VpnState::Down(reason) => Some(reason.clone()),
            VpnState::Connecting => Some(Reason::new("vpn_connecting")),
            _ => None,
        }
    }
}

fn side_reason(result: &LeakResult) -> Option<Reason> {
    match result {
        LeakResult::Error(reason) => Some(reason.clone()),
        _ => None,
    }
}

fn side_blocking(result: &LeakResult) -> Option<Reason> {
    match result {
        LeakResult::Pending => Some(Reason::new("vpn_connecting")),
        other => side_reason(other),
    }
}

/// Whether a leak check side passed: only an explicit success counts.
pub fn passed(result: &LeakResult) -> bool {
    matches!(result, LeakResult::Ok | LeakResult::DirectUnreachable)
}

/// The refusal message for `proxy.target = vpn` (`VpnUnavailableError.message/1`).
pub fn proxy_unavailable_message(
    reason: Option<&Reason>,
    status: Option<&StatusSnapshot>,
) -> String {
    let fallback = status.and_then(StatusSnapshot::proxy_blocking_reason);
    let reason = reason.or(fallback.as_ref());
    let Some(reason) = reason else {
        return vpn::VPN_DOWN_MESSAGE.to_owned();
    };
    match reason.code.as_str() {
        "vpn_down" => "Built-in VPN is not connected".to_owned(),
        "vpn_target_without_vpn" => vpn::VPN_NOT_CONFIGURED_MESSAGE.to_owned(),
        "vpn_connecting" => "Built-in VPN is connecting".to_owned(),
        "proxy_leak_detected" => vpn::PROXY_LEAK_DETECTED_MESSAGE.to_owned(),
        code => match describe_reason(code, reason.detail.as_deref()) {
            Some(why) => {
                format!("Requests that use the built-in VPN are paused until it reconnects: {why}")
            }
            None => format!("Built-in VPN is not ready: {code}"),
        },
    }
}

/// `VpnUnavailableError.describe_reason/1`: a short lower-case description
/// without a trailing period, or `None`.
pub fn describe_reason(code: &str, detail: Option<&str>) -> Option<String> {
    let detail_text = detail.unwrap_or_default();
    Some(match code {
        "vpn_down" => detail.map_or_else(
            || "the VPN tunnel is down".to_owned(),
            |last| format!("the VPN tunnel is down (last VPN log: {last})"),
        ),
        "vpn_connecting" => "the VPN tunnel is connecting".to_owned(),
        "vpn_target_without_vpn" => "the built-in VPN is not configured".to_owned(),
        "proxy_leak_detected" => "the proxy leak check failed".to_owned(),
        "missing_net_admin" => "the Mydia container lacks the NET_ADMIN capability".to_owned(),
        "missing_tun" => "the Mydia container has no /dev/net/tun device".to_owned(),
        "missing_sys_admin" => "the Mydia container lacks the SYS_ADMIN capability".to_owned(),
        "missing_pasta" => "the Mydia image is missing pasta".to_owned(),
        "vpn_exec_unusable" => {
            "the VPN helper cannot enter the VPN namespace (no-new-privileges, or SETFCAP missing)"
                .to_owned()
        }
        "mydia_is_root" => "Mydia runs as root (PUID=0)".to_owned(),
        "unsupported_platform" => "the built-in VPN needs the Linux container image".to_owned(),
        "reserved_variable" => format!("MYDIA_VPN_{detail_text} is set by Mydia itself"),
        "vpn_auth_failed" => format!("the VPN provider rejected the login ({detail_text})"),
        "vpn_settings_write_failed" => {
            format!("could not write the VPN settings file ({detail_text})")
        }
        "vpn_settings_rejected" => {
            format!("the VPN service ignored settings Mydia wrote ({detail_text})")
        }
        "vpn_apply_timeout" => "the VPN service did not pick up the new settings".to_owned(),
        "vpn_applying" => "the new VPN settings are being applied".to_owned(),
        "preflight_unreadable" => {
            format!("could not read the container's VPN capability check ({detail_text})")
        }
        "vpn_unreachable" => "the VPN service is not answering".to_owned(),
        "leak_detected" => "the VPN leak check failed".to_owned(),
        "leak_check_failed" => format!("the VPN leak check failed ({detail_text})"),
        "leak_check_unreachable" => {
            format!("the VPN leak check could not reach the relay ({detail_text})")
        }
        "proxy_leak_check_failed" => format!(
            "could not confirm requests through the VPN's proxy leave through the VPN ({detail_text})"
        ),
        "proxy_leak_check_unreachable" => {
            format!("could not reach the relay through the VPN's proxy ({detail_text})")
        }
        "port_forward_failed" => format!("port forwarding failed ({detail_text})"),
        "start_failed" => format!("the built-in VPN failed to start ({detail_text})"),
        "moved_config_key" => format!(
            "a VPN setting in the YAML file is in its old place; it is now vpn.{detail_text}"
        ),
        _ => return None,
    })
}

/// `Status.describe_known/1`: the copy for a reason, or `None` for one this
/// module does not know.
pub fn describe_known(reason: &Reason) -> Option<String> {
    let detail = reason.detail.as_deref().unwrap_or_default();
    Some(match reason.code.as_str() {
        "missing_net_admin" => "The VPN needs the NET_ADMIN capability. Add cap_add: [NET_ADMIN] to the Mydia container.".to_owned(),
        "missing_tun" => "The VPN needs the TUN device. Add devices: [/dev/net/tun] to the Mydia container.".to_owned(),
        "missing_sys_admin" => "The built-in VPN now needs the SYS_ADMIN capability. Add `SYS_ADMIN` under `cap_add` (next to `NET_ADMIN`), or pass `--cap-add SYS_ADMIN`, then recreate the container. Torrents that go through the VPN are stopped until then.".to_owned(),
        "missing_pasta" => "The VPN needs pasta, which this image is missing. Recreate the container from the official image.".to_owned(),
        "vpn_exec_unusable" => "The VPN helper cannot enter the VPN namespace. Remove `no-new-privileges` from the container's security options, and if you drop all capabilities and set PUID or PGID, also add `SETFCAP`. Then recreate the container. Torrents that go through the VPN are stopped until then.".to_owned(),
        "unsupported_platform" => "The built-in VPN needs the Linux container image. It is not available on this operating system.".to_owned(),
        "mydia_is_root" => "The built-in VPN cannot run while Mydia runs as root (PUID=0). Set PUID to a non-root user and recreate the container. Torrents that go through the VPN are stopped until then.".to_owned(),
        "reserved_variable" => format!("MYDIA_VPN_{detail} is set by Mydia itself. Remove it from the container environment."),
        "vpn_auth_failed" => format!("The VPN provider rejected the login: {detail}. Check the MYDIA_VPN_ credentials."),
        "vpn_exec_not_found" => "The VPN helper vpn-exec is missing from the image. Recreate the container from the official image.".to_owned(),
        "vpn_down" => reason.detail.as_ref().map_or_else(
            || "The VPN tunnel is down. Torrents are stopped until it returns.".to_owned(),
            |last| format!("The VPN tunnel is down. Torrents are stopped until it returns. Last VPN log: {last}"),
        ),
        "vpn_connecting" => "The VPN tunnel is connecting. Torrents start once it is verified.".to_owned(),
        "vpn_settings_write_failed" => format!("Could not write the VPN settings file ({detail}). The VPN keeps its previous settings."),
        "vpn_settings_rejected" => format!("The VPN service ignored settings Mydia wrote: {detail}. The container image and Mydia may be out of step; recreate the container."),
        "vpn_apply_timeout" => "The VPN service did not pick up the new settings within 30 seconds. Torrents are stopped until it does.".to_owned(),
        "vpn_applying" => "Applying the new VPN settings. Torrents start once the tunnel is verified.".to_owned(),
        "preflight_unreadable" => format!("Could not read /config/gluetun/preflight, the container's VPN capability check ({detail}). Make it readable by the Mydia user, or recreate the container. Torrents are stopped until it can be read."),
        "vpn_unreachable" => "The VPN service is not answering. Torrents are stopped until it does.".to_owned(),
        "leak_detected" => "Torrent traffic was not going through the VPN. Torrents will not start until the VPN is fixed.".to_owned(),
        "leak_check_failed" => format!("Could not confirm torrent traffic goes through the VPN ({detail}). Torrents are stopped."),
        "leak_check_unreachable" => format!("Could not reach the relay to confirm torrent traffic goes through the VPN ({detail}). Torrents are stopped until it answers."),
        "proxy_leak_detected" => "Proxy leak check failed; requests that use the built-in VPN are refused.".to_owned(),
        "proxy_leak_check_failed" => format!("Could not confirm requests through the built-in VPN's proxy leave through the VPN ({detail}). Requests that use the built-in VPN are refused."),
        "proxy_leak_check_unreachable" => format!("Could not reach the relay through the built-in VPN's proxy ({detail}). Requests that use the built-in VPN are refused until it answers."),
        "vpn_target_without_vpn" => "Proxy target is the built-in VPN but the VPN is not configured.".to_owned(),
        "port_forward_failed" => format!("Port forwarding failed ({detail}). Torrents keep running on the last port; seeding is limited to outgoing connections."),
        "start_failed" => format!("The built-in VPN failed to start ({detail}). Mydia retries automatically; saving its settings again retries at once."),
        "moved_config_key" => detail.to_owned(),
        _ => return None,
    })
}

/// `Status.describe/1`: the copy, or a fallback naming the reason.
pub fn describe(reason: &Reason) -> String {
    describe_known(reason)
        .unwrap_or_else(|| format!("Built-in VPN error: {} {:?}", reason.code, reason.detail))
}

/// The description of a config warning for the admin panel.
pub fn describe_warning(warning: &VpnWarning) -> String {
    match warning {
        VpnWarning::ReservedVariable(name) => {
            describe_known(&Reason::with_detail("reserved_variable", name.clone()))
                .unwrap_or_default()
        }
        VpnWarning::MovedConfigKey { old, new } => {
            format!("built_in_torrent.{old} moved to vpn.{new} in the YAML file.")
        }
        VpnWarning::SettingsWriteFailed(posix) => describe_known(&Reason::with_detail(
            "vpn_settings_write_failed",
            posix.clone(),
        ))
        .unwrap_or_default(),
        VpnWarning::StartFailed(reason) => {
            describe_known(&Reason::with_detail("start_failed", reason.clone())).unwrap_or_default()
        }
    }
}

/// Publishes a complete snapshot to the status store and `mydia-net`.
pub fn publish(status: &StatusSnapshot) {
    let changed = replace_status(status.clone());
    let ready = status.proxy_ready();
    vpn::put_proxy_ready(ready);
    vpn::put_blocking_message(
        (!ready).then(|| {
            proxy_unavailable_message(status.proxy_blocking_reason().as_ref(), Some(status))
        }),
    );
    if changed {
        notify_status_changed();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::preflight::PreflightReason;

    #[test]
    fn unsupported_platform_has_code_and_message() {
        assert_eq!(
            PreflightReason::UnsupportedPlatform.code(),
            "unsupported_platform"
        );
        assert!(PreflightReason::ALL.contains(&PreflightReason::UnsupportedPlatform));
        assert!(
            describe_known(&Reason::new("unsupported_platform"))
                .unwrap()
                .contains("Linux container")
        );
    }

    fn up_status(leak: LeakStatus) -> StatusSnapshot {
        StatusSnapshot {
            expected_up_by: None,
            vpn: VpnState::Up {
                provider: Some("mullvad".to_owned()),
                public_ip: "203.0.113.9".to_owned(),
                tunnel_ip: "10.0.0.2".to_owned(),
                netns: None,
            },
            port: None,
            leak,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn proxy_ready_needs_an_up_tunnel_and_a_passed_proxy_side() {
        let ok = LeakStatus {
            torrent: LeakResult::Ok,
            proxy: LeakResult::Ok,
        };
        assert!(up_status(ok).proxy_ready());
        let direct = LeakStatus {
            torrent: LeakResult::Pending,
            proxy: LeakResult::DirectUnreachable,
        };
        assert!(up_status(direct).proxy_ready());
        let failed = LeakStatus {
            torrent: LeakResult::Ok,
            proxy: LeakResult::Error(Reason::new("proxy_leak_detected")),
        };
        assert!(!up_status(failed).proxy_ready());
        assert!(!StatusSnapshot::default().proxy_ready());
        assert!(passed(&LeakResult::Ok));
        assert!(passed(&LeakResult::DirectUnreachable));
        assert!(!passed(&LeakResult::Skipped));
        assert!(!passed(&LeakResult::Pending));
    }

    #[test]
    fn blocking_reasons_order_tunnel_then_torrent_then_proxy() {
        let status = StatusSnapshot {
            expected_up_by: None,
            vpn: VpnState::Down(Reason::new("vpn_unreachable")),
            port: None,
            leak: LeakStatus {
                torrent: LeakResult::Error(Reason::new("leak_detected")),
                proxy: LeakResult::Error(Reason::new("proxy_leak_detected")),
            },
            warnings: Vec::new(),
        };
        assert_eq!(
            status.blocking_reason(),
            Some(Reason::new("vpn_unreachable"))
        );
        assert_eq!(
            status.torrent_blocking_reason(),
            Some(Reason::new("vpn_unreachable"))
        );
        assert_eq!(
            status.proxy_blocking_reason(),
            Some(Reason::new("vpn_unreachable"))
        );

        let mut leak_only = up_status(LeakStatus {
            torrent: LeakResult::Error(Reason::new("leak_detected")),
            proxy: LeakResult::Error(Reason::new("proxy_leak_detected")),
        });
        leak_only.vpn = VpnState::Up {
            provider: None,
            public_ip: String::new(),
            tunnel_ip: String::new(),
            netns: None,
        };
        assert_eq!(
            leak_only.blocking_reason(),
            Some(Reason::new("leak_detected"))
        );
        assert_eq!(
            leak_only.torrent_blocking_reason(),
            Some(Reason::new("leak_detected"))
        );
        assert_eq!(
            leak_only.proxy_blocking_reason(),
            Some(Reason::new("proxy_leak_detected"))
        );

        let connecting = StatusSnapshot::default();
        assert_eq!(
            connecting.proxy_blocking_reason(),
            Some(Reason::new("vpn_connecting"))
        );
    }

    #[test]
    fn describe_and_proxy_unavailable_messages_match_elixir() {
        assert_eq!(
            describe_known(&Reason::new("vpn_unreachable")).as_deref(),
            Some("The VPN service is not answering. Torrents are stopped until it does.")
        );
        assert_eq!(
            describe_known(&Reason::with_detail("vpn_down", "ERROR bad")).as_deref(),
            Some(
                "The VPN tunnel is down. Torrents are stopped until it returns. Last VPN log: ERROR bad"
            )
        );
        assert!(describe(&Reason::new("unknown_code")).starts_with("Built-in VPN error:"));

        assert_eq!(
            proxy_unavailable_message(Some(&Reason::new("vpn_down")), None),
            "Built-in VPN is not connected"
        );
        assert_eq!(
            proxy_unavailable_message(Some(&Reason::new("vpn_connecting")), None),
            "Built-in VPN is connecting"
        );
        assert_eq!(
            proxy_unavailable_message(Some(&Reason::new("proxy_leak_detected")), None),
            "Proxy leak check failed; requests that use the built-in VPN are refused"
        );
        assert_eq!(
            proxy_unavailable_message(Some(&Reason::new("vpn_unreachable")), None),
            "Requests that use the built-in VPN are paused until it reconnects: the VPN service is not answering"
        );
        assert_eq!(
            proxy_unavailable_message(None, None),
            "Built-in VPN is not connected"
        );
    }

    #[test]
    fn a_status_change_is_published_for_other_slices() {
        vpn::reset();
        reset();
        let bus = EventBus::new(16);
        publish_on(bus.clone());
        let mut changes = bus.subscribe::<VpnStatusChanged>();

        let down = StatusSnapshot {
            expected_up_by: None,
            vpn: VpnState::Down(Reason::new("vpn_down")),
            port: None,
            leak: LeakStatus::default(),
            warnings: Vec::new(),
        };
        publish(&down);
        assert!(matches!(changes.try_recv(), Ok(VpnStatusChanged)));
        publish(&down);
        assert!(matches!(
            changes.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));

        let warnings = vec![VpnWarning::MovedConfigKey {
            old: "torrent_provider".to_owned(),
            new: "provider".to_owned(),
        }];
        set_warnings(warnings.clone());
        assert!(matches!(changes.try_recv(), Ok(VpnStatusChanged)));
        set_warnings(warnings);
        assert!(matches!(
            changes.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));

        reset();
        assert!(matches!(changes.try_recv(), Ok(VpnStatusChanged)));
        reset();
        assert!(matches!(
            changes.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        vpn::reset();
    }

    #[test]
    fn publish_sets_proxy_state_and_clears_it_when_tunnel_falls() {
        vpn::reset();
        reset();
        let ok = up_status(LeakStatus {
            torrent: LeakResult::Ok,
            proxy: LeakResult::Ok,
        });
        publish(&ok);
        assert!(vpn::proxy_ready());
        assert!(vpn::blocking_message().is_none());

        let down = StatusSnapshot {
            expected_up_by: None,
            vpn: VpnState::Down(Reason::new("vpn_unreachable")),
            port: None,
            leak: LeakStatus::default(),
            warnings: Vec::new(),
        };
        publish(&down);
        assert!(!vpn::proxy_ready());
        assert!(vpn::blocking_message().is_some());
        reset();
        vpn::reset();
    }
}
