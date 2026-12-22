//! Runs `rqbit server` as a child process and keeps it running
//! (`Mydia.Downloads.BuiltIn.Engine`).
//!
//! One task owns the child. It restarts it with backoff up to five times,
//! then holds a crash until [`Engine::restart`]. While torrents are tunneled
//! the child is `vpn-exec rqbit ...`, which enters the VPN's network
//! namespace and then execs rqbit in place, so the pid is rqbit's; such an
//! engine never starts without the tunnel's address to listen on.
//!
//! The child cannot outlive the server: a clean stop terminates it, dropping
//! the task kills it, a [`super::watchdog`] terminates it when the server
//! itself is killed, and `<state_dir>/rqbit.pid` lets the next start kill one
//! that still got away (Elixir's file format, so a switch between the two
//! servers is covered as well).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use mydia_vpn::status::{NetnsId, Reason};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::config::{BuiltInConfig, find_executable, secret_name};
use super::process;
use super::status::{BlockReason, EngineState, StatusCell};
use super::watchdog::Watchdog;

const MAX_RESTARTS: u32 = 5;
/// An rqbit that ran this long starts over with a full restart budget.
const STABLE: Duration = Duration::from_mins(1);
pub(super) const KILL_WAIT: Duration = Duration::from_secs(5);
const DEFAULT_BACKOFF: Duration = Duration::from_secs(2);

/// How to run the engine. Tests replace the programs, the backoff and the
/// extra environment.
#[derive(Debug, Clone)]
pub struct EngineOptions {
    pub rqbit_path: String,
    pub vpn_exec_path: String,
    pub backoff: Duration,
    /// Set in the child's environment, over what it inherits.
    pub env: Vec<(String, String)>,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            rqbit_path: "rqbit".to_owned(),
            vpn_exec_path: "vpn-exec".to_owned(),
            backoff: DEFAULT_BACKOFF,
            env: Vec::new(),
        }
    }
}

/// The engine's HTTP basic auth.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("password", &"[redacted]")
            .finish()
    }
}

/// What rqbit listens on. A different target restarts it: the VPN rebuilds
/// its namespace when the holder dies, and an rqbit left in the old one has
/// no tunnel, so a new namespace counts like a new port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub port: u16,
    /// The tunnel address; `None` when torrents are not tunneled.
    pub listen_ip: Option<String>,
    pub netns: Option<NetnsId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    /// There is no crash to restart from.
    #[error("the engine has not crashed")]
    NotCrashed,
    /// The engine task ended.
    #[error("the engine is gone")]
    Gone,
}

enum Request {
    Start(Target),
    Stop(BlockReason),
    Restart,
}

struct Message {
    request: Request,
    reply: oneshot::Sender<Result<(), EngineError>>,
}

/// A handle on the engine task. The task ends, killing rqbit, once every
/// handle is dropped.
#[derive(Clone)]
pub struct Engine {
    tx: mpsc::Sender<Message>,
}

impl Engine {
    /// Kills a child a crashed server left behind and starts the task. With
    /// `autostart` rqbit starts at once on the configured port; a tunneled
    /// engine waits for the VPN gate instead.
    #[must_use]
    pub fn spawn(
        config: Arc<BuiltInConfig>,
        credentials: Credentials,
        status: StatusCell,
        options: EngineOptions,
        autostart: bool,
    ) -> (Self, tokio::task::JoinHandle<()>) {
        let (tx, rx) = mpsc::channel(8);
        let actor = Actor {
            config,
            credentials,
            status,
            options,
            child: None,
            target: None,
            desired: false,
            crashed: false,
            restarts: 0,
            respawn_at: None,
            reported: None,
        };
        (Self { tx }, tokio::spawn(actor.run(rx, autostart)))
    }

    async fn call(&self, request: Request) -> Result<(), EngineError> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(Message { request, reply })
            .await
            .map_err(|_| EngineError::Gone)?;
        answer.await.map_err(|_| EngineError::Gone)?
    }

    /// Runs rqbit on `target`. Repeating the current target changes nothing,
    /// whether the child is up, waiting out a backoff or crashed.
    pub async fn start(&self, target: Target) -> Result<(), EngineError> {
        self.call(Request::Start(target)).await
    }

    /// Stops rqbit and returns once it is gone.
    pub async fn stop(&self, reason: BlockReason) -> Result<(), EngineError> {
        self.call(Request::Stop(reason)).await
    }

    /// Spawns rqbit again after a crash; refused unless the engine crashed
    /// while meant to run.
    pub async fn restart(&self) -> Result<(), EngineError> {
        self.call(Request::Restart).await
    }
}

