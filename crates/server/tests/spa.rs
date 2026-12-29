//! SPA serving: client routes, immutable assets, `/api` isolation.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::SystemClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::AppState;
use mydia_http::services::Services;
use mydia_server::{app, features, spa};
use tower::ServiceExt as _;

async fn router(db: &TestDb) -> Router {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = load(&opts, db.db()).await.unwrap();
    app(
        AppState {
            db: db.db().clone(),
            events: EventBus::new(16),
            config: ConfigHandle::new(config, opts),
            clock: Arc::new(SystemClock),
            services: Services::default(),
            settings: Arc::new(SettingsRegistry::default()),
        },
        &features(),
    )
}

async fn get(router: &Router, path: &str, accept: Option<&str>) -> axum::response::Response {
    let mut req = Request::builder().uri(path);
    if let Some(accept) = accept {
        req = req.header(header::ACCEPT, accept);
    }
    router
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn body_string(response: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn cache_control(response: &axum::response::Response) -> &str {
    response.headers()[header::CACHE_CONTROL].to_str().unwrap()
}

#[tokio::test]
async fn client_route_refresh_serves_index() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let router = router(&db).await;
        let response = get(&router, "/admin/indexers", Some("text/html,*/*")).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(cache_control(&response), "no-cache");
        assert!(body_string(response).await.contains("<div id=\"root\">"));
    }
}

#[tokio::test]
async fn sign_in_pages_are_served_with_get() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let router = router(&db).await;
        for path in [
            "/auth/login",
            "/auth/login/totp",
            "/auth/login/totp?error=invalid_code",
        ] {
            let response = get(&router, path, Some("text/html,*/*")).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert!(
                body_string(response).await.contains("<div id=\"root\">"),
                "{path}"
            );
        }
    }
}

#[tokio::test]
async fn a_client_that_takes_anything_gets_pages_but_not_missing_files() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let router = router(&db).await;
        for (path, accept, status) in [
            ("/", None, StatusCode::OK),
            ("/", Some("*/*"), StatusCode::OK),
            ("/auth/login", Some("*/*"), StatusCode::OK),
            ("/assets/gone-1234.js", Some("*/*"), StatusCode::NOT_FOUND),
            ("/missing.png", Some("image/png,*/*"), StatusCode::NOT_FOUND),
            ("/", Some("application/json"), StatusCode::NOT_FOUND),
        ] {
            let response = get(&router, path, accept).await;
            assert_eq!(response.status(), status, "{path} {accept:?}");
        }
    }
}

#[tokio::test]
async fn unknown_api_path_is_not_the_spa() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let router = router(&db).await;
        let response = get(&router, "/api/v1/nope", Some("text/html")).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let body: serde_json::Value = serde_json::from_str(&body_string(response).await).unwrap();
        assert!(body["error"].is_object(), "{body}");
    }
}

#[tokio::test]
async fn hashed_assets_are_immutable() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let router = router(&db).await;
        let asset = spa::embedded_paths()
            .into_iter()
            .find(|p| p.starts_with("assets/"))
            .expect("web/dist has a file under assets/");
        let response = get(&router, &format!("/{asset}"), None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            cache_control(&response),
            "public, max-age=31536000, immutable"
        );
    }
}

/// Plugin pages link `/assets/css/app.css` (docs/plugins/how-to/pages.md).
#[tokio::test]
async fn plugin_pages_get_the_app_stylesheet_under_its_fixed_name() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let router = router(&db).await;
        let index = body_string(get(&router, "/", Some("text/html")).await).await;
        let response = get(&router, "/assets/css/app.css", Some("text/css,*/*;q=0.1")).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/css");
        assert_eq!(cache_control(&response), "no-cache");
        let css = body_string(response).await;
        assert!(css.contains("--color-base-content"), "theme variables");
        let linked = spa::embedded_paths()
            .into_iter()
            .find(|p| index.contains(&format!("href=\"/{p}\"")))
            .expect("index.html links an embedded stylesheet");
        let response = get(&router, &format!("/{linked}"), None).await;
        assert_eq!(body_string(response).await, css);
    }
}

/// Browsers that used the Elixir web UI still ask for its service worker; the
/// answer replaces it, and a 404 would leave it installed.
#[tokio::test]
async fn the_elixir_service_worker_is_retired() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let router = router(&db).await;
        // A browser fetches a worker script with `Accept: */*`.
        let response = get(&router, "/service-worker.js", Some("*/*")).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        assert_eq!(cache_control(&response), "no-cache");
        let script = body_string(response).await;
        for needed in [
            "skipWaiting()",
            "\"mydia-v1\"",
            "\"mydia-v2\"",
            "caches.delete(",
            "registration.unregister()",
        ] {
            assert!(script.contains(needed), "{needed}");
        }
        // A fetch handler would keep it in the way of requests.
        assert!(!script.contains("\"fetch\""));
    }
}
