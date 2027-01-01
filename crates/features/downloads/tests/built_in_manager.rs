//! The built-in client's manager, VPN gate and settings form: which changes
//! replace the running rqbit, and that tunneled torrents only run on a
//! verified tunnel. Ports Elixir's `ManagerTest`, `VpnGateTest`,
//! `SettingsTest` and `BuiltInTest`; the process checks read `/proc`.
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::built_in_engine::{fixture, until};
use crate::common::{Ctx, capture_logs, ctx_with_env};
use mydia_config::SettingsRegistry;
use mydia_db::harness::backends;
use mydia_downloads::Downloads;
use mydia_downloads::built_in::Runtime;
use mydia_downloads::built_in::engine::{EngineOptions, Target};
use mydia_downloads::built_in::manager::{RestartError, retry_delay, summarize_clients};
use mydia_downloads::built_in::panel::{BuiltInEngineState, OffReason};
use mydia_downloads::built_in::process::gone;
use mydia_downloads::built_in::settings::{DisruptiveChange, SaveOutcome, check_field};
use mydia_downloads::built_in::status::{BlockReason, EngineState};
use mydia_downloads::built_in::vpn_gate::{Decision, decide};
use mydia_downloads::clients::adapter_for;
use mydia_downloads::history::{ListDownloads, NewDownload};
use mydia_downloads::model::{ClientConfigInput, ClientType};
use mydia_downloads::untracked::find_and_match_untracked;
use mydia_events::vpn::VpnStatusChanged;
use mydia_settings::Settings;
use mydia_system::hooks::{BuiltInHealthSource, BuiltInObservations};
use mydia_vpn::status::{
    LeakResult, LeakStatus, NetnsId, PortState, Reason, StatusSnapshot, VpnState,
};
use mydia_vpn::tile::VpnTileState;

const VPN: (&str, &str) = ("MYDIA_VPN_SERVICE_PROVIDER", "mullvad");

fn up(tunnel_ip: &str) -> StatusSnapshot {
    StatusSnapshot {
        vpn: VpnState::Up {
            provider: Some("mullvad".to_owned()),
            public_ip: "203.0.113.5".to_owned(),
            tunnel_ip: tunnel_ip.to_owned(),
            netns: None,
        },
        leak: LeakStatus {
            torrent: LeakResult::Ok,
            proxy: LeakResult::Ok,
        },
        ..StatusSnapshot::default()
    }
}

fn down() -> StatusSnapshot {
    StatusSnapshot {
        vpn: VpnState::Down(Reason::new("vpn_down")),
        ..StatusSnapshot::default()
    }
}

fn blocked(code: &str) -> BlockReason {
    BlockReason::Vpn(Reason::new(code))
}

// ── The gate's decision ────────────────────────────────────────────────────

/// Every state but a verified tunnel with an address stops the engine.
#[test]
fn the_gate_starts_only_on_an_up_tunnel_with_a_passed_torrent_leak_check() {
    let leak = |torrent| StatusSnapshot {
        leak: LeakStatus {
            torrent,
            proxy: LeakResult::Ok,
        },
        ..up("10.2.0.2")
    };
    let vpn = |vpn| StatusSnapshot { vpn, ..up("x") };
    for status in [
        StatusSnapshot::default(),
        vpn(VpnState::Off),
        vpn(VpnState::Connecting),
        vpn(VpnState::Down(Reason::new("vpn_down"))),
        up(""),
        up("  "),
        leak(LeakResult::Pending),
        leak(LeakResult::Skipped),
        leak(LeakResult::DirectUnreachable),
        leak(LeakResult::Error(Reason::new("leak_detected"))),
    ] {
        assert!(
            matches!(decide(&status, 51413), Decision::Stop(_)),
            "{status:?}"
        );
    }
    let stop = |status: &StatusSnapshot| decide(status, 51413);
    assert_eq!(stop(&down()), Decision::Stop(blocked("vpn_down")));
    assert_eq!(
        stop(&leak(LeakResult::Error(Reason::new("leak_detected")))),
        Decision::Stop(blocked("leak_detected"))
    );
    assert_eq!(
        stop(&leak(LeakResult::Pending)),
        Decision::Stop(blocked("vpn_connecting"))
    );
    assert_eq!(stop(&up("")), Decision::Stop(blocked("vpn_connecting")));
}

