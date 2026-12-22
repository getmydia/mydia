//! REST endpoint tests for `/api/v1/vpn/{status,test,restart}`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test: a setup or assertion failure must fail the test"
)]

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use axum::{Json, extract::State};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::SystemClock;
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx, api_router};
use mydia_vpn::{VpnFeature, VpnService};
use sea_orm::ConnectionTrait as _;
use serde::Deserialize;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

struct StubAuth;

fn principal(role: Role) -> Principal {
    Principal::new(
        Uuid::nil(),
        role,
        Restrictions::default(),
        None,
        AuthMethod::Bearer,
    )
}

#[async_trait]
impl Authenticator for StubAuth {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        match c.bearer.as_deref() {
            Some("admin-token") => Ok(Some(principal(Role::Admin))),
            Some("user-token") => Ok(Some(principal(Role::User))),
            Some(_) => Err(AuthFailure::InvalidToken),
            None => Ok(None),
        }
    }

    async fn calendar_feed(
        &self,
        _token: &str,
        _ip: IpAddr,
    ) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        _token: &str,
        _permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

#[derive(Clone, Default)]
struct MockControl {
    restarts: Arc<std::sync::Mutex<Vec<String>>>,
}

#[derive(Deserialize)]
struct StatusBody {
    status: String,
}

async fn mock_status() -> Json<Value> {
    Json(json!({ "status": "running" }))
}

async fn mock_put_status(
    State(mock): State<MockControl>,
    Json(body): Json<StatusBody>,
) -> Json<Value> {
    mock.restarts.lock().unwrap().push(body.status.clone());
    Json(json!({ "status": body.status }))
}

async fn mock_public_ip() -> Json<Value> {
    Json(json!({ "public_ip": "203.0.113.77" }))
}

async fn mock_portforward() -> Json<Value> {
    Json(json!({ "port": 52_000 }))
}

async fn spawn_mock_gluetun() -> (String, MockControl) {
    let mock = MockControl::default();
    let app = Router::new()
        .route("/v1/vpn/status", get(mock_status).put(mock_put_status))
        .route("/v1/publicip/ip", get(mock_public_ip))
        .route("/v1/portforward", get(mock_portforward))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://127.0.0.1:{port}"), mock)
}

async fn build_app(env: &[(&str, &str)]) -> (Router, AppState, TestDb) {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    // `StubAuth`'s admin, who is recorded on the rows it saves.
    test_db
        .db()
        .conn()
        .execute_unprepared(&format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) \
             VALUES ('{}', 'admin', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            Uuid::nil()
        ))
        .await
        .unwrap();
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let ctx = ProvideCtx {
        db: test_db.db().clone(),
        events: EventBus::new(16),
        clock: Arc::new(SystemClock),
        config,
    };
    let feature = VpnFeature;
    let mut services = ServicesBuilder::default();
    services
        .insert::<dyn Authenticator>(Arc::new(StubAuth))
        .unwrap();
    feature.provide(&ctx, &mut services).unwrap();
    let state = AppState {
        db: ctx.db,
        events: ctx.events,
        config: ctx.config,
        clock: ctx.clock,
        services: services.build(),
        settings: Arc::new(
            SettingsRegistry::new([feature.settings(), mydia_net::proxy_settings()].concat())
                .unwrap(),
        ),
    };
    let features: Vec<Arc<dyn Feature>> = vec![Arc::new(VpnFeature)];
    let router = api_router(state.clone(), &features);
    (router, state, test_db)
}

async fn call(
    router: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    send(router, builder.body(Body::empty()).unwrap()).await
}

