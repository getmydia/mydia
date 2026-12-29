//! Real component tests against the wasmtime host using the checked-in
//! mydia_plugin_sdk fixture components (the same fixtures Elixir's host tests
//! use).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::items_after_statements,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::needless_pass_by_value,
    clippy::unreadable_literal,
    unused_qualifications,
    reason = "test: setup failures must fail the test"
)]

use mydia_plugins::WasmtimeRuntime;
use mydia_plugins::runtime::{ContractVersion, GuestCall, GuestCallResult, GuestRuntime, Handler};
use serde_json::{Value, json};
use uuid::Uuid;

const HOST_TEST: &[u8] = include_bytes!("fixtures/host_test_fixture.wasm");

fn call(slug: &str, handler: Handler, payload: Value, memory_limit_bytes: u64) -> GuestCall {
    GuestCall {
        slug: slug.to_owned(),
        invocation_id: Uuid::new_v4().to_string(),
        instance_id: None,
        test_run: false,
        handler,
        payload,
        acting_user_id: None,
        role: None,
        session_id: None,
        timeout_ms: 5_000,
        memory_limit_bytes,
        fuel_enabled: false,
        fuel_limit: 10_000_000_000,
    }
}

#[tokio::test]
async fn validates_compiles_and_runs_v10_component_with_fresh_stores() {
    let runtime = WasmtimeRuntime::new();
    assert_eq!(
        runtime.validate_component(HOST_TEST).await.unwrap(),
        ContractVersion::V10
    );
    let bad = runtime.validate_component(&[0, 1, 2, 3]).await.unwrap_err();
    assert_eq!(bad.kind, mydia_plugins::PluginErrorType::CompileFailed);

    assert_eq!(
        runtime.start_plugin("hc", HOST_TEST).await.unwrap(),
        ContractVersion::V10
    );
    assert!(runtime.running("hc"));
    assert_eq!(runtime.contract_version("hc"), Some(ContractVersion::V10));

    let event = json!({"event": "ok", "metadata": {}});
    let result = runtime
        .call(call(
            "hc",
            Handler::OnEvent,
            event.clone(),
            64 * 1024 * 1024,
        ))
        .await
        .unwrap();
    assert_eq!(result, GuestCallResult::Json(json!({"first": true})));
    // Fresh instance per invocation: the static probe resets each time.
    let second = runtime
        .call(call("hc", Handler::OnEvent, event, 64 * 1024 * 1024))
        .await
        .unwrap();
    assert_eq!(second, GuestCallResult::Json(json!({"first": true})));

    let probe = runtime
        .call(call(
            "hc",
            Handler::OnEvent,
            json!({"event": "probe-env", "metadata": {}}),
            64 * 1024 * 1024,
        ))
        .await
        .unwrap();
    assert_eq!(probe, GuestCallResult::Json(json!({"env_denied": true})));
}

#[tokio::test]
async fn guest_failures_surface_as_trap_and_guest_error() {
    let runtime = WasmtimeRuntime::new();
    runtime.start_plugin("hc", HOST_TEST).await.unwrap();

    let trap = runtime
        .call(call(
            "hc",
            Handler::OnEvent,
            json!({"event": "trap", "metadata": {}}),
            64 * 1024 * 1024,
        ))
        .await
        .unwrap_err();
    assert_eq!(trap.kind, mydia_plugins::PluginErrorType::Trap);

    let guest_error = runtime
        .call(call(
            "hc",
            Handler::OnEvent,
            json!({"event": "error", "metadata": {}}),
            64 * 1024 * 1024,
        ))
        .await
        .unwrap_err();
    assert_eq!(guest_error.kind, mydia_plugins::PluginErrorType::GuestError);
    assert!(guest_error.message.contains("intentional guest error"));

    // The plugin still serves after a trap.
    let ok = runtime
        .call(call(
            "hc",
            Handler::OnEvent,
            json!({"event": "ok", "metadata": {}}),
            64 * 1024 * 1024,
        ))
        .await
        .unwrap();
    assert_eq!(ok, GuestCallResult::Json(json!({"first": true})));
}

