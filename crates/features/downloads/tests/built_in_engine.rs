//! The built-in client's engine: how rqbit is started, restarted and stopped,
//! and that it never outlives the server. Ports Elixir's `EngineTest`; the
//! process checks read `/proc`.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mydia_downloads::built_in::config::{BuiltInConfig, OtherClients, Section, SystemProbe};
use mydia_downloads::built_in::engine::{
    Credentials, Engine, EngineError, EngineOptions, Target, args, command, pid_file,
};
use mydia_downloads::built_in::process::{gone, pid_file_contents};
use mydia_downloads::built_in::status::{BlockReason, EngineState, Status, StatusCell};
use mydia_events::EventBus;
use mydia_vpn::status::{NetnsId, Reason};
use tokio::task::JoinHandle;

/// Six spawns of the fake take a while on a loaded machine.
const SLOW: Duration = Duration::from_secs(20);

pub fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

pub async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + SLOW;
    while !ready() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "not in time: {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

struct Rig {
    dir: tempfile::TempDir,
    config: BuiltInConfig,
    status: StatusCell,
    options: EngineOptions,
    credentials: Credentials,
    tasks: Vec<JoinHandle<()>>,
}

fn section(dir: &Path) -> Section {
    Section {
        enabled: Some(true),
        download_path: Some(dir.join("downloads").to_string_lossy().into_owned()),
        state_path: Some(dir.join("rqbit").to_string_lossy().into_owned()),
        ..Section::default()
    }
}

fn build(section: &Section) -> BuiltInConfig {
    let probe = SystemProbe {
        rqbit_path: "rqbit".to_owned(),
    };
    BuiltInConfig::from_section(section, &HashMap::new(), OtherClients::NONE, None, &probe)
}

impl Rig {
    fn new(mode: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let status = StatusCell::new(EventBus::new(256));
        status.set(Some(Status::default()));
        let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let options = EngineOptions {
            rqbit_path: fixture("fake_rqbit.sh"),
            vpn_exec_path: fixture("fake_vpn_exec.sh"),
            backoff: Duration::from_millis(10),
            env: vec![
                ("FAKE_RQBIT_ARGS".to_owned(), path("args")),
                ("FAKE_RQBIT_PID".to_owned(), path("child.pid")),
                ("FAKE_RQBIT_ENV".to_owned(), path("env")),
                ("FAKE_RQBIT_MODE".to_owned(), mode.to_owned()),
            ],
        };
        Self {
            config: build(&section(dir.path())),
            dir,
            status,
            options,
            credentials: Credentials {
                username: "mydia".to_owned(),
                password: "secret".to_owned(),
            },
            tasks: Vec::new(),
        }
    }

    fn engine(&mut self, autostart: bool) -> Engine {
        let (engine, task) = Engine::spawn(
            Arc::new(self.config.clone()),
            self.credentials.clone(),
            self.status.clone(),
            self.options.clone(),
            autostart,
        );
        self.tasks.push(task);
        engine
    }

    fn state(&self) -> EngineState {
        self.status.get().unwrap().engine
    }

    async fn reaches(&self, what: &str, matches: impl Fn(&EngineState) -> bool) -> EngineState {
        until(what, || matches(&self.state())).await;
        self.state()
    }

    async fn running(&self) {
        self.reaches("running", |state| *state == EngineState::Running)
            .await;
    }

