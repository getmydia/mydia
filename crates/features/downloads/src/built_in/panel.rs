//! What the clients page shows about the built-in client
//! (`MydiaWeb.AdminDownloadClientsLive.BuiltInEvents.refresh/2` and
//! `BuiltInComponents`).

use chrono::{DateTime, Utc};
use mydia_vpn::VpnConfig;
use mydia_vpn::config::ConfigOptions;
use mydia_vpn::status::{PortState, StatusSnapshot, VpnState};
use serde::Serialize;
use utoipa::ToSchema;

use super::config::{BuiltInConfig, Section};
use super::settings::{FIELDS, FieldSource, field_name, source, value};
use super::status::{DiskState, EngineState, Status, Warning};
use crate::Downloads;
use crate::settings::BUILT_IN_ENABLED;

/// Why the built-in client is off (`Settings.off_reason/2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OffReason {
    /// Turned off by `MYDIA_TORRENT_ENABLED`.
    Env,
    /// Turned off in the saved settings.
    Ui,
    /// The default rule with another download client configured.
    Automatic,
    /// The default rule with no other client but no `rqbit` on the `PATH`.
    RqbitMissing,
    /// Another configured client holds the reserved name.
    NameTaken,
    /// It would be tunneled on a port below 1024.
    TunneledLowPort,
    /// Its last start failed; it is retried.
    StartFailed,
}

/// The engine's state; `not_running` is a crash without any restart, such as
/// a missing binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BuiltInEngineState {
    Starting,
    Running,
    Stopped,
    NotRunning,
    Crashed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BuiltInEngine {
    pub state: BuiltInEngineState,
    /// How often it was restarted before the crash.
    pub restarts: u32,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BuiltInVpnState {
    Off,
    Connecting,
    Connected,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BuiltInVpn {
    pub state: BuiltInVpnState,
    pub provider: Option<String>,
    pub public_ip: Option<String>,
    /// Why it is down.
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BuiltInPort {
    Static { port: u16 },
    Forwarded { port: u16, since: DateTime<Utc> },
    Failed { port: u16, detail: String },
}

/// The running client's status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BuiltInStatus {
    pub engine: BuiltInEngine,
    /// `None` until the engine or the VPN chose one.
    pub port: Option<BuiltInPort>,
    /// The low-disk message, while downloads are paused for space.
    pub low_disk: Option<String>,
    pub warnings: Vec<String>,
}

/// One field of the settings form.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct BuiltInField {
    pub name: String,
    pub value: String,
    pub source: FieldSource,
    /// The variable that sets it, which makes it read-only.
    pub env_var: String,
}

/// The panel's state.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BuiltInPanel {
    /// Whether the managed client runs.
    pub running: bool,
    /// `None` when off, or when a running client's status is unknown.
    pub status: Option<BuiltInStatus>,
    /// The built-in VPN, while it is enabled.
    pub vpn: Option<BuiltInVpn>,
    pub priority: Option<i32>,
    /// Why it is off; set whenever `running` is false.
    pub off_reason: Option<OffReason>,
    /// The full explanation for the reasons that need one.
    pub off_detail: Option<String>,
    /// The environment sets `enabled`, so the panel offers no Enable button.
    pub enable_locked: bool,
    pub fields: Vec<BuiltInField>,
}

fn off_reason(config: Option<&BuiltInConfig>, enabled: FieldSource) -> (OffReason, Option<String>) {
    let by_source = match enabled {
        FieldSource::EnvironmentVariable => OffReason::Env,
        FieldSource::Database => OffReason::Ui,
        _ => OffReason::Automatic,
    };
    let Some(config) = config else {
        return (by_source, None);
    };
    let find = |matches: fn(&Warning) -> bool| config.warnings.iter().find(|w| matches(w));
    for (reason, warning) in [
        (
            OffReason::StartFailed,
            find(|w| matches!(w, Warning::StartFailed(_))),
        ),
        (
            OffReason::NameTaken,
            find(|w| matches!(w, Warning::ReservedNameTaken)),
        ),
        (
            OffReason::TunneledLowPort,
            find(|w| matches!(w, Warning::TunneledLowPort { .. })),
        ),
    ] {
        if let Some(warning) = warning {
            return (reason, Some(warning.describe()));
        }
    }
    if config.rqbit_missing && by_source == OffReason::Automatic {
        return (OffReason::RqbitMissing, None);
    }
    (by_source, None)
}