#[tokio::test]
async fn memory_limit_refuses_instantiation_when_below_minimum() {
    let runtime = WasmtimeRuntime::new();
    runtime.start_plugin("hc", HOST_TEST).await.unwrap();
    let err = runtime
        .call(call(
            "hc",
            Handler::OnEvent,
            json!({"event": "ok", "metadata": {}}),
            65_536,
        ))
        .await
        .unwrap_err();
    assert_eq!(
        err.kind,
        mydia_plugins::PluginErrorType::InstantiateFailed,
        "{err}"
    );
}

#[tokio::test]
async fn unknown_slug_and_stop_plugin() {
    let runtime = WasmtimeRuntime::new();
    let err = runtime
        .call(call(
            "missing",
            Handler::OnEvent,
            json!({"event": "ok", "metadata": {}}),
            64 * 1024 * 1024,
        ))
        .await
        .unwrap_err();
    assert_eq!(err.kind, mydia_plugins::PluginErrorType::NotFound);
    runtime.start_plugin("hc", HOST_TEST).await.unwrap();
    runtime.stop_plugin("hc").await;
    assert!(!runtime.running("hc"));
    assert_eq!(runtime.contract_version("hc"), None);
}

// ── Service-integrated tests against the SDK fixtures ─────────────────────

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_plugins::PluginErrorType;
use mydia_plugins::PluginsService;
use mydia_plugins::hooks::DefaultHooks;
use mydia_plugins::instances;
use mydia_plugins::logs;
use mydia_plugins::service::GuestCallOptions;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const HOST_FNS: &[u8] = include_bytes!("fixtures/host_fns_fixture.wasm");
const PAGE: &[u8] = include_bytes!("fixtures/page_fixture.wasm");
const HOST_V15: &[u8] = include_bytes!("fixtures/host_v15_fixture.wasm");
const SPIN: &[u8] = include_bytes!("fixtures/spin_fixture.wasm");
const SHELF_V17: &[u8] = include_bytes!("fixtures/shelf_fixture_v17.wasm");

struct SvcFixture {
    service: Arc<PluginsService>,
    db: TestDb,
    clock: Arc<FixedClock>,
    events: EventBus,
    config: ConfigHandle,
}

fn basic_manifest(slug: &str, extra: Value) -> Value {
    let mut manifest = json!({
        "slug": slug,
        "name": "Fixture Plugin",
        "version": "1.0.0",
        "description": "Fixture plugin",
        "author": "Mydia",
        "capabilities": {"events:subscribe": ["media_item.added"]}
    });
    if let (Some(base), Some(extra)) = (manifest.as_object_mut(), extra.as_object()) {
        for (k, v) in extra {
            base.insert(k.clone(), v.clone());
        }
    }
    manifest
}

async fn service_fixture(backend: mydia_db::Backend) -> SvcFixture {
    service_fixture_env(backend, &[]).await
}

async fn service_fixture_env(backend: mydia_db::Backend, extra: &[(&str, &str)]) -> SvcFixture {
    let test_db = TestDb::migrated(backend).await;
    let mut env = HashMap::from([
        ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
        ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
        ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
    ]);
    for (key, value) in extra {
        env.insert((*key).to_owned(), (*value).to_owned());
    }
    let opts = LoadOptions {
        config_file: std::path::PathBuf::from("/nonexistent/mydia-plugins-config.yml"),
        env,
    };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let clock = Arc::new(FixedClock::new(
        DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
    ));
    let events = EventBus::new(32);
    let runtime = WasmtimeRuntime::new();
    let hooks = Arc::new(DefaultHooks::new(
        test_db.db().clone(),
        clock.clone(),
        events.clone(),
        config.clone(),
    ));
    let backend: Arc<dyn GuestRuntime> = runtime;
    let service = Arc::new(PluginsService::new(
        test_db.db().clone(),
        config.clone(),
        events.clone(),
        clock.clone(),
        hooks,
        backend,
    ));
    service.bind_backend();
    SvcFixture {
        service,
        db: test_db,
        clock,
        events,
        config,
    }
}

fn guest_opts() -> GuestCallOptions {
    GuestCallOptions::default()
}

