//! The `/cardigann/engine` routes and who gets the
//! `indexers.cardigann_engine` event, over the fake engine source of
//! `cardigann_engine.rs`.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use mydia_config::SettingsRegistry;
use mydia_db::Backend;
use mydia_db::harness::backends;
use mydia_events::{Audience, Event};
use mydia_http::auth::Authenticator;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, api_router};
use mydia_indexers::IndexersFeature;
use mydia_indexers::cardigann::engine::CardigannEngineChanged;
use mydia_indexers::cardigann::prowlarr::{DeliveryError, EngineKind};
use mydia_indexers::cardigann::support::EngineSupport;
use mydia_indexers::settings::CARDIGANN_ENGINE;
use mydia_settings::Settings;
use serde_json::{Value, json};
use tokio_stream::StreamExt as _;
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::cardigann_engine::{
    Bench, FakeEngine, MB, Step, artifact, offline, requests, settle, tracker,
};
use crate::manual::StubAuth;

const ENGINE: &str = "/api/v1/indexers/cardigann/engine";
const HEALTH: &str = "/api/v1/indexers/cardigann/health";
const RETRY: &str = "/api/v1/indexers/cardigann/engine/retry";
const CACHE: &str = "/api/v1/indexers/cardigann/engine/cache";

/// The routes, over a [`Bench`].
struct Api {
    bench: Bench,
    router: Router,
}

impl Api {
    async fn new(backend: Backend, vars: &[(&str, &str)]) -> Self {
        Self::over(Bench::new(backend, vars).await).await
    }

    async fn over(bench: Bench) -> Self {
        // The user behind every token of the stub, whom the setting's row names.
        let user = Uuid::from_u128(1);
        let sql = format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) \
             VALUES ('{user}', 'admin', '2026-01-01T12:00:00Z', '2026-01-01T12:00:00Z')"
        );
        sea_orm::ConnectionTrait::execute_unprepared(bench.env.db.db().conn(), &sql)
            .await
            .unwrap();
        let mut services = ServicesBuilder::default();
        services
            .insert::<dyn Authenticator>(Arc::new(StubAuth))
            .unwrap();
        services.insert(Arc::new(bench.service())).unwrap();
        let state = AppState {
            db: bench.env.db.db().clone(),
            events: bench.events.clone(),
            config: bench.env.config.clone(),
            clock: bench.env.clock.clone(),
            services: services.build(),
            settings: Arc::new(SettingsRegistry::new(vec![CARDIGANN_ENGINE]).unwrap()),
        };
        let features: Vec<Arc<dyn Feature>> = vec![Arc::new(IndexersFeature)];
        let router = api_router(state, &features);
        Self { bench, router }
    }

    async fn respond(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> axum::response::Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())));
        let router = self.router.clone();
        router.oneshot(request.unwrap()).await.unwrap()
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let response = self.respond("admin-token", method, path, body).await;
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        (status, serde_json::from_slice(&body.unwrap()).unwrap())
    }

    /// A call that has to succeed.
    async fn ok(&self, method: &str, path: &str) -> Value {
        let (status, body) = self.call(method, path, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn choose(&self, engine: &str) -> (StatusCode, Value) {
        self.call("PUT", ENGINE, Some(json!({"engine": engine})))
            .await
    }

    /// The value and the author of the stored setting.
    async fn stored(&self) -> Option<(Option<String>, Option<Uuid>)> {
        let settings = Settings::new(
            self.bench.env.db.db().clone(),
            self.bench.env.config.clone(),
            Arc::new(SettingsRegistry::new(vec![CARDIGANN_ENGINE]).unwrap()),
            self.bench.events.clone(),
            self.bench.env.clock.clone(),
        );
        let row = settings.row("cardigann.engine").await.unwrap()?;
        Some((row.value, row.updated_by_id))
    }
}

fn error_code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap()
}

#[tokio::test]
async fn engine_status_has_the_documented_shape() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    let bench = &api.bench;
    assert_eq!(
        api.ok("GET", ENGINE).await,
        json!({
            "enabled": true,
            "locked": false,
            "desired": "builtin",
            "active": "builtin",
            "cache_bytes": null,
            "transition": null,
            "verified_on": EngineSupport::bundled().verified_on,
        })
    );

    *bench.source.cached.lock().unwrap() = Some(119);
    bench.save("prowlarr").await;
    bench.engines.reconcile();
    settle().await;
    bench.step(Step::Progress(3, Some(28))).await;
    assert_eq!(
        api.ok("GET", ENGINE).await,
        json!({
            "enabled": true,
            "locked": false,
            "desired": "prowlarr",
            "active": "builtin",
            "cache_bytes": 119,
            "transition": {
                "state": "downloading",
                "bytes": 3,
                "total": 28,
                "error": null,
                "retry_at": null,
            },
            "verified_on": EngineSupport::bundled().verified_on,
        })
    );

    bench.step(offline()).await;
    assert_eq!(
        api.ok("GET", ENGINE).await["transition"],
        json!({
            "state": "failed",
            "bytes": null,
            "total": null,
            "error": "The server that has the Prowlarr-based engine could not be reached.",
            "retry_at": "2026-01-01T12:00:30Z",
        })
    );
}

