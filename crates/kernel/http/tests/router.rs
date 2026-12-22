#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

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
