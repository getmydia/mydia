//! Integration tests for `VpnService` against a mock Gluetun HTTP control server.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test: a setup or assertion failure must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_vpn::{VpnError, VpnService};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone)]
struct MockGluetun {
    state: Arc<Mutex<MockState>>,
}

struct MockState {
    status: String,
    public_ip: Option<String>,
    forwarded_port: Option<u16>,
    omit_content_type: bool,
    fail_put: bool,
    transitions: Vec<String>,
}

impl Default for MockState {
    fn default() -> Self {
        Self {
            status: "running".to_owned(),
            public_ip: Some("198.51.100.42".to_owned()),
            forwarded_port: Some(51_413),
            omit_content_type: false,
            fail_put: false,
            transitions: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
struct StatusUpdate {
    status: String,
}

async fn get_status(State(mock): State<MockGluetun>, headers: HeaderMap) -> Response {
    if headers.get("x-api-key").and_then(|v| v.to_str().ok()) != Some("test-api-key") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let guard = mock.state.lock().unwrap();
    let payload = json!({ "status": guard.status });
    json_or_raw(&payload, guard.omit_content_type)
}

async fn put_status(
    State(mock): State<MockGluetun>,
    headers: HeaderMap,
    Json(body): Json<StatusUpdate>,
) -> Response {
    if headers.get("x-api-key").and_then(|v| v.to_str().ok()) != Some("test-api-key") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut guard = mock.state.lock().unwrap();
    if guard.fail_put {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "boom" })),
        )
            .into_response();
    }
    guard.transitions.push(body.status.clone());
    guard.status = body.status;
    let payload = json!({ "status": guard.status });
    json_or_raw(&payload, guard.omit_content_type)
}

async fn get_public_ip(State(mock): State<MockGluetun>, headers: HeaderMap) -> Response {
    if headers.get("x-api-key").and_then(|v| v.to_str().ok()) != Some("test-api-key") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let guard = mock.state.lock().unwrap();
    let payload = json!({ "public_ip": guard.public_ip });
    json_or_raw(&payload, guard.omit_content_type)
}

async fn get_portforward(State(mock): State<MockGluetun>, headers: HeaderMap) -> Response {
    if headers.get("x-api-key").and_then(|v| v.to_str().ok()) != Some("test-api-key") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let guard = mock.state.lock().unwrap();
    let payload = json!({ "port": guard.forwarded_port });
    json_or_raw(&payload, guard.omit_content_type)
}