#[tokio::test]
async fn choosing_an_engine_saves_and_starts_it() {
    for backend in backends() {
        let api = Api::new(backend, &[]).await;
        // The watcher of the configuration applies the setting as well.
        api.bench.engines.start();
        let (status, body) = api.choose("prowlarr").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["desired"], "prowlarr");
        assert_eq!(body["active"], "builtin");
        assert_eq!(body["transition"]["state"], "pending");
        let author = Some(Uuid::from_u128(1));
        assert_eq!(
            api.stored().await,
            Some((Some("prowlarr".to_owned()), author))
        );
        settle().await;
        assert_eq!(api.bench.source.deliveries(), 1);

        // Neither the same choice again nor a retry starts anything over.
        api.bench.step(Step::Progress(MB, None)).await;
        for again in [api.choose("prowlarr").await.1, api.ok("POST", RETRY).await] {
            assert_eq!(again["transition"]["state"], "downloading");
        }
        settle().await;
        assert_eq!(api.bench.source.deliveries(), 1);

        let (status, body) = api.choose("builtin").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["desired"], "builtin");
        assert_eq!(body["transition"], Value::Null);
    }
}

/// What Home and the manual search show is the engine that serves, not the choice.
#[tokio::test]
async fn health_names_the_active_engine() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    assert_eq!(api.ok("GET", HEALTH).await["engine"], "builtin");
    api.choose("prowlarr").await;
    settle().await;
    assert_eq!(api.ok("GET", HEALTH).await["engine"], "builtin");
    api.bench.step(Step::Delivered).await;
    let loaded = Step::Loaded(Arc::new(FakeEngine::empty()));
    api.bench.step(loaded).await;
    assert_eq!(api.ok("GET", ENGINE).await["active"], "prowlarr");
    assert_eq!(api.ok("GET", HEALTH).await["engine"], "prowlarr");
    api.choose("builtin").await;
    assert_eq!(api.ok("GET", HEALTH).await["engine"], "builtin");
}

#[tokio::test]
async fn only_a_retry_repeats_a_failed_switch() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    api.choose("prowlarr").await;
    settle().await;
    api.bench.step(Step::Fail(DeliveryError::NoPin)).await;
    let (status, body) = api.choose("prowlarr").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["transition"]["state"], "failed");
    assert_eq!(body["transition"]["retry_at"], Value::Null);
    assert_eq!(api.bench.source.deliveries(), 1);

    let body = api.ok("POST", RETRY).await;
    assert_eq!(body["transition"]["state"], "pending");
    settle().await;
    assert_eq!(api.bench.source.deliveries(), 2);
}

/// Nothing would use the engine, so choosing it only saves the choice. With the
/// real source.
#[tokio::test]
async fn no_engine_is_fetched_while_cardigann_is_disabled() {
    let root = tempfile::tempdir().unwrap();
    let vars = [
        ("ENABLE_CARDIGANN", "false"),
        ("MYDIA_DATA_DIR", root.path().to_str().unwrap()),
    ];
    let server = tracker(404).await;
    let bench = Bench::new(Backend::Sqlite, &vars).await;
    let bench = bench.with_artifact(artifact(&server.base, "0".repeat(64)));
    let api = Api::over(bench).await;
    let mut events = api.bench.events.subscribe::<CardigannEngineChanged>();
    let chosen = json!({
        "enabled": false,
        "locked": false,
        "desired": "prowlarr",
        "active": "builtin",
        "cache_bytes": null,
        "transition": null,
        "verified_on": EngineSupport::bundled().verified_on,
    });

    let (status, body) = api.choose("prowlarr").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, chosen);
    let event = events.try_recv().unwrap();
    assert_eq!(serde_json::to_value(event).unwrap(), chosen);
    // The start, a change of the configuration, and a retry.
    api.bench.engines.start();
    api.bench.save("prowlarr").await;
    assert_eq!(api.ok("POST", RETRY).await, chosen);
    // Enough for a request to a server on this machine.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(api.ok("GET", ENGINE).await, chosen);
    assert_eq!(requests(&server), 0);
    assert!(!root.path().join("cardigann").exists());

    // Left from before it was disabled.
    let dir = root.path().join("cardigann");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("cardigann-old-linux-x86_64.cwasm"), b"12345").unwrap();
    assert_eq!(api.ok("GET", ENGINE).await["cache_bytes"], 5);
    assert_eq!(api.ok("DELETE", CACHE).await, chosen);
    assert!(!dir.exists());
}