#[tokio::test]
async fn host_fixture_v12_calls_log_kv_schedule_and_denies_http() {
    for backend in backends() {
        let f = service_fixture(backend).await;
        let slug = "host-fns";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "state:kv": true,
                    "users:connections": true
                }
            }),
        );
        let activation = f
            .service
            .install_sideload(manifest, HOST_FNS.to_vec(), true, None)
            .await
            .unwrap();
        assert!(matches!(activation, mydia_plugins::Activation::Active(_)));
        assert_eq!(
            f.service.runtime().contract_version(slug),
            Some(mydia_plugins::runtime::ContractVersion::V12)
        );

        // Ungated guest log writes through to plugin_logs.
        let result = f
            .service
            .call_guest(
                slug,
                Handler::OnEvent,
                json!({"event": "log", "metadata": {}}),
                guest_opts(),
            )
            .await
            .unwrap();
        assert_eq!(result, GuestCallResult::Json(json!({"logged": true})));
        let rows = logs::recent(f.db.db(), slug, None, Some("hello from guest"), 10)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source, "guest");

        // KV set/get/delete through the typed host functions.
        let set = f
            .service
            .call_guest(
                slug,
                Handler::OnEvent,
                json!({"event": "kv-set", "key": "k", "value": "v"}),
                guest_opts(),
            )
            .await
            .unwrap();
        assert_eq!(set, GuestCallResult::Json(json!({"ok": true})));
        let get = f
            .service
            .call_guest(
                slug,
                Handler::OnEvent,
                json!({"event": "kv-get", "key": "k"}),
                guest_opts(),
            )
            .await
            .unwrap();
        assert_eq!(
            get,
            GuestCallResult::Json(json!({"found": true, "value": "v"}))
        );
        let delete = f
            .service
            .call_guest(
                slug,
                Handler::OnEvent,
                json!({"event": "kv-delete", "key": "k"}),
                guest_opts(),
            )
            .await
            .unwrap();
        assert_eq!(delete, GuestCallResult::Json(json!({"ok": true})));
        let gone = f
            .service
            .call_guest(
                slug,
                Handler::OnEvent,
                json!({"event": "kv-get", "key": "k"}),
                guest_opts(),
            )
            .await
            .unwrap();
        assert_eq!(gone, GuestCallResult::Json(json!({"found": false})));

        // 1.1 on-schedule export.
        let schedule = f
            .service
            .call_guest(
                slug,
                Handler::OnSchedule,
                json!({"slug": slug, "now": 1800000000_i64, "config": {}}),
                guest_opts(),
            )
            .await
            .unwrap();
        assert_eq!(
            schedule,
            GuestCallResult::Json(json!({
                "scheduled": true,
                "slug": slug,
                "now": 1800000000_i64
            }))
        );

        // Without a net:http grant, the guest's http-request returns a host error
        // (denied) with no outbound traffic.
        let http = f
            .service
            .call_guest(
                slug,
                Handler::OnEvent,
                json!({"event": "http", "metadata": {}}),
                guest_opts(),
            )
            .await
            .unwrap_err();
        assert_eq!(http.kind, PluginErrorType::GuestError);
        assert!(http.message.contains("http error"), "{}", http.message);

        // connections-list with no links returns an empty list.
        let connections = f
            .service
            .call_guest(
                slug,
                Handler::OnEvent,
                json!({"event": "connections-list", "metadata": {}}),
                guest_opts(),
            )
            .await
            .unwrap();
        assert_eq!(
            connections,
            GuestCallResult::Json(json!({"count": 0, "user_ids": []}))
        );
        let _ = &f.clock;
        let _ = &f.events;
        let _ = &f.config;
    }
}