fn json_or_raw(value: &Value, omit_content_type: bool) -> Response {
    if omit_content_type {
        // Gluetun sometimes omits `content-type: application/json`.
        let body = value.to_string();
        (
            [(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"))],
            body,
        )
            .into_response()
    } else {
        Json(value.clone()).into_response()
    }
}

async fn spawn_gluetun(state: MockState) -> (String, Arc<Mutex<MockState>>) {
    let shared = Arc::new(Mutex::new(state));
    let mock = MockGluetun {
        state: shared.clone(),
    };
    let app = Router::new()
        .route("/v1/vpn/status", get(get_status).put(put_status))
        .route("/v1/publicip/ip", get(get_public_ip))
        .route("/v1/portforward", get(get_portforward))
        .with_state(mock);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://127.0.0.1:{port}"), shared)
}

async fn config_handle(env: &[(&str, &str)]) -> (ConfigHandle, TestDb) {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    let cfg = load(&opts, test_db.db()).await.unwrap();
    (ConfigHandle::new(cfg, opts), test_db)
}

#[tokio::test]
async fn gluetun_client_reads_status_ip_and_forwarded_port() {
    let (url, shared) = spawn_gluetun(MockState {
        omit_content_type: true,
        ..MockState::default()
    })
    .await;
    let (cfg, _db) = config_handle(&[("MYDIA_VPN_SERVICE_PROVIDER", "mullvad")]).await;
    let svc = VpnService::with_control_url_and_key(cfg, &url, "test-api-key");

    assert_eq!(svc.gluetun_status().await.unwrap(), "running");
    assert_eq!(
        svc.gluetun_public_ip().await.unwrap().as_deref(),
        Some("198.51.100.42")
    );
    assert_eq!(svc.gluetun_forwarded_port().await.unwrap(), Some(51_413));

    {
        let mut guard = shared.lock().unwrap();
        guard.public_ip = None;
        guard.forwarded_port = Some(0);
    }
    assert_eq!(svc.gluetun_public_ip().await.unwrap(), None);
    assert_eq!(svc.gluetun_forwarded_port().await.unwrap(), None);
}

#[tokio::test]
async fn service_status_and_proxy_url_reflect_config_and_gluetun() {
    let (cfg_off, _db1) = config_handle(&[]).await;
    let off = VpnService::new(cfg_off);
    assert!(!off.is_enabled());
    assert_eq!(off.proxy_url(), None);
    assert_eq!(off.control_url(), "http://127.0.0.1:47800");

    let status_off = off.status().await;
    assert!(!status_off.enabled);
    assert!(!status_off.connected);
    assert_eq!(status_off.tunnel_status, "off");
    assert_eq!(status_off.proxy_url, None);
    assert_eq!(status_off.error, None);

    let err = off.test_connectivity().await.unwrap_err();
    assert!(matches!(err, VpnError::Disabled));
    assert_eq!(err.kind(), ErrorKind::Unavailable);

    let (url, _shared) = spawn_gluetun(MockState::default()).await;
    let (cfg_on, _db2) = config_handle(&[
        ("MYDIA_VPN_SERVICE_PROVIDER", "ProtonVPN"),
        ("MYDIA_VPN_VPN_TYPE", "WireGuard"),
        ("MYDIA_VPN_VPN_PORT_FORWARDING", "true"),
        ("MYDIA_VPN_PROXY_PORT", "49001"),
        ("MYDIA_VPN_CONTROL_PORT", "49000"),
    ])
    .await;
    let svc = VpnService::with_control_url_and_key(cfg_on, &url, "test-api-key");
    assert!(svc.is_enabled());
    assert_eq!(svc.proxy_url().as_deref(), Some("http://127.0.0.1:49001"));
    assert_eq!(
        svc.proxy_url_for_host("gluetun").as_deref(),
        Some("http://gluetun:49001")
    );

    let status = svc.status().await;
    assert!(status.enabled);
    assert!(status.connected);
    assert_eq!(status.tunnel_status, "running");
    assert_eq!(status.provider.as_deref(), Some("protonvpn"));
    assert_eq!(status.vpn_type.as_deref(), Some("wireguard"));
    assert!(status.port_forwarding);
    assert_eq!(status.control_port, 49_000);
    assert_eq!(status.proxy_port, 49_001);
    assert_eq!(status.proxy_url.as_deref(), Some("http://127.0.0.1:49001"));
    assert_eq!(status.public_ip.as_deref(), Some("198.51.100.42"));
    assert_eq!(status.forwarded_port, Some(51_413));
    assert_eq!(status.error, None);

    // Unreachable control server reports diagnostic in status().
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_port = listener.local_addr().unwrap().port();
    drop(listener);
    svc.set_control_url(Some(format!("http://127.0.0.1:{dead_port}")));
    let unreachable = svc.status().await;
    assert!(unreachable.enabled);
    assert!(!unreachable.connected);
    assert_eq!(unreachable.tunnel_status, "unreachable");
    assert!(unreachable.error.is_some());
}

#[tokio::test]
async fn service_restart_and_connectivity_test_cycle_gluetun() {
    let (url, shared) = spawn_gluetun(MockState::default()).await;
    let (cfg, _db) = config_handle(&[
        ("MYDIA_VPN_SERVICE_PROVIDER", "private internet access"),
        ("MYDIA_VPN_VPN_PORT_FORWARDING", "true"),
    ])
    .await;
    let svc = VpnService::with_control_url_and_key(cfg, &url, "test-api-key");

    let test = svc.test_connectivity().await.unwrap();
    assert!(test.ok);
    assert_eq!(test.tunnel_status, "running");
    assert_eq!(test.public_ip.as_deref(), Some("198.51.100.42"));
    assert_eq!(test.forwarded_port, Some(51_413));
    assert_eq!(test.proxy_url.as_deref(), Some("http://127.0.0.1:47801"));

    let restarted = svc.restart().await.unwrap();
    assert!(restarted.restarted);
    assert_eq!(restarted.tunnel_status, "running");
    assert_eq!(
        shared.lock().unwrap().transitions,
        vec!["stopped".to_owned(), "running".to_owned()]
    );

    // Non-running status reports ok = false on test_connectivity.
    shared.lock().unwrap().status = "stopped".to_owned();
    let stopped_test = svc.test_connectivity().await.unwrap();
    assert!(!stopped_test.ok);
    assert_eq!(stopped_test.tunnel_status, "stopped");
    assert_eq!(stopped_test.public_ip, None);

    // Upstream 500 surfaces as VpnError::ControlHttp (Unavailable).
    shared.lock().unwrap().fail_put = true;
    let err = svc.restart().await.unwrap_err();
    assert!(matches!(err, VpnError::ControlHttp { status: 500, .. }));
    assert_eq!(err.kind(), ErrorKind::Unavailable);
}

/// Whether torrents are tunneled must read the same here and in the downloads
/// slice, or its engine would wait for a tunnel this slice never checks.
#[tokio::test]
async fn an_unusable_through_vpn_value_falls_through_to_the_next_layer() {
    for (env, stored, tunneled) in [
        (None, None, true),
        (Some("false"), None, false),
        (Some("maybe"), None, true),
        (Some("maybe"), Some("false"), false),
        (Some("true"), Some("false"), true),
    ] {
        let test_db = TestDb::migrated(Backend::Sqlite).await;
        if let Some(value) = stored {
            mydia_db::harness::execute_all(
                test_db.db(),
                &[&format!(
                    "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                     VALUES ('00000000-0000-4000-8000-000000000001', \
                     'built_in_torrent.through_vpn', '{value}', 'downloads', \
                     '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
                )],
            )
            .await;
        }
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: env
                .map(|value| ("MYDIA_TORRENT_THROUGH_VPN".to_owned(), value.to_owned()))
                .into_iter()
                .collect(),
        };
        let config = load(&opts, test_db.db()).await.unwrap();
        let vpn =
            mydia_vpn::VpnConfig::from_config(&config, mydia_vpn::config::ConfigOptions::default());
        assert_eq!(vpn.tunnel_torrents, tunneled, "{env:?} {stored:?}");
    }
}
