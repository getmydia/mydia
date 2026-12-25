//! Watches the built-in VPN and reports it on `Mydia.Vpn.Status`
//! (`Mydia.Vpn.Gate`).
//!
//! Gluetun is started by the container entrypoint as root, so this task only
//! observes it: the entrypoint's preflight file, the root loop's applied
//! settings hash, then gluetun's control server. While gluetun reports
//! `running` with readable public and tunnel addresses the tunnel is up, and
//! the leak check runs for the current tunnel: the proxy side always, the
//! torrent side while torrents are tunneled. Proxy readiness follows the
//! tunnel being up with the proxy side passed.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use mydia_net::vpn;
use regex::Regex;
use tokio::sync::watch;

use crate::config::VpnConfig;
use crate::gluetun::{GluetunClient, GluetunError};
use crate::leak_check::{self, LeakOptions, LeakReport, Side};
use crate::preflight::{self, PreflightError, PreflightReason};
use crate::status::{
    self, LeakResult, LeakStatus, NetnsId, PortState, Reason, StatusSnapshot, VpnState,
};

const REVERIFY: Duration = Duration::from_mins(1);
const UNREACHABLE_LIMIT: u32 = 3;
const APPLY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a fresh gate waits for the tunnel before reporting that it is not
/// up as an error. Gluetun starts with Mydia and has to apply the settings and
/// connect first, so until then "not answering" and "not connected" are the
/// normal course of a start.
const STARTUP_GRACE: Duration = Duration::from_mins(1);
/// What a VPN that is still starting looks like. The detail does not matter:
/// it is the last error in gluetun's log, which outlives a restart.
const STARTING_REASONS: [&str; 2] = ["vpn_unreachable", "vpn_down"];
const POLL_INTERVAL: Duration = Duration::from_secs(10);
const NETNS_LINK: &str = "/run/mydia-netns/vpn";
const LOG_TAIL_BYTES: u64 = 65_536;
const FIRST_UNPRIVILEGED_PORT: i64 = 1024;
const UNREACHABLE_TAGS: [&str; 2] = ["leak_check_unreachable", "proxy_leak_check_unreachable"];
const DEFAULT_RELAY_URL: &str = "https://relay.mydia.dev";

/// A tunnel-address reader (tests substitute a fake).
pub type TunnelIpFn = Arc<dyn Fn(&str) -> Result<String, String> + Send + Sync>;
/// A VPN-namespace identity reader (tests substitute a fake).
pub type NetnsFn = Arc<dyn Fn() -> Option<NetnsId> + Send + Sync>;
/// A leak-check runner (tests substitute a fake).
pub type LeakCheckFn =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = LeakReport> + Send>> + Send + Sync>;

/// The options a `Mydia.Vpn.Supervisor` tree receives.
pub struct GateOptions {
    pub config: VpnConfig,
    pub expected_hash: Option<String>,
    pub base_url: Option<String>,
    pub interval: Duration,
    pub reverify: Duration,
    pub unreachable_limit: u32,
    pub apply_timeout: Duration,
    pub startup_grace: Duration,
    pub netns_link: PathBuf,
    pub metadata_relay_url: String,
    pub tunnel_ip: Option<TunnelIpFn>,
    pub netns: Option<NetnsFn>,
    pub leak_check: Option<LeakCheckFn>,
}

impl GateOptions {
    pub fn new(config: VpnConfig, expected_hash: Option<String>) -> Self {
        Self {
            config,
            expected_hash,
            base_url: None,
            interval: POLL_INTERVAL,
            reverify: REVERIFY,
            unreachable_limit: UNREACHABLE_LIMIT,
            apply_timeout: APPLY_TIMEOUT,
            startup_grace: STARTUP_GRACE,
            netns_link: PathBuf::from(NETNS_LINK),
            metadata_relay_url: DEFAULT_RELAY_URL.to_owned(),
            tunnel_ip: None,
            netns: None,
            leak_check: None,
        }
    }
}

/// The gate state (`Mydia.Vpn.Gate` struct).
pub struct Gate {
    options: GateOptions,
    base_url: String,
    started_at: Instant,
    tunnel_ip_fun: TunnelIpFn,
    netns_fun: NetnsFn,
    leak_check_fun: LeakCheckFn,
    verified: Option<(String, String, Option<NetnsId>, Instant)>,
    unreachable: u32,
    last_vpn: VpnState,
    last_leak: LeakStatus,
    last_port: Option<PortState>,
    netns: Option<NetnsId>,
    /// No tunnel yet, and nothing worse than that to report.
    starting: bool,
}

/// How a tunnel that is not up is logged.
#[derive(Debug, PartialEq, Eq)]
enum DownLog {
    /// Expected this early.
    Starting(Reason),
    /// It did not come up within the startup grace period.
    NotUpInTime(Reason),
    Down(Reason),
}