/// rqbit's arguments. The rate limits and listen options are global, so they
/// come before `server start`. `--listen-ip` pins the sockets to the tunnel
/// address so inbound UDP is answered from it. `--fastresume` keeps each
/// torrent's have-bitfield in the state directory; without it rqbit re-hashes
/// every torrent on every start, which with the VPN means every reconnect.
#[must_use]
pub fn args(config: &BuiltInConfig, port: u16, listen_ip: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--http-api-listen-addr".to_owned(),
        format!("127.0.0.1:{}", config.api_port),
        "--listen-port".to_owned(),
        port.to_string(),
    ];
    let bps = |limit: Option<u64>| limit.map(|bps| bps.to_string());
    let optional = [
        ("--bind-device", config.tunnel.clone()),
        ("--ratelimit-download", bps(config.download_limit_bps)),
        ("--ratelimit-upload", bps(config.upload_limit_bps)),
    ];
    if let Some(ip) = listen_ip {
        args.extend(["--listen-ip".to_owned(), ip.to_owned()]);
    }
    args.push("--disable-upnp-port-forward".to_owned());
    for (flag, value) in optional {
        if let Some(value) = value {
            args.extend([flag.to_owned(), value]);
        }
    }
    args.extend(
        ["server", "start", "--fastresume", "--persistence-location"].map(ToOwned::to_owned),
    );
    args.extend([config.state_dir.clone(), config.download_path.clone()]);
    args
}

/// The program and arguments to spawn: tunneled, `vpn-exec` takes the
/// program's name (it allowlists it), never a path.
#[must_use]
pub fn command(
    config: &BuiltInConfig,
    rqbit: &Path,
    vpn_exec: &Path,
    args: Vec<String>,
) -> (PathBuf, Vec<String>) {
    if config.tunnel.is_some() {
        let mut wrapped = vec!["rqbit".to_owned()];
        wrapped.extend(args);
        (vpn_exec.to_path_buf(), wrapped)
    } else {
        (rqbit.to_path_buf(), args)
    }
}

#[must_use]
pub fn pid_file(state_dir: &str) -> PathBuf {
    Path::new(state_dir).join("rqbit.pid")
}

/// `File.mkdir_p/1`'s reason, as Elixir prints it.
fn posix(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "eacces".to_owned(),
        std::io::ErrorKind::NotFound => "enoent".to_owned(),
        std::io::ErrorKind::AlreadyExists => "eexist".to_owned(),
        std::io::ErrorKind::NotADirectory => "enotdir".to_owned(),
        std::io::ErrorKind::ReadOnlyFilesystem => "erofs".to_owned(),
        std::io::ErrorKind::StorageFull => "enospc".to_owned(),
        _ => error.to_string(),
    }
}

struct Running {
    child: Child,
    pid: Option<u32>,
    started_at: Instant,
    /// Terminates rqbit when this process dies; dropping it disarms it once
    /// rqbit is gone.
    _watchdog: Option<Watchdog>,
}

struct Actor {
    config: Arc<BuiltInConfig>,
    credentials: Credentials,
    status: StatusCell,
    options: EngineOptions,
    child: Option<Running>,
    target: Option<Target>,
    /// Whether rqbit is meant to run.
    desired: bool,
    crashed: bool,
    restarts: u32,
    respawn_at: Option<Instant>,
    /// Status is written only when the state changes, so the gate repeating
    /// a stop does not publish it again.
    reported: Option<EngineState>,
}

enum Wake {
    Message(Option<Message>),
    Exited(std::io::Result<std::process::ExitStatus>),
    Respawn,
}