#[tokio::test]
async fn page_fixture_v14_hosts_http_requests_with_identity() {
    for backend in backends() {
        let f = service_fixture(backend).await;
        let slug = "page-fixture";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "surfaces:page": true
                },
                "page": {"title": "Fixture Page", "icon": "hero-film"}
            }),
        );
        f.service
            .install_sideload(manifest, PAGE.to_vec(), true, None)
            .await
            .unwrap();
        let user_id = Uuid::new_v4();
        let page = f
            .service
            .call_guest(
                slug,
                Handler::OnHttp,
                json!({
                    "method": "POST",
                    "path": "/echo",
                    "query": "a=1",
                    "headers": [["accept", "text/plain"]],
                    "body": "{\"x\":1}",
                    "config": {"url": "https://example.test"}
                }),
                GuestCallOptions {
                    acting_user_id: Some(user_id),
                    role: Some("user".to_owned()),
                    session_id: Some("session-1".to_owned()),
                    ..GuestCallOptions::default()
                },
            )
            .await
            .unwrap();
        let GuestCallResult::Page(page) = page else {
            panic!("expected a page response, got {page:?}");
        };
        assert_eq!(page.status, 200);
        assert_eq!(
            page.headers
                .iter()
                .find(|(k, _)| k == "content-type")
                .map(|(_, v)| v.as_str()),
            Some("application/json")
        );
        let body: Value = serde_json::from_str(&page.body).unwrap();
        assert_eq!(body["method"], "POST");
        assert_eq!(body["path"], "/echo");
        assert_eq!(body["query"], "a=1");
        assert_eq!(body["body"], "{\"x\":1}");
        assert_eq!(body["user_id"], user_id.to_string());
        assert_eq!(body["role"], "user");
        assert_eq!(body["session_id"], "session-1");
        assert_eq!(body["config"], "{\"url\":\"https://example.test\"}");
        assert_eq!(body["headers"], "accept:text/plain");
    }
}

#[tokio::test]
async fn v15_fixture_setup_screen_and_health_and_schedule() {
    for backend in backends() {
        let f = service_fixture(backend).await;
        let slug = "v15-fixture";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "state:kv": true,
                    "users:connections": true
                },
                "setup": true
            }),
        );
        f.service
            .install_sideload(manifest, HOST_V15.to_vec(), true, None)
            .await
            .unwrap();
        let instance = instances::default_instance(f.db.db(), slug)
            .await
            .unwrap()
            .unwrap();

        let start = f
            .service
            .invoke_setup(slug, instance.id, "start", "{}", "{}")
            .await
            .unwrap();
        let GuestCallResult::Setup(screen) = start else {
            panic!("expected setup screen, got {start:?}");
        };
        assert_eq!(screen["step"], "auth");
        assert_eq!(
            screen["body"]["external_auth"]["url"],
            "https://auth.example.invalid/pin"
        );
        assert_eq!(screen["body"]["external_auth"]["poll_after_seconds"], 1);
        assert_eq!(screen["next_state_json"], "{\"polls\":0}");

        let poll = f
            .service
            .invoke_setup(slug, instance.id, "poll", "{}", "{\"polls\":1}")
            .await
            .unwrap();
        let GuestCallResult::Setup(choice) = poll else {
            panic!("expected setup screen, got {poll:?}");
        };
        assert_eq!(choice["step"], "pick");
        assert_eq!(choice["body"]["choice"]["title"], "Pick a server");
        assert_eq!(choice["body"]["choice"]["options"][0]["id"], "server-a");
        assert_eq!(
            choice["body"]["choice"]["options"][0]["credentials"][0]["role"],
            "endpoint"
        );
        assert_eq!(choice["credentials"][0]["role"], "owner");

        let health = f
            .service
            .invoke_check_health(slug, instance.id)
            .await
            .unwrap();
        let GuestCallResult::Health(health) = health else {
            panic!("expected health, got {health:?}");
        };
        assert_eq!(health["status"], "degraded");
        assert_eq!(health["message"], "fixture degraded");
        assert_eq!(health["action"], "reconnect");

        let scheduled = f
            .service
            .call_guest(
                slug,
                Handler::OnSchedule,
                json!({"slug": slug, "now": 1800000000_i64, "config": {"a": 1}}),
                GuestCallOptions {
                    instance_id: Some(instance.id),
                    ..GuestCallOptions::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            scheduled,
            GuestCallResult::Json(json!({"scheduled": true, "config": {"a": 1}}))
        );
    }
}