fn engine(state: &EngineState) -> BuiltInEngine {
    let (state, restarts, detail) = match state {
        EngineState::Starting => (BuiltInEngineState::Starting, 0, None),
        EngineState::Running => (BuiltInEngineState::Running, 0, None),
        EngineState::Stopped(reason) => (BuiltInEngineState::Stopped, 0, Some(reason.describe())),
        EngineState::Crashed {
            reason,
            restarts: 0,
        } => (BuiltInEngineState::NotRunning, 0, Some(reason.describe())),
        EngineState::Crashed { reason, restarts } => (
            BuiltInEngineState::Crashed,
            *restarts,
            Some(reason.describe()),
        ),
    };
    BuiltInEngine {
        state,
        restarts,
        detail,
    }
}

/// `VpnStatusComponents.vpn_tile/1`: up with a failed leak check side reads
/// as down, with that side's reason.
fn vpn(status: &StatusSnapshot) -> BuiltInVpn {
    let plain = |state| BuiltInVpn {
        state,
        provider: None,
        public_ip: None,
        detail: None,
    };
    let down = |reason: &mydia_vpn::status::Reason| BuiltInVpn {
        detail: Some(mydia_vpn::status::describe(reason)),
        ..plain(BuiltInVpnState::Down)
    };
    match &status.vpn {
        VpnState::Off => plain(BuiltInVpnState::Off),
        VpnState::Connecting => plain(BuiltInVpnState::Connecting),
        VpnState::Down(reason) => down(reason),
        VpnState::Up {
            provider,
            public_ip,
            ..
        } => match status.blocking_reason() {
            Some(reason) => down(&reason),
            None => BuiltInVpn {
                provider: provider.clone(),
                public_ip: Some(public_ip.clone()),
                ..plain(BuiltInVpnState::Connected)
            },
        },
    }
}

fn vpn_port(port: &PortState) -> BuiltInPort {
    match port {
        PortState::Static(port) => BuiltInPort::Static { port: *port },
        PortState::Forwarded { port, since } => BuiltInPort::Forwarded {
            port: *port,
            since: *since,
        },
        PortState::Failed { reason, last } => BuiltInPort::Failed {
            port: *last,
            detail: mydia_vpn::status::describe(reason),
        },
    }
}

fn status_view(
    status: &Status,
    config: &BuiltInConfig,
    vpn: Option<&StatusSnapshot>,
) -> BuiltInStatus {
    // The VPN chooses the port while torrents go through it.
    let port = if config.tunnel.is_some() {
        vpn.and_then(|vpn| vpn.port.as_ref()).map(vpn_port)
    } else {
        status.static_port.map(|port| BuiltInPort::Static { port })
    };
    let mut warnings: Vec<String> = config.warnings.iter().map(Warning::describe).collect();
    if let Some(vpn) = vpn {
        warnings.extend(vpn.warnings.iter().map(mydia_vpn::status::describe_warning));
    }
    BuiltInStatus {
        engine: engine(&status.engine),
        port,
        low_disk: DiskState::describe(&status.disk),
        warnings,
    }
}

impl Downloads {
    #[must_use]
    pub fn built_in_panel(&self) -> BuiltInPanel {
        let config = self.config.current();
        let section = Section::from_config(&config);
        let runtime = self.built_in.runtime();
        let vpn_on = VpnConfig::from_config(&config, ConfigOptions::default()).enabled;
        let vpn_status = vpn_on.then(|| self.built_in.vpn_status());
        let enabled_source = source(&config, &BUILT_IN_ENABLED);
        let (reason, detail) = if runtime.is_some() {
            (None, None)
        } else {
            let (reason, detail) = off_reason(self.built_in.current().as_deref(), enabled_source);
            (Some(reason), detail)
        };
        BuiltInPanel {
            running: runtime.is_some(),
            status: runtime.as_ref().and_then(|runtime| {
                let status = self.built_in.status()?;
                Some(status_view(&status, &runtime.config, vpn_status.as_ref()))
            }),
            vpn: vpn_status.as_ref().map(vpn),
            priority: runtime.map(|runtime| runtime.config.priority),
            off_reason: reason,
            off_detail: detail,
            enable_locked: enabled_source == FieldSource::EnvironmentVariable,
            fields: FIELDS
                .into_iter()
                .map(|def| BuiltInField {
                    name: field_name(def).to_owned(),
                    value: value(&section, field_name(def)),
                    source: source(&config, def),
                    env_var: def.env.first().copied().unwrap_or_default().to_owned(),
                })
                .collect(),
        }
    }

    /// The low-disk message for the downloads page, `None` while the disk is
    /// fine or the client is off.
    #[must_use]
    pub fn built_in_low_disk(&self) -> Option<String> {
        self.built_in.status()?.disk.describe()
    }
}