#[test]
fn the_gate_passes_on_the_port_address_and_namespace() {
    let started = |port| StatusSnapshot {
        port,
        ..up("10.2.0.2")
    };
    let now = chrono::Utc::now();
    for (port, expected) in [
        (
            Some(PortState::Forwarded {
                port: 41000,
                since: now,
            }),
            41000,
        ),
        (
            Some(PortState::Failed {
                reason: Reason::new("port_forward_failed"),
                last: 40999,
            }),
            40999,
        ),
        (Some(PortState::Static(1)), 51413),
        (None, 51413),
    ] {
        assert_eq!(
            decide(&started(port), 51413),
            Decision::Start(Target {
                port: expected,
                listen_ip: Some("10.2.0.2".to_owned()),
                netns: None,
            })
        );
    }

    // A proxy leak does not stop torrents, and a rebuilt namespace shows.
    let netns = Some(NetnsId {
        major: 0,
        minor: 4,
        inode: 2,
    });
    let mut status = up("10.2.0.2");
    status.leak.proxy = LeakResult::Error(Reason::new("proxy_leak_detected"));
    if let VpnState::Up { netns: id, .. } = &mut status.vpn {
        *id = netns;
    }
    let Decision::Start(target) = decide(&status, 51413) else {
        panic!("torrents stopped");
    };
    assert_eq!(target.netns, netns);
}

#[test]
fn a_failed_instance_is_retried_after_5_30_and_then_every_60_seconds() {
    let delays: Vec<u64> = (1..=5).map(|n| retry_delay(n).as_secs()).collect();
    assert_eq!(delays, [5, 30, 60, 60, 60]);
}

// ── A running manager ──────────────────────────────────────────────────────

struct Rig {
    ctx: Ctx,
    dir: tempfile::TempDir,
    settings: Settings,
    vpn: Arc<Mutex<StatusSnapshot>>,
}

impl Rig {
    /// `enabled` is saved, so a test can change it; the paths come from the
    /// environment.
    async fn new(backend: mydia_db::Backend, env: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let (downloads, state) = (path("downloads"), path("rqbit"));
        let mut all = vec![
            ("MYDIA_TORRENT_DOWNLOAD_PATH", downloads.as_str()),
            ("MYDIA_TORRENT_STATE_PATH", state.as_str()),
            // Nothing listens there, so an adapter call fails at once.
            ("MYDIA_TORRENT_API_PORT", "39031"),
        ];
        all.extend(env);
        let mut ctx = ctx_with_env(backend, &all).await;
        let vpn = Arc::new(Mutex::new(StatusSnapshot::default()));
        let source = Arc::clone(&vpn);
        let built_in = ctx
            .service
            .built_in()
            .clone()
            .with_vpn_status(move || source.lock().unwrap().clone());
        ctx.service = ctx.service.clone().with_built_in(built_in);
        let settings = Settings::new(
            ctx.db.db().clone(),
            ctx.config.clone(),
            Arc::new(SettingsRegistry::new(mydia_downloads::settings::defs()).unwrap()),
            ctx.events.clone(),
            ctx.clock.clone(),
        );
        let rig = Self {
            ctx,
            dir,
            settings,
            vpn,
        };
        rig.save(&[("enabled", "true")]).await;
        rig
    }

    fn service(&self) -> &Downloads {
        &self.ctx.service
    }

    async fn start(&self) {
        self.service()
            .start_built_in(EngineOptions {
                rqbit_path: fixture("fake_rqbit.sh"),
                vpn_exec_path: fixture("fake_vpn_exec.sh"),
                backoff: Duration::from_millis(10),
                env: vec![(
                    "FAKE_RQBIT_PID".to_owned(),
                    self.dir
                        .path()
                        .join("child.pid")
                        .to_string_lossy()
                        .into_owned(),
                )],
            })
            .await;
    }

    async fn try_save(&self, values: &[(&str, &str)], confirmed: Option<&str>) -> SaveOutcome {
        let values: BTreeMap<String, String> = values
            .iter()
            .map(|(field, value)| ((*field).to_owned(), (*value).to_owned()))
            .collect();
        self.service()
            .save_built_in_settings(&self.settings, &values, confirmed, None)
            .await
            .unwrap()
    }

    async fn save(&self, values: &[(&str, &str)]) {
        assert!(matches!(
            self.try_save(values, None).await,
            SaveOutcome::Saved
        ));
    }

    async fn stored(&self, field: &str) -> Option<String> {
        self.settings
            .row(&format!("built_in_torrent.{field}"))
            .await
            .unwrap()
            .and_then(|row| row.value)
    }