#[tokio::test]
async fn shelf_fixture_v17_echoes_feedback_with_snake_case_items() {
    for backend in backends() {
        let f = service_fixture(backend).await;
        let slug = "shelf-v17";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "surfaces:shelf": true
                },
                "shelves": [{
                    "key": "rec",
                    "title": "Recommended",
                    "placement": "home",
                    "scope": "user",
                    "ttl_seconds": 7200
                }]
            }),
        );
        f.service
            .install_sideload(manifest, SHELF_V17.to_vec(), true, None)
            .await
            .unwrap();
        let user_id = Uuid::new_v4();
        let result = f
            .service
            .call_guest(
                slug,
                Handler::FillShelf,
                json!({
                    "shelf": "rec",
                    "exclude": [{"media_type": "movie", "tmdb_id": 9}],
                    "feedback": [{
                        "item": {"media_type": "movie", "tmdb_id": 7},
                        "title": "Alice",
                        "year": 2020,
                        "rating": "up",
                        "via": "seen"
                    }],
                    "limit": 10,
                    "now": 1800000000_i64,
                    "config": {}
                }),
                GuestCallOptions {
                    acting_user_id: Some(user_id),
                    role: Some("user".to_owned()),
                    ..GuestCallOptions::default()
                },
            )
            .await
            .unwrap();
        let GuestCallResult::Shelf(items) = result else {
            panic!("expected shelf items, got {result:?}");
        };
        assert_eq!(
            items,
            vec![json!({
                "item": {
                    "media_type": "movie",
                    "tmdb_id": 7,
                    "tvdb_id": null,
                    "imdb_id": null
                },
                "reason": "up/seen/Alice/2020"
            })]
        );
    }
}

#[tokio::test]
async fn page_invocation_times_out_when_guest_sleeps_past_deadline() {
    let runtime = WasmtimeRuntime::new();
    runtime.start_plugin("page", PAGE).await.unwrap();
    let user_id = Uuid::new_v4();
    let mut call = call(
        "page",
        Handler::OnHttp,
        json!({
            "method": "POST",
            "path": "/call/sleep",
            "query": "",
            "headers": [],
            "body": "{\"ms\":3000}",
            "config": {}
        }),
        64 * 1024 * 1024,
    );
    call.acting_user_id = Some(user_id);
    call.role = Some("user".to_owned());
    call.session_id = Some("s".to_owned());
    call.timeout_ms = 100;
    let started = std::time::Instant::now();
    let err = runtime.call(call).await.unwrap_err();
    assert_eq!(err.kind, mydia_plugins::PluginErrorType::Timeout, "{err}");
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

fn spin_call(timeout_ms: u64) -> GuestCall {
    let event = json!({"event": "media_item.added", "metadata": {}});
    let mut call = call("spin", Handler::OnEvent, event, 64 * 1024 * 1024);
    call.timeout_ms = timeout_ms;
    call
}

/// Runs `f` on its own thread, so a call that never comes back fails the test
/// instead of hanging it.
fn finishes_within(limit: std::time::Duration, f: impl FnOnce() + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        f();
        let _ = tx.send(());
    });
    match rx.recv_timeout(limit) {
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("still running after {limit:?}"),
        // A disconnect is a panic in `f`, which `join` reports.
        _ => worker.join().unwrap(),
    }
}

/// The first guest call of the process spins without ever calling the host. The
/// runtime has one worker thread, so the guest is stopped only by a clock that
/// needs no worker, and the other task runs only if the guest yields.
#[test]
fn a_guest_that_spins_on_its_first_call_is_stopped_and_yields_to_other_tasks() {
    finishes_within(std::time::Duration::from_secs(20), || {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let runtime = WasmtimeRuntime::new();
                runtime.start_plugin("spin", SPIN).await.unwrap();
                let spinning = tokio::spawn({
                    let runtime = runtime.clone();
                    async move { runtime.call(spin_call(1_000)).await }
                });
                let neighbour = tokio::spawn(async {
                    for _ in 0..5 {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                    std::time::Instant::now()
                });
                let error = spinning.await.unwrap().unwrap_err();
                let stopped = std::time::Instant::now();
                assert_eq!(error.kind, PluginErrorType::Timeout, "{error}");
                assert!(
                    neighbour.await.unwrap() < stopped,
                    "the guest held the worker thread"
                );
            });
    });
}