    async fn crashed(&self) -> EngineState {
        self.reaches("crashed", |state| {
            matches!(state, EngineState::Crashed { .. })
        })
        .await
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn try_pid(&self) -> Option<u32> {
        let raw = std::fs::read_to_string(self.file("child.pid")).ok()?;
        raw.trim().parse().ok()
    }

    /// The running fake's pid, once it is not `not`.
    async fn pid(&self, not: Option<u32>) -> u32 {
        until("a new pid", || {
            self.try_pid().is_some_and(|pid| Some(pid) != not)
        })
        .await;
        self.try_pid().unwrap()
    }

    fn args(&self) -> Vec<String> {
        std::fs::read_to_string(self.file("args"))
            .map(|raw| raw.lines().map(ToOwned::to_owned).collect())
            .unwrap_or_default()
    }
}

fn target(port: u16, ip: Option<&str>) -> Target {
    Target {
        port,
        listen_ip: ip.map(ToOwned::to_owned),
        netns: None,
    }
}

fn vpn(code: &str) -> BlockReason {
    BlockReason::Vpn(Reason::new(code))
}

#[test]
fn args_put_global_flags_before_server_start() {
    let mut config = build(&section(Path::new("/x")));
    assert_eq!(
        args(&config, 6881, None),
        [
            "--http-api-listen-addr",
            "127.0.0.1:3030",
            "--listen-port",
            "6881",
            "--disable-upnp-port-forward",
            "server",
            "start",
            "--fastresume",
            "--persistence-location",
            "/x/rqbit",
            "/x/downloads",
        ]
    );
    config.tunnel = Some("tun0".to_owned());
    config.download_limit_bps = Some(2_097_152);
    config.upload_limit_bps = Some(524_288);
    let all = args(&config, 6881, Some("10.2.0.2"));
    let expected = [
        "--listen-port",
        "6881",
        "--listen-ip",
        "10.2.0.2",
        "--disable-upnp-port-forward",
        "--bind-device",
        "tun0",
        "--ratelimit-download",
        "2097152",
        "--ratelimit-upload",
        "524288",
        "server",
    ];
    assert_eq!(all[2..14], expected);

    config.download_limit_bps = None;
    let only_upload = args(&config, 6881, None);
    assert!(!only_upload.contains(&"--ratelimit-download".to_owned()));
    assert!(only_upload.contains(&"--ratelimit-upload".to_owned()));
}

#[test]
fn a_tunneled_command_enters_the_netns_through_vpn_exec() {
    let mut config = build(&section(Path::new("/x")));
    let (rqbit, vpn_exec) = (Path::new("/x/rqbit"), Path::new("/x/vpn-exec"));
    let direct = args(&config, 6881, None);
    assert_eq!(
        command(&config, rqbit, vpn_exec, direct.clone()),
        (rqbit.to_path_buf(), direct)
    );
    config.tunnel = Some("tun0".to_owned());
    let (program, argv) = command(&config, rqbit, vpn_exec, args(&config, 6881, None));
    assert_eq!(program, vpn_exec);
    assert_eq!(argv[..2], ["rqbit", "--http-api-listen-addr"]);
}

#[tokio::test]
async fn autostart_runs_rqbit_with_credentials_on_the_configured_port() {
    let mut rig = Rig::new("run");
    let _engine = rig.engine(true);
    rig.running().await;
    assert_eq!(rig.status.get().unwrap().static_port, Some(51413));
    until("args", || !rig.args().is_empty()).await;
    assert!(rig.args().contains(&"51413".to_owned()));
    assert_eq!(rig.args().last().unwrap(), "mydia:secret");
}

#[tokio::test]
async fn a_changed_port_address_or_namespace_restarts_rqbit_and_a_repeat_does_not() {
    let mut rig = Rig::new("run");
    let engine = rig.engine(false);
    let netns = |inode| NetnsId {
        major: 0,
        minor: 4,
        inode,
    };
    engine.start(target(6881, Some("10.2.0.2"))).await.unwrap();
    let mut pid = rig.pid(None).await;
    engine.start(target(6881, Some("10.2.0.2"))).await.unwrap();
    assert_eq!(rig.try_pid(), Some(pid));
    assert!(!gone(pid));

    let next = [
        target(6881, Some("10.2.0.9")),
        target(6882, Some("10.2.0.9")),
        // The VPN rebuilt its namespace with the same port and address:
        // rqbit would be stranded in the old one.
        Target {
            netns: Some(netns(1)),
            ..target(6882, Some("10.2.0.9"))
        },
        Target {
            netns: Some(netns(2)),
            ..target(6882, Some("10.2.0.9"))
        },
    ];
    for target in next {
        engine.start(target.clone()).await.unwrap();
        assert!(gone(pid), "{target:?}");
        pid = rig.pid(Some(pid)).await;
        let port = target.port.to_string();
        until("new args", || {
            let args = rig.args();
            args.contains(&port) && args.contains(&"10.2.0.9".to_owned())
        })
        .await;
    }
}

#[tokio::test]
async fn stop_kills_rqbit_and_records_the_reason() {
    let mut rig = Rig::new("run");
    let engine = rig.engine(true);
    let pid = rig.pid(None).await;
    assert!(pid_file(&rig.config.state_dir).exists());
    engine.stop(vpn("vpn_down")).await.unwrap();
    assert!(gone(pid));
    assert_eq!(rig.state(), EngineState::Stopped(vpn("vpn_down")));
    assert!(!pid_file(&rig.config.state_dir).exists());

    // Repeating it publishes nothing; another reason does.
    let mut changes = rig.status.subscribe();
    changes.mark_unchanged();
    engine.stop(vpn("vpn_down")).await.unwrap();
    assert!(!changes.has_changed().unwrap());
    engine.stop(vpn("leak_detected")).await.unwrap();
    assert_eq!(rig.state(), EngineState::Stopped(vpn("leak_detected")));
}

#[tokio::test]
async fn a_respawn_pending_during_backoff_does_not_survive_a_stop() {
    let mut rig = Rig::new("exit");
    rig.options.backoff = Duration::from_millis(300);
    let engine = rig.engine(true);
    until("the first spawn", || !rig.args().is_empty()).await;
    rig.reaches("the backoff", |state| *state == EngineState::Starting)
        .await;
    engine.stop(vpn("vpn_down")).await.unwrap();
    std::fs::remove_file(rig.file("args")).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!rig.file("args").exists());
    assert_eq!(rig.state(), EngineState::Stopped(vpn("vpn_down")));
}