impl Actor {
    async fn run(mut self, mut rx: mpsc::Receiver<Message>, autostart: bool) {
        kill_stale(&self.config.state_dir).await;
        if autostart {
            let port = self.config.port;
            self.status.update(|status| status.static_port = Some(port));
            self.target = Some(Target {
                port,
                listen_ip: None,
                netns: None,
            });
            self.desired = true;
            self.spawn_child().await;
        }
        loop {
            let respawn_at = self.respawn_at;
            let wake = tokio::select! {
                message = rx.recv() => Wake::Message(message),
                exit = wait(self.child.as_mut()) => Wake::Exited(exit),
                () = sleep_until(respawn_at) => Wake::Respawn,
            };
            match wake {
                Wake::Message(Some(message)) => {
                    let result = self.handle(message.request).await;
                    let _ = message.reply.send(result);
                }
                Wake::Message(None) => {
                    self.kill_child().await;
                    return;
                }
                Wake::Exited(exit) => self.exited(exit).await,
                Wake::Respawn => {
                    self.respawn_at = None;
                    if self.desired && self.child.is_none() {
                        self.spawn_child().await;
                    }
                }
            }
        }
    }

    async fn handle(&mut self, request: Request) -> Result<(), EngineError> {
        match request {
            Request::Start(target) => {
                if self.desired && self.target.as_ref() == Some(&target) {
                    return Ok(());
                }
                self.kill_child().await;
                self.target = Some(target);
                self.desired = true;
                self.restarts = 0;
                self.crashed = false;
                self.spawn_child().await;
                Ok(())
            }
            // A stop also ends a crash, so a restart cannot spawn rqbit while
            // the VPN gate holds it down.
            Request::Stop(reason) => {
                self.desired = false;
                self.crashed = false;
                self.kill_child().await;
                self.report(EngineState::Stopped(reason));
                Ok(())
            }
            Request::Restart => {
                if !(self.crashed && self.desired && self.target.is_some()) {
                    return Err(EngineError::NotCrashed);
                }
                self.restarts = 0;
                self.crashed = false;
                self.respawn_at = None;
                self.spawn_child().await;
                Ok(())
            }
        }
    }

    async fn exited(&mut self, exit: std::io::Result<std::process::ExitStatus>) {
        let Some(running) = self.child.take() else {
            return;
        };
        let code = exit
            .as_ref()
            .map_or(-1, |status| process::exit_code(*status));
        tracing::error!(code, "rqbit exited");
        remove_pid_file(&self.config.state_dir).await;
        if running.started_at.elapsed() >= STABLE {
            self.restarts = 0;
        }
        if self.restarts >= MAX_RESTARTS {
            self.crash(BlockReason::EngineExit(code), self.restarts);
            return;
        }
        let delay = self.options.backoff * 2_u32.pow(self.restarts);
        self.restarts += 1;
        self.respawn_at = Some(Instant::now() + delay);
        self.report(EngineState::Starting);
    }

    fn report(&mut self, state: EngineState) {
        if self.reported.as_ref() == Some(&state) {
            return;
        }
        self.reported = Some(state.clone());
        self.status.update(|status| status.engine = state);
    }

    fn crash(&mut self, reason: BlockReason, restarts: u32) {
        self.crashed = true;
        self.report(EngineState::Crashed { reason, restarts });
    }

    async fn spawn_child(&mut self) {
        let Some(target) = self.target.clone() else {
            return;
        };
        let tunneled = self.config.tunnel.is_some();
        let Some(rqbit) = find_executable(&self.options.rqbit_path) else {
            self.crash(BlockReason::RqbitNotFound, 0);
            return;
        };
        let vpn_exec = if tunneled {
            let Some(path) = find_executable(&self.options.vpn_exec_path) else {
                self.crash(BlockReason::Vpn(Reason::new("vpn_exec_not_found")), 0);
                return;
            };
            path
        } else {
            PathBuf::new()
        };
        let listen_ip = target.listen_ip.as_deref().filter(|ip| !ip.is_empty());
        if tunneled && listen_ip.is_none() {
            tracing::error!(
                "refusing to start the tunneled torrent engine without a tunnel address"
            );
            self.desired = false;
            self.report(EngineState::Stopped(BlockReason::vpn_connecting()));
            return;
        }
        let config = self.config.clone();
        for (dir, variable) in [
            (&config.state_dir, "MYDIA_TORRENT_STATE_PATH"),
            (&config.download_path, "MYDIA_TORRENT_DOWNLOAD_PATH"),
        ] {
            if let Err(error) = tokio::fs::create_dir_all(dir).await {
                let reason = BlockReason::PathUnwritable {
                    path: dir.clone(),
                    reason: posix(&error),
                    variable,
                };
                self.crash(reason, 0);
                return;
            }
        }
        let rqbit_args = args(&self.config, target.port, listen_ip);
        let (program, argv) = command(&self.config, &rqbit, &vpn_exec, rqbit_args);
        match self.open(&program, &argv).await {
            Ok(running) => {
                self.child = Some(running);
                self.report(EngineState::Running);
            }
            Err(error) => {
                tracing::error!(%error, "could not spawn rqbit");
                self.crash(BlockReason::SpawnFailed(error.to_string()), 0);
            }
        }
    }