/// The spin fixture calls no host function, so it has no `host` import to read
/// the contract from.
#[test]
fn the_contract_is_detected_without_a_host_import() {
    assert_eq!(ContractVersion::detect(SPIN), ContractVersion::V18);
    assert_eq!(ContractVersion::detect(SHELF_V17), ContractVersion::V17);
    for (bytes, contract) in [
        (
            &b"..mydia:plugin/handler@1.6.0#fill-shelf"[..],
            ContractVersion::V16,
        ),
        (b"mydia:plugin/types@1.2.0", ContractVersion::V12),
        // Not a version of this contract, or cut short.
        (b"mydia:plugin/host@9.9.9", ContractVersion::V10),
        (b"mydia:plugin/host@1.8", ContractVersion::V10),
        (b"mydia:plugin/ 1.8.0", ContractVersion::V10),
        (b"mydia:plugin/", ContractVersion::V10),
        (b"", ContractVersion::V10),
    ] {
        assert_eq!(ContractVersion::detect(bytes), contract, "{bytes:?}");
    }
}

/// Dropping the tokio runtime, as the server does on exit, waits for running
/// tasks to yield: a spinning guest with minutes left must not hold it.
#[test]
fn shutdown_does_not_wait_for_a_spinning_guest() {
    finishes_within(std::time::Duration::from_secs(20), || {
        let tokio = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        tokio.block_on(async {
            let runtime = WasmtimeRuntime::new();
            runtime.start_plugin("spin", SPIN).await.unwrap();
            tokio::spawn(async move { runtime.call(spin_call(600_000)).await });
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        });
        drop(tokio);
    });
}

const BUNDLED_PLEX: &[u8] = include_bytes!("../bundled/plex.wasm");
const BUNDLED_SIMKL: &[u8] = include_bytes!("../bundled/simkl_sync.wasm");
const BUNDLED_WEBHOOK: &[u8] = include_bytes!("../bundled/webhook_notifier.wasm");

#[tokio::test]
async fn embedded_bundled_plugins_compile_and_run_in_the_host() {
    let runtime = WasmtimeRuntime::new();
    for (slug, bytes) in [
        ("plex", BUNDLED_PLEX),
        ("simkl_sync", BUNDLED_SIMKL),
        ("webhook-notifier", BUNDLED_WEBHOOK),
    ] {
        let contract = runtime.validate_component(bytes).await.unwrap();
        assert!(
            contract >= ContractVersion::V15,
            "{slug} should declare at least the 1.5 host contract"
        );
        runtime.start_plugin(slug, bytes).await.unwrap();
        assert!(runtime.running(slug));
        assert_eq!(runtime.contract_version(slug), Some(contract));
    }
}

/// The bundled notifier publishes to ntfy through the proxy, which records the
/// request the network would have seen.
#[tokio::test]
async fn the_bundled_notifier_delivers_a_title_outside_ascii_to_ntfy() {
    use axum::http::{HeaderMap, StatusCode};

    for backend in backends() {
        let (tx, mut seen) = tokio::sync::mpsc::unbounded_channel::<(HeaderMap, String)>();
        let proxy = axum::Router::new().fallback(move |headers: HeaderMap, body: String| {
            let _ = tx.send((headers, body));
            async { StatusCode::OK }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, proxy).await.unwrap() });

        let f = service_fixture_env(backend, &[("MYDIA_PROXY_URL", &proxy_url)]).await;
        let slug = "webhook-notifier";
        let manifest: Value =
            serde_json::from_str(include_str!("../bundled/webhook_notifier.json")).unwrap();
        f.service
            .install_sideload(manifest, BUNDLED_WEBHOOK.to_vec(), true, None)
            .await
            .unwrap();
        let settings = json!({"target": "ntfy", "webhook_url": "http://8.8.8.8:8080/topic"});
        f.service
            .update_settings(slug, settings.as_object().unwrap().clone())
            .await
            .unwrap();
        let result = f
            .service
            .call_guest(
                slug,
                Handler::OnEvent,
                json!({
                    "event": "media_item.added",
                    "metadata": {"title": "Café Rouge"},
                    "config": settings,
                }),
                guest_opts(),
            )
            .await
            .unwrap();
        assert_eq!(
            result,
            GuestCallResult::Json(json!({"delivered": true, "status": 200})),
            "{backend:?}"
        );
        let (headers, body) = seen.recv().await.unwrap();
        assert_eq!(headers["title"], "=?UTF-8?B?Q2Fmw6kgUm91Z2U=?=");
        assert_eq!(body, "Added to library");
    }
}