#[tokio::test]
async fn a_child_that_keeps_exiting_backs_off_and_crashes_after_five_restarts() {
    let mut rig = Rig::new("exit");
    rig.options.backoff = Duration::from_millis(20);
    let started = std::time::Instant::now();
    let engine = rig.engine(true);
    assert_eq!(
        rig.crashed().await,
        EngineState::Crashed {
            reason: BlockReason::EngineExit(3),
            restarts: 5
        }
    );
    // 20 + 40 + 80 + 160 + 320 ms.
    assert!(started.elapsed() >= Duration::from_millis(620));

    // A restart gives it a new budget, which runs out again.
    std::fs::remove_file(rig.file("args")).unwrap();
    engine.restart().await.unwrap();
    until("a new spawn", || !rig.args().is_empty()).await;
    rig.crashed().await;
}

#[tokio::test]
async fn repeating_a_start_resets_neither_a_backoff_nor_a_crash() {
    let mut rig = Rig::new("exit");
    let engine = rig.engine(true);
    until("the crash despite repeated starts", || {
        matches!(rig.state(), EngineState::Crashed { restarts: 5, .. })
    })
    .await;
    for _ in 0..5 {
        engine.start(target(51413, None)).await.unwrap();
    }
    assert!(matches!(rig.state(), EngineState::Crashed { .. }));

    // While it still backs off as well.
    let mut busy = Rig::new("exit");
    busy.options.backoff = Duration::from_millis(20);
    let repeated = busy.engine(true);
    let crashed = async {
        while !matches!(busy.state(), EngineState::Crashed { restarts: 5, .. }) {
            repeated.start(target(51413, None)).await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(SLOW, crashed).await.unwrap();

    // A new target is a fresh start.
    std::fs::remove_file(rig.file("args")).unwrap();
    engine.start(target(6881, None)).await.unwrap();
    until("a new spawn", || rig.args().contains(&"6881".to_owned())).await;
}

#[tokio::test]
async fn restart_is_refused_unless_the_engine_crashed_while_meant_to_run() {
    let mut rig = Rig::new("run");
    let engine = rig.engine(false);
    assert_eq!(engine.restart().await, Err(EngineError::NotCrashed));
    engine.start(target(6881, None)).await.unwrap();
    let pid = rig.pid(None).await;
    assert_eq!(engine.restart().await, Err(EngineError::NotCrashed));
    assert!(!gone(pid));

    // A stop ends a crash: a restart must not spawn rqbit behind the gate.
    let mut crashed = Rig::new("exit");
    let engine = crashed.engine(true);
    crashed.crashed().await;
    engine.stop(vpn("vpn_down")).await.unwrap();
    std::fs::remove_file(crashed.file("args")).unwrap();
    assert_eq!(engine.restart().await, Err(EngineError::NotCrashed));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!crashed.file("args").exists());
}

#[tokio::test]
async fn what_keeps_rqbit_from_starting_is_named() {
    let crash = |reason| EngineState::Crashed {
        reason,
        restarts: 0,
    };

    let mut rig = Rig::new("run");
    rig.options.rqbit_path = "/nonexistent/rqbit".to_owned();
    let _engine = rig.engine(true);
    assert_eq!(rig.crashed().await, crash(BlockReason::RqbitNotFound));

    let mut rig = Rig::new("run");
    rig.config.tunnel = Some("tun0".to_owned());
    rig.options.vpn_exec_path = "/nonexistent/vpn-exec".to_owned();
    let engine = rig.engine(false);
    engine.start(target(6881, Some("10.2.0.2"))).await.unwrap();
    assert_eq!(rig.crashed().await, crash(vpn("vpn_exec_not_found")));

    // A NUL byte in the environment makes the spawn fail.
    let mut rig = Rig::new("run");
    rig.credentials.password = "se\0cret".to_owned();
    let engine = rig.engine(true);
    assert!(matches!(
        rig.crashed().await,
        EngineState::Crashed {
            reason: BlockReason::SpawnFailed(_),
            restarts: 0
        }
    ));
    engine.stop(vpn("vpn_down")).await.unwrap();

    for (which, expected) in [
        (0, "MYDIA_TORRENT_STATE_PATH"),
        (1, "MYDIA_TORRENT_DOWNLOAD_PATH"),
    ] {
        let mut rig = Rig::new("run");
        std::fs::write(rig.file("blocker"), "").unwrap();
        let bad = rig.file("blocker").join("x").to_string_lossy().into_owned();
        if which == 0 {
            rig.config.state_dir.clone_from(&bad);
        } else {
            rig.config.download_path.clone_from(&bad);
        }
        let _engine = rig.engine(true);
        let EngineState::Crashed {
            reason: BlockReason::PathUnwritable { path, variable, .. },
            ..
        } = rig.crashed().await
        else {
            panic!("{:?}", rig.state());
        };
        assert_eq!((path, variable), (bad, expected));
        assert!(rig.try_pid().is_none());
    }
}

/// The engine itself refuses a tunneled start without an address to pin the
/// sockets to, whatever the gate asked for.
#[tokio::test]
async fn a_tunneled_engine_never_starts_without_a_tunnel_address() {
    let mut rig = Rig::new("run");
    rig.config.tunnel = Some("tun0".to_owned());
    // `autostart` is never used while tunneled; even so it stays closed.
    let engine = rig.engine(true);
    engine.start(target(6881, None)).await.unwrap();
    engine.start(target(6881, Some(""))).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(rig.try_pid().is_none());
    assert_eq!(rig.state(), EngineState::Stopped(vpn("vpn_connecting")));
}

#[tokio::test]
async fn rqbit_does_not_inherit_secrets() {
    let mut rig = Rig::new("run");
    rig.options.env.push((
        "FAKE_SECRET_SETTING".to_owned(),
        "set for the child itself".to_owned(),
    ));
    let _engine = rig.engine(true);
    until("the environment", || rig.file("env").exists()).await;
    let env = std::fs::read_to_string(rig.file("env")).unwrap();
    let names: Vec<&str> = env
        .lines()
        .filter_map(|line| Some(line.split_once('=')?.0))
        .collect();
    assert!(names.contains(&"PATH"));
    assert!(names.contains(&"FAKE_SECRET_SETTING"));
    let inherited: Vec<String> = std::env::vars()
        .map(|(name, _)| name)
        .filter(|name| mydia_downloads::built_in::config::secret_name(name))
        .collect();
    assert!(
        !names.iter().any(|name| inherited.iter().any(|i| i == name)),
        "{names:?}"
    );
}

/// Starts the fake on its own, as one a killed server left behind.
async fn stray(rig: &Rig) -> (tokio::process::Child, u32) {
    let child = tokio::process::Command::new(fixture("fake_rqbit.sh"))
        .env("FAKE_RQBIT_PID", rig.file("child.pid"))
        .env("FAKE_RQBIT_MODE", "hold")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = rig.pid(None).await;
    assert_eq!(child.id(), Some(pid));
    std::fs::create_dir_all(&rig.config.state_dir).unwrap();
    (child, pid)
}

#[tokio::test]
async fn an_rqbit_left_by_a_killed_server_is_stopped_on_the_next_start() {
    let mut rig = Rig::new("run");
    let (_child, pid) = stray(&rig).await;
    let contents = pid_file_contents(pid);
    assert_eq!(contents.split_whitespace().count(), 2);
    let file = pid_file(&rig.config.state_dir);
    std::fs::write(&file, contents).unwrap();
    let engine = rig.engine(false);
    // Answered once the stale child was dealt with.
    let _ = engine.restart().await;
    assert!(gone(pid));
    assert!(!file.exists());
}

#[tokio::test]
async fn a_pid_file_that_cannot_be_verified_signals_nothing() {
    for contents in [|pid: u32| format!("{pid} 1"), |pid: u32| pid.to_string()] {
        let mut rig = Rig::new("run");
        let (mut child, pid) = stray(&rig).await;
        let file = pid_file(&rig.config.state_dir);
        std::fs::write(&file, contents(pid)).unwrap();
        let engine = rig.engine(false);
        let _ = engine.restart().await;
        assert!(!gone(pid));
        assert!(!file.exists());
        // Its trap ends the `sleep` too, which a kill would leave behind.
        std::process::Command::new("kill")
            .arg(pid.to_string())
            .status()
            .unwrap();
        child.wait().await.unwrap();
    }
}

#[tokio::test]
async fn rqbit_is_stopped_when_the_engine_is_dropped_or_its_task_aborted() {
    let mut rig = Rig::new("run");
    let engine = rig.engine(true);
    let pid = rig.pid(None).await;
    drop(engine);
    rig.tasks.pop().unwrap().await.unwrap();
    assert!(gone(pid));

    let mut rig = Rig::new("run");
    let _engine = rig.engine(true);
    let pid = rig.pid(None).await;
    rig.tasks.pop().unwrap().abort();
    until("the killed child", || gone(pid)).await;
}

const SERVER_DIR: &str = "MYDIA_TEST_BUILT_IN_SERVER_DIR";

/// Not a test of its own: the server process the next test kills.
#[tokio::test]
#[ignore = "run by a_sigkilled_server_takes_rqbit_with_it"]
async fn server_process() {
    let Some(dir) = std::env::var_os(SERVER_DIR) else {
        return;
    };
    let mut rig = Rig::new("run");
    let dir = PathBuf::from(dir);
    rig.config = build(&section(&dir));
    rig.options.env[1].1 = dir.join("child.pid").to_string_lossy().into_owned();
    let _engine = rig.engine(true);
    tokio::time::sleep(Duration::from_mins(2)).await;
}

#[tokio::test]
async fn a_sigkilled_server_takes_rqbit_with_it() {
    let rig = Rig::new("run");
    let module = module_path!().split_once("::").unwrap().1;
    let mut server = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::server_process"), "--ignored"])
        .env(SERVER_DIR, rig.dir.path())
        .stdout(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = rig.pid(None).await;
    let file = pid_file(&rig.config.state_dir);
    // Written after the watchdog was armed.
    until("the pid file", || file.exists()).await;
    assert!(!gone(pid));
    // SIGKILL: nothing in the server gets to run.
    server.kill().await.unwrap();
    until("rqbit to be gone", || gone(pid)).await;
}
