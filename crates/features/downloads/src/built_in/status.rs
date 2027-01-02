//! The built-in client's state (`Mydia.Downloads.BuiltIn.Status`): engine,
//! the static listen port it started on by itself, and free disk space. The
//! VPN's state is `mydia_vpn::status`.
//!
//! Every change publishes [`BuiltInStatusChanged`] so the pages and the
//! health-alert watcher update at once.

use mydia_events::EventBus;
use mydia_events::built_in::BuiltInStatusChanged;
use mydia_vpn::status::Reason;
use tokio::sync::watch;

use super::config::{MAX_RATE_LIMIT_KIB, MIN_RATE_LIMIT_KIB};

/// Why the client cannot work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockReason {
    EngineStarting,
    EngineExit(i32),
    RqbitNotFound,
    SpawnFailed(String),
    PathUnwritable {
        path: String,
        reason: String,
        variable: &'static str,
    },
    /// The VPN's reason while torrents are tunneled.
    Vpn(Reason),
}

impl BlockReason {
    #[must_use]
    pub fn vpn_connecting() -> Self {
        Self::Vpn(Reason::new("vpn_connecting"))
    }

    /// `Status.describe/1`.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::EngineStarting => "The torrent engine is starting.".to_owned(),
            Self::EngineExit(code) => format!("The torrent engine exited with code {code}."),
            Self::RqbitNotFound => "The rqbit binary is missing from this installation.".to_owned(),
            Self::SpawnFailed(message) => format!(
                "The rqbit binary could not be started ({message}). Check that it is installed and executable."
            ),
            Self::PathUnwritable {
                path,
                reason,
                variable,
            } => format!(
                "Cannot write to {path} ({reason}). Make it writable, or set {variable} to a writable directory."
            ),
            Self::Vpn(reason) => mydia_vpn::status::describe_known(reason)
                .unwrap_or_else(|| format!("Built-in torrent client error: {}", reason.code)),
        }
    }

    /// A capability the container lacks stays missing until it is recreated,
    /// so its health alert skips the grace period.
    #[must_use]
    pub fn is_preflight(&self) -> bool {
        matches!(self, Self::Vpn(reason) if mydia_vpn::preflight::PreflightReason::ALL
            .iter()
            .any(|known| known.code() == reason.code))
    }
}

/// An environment variable and its value, under the name the user set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetVariable {
    pub name: String,
    pub value: String,
}

/// A config warning shown on the admin panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    ReservedNameTaken,
    TunneledLowPort { port: u16, api_port: u16 },
    InvalidEnabled(SetVariable),
    InvalidPort(SetVariable),
    InvalidApiPort(SetVariable),
    InvalidMinFreeSpace(SetVariable),
    InvalidPriority(SetVariable),
    InvalidDownloadLimit(SetVariable),
    InvalidUploadLimit(SetVariable),
    StartFailed(String),
}

fn rate_limit(SetVariable { name, value }: &SetVariable) -> String {
    format!(
        "{name} is {value:?}, not a whole number of KiB/s from {MIN_RATE_LIMIT_KIB} to {MAX_RATE_LIMIT_KIB}. Ignoring it."
    )
}

impl Warning {
    /// `Status.describe/1`.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::ReservedNameTaken => "Another download client is named \"Built-in\", a name reserved for the built-in torrent client, so the built-in client was not enabled. Rename that client (Admin, Download Clients, or its DOWNLOAD_CLIENT_<N>_NAME), then save the built-in client's settings again.".to_owned(),
            Self::TunneledLowPort { port, api_port } => format!("With torrents going through the VPN, the built-in client's ports must be 1024 or higher (listen port {port}, API port {api_port}), so it was not started. Change any port below 1024, or stop sending torrents through the VPN."),
            Self::InvalidEnabled(SetVariable { name, value }) => format!("{name} is {value:?}, which is neither true nor false. Ignoring it and deciding automatically."),
            Self::InvalidPort(SetVariable { name, value }) => format!("{name} is {value:?}, not a port number. Using 51413."),
            Self::InvalidApiPort(SetVariable { name, value }) => format!("{name} is {value:?}, not a port number. Using 3030."),
            Self::InvalidMinFreeSpace(SetVariable { name, value }) => format!("{name} is {value:?}, not a whole number of gigabytes. Using the saved setting or 5."),
            Self::InvalidPriority(SetVariable { name, value }) => format!("{name} is {value:?}, not a whole number of 1 or more. Using the saved setting or 10."),
            Self::InvalidDownloadLimit(set) => rate_limit(set),
            Self::InvalidUploadLimit(set) => rate_limit(set),
            Self::StartFailed(reason) => format!("The built-in torrent client failed to start ({reason}). Mydia retries automatically; saving its settings again retries at once."),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EngineState {
    #[default]
    Starting,
    Running,
    Stopped(BlockReason),
    Crashed {
        reason: BlockReason,
        restarts: u32,
    },
}

/// Free disk space on the download volume; `Low` never blocks the client.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DiskState {
    #[default]
    Ok,
    /// Both sizes formatted for display.
    Low { free: String, reserve: String },
}

impl DiskState {
    /// The low-disk banner text.
    #[must_use]
    pub fn describe(&self) -> Option<String> {
        match self {
            Self::Ok => None,
            Self::Low { free, reserve } => Some(format!(
                "The download volume is low on space ({free} free, {reserve} kept free). Downloads are paused until space frees up."
            )),
        }
    }
}

/// One running instance's status.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    pub engine: EngineState,
    /// The listen port of an engine that started by itself.
    pub static_port: Option<u16>,
    pub disk: DiskState,
    pub warnings: Vec<Warning>,
}

impl Status {
    #[must_use]
    pub fn blocking_reason(&self) -> Option<BlockReason> {
        match &self.engine {
            EngineState::Running => None,
            EngineState::Starting => Some(BlockReason::EngineStarting),
            EngineState::Stopped(reason) | EngineState::Crashed { reason, .. } => {
                Some(reason.clone())
            }
        }
    }
}

/// The published status: `None` while no instance runs.
#[derive(Debug, Clone)]
pub struct StatusCell {
    tx: std::sync::Arc<watch::Sender<Option<Status>>>,
    events: EventBus,
}

impl StatusCell {
    #[must_use]
    pub fn new(events: EventBus) -> Self {
        Self {
            tx: std::sync::Arc::new(watch::channel(None).0),
            events,
        }
    }

    #[must_use]
    pub fn get(&self) -> Option<Status> {
        self.tx.borrow().clone()
    }

    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<Option<Status>> {
        self.tx.subscribe()
    }

    /// Replaces the whole status (an instance starting or stopping).
    pub fn set(&self, status: Option<Status>) {
        self.change(|current| *current = status);
    }

    /// Changes parts of a running instance's status; ignored without one.
    pub fn update(&self, change: impl FnOnce(&mut Status)) {
        self.change(|current| {
            if let Some(status) = current.as_mut() {
                change(status);
            }
        });
    }

    fn change(&self, change: impl FnOnce(&mut Option<Status>)) {
        let changed = self.tx.send_if_modified(|current| {
            let before = current.clone();
            change(current);
            *current != before
        });
        if changed {
            self.notify();
        }
    }

    /// Tells the pages to re-read, for a change outside the status.
    pub fn notify(&self) {
        self.events.publish(BuiltInStatusChanged);
    }
}