impl Gate {
    /// Builds a gate for one VPN config.
    pub fn new(options: GateOptions) -> Self {
        let base_url = options
            .base_url
            .clone()
            .unwrap_or_else(|| options.config.control_url());
        let interface = options.config.interface.clone();
        let vpn_exec = "vpn-exec".to_owned();
        let tunnel_ip_fun = options.tunnel_ip.clone().unwrap_or_else(|| {
            Arc::new(move |interface: &str| read_tunnel_ip(interface, &vpn_exec))
        });
        let netns_link = options.netns_link.clone();
        let netns_fun = options
            .netns
            .clone()
            .unwrap_or_else(|| Arc::new(move || read_netns(&netns_link)));
        let config = options.config.clone();
        let relay_url = options.metadata_relay_url.clone();
        let leak_check_fun = options.leak_check.clone().unwrap_or_else(|| {
            let tunnel_torrents = config.tunnel_torrents;
            let proxy_port = config.proxy_port;
            Arc::new(move |public_ip: String| {
                let relay_url = relay_url.clone();
                let tunnel_torrents = tunnel_torrents;
                let proxy_port = proxy_port;
                Box::pin(async move {
                    let sides = if tunnel_torrents {
                        vec![Side::Torrent, Side::Proxy]
                    } else {
                        vec![Side::Proxy]
                    };
                    let options = LeakOptions::new(relay_url)
                        .expected_ip(Some(public_ip))
                        .sides(sides)
                        .proxy_headers(vpn::proxy_headers())
                        .proxy_port(proxy_port);
                    leak_check::run(&options).await
                }) as Pin<Box<dyn Future<Output = LeakReport> + Send>>
            })
        });
        let _ = interface;
        Self {
            options,
            base_url,
            started_at: Instant::now(),
            tunnel_ip_fun,
            netns_fun,
            leak_check_fun,
            verified: None,
            unreachable: 0,
            last_vpn: VpnState::Connecting,
            last_leak: LeakStatus::default(),
            last_port: None,
            netns: None,
            starting: true,
        }
    }

    /// The startup state (`init/1` + `handle_continue(:start, ..)`).
    pub fn initialize(&mut self) {
        vpn::put_proxy_ready(false);
        self.publish_status(|status| {
            status.vpn = VpnState::Connecting;
            status.leak = LeakStatus::default();
            status.port = None;
            status.warnings.clone_from(&self.options.config.warnings);
            status.expected_up_by = self.expected_up_by();
        });
    }

    /// Polls once and updates the status (`poll/1`).
    pub async fn poll(&mut self) {
        self.poll_inner().await;
    }