    async fn open(&self, program: &Path, argv: &[String]) -> std::io::Result<Running> {
        // Started first, so there is no moment with an rqbit nobody watches.
        let mut watchdog = Watchdog::spawn();
        let mut command = Command::new(program);
        command
            .args(argv)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (name, _) in std::env::vars_os() {
            if name.to_str().is_some_and(secret_name) {
                command.env_remove(name);
            }
        }
        command.env(
            "RQBIT_HTTP_BASIC_AUTH_USERPASS",
            format!(
                "{}:{}",
                self.credentials.username, self.credentials.password
            ),
        );
        command.envs(self.options.env.iter().map(|(name, value)| (name, value)));
        // Its own group: Ctrl-C in a terminal reaches the server only, which
        // then stops rqbit in order.
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn()?;
        if let Some(output) = child.stdout.take() {
            log_output(output);
        }
        if let Some(output) = child.stderr.take() {
            log_output(output);
        }
        let pid = child.id();
        if let Some(pid) = pid {
            if let Some(watchdog) = watchdog.as_mut() {
                watchdog.watch(pid).await;
            }
            let path = pid_file(&self.config.state_dir);
            if let Err(error) = tokio::fs::write(&path, process::pid_file_contents(pid)).await {
                tracing::warn!(%error, path = %path.display(), "could not write rqbit pid file");
            }
        }
        Ok(Running {
            child,
            pid,
            started_at: Instant::now(),
            _watchdog: watchdog,
        })
    }

    /// Cancels a pending respawn, then TERM, a wait, and KILL if rqbit
    /// ignored it.
    async fn kill_child(&mut self) {
        self.respawn_at = None;
        let Some(mut running) = self.child.take() else {
            return;
        };
        match running.pid {
            Some(pid) if cfg!(unix) => process::terminate(pid),
            _ => {
                let _ = running.child.start_kill();
            }
        }
        if tokio::time::timeout(KILL_WAIT, running.child.wait())
            .await
            .is_err()
        {
            let _ = running.child.start_kill();
            let _ = tokio::time::timeout(KILL_WAIT, running.child.wait()).await;
        }
        remove_pid_file(&self.config.state_dir).await;
    }
}

async fn wait(child: Option<&mut Running>) -> std::io::Result<std::process::ExitStatus> {
    match child {
        Some(running) => running.child.wait().await,
        None => std::future::pending().await,
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

fn log_output(output: impl AsyncRead + Unpin + Send + 'static) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(output);
        let mut line = Vec::new();
        // Raw lines: output that is not UTF-8 must not stop the draining, or
        // rqbit would block on a full pipe.
        while let Ok(read) = reader.read_until(b'\n', &mut line).await {
            if read == 0 {
                return;
            }
            tracing::debug!("rqbit: {}", String::from_utf8_lossy(&line).trim_end());
            line.clear();
        }
    });
}

async fn remove_pid_file(state_dir: &str) {
    let _ = tokio::fs::remove_file(pid_file(state_dir)).await;
}

/// Kills the rqbit a killed server left behind. Only a pid whose start time
/// still matches the recorded one is ours; a file without a start time
/// cannot be verified, so it is removed without signalling anything.
async fn kill_stale(state_dir: &str) {
    if let Ok(contents) = tokio::fs::read_to_string(pid_file(state_dir)).await
        && let Some(pid) = process::verify_pid_file(&contents, "rqbit")
    {
        tracing::warn!(pid, "stopping an rqbit left behind by an earlier run");
        process::terminate(pid);
        if !process::wait_gone(pid, KILL_WAIT).await {
            process::kill(pid);
            process::wait_gone(pid, KILL_WAIT).await;
        }
    }
    remove_pid_file(state_dir).await;
}
