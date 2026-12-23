#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::SystemClock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_http::services::Services;
use mydia_http::{ApiError, AppState, Feature, api_router, merged_openapi};
use serde_json::Value;
use tower::ServiceExt;
use utoipa::OpenApi;

#[derive(Debug)]
struct Secret;
impl std::fmt::Display for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("secret")
    }
}
impl Classify for Secret {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Internal
    }
}

/// Ping.
#[utoipa::path(get, path = "/ping", responses((status = 200, description = "pong")))]
async fn ping() -> &'static str {
    "pong"
}

async fn boom() -> Result<&'static str, ApiError> {
    Err(Secret.into())
}

async fn not_ready() -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

#[derive(OpenApi)]
#[openapi(paths(ping))]
struct DemoDoc;

/// A legacy Elixir route outside `/api/v1/demo`.
#[utoipa::path(get, path = "/api/v1/x-legacy", responses((status = 200, description = "legacy")))]
async fn legacy() -> &'static str {
    "legacy"
}

#[derive(OpenApi)]
#[openapi(paths(legacy))]
struct LegacyDoc;

struct Demo;
impl Feature for Demo {
    fn name(&self) -> &'static str {
        "demo"
    }
    fn routes(&self) -> Router<AppState> {
        Router::new()
            .route("/ping", get(ping))
            .route("/boom", get(boom))
            .route("/not-ready", get(not_ready))
    }
    fn openapi(&self) -> utoipa::openapi::OpenApi {
        DemoDoc::openapi()
    }
    fn legacy_routes(&self) -> Router<AppState> {
        Router::new().route("/api/v1/x-legacy", get(legacy))
    }
    fn legacy_openapi(&self) -> utoipa::openapi::OpenApi {
        LegacyDoc::openapi()
    }
}

fn features() -> Vec<Arc<dyn Feature>> {
    vec![Arc::new(Demo)]
}

async fn app() -> (Router, TestDb) {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = load(&opts, test_db.db()).await.unwrap();
    let state = AppState {
        db: test_db.db().clone(),
        events: EventBus::new(16),
        config: ConfigHandle::new(config, opts),
        clock: Arc::new(SystemClock),
        services: Services::default(),
        settings: Arc::new(SettingsRegistry::default()),
    };
    (api_router(state, &features()), test_db)
}

async fn get_json(uri: &str) -> (StatusCode, Option<String>, Value) {
    send_json(Request::get(uri).body(Body::empty()).unwrap()).await
}

async fn send_json(req: Request<Body>) -> (StatusCode, Option<String>, Value) {
    let (router, _db) = app().await;
    let res = router.oneshot(req).await.unwrap();
    let status = res.status();
    let ct = res
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_owned());
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        ct,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn health_returns_ok_json() {
    let (status, _, body) = get_json("/api/v1/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["version"], mydia_http::server_version());
}

#[tokio::test]
async fn unknown_api_path_is_json_404() {
    for uri in [
        "/api/v1/nope",
        "/api/v1/demo/unknown",
        "/api/other",
        "/api",
        "/api/v1",
        "/api/",
        "/api/v1/",
    ] {
        let (status, ct, body) = get_json(uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(ct.as_deref(), Some("application/json"), "{uri}");
        assert_eq!(body["error"]["code"], "not_found", "{uri}");
    }
}

#[tokio::test]
async fn feature_routes_are_nested_under_their_name() {
    let (router, _db) = app().await;
    let res = router
        .oneshot(
            Request::get("/api/v1/demo/ping")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn openapi_merges_feature_paths() {
    let (status, _, body) = get_json("/api/v1/openapi.json").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["info"]["title"], "mydia");
    assert_eq!(body["info"]["version"], mydia_http::build_version());
    assert!(body["paths"]["/api/v1/demo/ping"]["get"].is_object());
    assert!(body["paths"]["/ping"].is_null());
    assert!(body["paths"]["/api/v1/x-legacy"]["get"].is_object());
    assert!(body["paths"]["/api/v1/health"]["get"].is_object());
    assert!(body["paths"]["/api/v1/openapi.json"]["get"].is_object());
    assert!(body["components"]["schemas"]["Health"].is_object());
    assert!(
        merged_openapi(&features())
            .paths
            .paths
            .contains_key("/api/v1/demo/ping")
    );
}

#[tokio::test]
async fn internal_errors_hide_details() {
    let (status, _, body) = get_json("/api/v1/demo/boom").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"]["message"], "internal error");
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Buffer {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The status of a `GET` and the log lines of a failed response, at any level.
/// The subscriber is thread-local: use a current-thread runtime.
async fn failure_logs(uri: &str) -> (StatusCode, Vec<String>) {
    let (router, _db) = app().await;
    let buffer = Buffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let req = Request::get(uri).body(Body::empty()).unwrap();
    let status = router.oneshot(req).await.unwrap().status();
    drop(guard);
    let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    let lines = text
        .lines()
        .filter(|line| line.contains("response failed"))
        .map(str::to_owned)
        .collect();
    (status, lines)
}

/// A 503 tells the caller to ask again, and a player does every few seconds.
#[tokio::test(flavor = "current_thread")]
async fn only_a_503_is_not_logged_as_an_error() {
    for (uri, status, level) in [
        ("/api/v1/demo/not-ready", 503, "DEBUG"),
        ("/api/v1/demo/boom", 500, "ERROR"),
    ] {
        let (got, lines) = failure_logs(uri).await;
        assert_eq!(got.as_u16(), status);
        let [line] = lines.as_slice() else {
            unreachable!("one line for {uri}: {lines:?}")
        };
        assert!(line.contains(&format!(" {level} ")), "{line}");
        assert!(line.contains("tower_http::trace::on_failure"), "{line}");
        assert!(
            line.contains(&format!("classification=Status code: {status}")),
            "{line}"
        );
        assert!(line.contains("latency="), "{line}");
    }
}

#[tokio::test]
async fn spa_fallback_does_not_swallow_api() {
    let spa = Router::new().fallback(|| async { "spa" });
    let (api, _db) = app().await;
    let router = api.merge(spa);
    let body = |uri: &'static str| {
        let router = router.clone();
        async move {
            let res = router
                .oneshot(Request::get(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = res.status();
            let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, String::from_utf8_lossy(&bytes).into_owned())
        }
    };
    let (s, b) = body("/admin/indexers").await;
    assert_eq!((s, b.as_str()), (StatusCode::OK, "spa"));
    let (s, b) = body("/api/v1/nope").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(b.contains("not_found"));
}

#[tokio::test]
async fn wrong_method_is_json_405() {
    for uri in [
        "/api/v1/health",
        "/api/v1/demo/ping",
        "/api/v1/openapi.json",
    ] {
        let (status, ct, body) = send_json(Request::post(uri).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{uri}");
        assert_eq!(ct.as_deref(), Some("application/json"), "{uri}");
        assert_eq!(body["error"]["code"], "method_not_allowed", "{uri}");
    }
}

#[tokio::test]
async fn legacy_routes_use_absolute_paths() {
    let (router, _db) = app().await;
    let res = router
        .oneshot(
            Request::get("/api/v1/x-legacy")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let (status, _, body) = send_json(
        Request::post("/api/v1/x-legacy")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["error"]["code"], "method_not_allowed");
}