    fn runtime(&self) -> Runtime {
        self.service().built_in().runtime().expect("running")
    }

    fn engine(&self) -> EngineState {
        self.service().built_in().status().unwrap().engine
    }

    fn try_pid(&self) -> Option<u32> {
        let raw = std::fs::read_to_string(self.dir.path().join("child.pid")).ok()?;
        raw.trim().parse().ok()
    }

    async fn pid(&self, not: Option<u32>) -> u32 {
        until("a new rqbit", || {
            self.try_pid().is_some_and(|pid| Some(pid) != not)
        })
        .await;
        self.try_pid().unwrap()
    }

    fn put_vpn(&self, status: StatusSnapshot) {
        *self.vpn.lock().unwrap() = status;
        self.ctx.events.publish(VpnStatusChanged);
    }
}

#[tokio::test]
async fn it_starts_lists_the_client_and_stops_rqbit_on_shutdown() {
    for backend in backends() {
        let rig = Rig::new(backend, &[("MYDIA_TORRENT_PRIORITY", "4")]).await;
        assert!(
            rig.service()
                .list_client_configs()
                .await
                .unwrap()
                .is_empty()
        );
        rig.start().await;
        // Listed as soon as the start returned: a poll before that would
        // take the client's downloads for orphans.
        let clients = rig.service().list_client_configs().await.unwrap();
        assert_eq!(clients.len(), 1);
        let client = &clients[0];
        assert_eq!(client.id, "runtime::download_client::Built-in");
        assert_eq!(client.name, "Built-in");
        assert_eq!(client.client_type, ClientType::Rqbit);
        assert_eq!(client.host.as_deref(), Some("127.0.0.1"));
        assert_eq!(client.port, Some(39031));
        assert_eq!(client.username.as_deref(), Some("mydia"));
        assert_eq!(client.priority, 4);
        assert!(client.enabled && client.runtime && client.is_managed());
        assert!(!client.remove_completed);
        rig.save(&[("seed_goal_action", "remove")]).await;
        let client = rig.service().built_in().client_config().unwrap();
        assert!(client.remove_completed, "needs no target");
        // It is recorded, so it stays on once other clients are added.
        assert!(rig.dir.path().join("rqbit/enabled").is_file());

        let pid = rig.pid(None).await;
        rig.service().stop_built_in().await;
        assert!(gone(pid));
        assert!(rig.service().built_in().runtime().is_none());
        assert_eq!(
            rig.service().restart_built_in().await,
            Err(RestartError::NotRunning)
        );
    }
}

#[tokio::test]
async fn live_settings_reach_the_running_client_and_others_replace_it() {
    for backend in backends() {
        let rig = Rig::new(backend, &[]).await;
        rig.start().await;
        let pid = rig.pid(None).await;
        let before = rig.runtime();

        rig.save(&[
            ("seed_ratio", "1.5"),
            ("seed_time", "30"),
            ("seed_goal_action", "remove"),
            ("min_free_space_gb", "12"),
            ("priority", "2"),
        ])
        .await;
        let live = rig.runtime();
        assert_eq!(live.credentials, before.credentials);
        assert_eq!(live.config.min_free_space_bytes, 12_000_000_000);
        let target = rig.service().built_in().seeding_target().unwrap();
        assert_eq!((target.ratio, target.seed_time), (Some(1.5), Some(1800)));
        let client = rig.service().built_in().client_config().unwrap();
        assert_eq!(client.priority, 2);
        assert!(client.remove_completed);
        assert_eq!(rig.try_pid(), Some(pid));
        assert!(!gone(pid));

        // Speed limits and ports are rqbit's arguments.
        rig.save(&[("upload_limit_kib", "64")]).await;
        assert!(gone(pid));
        let second = rig.pid(Some(pid)).await;
        assert_eq!(rig.runtime().config.upload_limit_bps, Some(65536));
        assert_ne!(rig.runtime().credentials, before.credentials);
        rig.save(&[("listen_port", "6999")]).await;
        assert!(gone(second));
        let third = rig.pid(Some(second)).await;

        rig.save(&[("enabled", "false")]).await;
        assert!(gone(third));
        assert!(rig.service().built_in().runtime().is_none());
        assert!(!rig.dir.path().join("rqbit/enabled").exists());
        rig.service().stop_built_in().await;
    }
}