/// A data directory on a share that went away must not keep anyone from
/// switching, nor the page with the switch from opening.
#[tokio::test]
async fn a_hung_disk_holds_up_no_switch() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    *api.bench.source.cached.lock().unwrap() = Some(119);
    assert_eq!(api.ok("GET", ENGINE).await["cache_bytes"], 119);
    let (disk, hung) = std::sync::mpsc::channel::<()>();
    *api.bench.source.finish_measuring.lock().unwrap() = Some(hung);
    let calls = async {
        let (_, body) = api.choose("prowlarr").await;
        assert_eq!(body["transition"]["state"], "pending");
        assert_eq!(body["cache_bytes"], 119);
        settle().await;
        api.bench.step(offline()).await;
        let body = api.ok("POST", RETRY).await;
        assert_eq!(body["transition"]["state"], "pending");
        let (_, body) = api.choose("builtin").await;
        assert_eq!(body["transition"], Value::Null);
        api.ok("GET", ENGINE).await
    };
    let body = tokio::time::timeout(Duration::from_secs(10), calls).await;
    // Lets the measurements end, or the test would never.
    drop(disk);
    assert_eq!(body.unwrap()["cache_bytes"], 119);
}

#[tokio::test]
async fn a_locked_engine_answers_409() {
    let api = Api::new(Backend::Sqlite, &[("CARDIGANN_ENGINE", "builtin")]).await;
    assert_eq!(api.ok("GET", ENGINE).await["locked"], true);
    for engine in ["prowlarr", "builtin"] {
        let (status, body) = api.choose(engine).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(error_code(&body), "conflict");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains("CARDIGANN_ENGINE"), "{message}");
    }
    assert_eq!(api.stored().await, None);
    assert_eq!(api.bench.source.deliveries(), 0);
}

#[tokio::test]
async fn an_unknown_engine_answers_422() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    for engine in ["jackett", ""] {
        let (status, body) = api.choose(engine).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(error_code(&body), "invalid");
    }
    assert_eq!(api.stored().await, None);
}

#[tokio::test]
async fn only_admins_may_use_the_engine_routes() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    *api.bench.source.cached.lock().unwrap() = Some(1);
    for (method, path) in [
        ("GET", ENGINE),
        ("PUT", ENGINE),
        ("POST", RETRY),
        ("DELETE", CACHE),
    ] {
        for (token, expected) in [
            ("user-token", StatusCode::FORBIDDEN),
            ("guest-token", StatusCode::FORBIDDEN),
            ("wrong", StatusCode::UNAUTHORIZED),
        ] {
            let body = Some(json!({"engine": "prowlarr"}));
            let response = api.respond(token, method, path, body).await;
            assert_eq!(response.status(), expected, "{token} {method} {path}");
        }
    }
    assert_eq!(api.stored().await, None);
    assert_eq!(api.bench.source.deletions.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cache_removal_needs_an_idle_builtin() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    let bench = &api.bench;
    *bench.source.cached.lock().unwrap() = Some(28 * MB);
    assert_eq!(api.ok("GET", ENGINE).await["cache_bytes"], 28 * MB);
    let refused = async || {
        let (status, body) = api.call("DELETE", CACHE, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(error_code(&body), "conflict");
        assert_eq!(bench.source.deletions.load(Ordering::SeqCst), 0);
    };
    api.choose("prowlarr").await;
    refused().await;
    settle().await;
    bench.step(Step::Delivered).await;
    refused().await;
    let engine = Arc::new(FakeEngine::empty());
    bench.step(Step::Loaded(engine)).await;
    assert_eq!(bench.engines.active(), EngineKind::Prowlarr);
    refused().await;

    let (_, body) = api.choose("builtin").await;
    assert_eq!(body["cache_bytes"], 28 * MB);
    let body = api.ok("DELETE", CACHE).await;
    assert_eq!(body["cache_bytes"], Value::Null);
    assert_eq!(bench.source.deletions.load(Ordering::SeqCst), 1);
}

/// Published after the engine's own event, for a stream that must not have got
/// that one.
#[derive(Clone, serde::Serialize)]
struct Marker;

impl Event for Marker {
    const TOPIC: &'static str = "test.marker";

    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

/// A download's error can name the network Mydia runs in.
#[tokio::test]
async fn engine_events_reach_admins_only() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    let received = async |token: &str| {
        let response = api.respond(token, "GET", "/api/v1/events", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut stream = response.into_body().into_data_stream();
        api.choose("prowlarr").await;
        api.choose("builtin").await;
        api.bench.events.publish(Marker);
        let mut received = String::new();
        while !received.contains("event: test.marker") {
            let chunk = stream.next().await.unwrap().unwrap();
            received.push_str(std::str::from_utf8(&chunk).unwrap());
        }
        received.contains("indexers.cardigann_engine")
    };
    assert!(!received("user-token").await);
    assert!(!received("guest-token").await);
    assert!(received("admin-token").await);
}