    /// The background loop: initial poll, then every interval until stopped.
    pub async fn run(mut self, mut stop: watch::Receiver<bool>) {
        self.initialize();
        self.poll().await;
        loop {
            if *stop.borrow() {
                break;
            }
            tokio::select! {
                () = tokio::time::sleep(self.options.interval) => {
                    self.poll().await;
                }
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        break;
                    }
                }
            }
        }
        // Never leave readiness true without a gate watching it.
        vpn::put_proxy_ready(false);
    }

    async fn poll_inner(&mut self) {
        let dir = self.options.config.gluetun_dir.clone();
        if let Err(reason) = Self::preflight(&dir) {
            self.down(reason);
            return;
        }
        match self.loop_status(&dir) {
            LoopStatus::Applying => {
                self.connecting();
                return;
            }
            LoopStatus::Down(reason) => {
                self.down(reason);
                return;
            }
            LoopStatus::Ok => {}
        }
        let client = match self.client(&dir) {
            Ok(client) => client,
            Err(reason) => {
                self.down(reason);
                return;
            }
        };
        if let Err(reason) = Self::proxy_auth(&dir) {
            self.down(reason);
            return;
        }
        match client.vpn_status().await {
            Ok(Some(ref status)) if status == "running" => {}
            Ok(_) => {
                self.down(Self::last_error(&dir, "vpn_down"));
                return;
            }
            Err(_) => {
                self.down(Self::unreachable_reason(&dir));
                return;
            }
        }
        self.up(&client).await;
    }

    fn preflight(dir: &Path) -> Result<(), Reason> {
        if !cfg!(target_os = "linux") {
            return Err(Reason::new(PreflightReason::UnsupportedPlatform.code()));
        }
        match preflight::read(dir) {
            Ok(parsed) => match parsed.blocking_reason() {
                Some(reason) => Err(Reason::new(reason.code())),
                None => Ok(()),
            },
            Err(PreflightError::Absent) => Err(Reason::new("vpn_unreachable")),
            Err(PreflightError::Unreadable(posix)) => {
                Err(Reason::with_detail("preflight_unreadable", posix))
            }
        }
    }

    fn loop_status(&self, dir: &Path) -> LoopStatus {
        let Some(expected) = self.options.expected_hash.as_deref() else {
            return LoopStatus::Ok;
        };
        if let Some(applied) = read_loop_status(dir)
            && applied.hash.as_deref() == Some(expected)
        {
            let mut keys = applied.dropped.clone();
            if applied.invalid > 0 {
                keys.push(format!("{} invalid lines", applied.invalid));
            }
            if keys.is_empty() {
                LoopStatus::Ok
            } else {
                LoopStatus::Down(Reason::with_detail(
                    "vpn_settings_rejected",
                    keys.join(", "),
                ))
            }
        } else if self.started_at.elapsed() >= self.options.apply_timeout {
            LoopStatus::Down(Reason::new("vpn_apply_timeout"))
        } else {
            LoopStatus::Applying
        }
    }

    fn client(&self, dir: &Path) -> Result<GluetunClient, Reason> {
        match std::fs::read_to_string(dir.join("apikey")) {
            Ok(key) => Ok(GluetunClient::new(&self.base_url, key.trim())),
            Err(_) => Err(Self::unreachable_reason(dir)),
        }
    }

    fn proxy_auth(dir: &Path) -> Result<(), Reason> {
        if let Some(headers) = VpnConfig::proxy_auth_headers(dir) {
            vpn::put_proxy_headers(headers);
            Ok(())
        } else {
            vpn::put_proxy_headers(Vec::new());
            Err(Self::unreachable_reason(dir))
        }
    }

    async fn up(&mut self, client: &GluetunClient) {
        let Some(netns) = (self.netns_fun)() else {
            self.connecting();
            return;
        };
        if let Some(previous) = self.netns
            && previous != netns
        {
            tracing::warn!("The VPN's network namespace was rebuilt; reconnecting torrents");
            self.connecting();
            self.netns = Some(netns);
            return;
        }
        let public_ip = match client.public_ip().await {
            Ok(Some(ip)) if !ip.is_empty() => ip,
            _ => {
                self.connecting();
                return;
            }
        };
        let Ok(tunnel_ip) = (self.tunnel_ip_fun)(&self.options.config.interface) else {
            self.connecting();
            return;
        };
        if (self.netns_fun)() != Some(netns) {
            self.connecting();
            return;
        }
        self.netns = Some(netns);
        self.verify(client, public_ip, tunnel_ip).await;
    }

    async fn verify(&mut self, client: &GluetunClient, ip: String, tunnel_ip: String) {
        let now = Instant::now();
        let netns = self.netns;
        if let Some((old_ip, old_tunnel, old_netns, at)) = &self.verified
            && *old_ip == ip
            && *old_tunnel == tunnel_ip
            && *old_netns == netns
            && now.duration_since(*at) < self.options.reverify
        {
            self.tunnel_up(client, ip, tunnel_ip, self.last_leak.clone())
                .await;
            return;
        }
        let report = (self.leak_check_fun)(ip.clone()).await;
        let leak = LeakStatus {
            torrent: report.torrent,
            proxy: report.proxy,
        };
        if self.tolerated(&ip, &tunnel_ip, &leak) {
            let count = self.unreachable + 1;
            let messages: Vec<String> = [&leak.torrent, &leak.proxy]
                .into_iter()
                .filter_map(|result| match result {
                    LeakResult::Error(reason)
                        if UNREACHABLE_TAGS.contains(&reason.code.as_str()) =>
                    {
                        Some(reason.detail.clone().unwrap_or_default())
                    }
                    _ => None,
                })
                .collect();
            tracing::warn!(
                "VPN leak check could not reach the relay ({} of {}), the VPN stays in use: {}",
                count,
                self.options.unreachable_limit,
                messages.join("; ")
            );
            self.unreachable = count;
            let previous = self.last_leak.clone();
            self.tunnel_up(client, ip, tunnel_ip, previous).await;
        } else if all_passed_or_skipped(&leak) {
            self.verified = Some((ip.clone(), tunnel_ip.clone(), netns, now));
            self.unreachable = 0;
            self.tunnel_up(client, ip, tunnel_ip, leak).await;
        } else {
            self.verified = None;
            self.unreachable = 0;
            self.tunnel_up(client, ip, tunnel_ip, leak).await;
        }
    }

    fn tolerated(&self, ip: &str, tunnel_ip: &str, leak: &LeakStatus) -> bool {
        let Some((old_ip, old_tunnel, old_netns, _)) = &self.verified else {
            return false;
        };
        if old_ip != ip || old_tunnel != tunnel_ip || *old_netns != self.netns {
            return false;
        }
        let sides = [
            (Side::Torrent, &leak.torrent, &self.last_leak.torrent),
            (Side::Proxy, &leak.proxy, &self.last_leak.proxy),
        ];
        let unanswered: Vec<Side> = [(Side::Torrent, &leak.torrent), (Side::Proxy, &leak.proxy)]
            .into_iter()
            .filter(|(_, result)| match result {
                LeakResult::Error(reason) => UNREACHABLE_TAGS.contains(&reason.code.as_str()),
                _ => false,
            })
            .map(|(side, _)| side)
            .collect();
        !unanswered.is_empty()
            && self.unreachable + 1 < self.options.unreachable_limit
            && sides.iter().all(|(side, result, previous)| {
                if unanswered.contains(side) {
                    status::passed(previous)
                } else {
                    passed_or_skipped(result)
                }
            })
    }

    async fn tunnel_up(
        &mut self,
        client: &GluetunClient,
        ip: String,
        tunnel_ip: String,
        leak: LeakStatus,
    ) {
        let state = VpnState::Up {
            provider: self.options.config.provider.clone(),
            public_ip: ip,
            tunnel_ip: tunnel_ip.clone(),
            netns: self.netns,
        };
        self.put_tunnel(state, leak.clone());
        match &leak.torrent {
            LeakResult::Ok => {
                let reply = client.forwarded_port().await;
                self.listen_port(reply);
            }
            LeakResult::Skipped | LeakResult::Pending | LeakResult::DirectUnreachable => {}
            LeakResult::Error(_) => {
                self.last_port = None;
                self.publish_status(|status| status.port = None);
            }
        }
    }

    fn listen_port(&mut self, reply: Result<i64, GluetunError>) -> u16 {
        match reply {
            Ok(n) if n >= FIRST_UNPRIVILEGED_PORT => {
                if let Ok(port) = u16::try_from(n) {
                    self.put_port(Some(PortState::Forwarded {
                        port,
                        since: Utc::now(),
                    }));
                    return port;
                }
                self.forward_failed(
                    &Result::<i64, GluetunError>::Ok(n),
                    self.last_forwarded().unwrap_or(self.options.config.port),
                )
            }
            Ok(n) if n > 0 => self.forward_failed(
                &Ok(n),
                self.last_forwarded().unwrap_or(self.options.config.port),
            ),
            other => {
                if let Some(last) = self.last_forwarded() {
                    self.forward_failed(&other, last)
                } else if let Some(PortState::Failed { last, .. }) = &self.last_port {
                    let last = *last;
                    self.forward_failed(&other, last)
                } else {
                    let port = self.options.config.port;
                    self.put_port(Some(PortState::Static(port)));
                    port
                }
            }
        }
    }

    fn last_forwarded(&self) -> Option<u16> {
        match &self.last_port {
            Some(PortState::Forwarded { port, .. }) => Some(*port),
            Some(PortState::Failed { last, .. }) => Some(*last),
            _ => None,
        }
    }

    fn forward_failed(&mut self, reply: &Result<i64, GluetunError>, last: u16) -> u16 {
        let message = forward_error(reply);
        let value = PortState::Failed {
            reason: Reason::with_detail("port_forward_failed", message),
            last,
        };
        if self.last_port.as_ref() == Some(&value) {
            return last;
        }
        if let PortState::Failed { reason, last } = &value {
            tracing::warn!(
                "VPN port forwarding: {}; listening on {last}",
                status::describe(reason)
            );
        }
        self.last_port = Some(value.clone());
        self.publish_status(|status| status.port = Some(value));
        last
    }

    fn put_port(&mut self, value: Option<PortState>) {
        if self.last_port == value {
            return;
        }
        self.last_port.clone_from(&value);
        self.publish_status(|status| status.port = value);
    }

    fn down(&mut self, reason: Reason) {
        self.put_tunnel(VpnState::Down(reason), LeakStatus::default());
        self.verified = None;
        self.unreachable = 0;
        self.last_port = None;
    }

    fn connecting(&mut self) {
        self.put_tunnel(VpnState::Connecting, LeakStatus::default());
        self.verified = None;
    }

    fn expected_up_by(&self) -> Option<Instant> {
        self.starting
            .then(|| self.started_at + self.options.startup_grace)
    }

    /// What to log about the tunnel for `vpn_state`, which may be the state it
    /// was already in: the end of the grace period is an error of its own.
    fn down_log(&mut self, vpn_state: &VpnState) -> Option<DownLog> {
        let reason = match vpn_state {
            VpnState::Off | VpnState::Up { .. } => {
                self.starting = false;
                return None;
            }
            VpnState::Connecting => Reason::new("vpn_connecting"),
            VpnState::Down(reason) => reason.clone(),
        };
        let changed = self.last_vpn != *vpn_state;
        let is_down = matches!(vpn_state, VpnState::Down(_));
        if !self.starting {
            return (changed && is_down).then_some(DownLog::Down(reason));
        }
        if is_down && !STARTING_REASONS.contains(&reason.code.as_str()) {
            self.starting = false;
            return Some(DownLog::Down(reason));
        }
        if self.started_at.elapsed() >= self.options.startup_grace {
            self.starting = false;
            return Some(DownLog::NotUpInTime(reason));
        }
        (changed && is_down).then_some(DownLog::Starting(reason))
    }

    fn put_tunnel(&mut self, vpn_state: VpnState, leak: LeakStatus) {
        match self.down_log(&vpn_state) {
            Some(DownLog::Starting(reason)) => {
                tracing::info!("VPN not up yet: {}", status::describe(&reason));
            }
            Some(DownLog::NotUpInTime(reason)) => tracing::error!(
                "VPN still not up after {} seconds: {}",
                self.started_at.elapsed().as_secs(),
                status::describe(&reason)
            ),
            Some(DownLog::Down(reason)) => {
                tracing::error!("VPN down: {}", status::describe(&reason));
            }
            None => {}
        }
        if self.last_vpn == vpn_state && self.last_leak == leak {
            return;
        }
        self.log_leak_check(&leak);
        let status = {
            let mut status = status::current();
            status.vpn = vpn_state.clone();
            status.leak = leak.clone();
            status.warnings.clone_from(&self.options.config.warnings);
            status.expected_up_by = self.expected_up_by();
            status
        };
        status::publish(&status);
        self.last_vpn = vpn_state;
        self.last_leak = leak;
    }

    fn log_leak_check(&self, leak: &LeakStatus) {
        for (side, result, old) in [
            ("torrent", &leak.torrent, &self.last_leak.torrent),
            ("proxy", &leak.proxy, &self.last_leak.proxy),
        ] {
            let _ = side;
            if result != old
                && let LeakResult::Error(reason) = result
            {
                tracing::error!("VPN leak check failed: {}", status::describe(reason));
            }
        }
        if leak.proxy == LeakResult::DirectUnreachable && self.last_leak.proxy != leak.proxy {
            tracing::warn!(
                "VPN leak check: direct request to the relay failed; proxy verified against the VPN's public address only"
            );
        }
    }

    fn publish_status(&self, update: impl FnOnce(&mut StatusSnapshot)) {
        let mut current = status::current();
        update(&mut current);
        current.warnings.clone_from(&self.options.config.warnings);
        status::publish(&current);
    }

    fn unreachable_reason(dir: &Path) -> Reason {
        Self::last_error(dir, "vpn_unreachable")
    }

    /// The last failure line in the tail of gluetun.log, or the fallback.
    fn last_error(dir: &Path, fallback: &str) -> Reason {
        if let Some(line) = gluetun_log_tail(dir)
            .and_then(|tail| {
                tail.lines()
                    .rev()
                    .find(|line| failure_line(line))
                    .map(str::to_owned)
            })
            .map(|line| strip_timestamp(&line))
        {
            Reason::with_detail("vpn_down", line)
        } else {
            Reason::new(fallback)
        }
    }
}