/// The safety property: with torrents sent through the VPN, rqbit runs only
/// while the tunnel is verified, and calls to it are refused otherwise.
#[tokio::test]
async fn tunneled_torrents_run_only_while_the_tunnel_is_verified() {
    let rig = Rig::new(mydia_db::Backend::Sqlite, &[VPN]).await;
    rig.start().await;
    until("the closed gate", || {
        rig.engine() == EngineState::Stopped(blocked("vpn_connecting"))
    })
    .await;
    assert!(rig.try_pid().is_none(), "started without a tunnel");
    let guard = || rig.service().built_in().guard();
    assert!(guard().is_err());

    rig.put_vpn(up("10.2.0.2"));
    until("the engine", || rig.engine() == EngineState::Running).await;
    let pid = rig.pid(None).await;
    assert!(guard().is_ok());

    // Refused from the moment the tunnel fails, before the engine stopped.
    *rig.vpn.lock().unwrap() = down();
    assert_eq!(rig.engine(), EngineState::Running);
    let refused = guard().unwrap_err().message();
    assert!(refused.contains("VPN tunnel is down"), "{refused}");
    rig.put_vpn(down());
    until("the stop", || {
        rig.engine() == EngineState::Stopped(blocked("vpn_down"))
    })
    .await;
    assert!(gone(pid));

    // A leak on the torrent side stops it too.
    rig.put_vpn(up("10.2.0.2"));
    let pid = rig.pid(Some(pid)).await;
    let mut leaking = up("10.2.0.2");
    leaking.leak.torrent = LeakResult::Error(Reason::new("leak_detected"));
    rig.put_vpn(leaking);
    until("the leaking engine to stop", || gone(pid)).await;
    rig.service().stop_built_in().await;
}

#[tokio::test]
async fn torrents_kept_off_the_tunnel_ignore_the_vpn() {
    let env = [VPN, ("MYDIA_TORRENT_THROUGH_VPN", "false")];
    let rig = Rig::new(mydia_db::Backend::Sqlite, &env).await;
    rig.start().await;
    until("the engine", || rig.engine() == EngineState::Running).await;
    let pid = rig.pid(None).await;
    rig.put_vpn(down());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(rig.engine(), EngineState::Running);
    assert!(!gone(pid));
    assert!(rig.service().built_in().guard().is_ok());
    rig.service().stop_built_in().await;
}

#[tokio::test]
async fn an_adapter_call_reports_the_status_reason_instead_of_calling_rqbit() {
    let rig = Rig::new(mydia_db::Backend::Sqlite, &[VPN]).await;
    rig.start().await;
    rig.put_vpn(down());
    let client = rig.service().built_in().client_config().unwrap();
    let error = adapter_for(ClientType::Rqbit)
        .test_connection(&client.adapter_config())
        .await
        .unwrap_err();
    assert!(error.message().contains("VPN tunnel is down"));

    // A managed config that lost its handle is refused as well.
    let mut orphaned = client.adapter_config();
    orphaned.built_in = None;
    assert!(
        adapter_for(ClientType::Rqbit)
            .test_connection(&orphaned)
            .await
            .is_err()
    );
    rig.service().stop_built_in().await;
}

#[tokio::test]
async fn another_client_with_the_name_keeps_it_off() {
    let rig = Rig::new(
        mydia_db::Backend::Sqlite,
        &[
            ("DOWNLOAD_CLIENT_1_NAME", "built-IN"),
            ("DOWNLOAD_CLIENT_1_TYPE", "transmission"),
            ("DOWNLOAD_CLIENT_1_HOST", "127.0.0.1"),
            ("DOWNLOAD_CLIENT_1_PORT", "9091"),
        ],
    )
    .await;
    let others = rig.service().list_client_configs().await.unwrap();
    assert_eq!(
        summarize_clients(&others),
        mydia_downloads::built_in::config::OtherClients::Known {
            count: 1,
            name_taken: true
        }
    );
    rig.start().await;
    assert!(rig.service().built_in().runtime().is_none());
    let panel = rig.service().built_in_panel();
    assert!(!panel.running);
    assert_eq!(panel.off_reason, Some(OffReason::NameTaken));
    assert!(panel.off_detail.unwrap().contains("reserved"));
    rig.service().stop_built_in().await;
}