async fn put(router: &Router, path: &str, body: &Value) -> Value {
    let request = Request::builder()
        .method("PUT")
        .uri(path)
        .header("authorization", "Bearer admin-token")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (status, body) = send(router, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// The named field of a settings view.
fn field<'a>(view: &'a Value, name: &str) -> &'a Value {
    view["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["name"] == name)
        .unwrap()
}

async fn send(router: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

#[tokio::test]
async fn vpn_routes_require_admin_role() {
    let (router, _state, _db) = build_app(&[]).await;

    for (method, path) in [
        ("GET", "/api/v1/vpn/status"),
        ("POST", "/api/v1/vpn/test"),
        ("POST", "/api/v1/vpn/restart"),
        ("GET", "/api/v1/vpn/settings"),
        ("GET", "/api/v1/vpn/proxy"),
        ("POST", "/api/v1/vpn/proxy/test"),
    ] {
        let (status, _) = call(&router, method, path, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");

        let (status, _) = call(&router, method, path, Some("user-token")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[tokio::test]
async fn vpn_routes_handle_disabled_and_connected_states() {
    // Disabled VPN: status returns 200 (off), test/restart return 503.
    let (router, _state, _db_off) = build_app(&[]).await;
    let (status, body) = call(&router, "GET", "/api/v1/vpn/status", Some("admin-token")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], false);
    assert_eq!(body["connected"], false);
    assert_eq!(body["tunnel_status"], "off");
    assert_eq!(body["proxy_url"], Value::Null);

    let (status, body) = call(&router, "POST", "/api/v1/vpn/test", Some("admin-token")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"]["code"], "unavailable");

    let (status, _) = call(&router, "POST", "/api/v1/vpn/restart", Some("admin-token")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    // Enabled VPN backed by mock Gluetun control server.
    let (mock_url, mock) = spawn_mock_gluetun().await;
    let (router, state, _db_on) = build_app(&[
        ("MYDIA_VPN_SERVICE_PROVIDER", "mullvad"),
        ("MYDIA_VPN_VPN_TYPE", "wireguard"),
        ("MYDIA_VPN_VPN_PORT_FORWARDING", "true"),
        ("MYDIA_VPN_PROXY_PORT", "47901"),
    ])
    .await;
    VpnService::from_state(&state)
        .unwrap()
        .set_control_url(Some(mock_url));
    VpnService::from_state(&state)
        .unwrap()
        .set_api_key(Some("test-api-key".to_owned()));

    let (status, body) = call(&router, "GET", "/api/v1/vpn/status", Some("admin-token")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["connected"], true);
    assert_eq!(body["tunnel_status"], "running");
    assert_eq!(body["provider"], "mullvad");
    assert_eq!(body["vpn_type"], "wireguard");
    assert_eq!(body["public_ip"], "203.0.113.77");
    assert_eq!(body["forwarded_port"], 52_000);
    assert_eq!(body["proxy_url"], "http://127.0.0.1:47901");

    let (status, body) = call(&router, "POST", "/api/v1/vpn/test", Some("admin-token")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["tunnel_status"], "running");
    assert_eq!(body["public_ip"], "203.0.113.77");
    assert_eq!(body["forwarded_port"], 52_000);

    let (status, body) = call(&router, "POST", "/api/v1/vpn/restart", Some("admin-token")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["restarted"], true);
    assert_eq!(body["tunnel_status"], "running");
    assert_eq!(
        *mock.restarts.lock().unwrap(),
        vec!["stopped".to_owned(), "running".to_owned()]
    );
}

#[tokio::test]
async fn openapi_document_exposes_unique_vpn_operation_ids() {
    let (router, _state, _db) = build_app(&[]).await;
    let (status, doc) = call(&router, "GET", "/api/v1/openapi.json", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        doc["paths"]["/api/v1/vpn/status"]["get"]["operationId"],
        "vpn_get_status"
    );
    assert_eq!(
        doc["paths"]["/api/v1/vpn/test"]["post"]["operationId"],
        "vpn_test_connectivity"
    );
    assert_eq!(
        doc["paths"]["/api/v1/vpn/restart"]["post"]["operationId"],
        "vpn_restart_tunnel"
    );
}

#[tokio::test]
async fn the_vpn_form_saves_its_fields_together_and_never_returns_secrets() {
    let (router, state, _db) = build_app(&[("MYDIA_VPN_SERVER_CITIES", "Lisbon")]).await;
    let path = "/api/v1/vpn/settings";
    let (_, view) = call(&router, "GET", path, Some("admin-token")).await;
    assert_eq!(view["enabled"], false);
    assert_eq!(view["status"], Value::Null);
    assert_eq!(field(&view, "enabled")["value"], "false");
    assert_eq!(
        field(&view, "server_cities"),
        &json!({
            "name": "server_cities",
            "value": "Lisbon",
            "source": "environment_variable",
            "env_var": "MYDIA_VPN_SERVER_CITIES",
            "saved": false,
        })
    );
    let airvpn = &view["providers"][0];
    assert_eq!(
        airvpn["extra_env"]["wireguard"],
        json!(["MYDIA_VPN_WIREGUARD_PRESHARED_KEY"])
    );

    // Nothing is stored while a field is refused.
    let refused = put(
        &router,
        path,
        &json!({"values": {"enabled": "true", "provider": "mullvad", "type": "wireguard"}}),
    )
    .await;
    assert_eq!(refused["saved"], false);
    assert_eq!(
        refused["errors"],
        json!({
            "wireguard_private_key": "can't be blank",
            "wireguard_addresses": "can't be blank",
        })
    );
    assert_eq!(
        state.config.current().stored_rows_with_prefix("vpn.").len(),
        0
    );

    let values = json!({
        "enabled": "true",
        "provider": "mullvad",
        "type": "wireguard",
        "wireguard_private_key": "private-key",
        "wireguard_addresses": "10.64.0.2/32",
        // Read-only: the environment sets it.
        "server_cities": "Porto",
        "port_forwarding": "false",
    });
    let saved = put(&router, path, &json!({ "values": values })).await;
    assert_eq!(saved["saved"], true, "{saved}");
    let stored = state.config.current().stored_rows_with_prefix("vpn.");
    assert_eq!(
        stored.keys().collect::<Vec<_>>(),
        [
            "vpn.enabled",
            "vpn.provider",
            "vpn.type",
            "vpn.wireguard_addresses",
            "vpn.wireguard_private_key"
        ]
    );
    let (_, view) = call(&router, "GET", path, Some("admin-token")).await;
    assert_eq!(view["enabled"], true);
    assert_eq!(field(&view, "provider")["source"], "database");
    let key = field(&view, "wireguard_private_key");
    assert_eq!((&key["value"], &key["saved"]), (&json!(""), &json!(true)));

    // A blank secret keeps the stored one; a blank text field is reset.
    let saved = put(
        &router,
        path,
        &json!({"values": {"wireguard_private_key": "", "server_countries": "Norway"}}),
    )
    .await;
    assert_eq!(saved["saved"], true);
    put(&router, path, &json!({"values": {"server_countries": ""}})).await;
    let stored = state.config.current().stored_rows_with_prefix("vpn.");
    assert_eq!(stored["vpn.wireguard_private_key"], "private-key");
    assert!(!stored.contains_key("vpn.server_countries"));

    // Turning it off is asked about first.
    let off = json!({"values": {"enabled": "false"}});
    let asked = put(&router, path, &off).await;
    assert_eq!(
        (&asked["saved"], &asked["confirm_off"]),
        (&json!(false), &json!(true))
    );
    let mut off = off;
    off["confirm_off"] = json!(true);
    assert_eq!(put(&router, path, &off).await["saved"], true);
    assert_eq!(
        state.config.current().stored_rows_with_prefix("vpn.")["vpn.enabled"],
        "false"
    );
}

#[tokio::test]
async fn the_proxy_form_masks_restores_and_validates_the_url() {
    let (router, state, _db) = build_app(&[("MYDIA_PROXY_METADATA", "false")]).await;
    let path = "/api/v1/vpn/proxy";
    let (_, view) = call(&router, "GET", path, Some("admin-token")).await;
    assert_eq!(view["configured"], false);
    assert_eq!(view["vpn_offered"], false);
    assert_eq!(field(&view, "metadata")["source"], "environment_variable");

    let bad = put(&router, path, &json!({"values": {"url": "proxy:3128"}})).await;
    assert_eq!(
        bad["errors"],
        json!({"url": "must be an http:// or https:// proxy URL with a host"})
    );
    let bad = put(&router, path, &json!({"values": {"url": "http://proxy:0"}})).await;
    assert_eq!(
        bad["errors"],
        json!({"url": "must have a port from 1 to 65535"})
    );

    let url = |url: &str| json!({"values": {"url": url, "target": "url", "other": "true"}});
    let saved = put(&router, path, &url("http://user:secret@proxy.example:3128")).await;
    assert_eq!(saved["saved"], true, "{saved}");
    // Only what changed is stored.
    let stored = || state.config.current().stored_rows_with_prefix("proxy.");
    assert_eq!(stored().len(), 1);
    let (_, view) = call(&router, "GET", path, Some("admin-token")).await;
    assert_eq!(
        field(&view, "url"),
        &json!({"name": "url", "value": "http://user:****@proxy.example:3128", "source": "database"})
    );

    put(&router, path, &url("http://user:****@proxy.example:8080")).await;
    assert_eq!(
        stored()["proxy.url"],
        "http://user:secret@proxy.example:8080"
    );
    let bad = put(&router, path, &url("http://other:****@proxy.example:8080")).await;
    assert_eq!(
        bad["errors"],
        json!({"url": "enter the password for the new user"})
    );
}

#[tokio::test]
async fn the_proxy_test_reports_the_relays_answer_through_the_proxy() {
    let app = Router::new().fallback(|| async { (StatusCode::NO_CONTENT, "") });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (router, _state, _db) = build_app(&[
        ("MYDIA_PROXY_URL", &proxy),
        ("METADATA_RELAY_URL", "http://relay.example.test"),
    ])
    .await;
    let path = "/api/v1/vpn/proxy/test";
    let (_, answer) = call(&router, "POST", path, Some("admin-token")).await;
    assert_eq!(
        (&answer["status"], &answer["error"]),
        (&json!(204), &Value::Null)
    );
    assert!(answer["ms"].is_u64());

    let (router, _state, _db) = build_app(&[("MYDIA_PROXY_TARGET", "vpn")]).await;
    let (_, answer) = call(&router, "POST", path, Some("admin-token")).await;
    assert_eq!(
        answer["error"],
        "Proxy target is the built-in VPN but the VPN is not configured"
    );
    let (_, view) = call(&router, "GET", "/api/v1/vpn/proxy", Some("admin-token")).await;
    assert_eq!(view["config_error"]["name"], "proxy.target");
    assert_eq!(view["vpn_offered"], true);
}