fn all_passed_or_skipped(leak: &LeakStatus) -> bool {
    [&leak.torrent, &leak.proxy]
        .into_iter()
        .all(|result| *result == LeakResult::Skipped || status::passed(result))
}

fn passed_or_skipped(result: &LeakResult) -> bool {
    *result == LeakResult::Skipped || status::passed(result)
}

fn forward_error(reply: &Result<i64, GluetunError>) -> String {
    match reply {
        Ok(n) if *n > 0 => format!(
            "the provider forwarded port {n}, below 1024, which the built-in client cannot listen on inside the VPN"
        ),
        Ok(_) => "gluetun reports no forwarded port".to_owned(),
        Err(GluetunError::HttpStatus(status)) => format!("gluetun answered {status}"),
        Err(GluetunError::Message(message)) => message.clone(),
        Err(GluetunError::InvalidJson) => "gluetun sent an invalid response".to_owned(),
    }
}

enum LoopStatus {
    Ok,
    Applying,
    Down(Reason),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoopStatusFile {
    pub hash: Option<String>,
    pub dropped: Vec<String>,
    pub invalid: u32,
}

/// Parses `<gluetun_dir>/loop-status`; unknown lines are ignored.
pub fn parse_loop_status(body: &str) -> LoopStatusFile {
    let mut parsed = LoopStatusFile::default();
    for line in body.lines().filter(|line| !line.trim().is_empty()) {
        let Some((key, value)) = line.trim().split_once('=') else {
            continue;
        };
        match key {
            "hash" => parsed.hash = Some(value.trim().to_owned()),
            "dropped" => {
                parsed.dropped = value
                    .split(',')
                    .map(str::trim)
                    .filter(|key| !key.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            "invalid" => {
                parsed.invalid = value.trim().parse::<u32>().unwrap_or(0);
            }
            _ => {}
        }
    }
    parsed
}

/// Reads `<gluetun_dir>/loop-status`, `None` when missing/unreadable.
pub fn read_loop_status(dir: &Path) -> Option<LoopStatusFile> {
    std::fs::read_to_string(dir.join("loop-status"))
        .ok()
        .map(|body| parse_loop_status(&body))
}

/// Reads `(major, minor, inode)` of what `link` points at
/// (`read_netns/1`); missing/unreadable is `None`.
pub fn read_netns(link: &Path) -> Option<NetnsId> {
    let metadata = std::fs::metadata(link).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Some(NetnsId {
            major: metadata.dev(),
            minor: 0,
            inode: metadata.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

/// `vpn-exec ip -4 -o addr show dev <interface>` (`tunnel_ip_command/2`).
pub fn tunnel_ip_command<'a>(interface: &str, vpn_exec: &'a str) -> (&'a str, Vec<String>) {
    (
        vpn_exec,
        vec![
            "ip".to_owned(),
            "-4".to_owned(),
            "-o".to_owned(),
            "addr".to_owned(),
            "show".to_owned(),
            "dev".to_owned(),
            interface.to_owned(),
        ],
    )
}

/// Reads the first IPv4 address of the tunnel interface (`read_tunnel_ip/2`).
pub fn read_tunnel_ip(interface: &str, vpn_exec: &str) -> Result<String, String> {
    let (command, args) = tunnel_ip_command(interface, vpn_exec);
    let output = std::process::Command::new(command)
        .args(&args)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!("{:?}", output.status.code()));
    }
    parse_tunnel_ip(&String::from_utf8_lossy(&output.stdout))
}

/// Extracts the IPv4 address from `ip -4 -o addr` output (`parse_tunnel_ip/1`).
pub fn parse_tunnel_ip(output: &str) -> Result<String, String> {
    let regex = Regex::new(r"\binet (\d+\.\d+\.\d+\.\d+)/").map_err(|e| e.to_string())?;
    let Some(captures) = regex.captures(output) else {
        return Err("no_tunnel_address".to_owned());
    };
    let address = captures
        .get(1)
        .map(|m| m.as_str())
        .ok_or_else(|| "no_tunnel_address".to_owned())?;
    address
        .parse::<std::net::Ipv4Addr>()
        .map_err(|_| "no_tunnel_address".to_owned())?;
    Ok(address.to_owned())
}

/// The last `bytes` of `<dir>/gluetun.log` (`read_tail/2`).
pub fn gluetun_log_tail(dir: &Path) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let path = dir.join("gluetun.log");
    let mut file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    let start = size.saturating_sub(LOG_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer).ok()?;
    Some(String::from_utf8_lossy(&buffer).into_owned())
}

fn failure_line(line: &str) -> bool {
    line.contains("ERROR") || line.contains("WARN [openvpn] TLS Error")
}

fn strip_timestamp(line: &str) -> String {
    let regex =
        Regex::new(r"^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:?\d{2})?\s*");
    let trimmed = line.trim();
    match regex {
        Ok(regex) => regex.replace(trimmed, "").into_owned(),
        Err(_) => trimmed.to_owned(),
    }
}

/// A status snapshot helper used by tests of the gate.
pub fn snapshot() -> StatusSnapshot {
    status::current()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]
    #![cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            unused_imports,
            reason = "the mock gluetun serves only the Linux-only gate tests"
        )
    )]

    use super::*;
    use crate::config::VpnConfig;
    use crate::status::LeakResult;
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;
    use axum::{Json, Router};
    use serde_json::json;
    use std::sync::Mutex;

    struct MockState {
        status: String,
        public_ip: Option<String>,
        forwarded_port: Option<i64>,
        requests: Vec<String>,
    }

    async fn vpn_status(
        State(state): State<Arc<Mutex<MockState>>>,
        headers: HeaderMap,
    ) -> Response {
        let mut guard = state.lock().unwrap();
        guard.requests.push(format!(
            "status key={}",
            headers
                .get("x-api-key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
        ));
        Json(json!({ "status": guard.status })).into_response()
    }

    async fn public_ip(State(state): State<Arc<Mutex<MockState>>>) -> Response {
        state.lock().unwrap().requests.push("public_ip".to_owned());
        Json(json!({ "public_ip": state.lock().unwrap().public_ip.clone() })).into_response()
    }

    async fn portforward(State(state): State<Arc<Mutex<MockState>>>) -> Response {
        state
            .lock()
            .unwrap()
            .requests
            .push("portforward".to_owned());
        Json(json!({ "port": state.lock().unwrap().forwarded_port })).into_response()
    }

    async fn spawn_mock(state: Arc<Mutex<MockState>>) -> String {
        let app = Router::new()
            .route("/v1/vpn/status", get(vpn_status))
            .route("/v1/publicip/ip", get(public_ip))
            .route("/v1/portforward", get(portforward))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://127.0.0.1:{port}")
    }

    fn test_config(dir: &Path) -> VpnConfig {
        use crate::config::VpnSection;
        let section = VpnSection {
            enabled: true,
            provider: Some("mullvad".to_owned()),
            r#type: Some("wireguard".to_owned()),
            wireguard_private_key: Some("key".to_owned()),
            ..VpnSection::default()
        };
        VpnConfig {
            enabled: true,
            provider: Some("mullvad".to_owned()),
            r#type: Some("wireguard".to_owned()),
            section,
            interface: "wg0".to_owned(),
            env_vpn_names: Vec::new(),
            gluetun_dir: dir.to_owned(),
            tunnel_torrents: true,
            port: 51_413,
            control_port: 47_800,
            proxy_port: 47_801,
            api_port: 3_030,
            warnings: Vec::new(),
        }
    }

    fn gluetun_dir(preflight: &str, loop_status: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("preflight"), preflight).unwrap();
        std::fs::write(dir.path().join("apikey"), "test-api-key").unwrap();
        std::fs::write(dir.path().join("proxyauth"), "mydia:pw").unwrap();
        if let Some(loop_status) = loop_status {
            std::fs::write(dir.path().join("loop-status"), loop_status).unwrap();
        }
        std::fs::write(
            dir.path().join("gluetun.log"),
            "2026-11-04T19:52:12Z ERROR[openvpn] auth failed\n",
        )
        .unwrap();
        dir
    }

    #[tokio::test]
    #[cfg(target_os = "linux")]
    async fn running_tunnel_with_passing_leak_check_sets_proxy_ready() {
        vpn::reset();
        status::reset();
        let mock = Arc::new(Mutex::new(MockState {
            status: "running".to_owned(),
            public_ip: Some("203.0.113.9".to_owned()),
            forwarded_port: Some(51_413),
            requests: Vec::new(),
        }));
        let base_url = spawn_mock(mock.clone()).await;
        let dir = gluetun_dir("tun=ok\nnet_admin=ok\n", None);
        let config = test_config(dir.path());
        let mut options = GateOptions::new(config, None);
        options.base_url = Some(base_url);
        options.tunnel_ip = Some(Arc::new(|_| Ok("10.0.0.2".to_owned())));
        options.netns = Some(Arc::new(|| {
            Some(NetnsId {
                major: 1,
                minor: 2,
                inode: 3,
            })
        }));
        options.leak_check = Some(Arc::new(|public_ip: String| {
            Box::pin(async move {
                assert_eq!(public_ip, "203.0.113.9");
                LeakReport {
                    torrent: LeakResult::Ok,
                    proxy: LeakResult::Ok,
                }
            }) as Pin<Box<dyn Future<Output = LeakReport> + Send>>
        }));
        let mut gate = Gate::new(options);
        gate.initialize();
        assert!(!vpn::proxy_ready());
        gate.poll().await;

        let snapshot = status::current();
        assert!(matches!(snapshot.vpn, VpnState::Up { .. }), "{snapshot:?}");
        assert_eq!(snapshot.leak.proxy, LeakResult::Ok);
        assert_eq!(
            snapshot.port,
            Some(PortState::Forwarded {
                port: 51_413,
                since: snapshot_port_since(&snapshot),
            })
        );
        assert!(!snapshot.starting());
        assert!(vpn::proxy_ready());
        assert_eq!(
            vpn::proxy_headers()[0],
            (
                "proxy-authorization".to_owned(),
                "Basic bXlkaWE6cHc=".to_owned()
            )
        );
        let guard = mock.lock().unwrap();
        assert!(
            guard
                .requests
                .iter()
                .any(|r| r.contains("key=test-api-key"))
        );
        assert_eq!(
            guard.requests.iter().filter(|r| *r == "public_ip").count(),
            1
        );
        status::reset();
        vpn::reset();
    }

    fn snapshot_port_since(snapshot: &StatusSnapshot) -> chrono::DateTime<Utc> {
        match &snapshot.port {
            Some(PortState::Forwarded { since, .. }) => *since,
            other => panic!("expected forwarded port, got {other:?}"),
        }
    }

    #[tokio::test]
    #[cfg(target_os = "linux")]
    async fn falls_back_to_last_log_error_and_clears_proxy_ready() {
        vpn::reset();
        status::reset();
        let mock = Arc::new(Mutex::new(MockState {
            status: "stopped".to_owned(),
            public_ip: None,
            forwarded_port: None,
            requests: Vec::new(),
        }));
        let base_url = spawn_mock(mock).await;
        let dir = gluetun_dir("tun=ok\n", None);
        let config = test_config(dir.path());
        let mut options = GateOptions::new(config, None);
        options.base_url = Some(base_url);
        options.netns = Some(Arc::new(|| {
            Some(NetnsId {
                major: 1,
                minor: 2,
                inode: 3,
            })
        }));
        let mut gate = Gate::new(options);
        gate.initialize();
        gate.poll().await;
        let snapshot = status::current();
        let VpnState::Down(reason) = &snapshot.vpn else {
            panic!("expected down, got {:?}", snapshot.vpn);
        };
        assert_eq!(reason.code, "vpn_down");
        assert_eq!(reason.detail.as_deref(), Some("ERROR[openvpn] auth failed"));
        assert!(!vpn::proxy_ready());
        assert!(vpn::blocking_message().is_some());
        status::reset();
        vpn::reset();
    }

    #[tokio::test]
    #[cfg(target_os = "linux")]
    async fn preflight_missing_and_settings_hash_gate_the_tunnel() {
        vpn::reset();
        status::reset();
        let dir = gluetun_dir("tun=missing\n", None);
        let config = test_config(dir.path());
        let mut gate = Gate::new(GateOptions::new(config.clone(), None));
        gate.initialize();
        gate.poll().await;
        let snapshot = status::current();
        assert_eq!(snapshot.vpn, VpnState::Down(Reason::new("missing_tun")));

        // A settings hash waits for the loop to apply it, then fails over to
        // connecting (past the timeout) or continues when it matches.
        let dir = gluetun_dir(
            "tun=ok\n",
            Some("hash=abc\ndropped=WIREGUARD_PRIVATE_KEY\n"),
        );
        let config = test_config(dir.path());
        let mut options = GateOptions::new(config.clone(), Some("abc".to_owned()));
        options.apply_timeout = Duration::from_millis(5);
        let mut gate = Gate::new(options);
        gate.initialize();
        gate.poll().await;
        let snapshot = status::current();
        let VpnState::Down(reason) = &snapshot.vpn else {
            panic!("expected rejected settings, got {:?}", snapshot.vpn);
        };
        assert_eq!(reason.code, "vpn_settings_rejected");
        assert_eq!(reason.detail.as_deref(), Some("WIREGUARD_PRIVATE_KEY"));

        let dir = gluetun_dir("tun=ok\n", Some("hash=other\n"));
        let config = test_config(dir.path());
        let mut options = GateOptions::new(config, Some("abc".to_owned()));
        options.apply_timeout = Duration::from_millis(1);
        let mut gate = Gate::new(options);
        gate.initialize();
        tokio::time::sleep(Duration::from_millis(3)).await;
        gate.poll().await;
        let snapshot = status::current();
        assert_eq!(
            snapshot.vpn,
            VpnState::Down(Reason::new("vpn_apply_timeout"))
        );
    }

    fn down_state(code: &str) -> VpnState {
        VpnState::Down(Reason::new(code))
    }

    /// Runs `state` through the log decision and makes it the current state,
    /// as `put_tunnel` does.
    fn observe(gate: &mut Gate, state: VpnState) -> Option<DownLog> {
        let log = gate.down_log(&state);
        gate.last_vpn = state;
        log
    }

    fn test_gate() -> (Gate, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let options = GateOptions::new(test_config(dir.path()), None);
        (Gate::new(options), dir)
    }

    #[test]
    fn a_starting_vpn_is_an_error_only_once_the_grace_period_is_over() {
        let (mut gate, _dir) = test_gate();
        let unreachable = Reason::new("vpn_unreachable");
        assert_eq!(
            observe(&mut gate, down_state("vpn_unreachable")),
            Some(DownLog::Starting(unreachable.clone()))
        );
        assert_eq!(observe(&mut gate, down_state("vpn_unreachable")), None);
        assert_eq!(observe(&mut gate, VpnState::Connecting), None);
        assert_eq!(
            observe(
                &mut gate,
                VpnState::Down(Reason::with_detail("vpn_down", "ERROR last week"))
            ),
            Some(DownLog::Starting(Reason::with_detail(
                "vpn_down",
                "ERROR last week"
            )))
        );
        assert_eq!(
            observe(&mut gate, down_state("vpn_unreachable")),
            Some(DownLog::Starting(unreachable.clone()))
        );
        // The state does not change, the time does.
        gate.options.startup_grace = Duration::ZERO;
        assert_eq!(
            observe(&mut gate, down_state("vpn_unreachable")),
            Some(DownLog::NotUpInTime(unreachable))
        );
        assert_eq!(observe(&mut gate, down_state("vpn_unreachable")), None);
        assert_eq!(
            observe(&mut gate, down_state("vpn_down")),
            Some(DownLog::Down(Reason::new("vpn_down")))
        );
    }

    #[test]
    fn a_vpn_stuck_connecting_is_an_error_after_the_grace_period() {
        let (mut gate, _dir) = test_gate();
        assert_eq!(observe(&mut gate, VpnState::Connecting), None);
        gate.options.startup_grace = Duration::ZERO;
        assert_eq!(
            observe(&mut gate, VpnState::Connecting),
            Some(DownLog::NotUpInTime(Reason::new("vpn_connecting")))
        );
        assert_eq!(observe(&mut gate, VpnState::Connecting), None);
    }

    #[test]
    fn a_vpn_that_was_up_or_cannot_start_is_an_error_at_once() {
        let (mut gate, _dir) = test_gate();
        let up = VpnState::Up {
            provider: None,
            public_ip: "203.0.113.9".to_owned(),
            tunnel_ip: "10.0.0.2".to_owned(),
            netns: None,
        };
        assert_eq!(observe(&mut gate, up), None);
        assert_eq!(
            observe(&mut gate, down_state("vpn_unreachable")),
            Some(DownLog::Down(Reason::new("vpn_unreachable")))
        );

        let (mut gate, _dir) = test_gate();
        assert_eq!(
            observe(&mut gate, down_state("missing_tun")),
            Some(DownLog::Down(Reason::new("missing_tun")))
        );
    }

    /// Quiet is all the grace period is: the VPN blocks torrents and requests
    /// from the first moment.
    #[tokio::test]
    #[cfg(target_os = "linux")]
    async fn a_starting_vpn_still_blocks_everything() {
        vpn::reset();
        status::reset();
        let (mut gate, _dir) = test_gate();
        gate.initialize();
        assert!(status::current().starting());
        gate.poll().await;
        let snapshot = status::current();
        assert_eq!(snapshot.vpn, down_state("vpn_unreachable"));
        assert!(snapshot.starting());
        assert!(!vpn::proxy_ready());
        assert!(vpn::blocking_message().is_some());
        assert!(snapshot.torrent_blocking_reason().is_some());

        gate.options.startup_grace = Duration::ZERO;
        gate.poll().await;
        assert!(!gate.starting);
        status::reset();
        vpn::reset();
    }

    #[test]
    fn loop_status_netns_and_tunnel_ip_parsers() {
        let parsed = parse_loop_status("hash=abc\ndropped=a, b,,c\ninvalid=2\nunknown=x\n");
        assert_eq!(parsed.hash.as_deref(), Some("abc"));
        assert_eq!(parsed.dropped, ["a", "b", "c"]);
        assert_eq!(parsed.invalid, 2);
        assert_eq!(
            parse_tunnel_ip(
                "2: wg0    inet 10.64.0.2/32 scope global wg0\\       valid_lft forever"
            ),
            Ok("10.64.0.2".to_owned())
        );
        assert!(parse_tunnel_ip("nothing here").is_err());
        assert!(parse_tunnel_ip("inet 999.1.1.1/32").is_err());
        assert_eq!(
            tunnel_ip_command("wg0", "vpn-exec"),
            (
                "vpn-exec",
                vec!["ip", "-4", "-o", "addr", "show", "dev", "wg0"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            )
        );
        assert_eq!(
            strip_timestamp("2026-11-04T19:52:12Z ERROR[openvpn] auth failed"),
            "ERROR[openvpn] auth failed"
        );
        assert!(!failure_line("2026-11-04T19:52:12Z INFO all good"));
        assert!(failure_line(
            "2026-11-04T19:52:12Z WARN [openvpn] TLS Error: handshake"
        ));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn gate_preflight_is_unsupported_off_linux() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("preflight"), "net_admin=ok\n").unwrap();
        assert_eq!(
            Gate::preflight(dir.path()).unwrap_err().code,
            "unsupported_platform"
        );
    }
}