#[tokio::test]
async fn the_panel_shows_the_engine_the_vpn_and_the_fields() {
    let rig = Rig::new(mydia_db::Backend::Sqlite, &[VPN]).await;
    rig.start().await;
    rig.put_vpn(up("10.2.0.2"));
    until("the engine", || rig.engine() == EngineState::Running).await;
    let panel = rig.service().built_in_panel();
    assert!(panel.running && !panel.enable_locked);
    assert_eq!(panel.off_reason, None);
    let status = panel.status.unwrap();
    assert_eq!(status.engine.state, BuiltInEngineState::Running);
    let vpn = panel.vpn.unwrap();
    assert_eq!(vpn.state, VpnTileState::Connected);
    assert_eq!(vpn.public_ip.as_deref(), Some("203.0.113.5"));
    let json = serde_json::to_value(&panel.fields).unwrap();
    let field = |name: &str| {
        json.as_array()
            .unwrap()
            .iter()
            .find(|field| field["name"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(json.as_array().unwrap().len(), 13);
    assert_eq!(field("api_port")["source"], "environment_variable");
    assert_eq!(field("api_port")["env_var"], "MYDIA_TORRENT_API_PORT");
    assert_eq!(field("enabled")["source"], "database");
    assert_eq!(field("enabled")["value"], "true");
    assert_eq!(field("listen_port")["value"], "51413");
    assert_eq!(field("listen_port")["source"], "default");

    rig.put_vpn(down());
    let vpn = rig.service().built_in_panel().vpn.unwrap();
    assert_eq!(vpn.state, VpnTileState::Down);
    assert!(vpn.detail.unwrap().contains("VPN tunnel is down"));
    rig.service().stop_built_in().await;
}

#[tokio::test]
async fn a_blocked_client_raises_its_health_observation() {
    let rig = Rig::new(mydia_db::Backend::Sqlite, &[VPN]).await;
    let observe = || async { rig.service().observations().await.unwrap() };
    assert_eq!(observe().await, BuiltInObservations::default(), "off");
    rig.start().await;
    rig.put_vpn(down());
    let seen = observe().await;
    let blocked = seen.blocked.unwrap();
    assert_eq!(
        blocked.title,
        "Downloads stopped: the built-in client is blocked"
    );
    assert_eq!(
        blocked.detail.as_deref(),
        Some("The VPN tunnel is down. Torrents are stopped until it returns.")
    );
    assert_eq!(blocked.fix_path, "/admin/clients");
    assert!(!blocked.immediate);
    assert!(seen.blocked_by_vpn && seen.only_client);

    rig.put_vpn(StatusSnapshot {
        vpn: VpnState::Down(Reason::new("missing_net_admin")),
        ..StatusSnapshot::default()
    });
    assert!(observe().await.blocked.unwrap().immediate);

    rig.put_vpn(up("10.2.0.2"));
    until("the engine", || rig.engine() == EngineState::Running).await;
    assert_eq!(observe().await.blocked, None);
    rig.service().stop_built_in().await;
}

/// Every start passes through this: the client is listed before the VPN is up.
#[tokio::test]
async fn a_client_waiting_for_the_vpn_to_start_is_no_warning() {
    let rig = Rig::new(mydia_db::Backend::Sqlite, &[VPN]).await;
    rig.start().await;
    let list = || async {
        let service = rig.service();
        let ((), logs) = capture_logs(async {
            service
                .list_downloads_with_status(&ListDownloads::default())
                .await
                .unwrap();
            service.scan_unmatched_torrents(None).await;
            find_and_match_untracked(service, None).await;
        })
        .await;
        let refused = logs
            .lines()
            .filter(|line| line.contains("The VPN tunnel is down"))
            .count();
        let warnings = logs.lines().filter(|line| line.contains(" WARN ")).count();
        (refused, warnings)
    };

    rig.put_vpn(StatusSnapshot {
        expected_up_by: Some(Instant::now() + Duration::from_mins(1)),
        ..down()
    });
    assert_eq!(list().await, (3, 0), "still starting");

    rig.put_vpn(StatusSnapshot {
        expected_up_by: Some(Instant::now()),
        ..down()
    });
    assert_eq!(list().await, (3, 3), "not up in time");

    rig.put_vpn(down());
    assert_eq!(list().await, (3, 3), "dropped later");
    rig.service().stop_built_in().await;
}

// ── The settings form ──────────────────────────────────────────────────────

#[test]
fn the_form_refuses_what_elixir_refuses() {
    for (field, good, bad) in [
        (
            "enabled",
            vec!["automatic", "true", "false"],
            vec!["maybe", "yes"],
        ),
        ("through_vpn", vec!["true", "false"], vec!["maybe"]),
        (
            "listen_port",
            vec!["1", "65535", ""],
            vec!["0", "70000", "x"],
        ),
        ("api_port", vec!["4000"], vec!["-1", "65536"]),
        ("min_free_space_gb", vec!["0", "12"], vec!["-1", "2.5"]),
        ("priority", vec!["1"], vec!["0", "abc"]),
        (
            "download_limit_kib",
            vec!["", "16", "4194303"],
            vec!["0", "15", "4194304", "-1"],
        ),
        ("upload_limit_kib", vec!["", "16"], vec!["15"]),
        ("seed_ratio", vec!["0", "1.25"], vec!["-0.5", "NaN", "x"]),
        ("seed_time", vec!["0", "60"], vec!["-1", "x"]),
        ("seed_goal_action", vec!["pause", "remove"], vec!["delete"]),
        ("bogus", vec![], vec!["x"]),
    ] {
        for value in good {
            assert_eq!(check_field(field, value), Ok(()), "{field}={value}");
        }
        for value in bad {
            assert!(check_field(field, value).is_err(), "{field}={value}");
        }
    }
}

#[tokio::test]
async fn saving_writes_only_changes_and_skips_locked_fields() {
    for backend in backends() {
        let rig = Rig::new(backend, &[("MYDIA_TORRENT_SEED_RATIO", "3.0")]).await;
        rig.save(&[
            ("listen_port", "6881"),
            ("priority", "10"),
            ("api_port", "4000"),
            ("seed_ratio", "1.0"),
            ("seed_time", "30"),
            ("bogus", "x"),
        ])
        .await;
        assert_eq!(rig.stored("listen_port").await.as_deref(), Some("6881"));
        assert_eq!(rig.stored("seed_time").await.as_deref(), Some("30"));
        assert_eq!(rig.stored("priority").await, None, "the default already");
        assert_eq!(rig.stored("api_port").await, None, "set by the environment");
        assert_eq!(rig.stored("seed_ratio").await, None);
        assert_eq!(rig.stored("bogus").await, None);

        // Blank and automatic go back to the default.
        rig.save(&[("listen_port", ""), ("enabled", "automatic")])
            .await;
        assert_eq!(rig.stored("listen_port").await, None);
        assert_eq!(rig.stored("enabled").await, None);

        // One refused field writes nothing.
        let SaveOutcome::Invalid(errors) = rig
            .try_save(&[("listen_port", "6881"), ("priority", "0")], None)
            .await
        else {
            panic!("saved");
        };
        assert_eq!(errors.keys().collect::<Vec<_>>(), ["priority"]);
        assert_eq!(rig.stored("listen_port").await, None);
    }
}

#[tokio::test]
async fn disruptive_changes_wait_for_a_confirmation() {
    let rig = Rig::new(mydia_db::Backend::Sqlite, &[VPN]).await;
    rig.start().await;
    let download = |title: &str| NewDownload {
        title: title.to_owned(),
        download_client: Some("Built-in".to_owned()),
        download_client_id: Some(title.to_owned()),
        ..NewDownload::default()
    };
    rig.service()
        .create_download(download("aaa"))
        .await
        .unwrap();
    rig.service()
        .create_client_config(ClientConfigInput {
            name: Some("other".to_owned()),
            client_type: Some("transmission".to_owned()),
            host: Some("127.0.0.1".to_owned()),
            port: Some(9091),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap();
    std::fs::remove_file(rig.dir.path().join("rqbit/enabled")).unwrap();

    for off in ["false", "automatic"] {
        let outcome = rig.try_save(&[("enabled", off)], None).await;
        assert!(
            matches!(
                outcome,
                SaveOutcome::Confirm(DisruptiveChange::Disable { count: 1 })
            ),
            "{off}: {outcome:?}"
        );
    }
    let through = [("through_vpn", "false")];
    // Confirming one change does not confirm the other.
    for confirmed in [None, Some("disable")] {
        assert!(matches!(
            rig.try_save(&through, confirmed).await,
            SaveOutcome::Confirm(DisruptiveChange::ThroughVpnOff)
        ));
    }
    assert_eq!(rig.stored("through_vpn").await, None);
    assert_eq!(rig.stored("enabled").await.as_deref(), Some("true"));

    assert!(matches!(
        rig.try_save(&through, Some("through_vpn_off")).await,
        SaveOutcome::Saved
    ));
    assert_eq!(rig.runtime().config.tunnel, None);
    assert!(matches!(
        rig.try_save(&[("enabled", "false")], Some("disable")).await,
        SaveOutcome::Saved
    ));
    assert!(rig.service().built_in().runtime().is_none());
    rig.service().stop_built_in().await;
}
