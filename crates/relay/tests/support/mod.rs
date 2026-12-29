//! Shared test harness: [`TestRelay`] (the app on a temp SQLite database with
//! no Redis) and [`UpstreamStub`] (a local HTTP server standing in for every
//! upstream). Not every test file uses every item.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test support"
)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode};
use axum::response::Response;
use http_body_util::BodyExt;
use mydia_core::clock::SystemClock;
use mydia_relay::cache::Cache;
use mydia_relay::config::Config;
use mydia_relay::dashboard::auth::Gate;
use mydia_relay::feedback::notifier::{Mail, RecordingNotifier};
use mydia_relay::ops::metrics::Metrics;
use mydia_relay::ops::rate_limit::RateLimiter;
use mydia_relay::pairing::Pairing;
use mydia_relay::player_logs::ReportBudget;
use mydia_relay::proxy::tvdb_auth::TvdbAuth;
use mydia_relay::update_check::releases::Releases;
use mydia_relay::upstream::Upstreams;
use mydia_relay::{AppState, build_app_with_api_routes, db};
use tower::ServiceExt;

#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub path_and_query: String,
    pub headers: HeaderMap,
    pub body: Bytes,
}

type Handler = Arc<dyn Fn(&RecordedRequest) -> (u16, Vec<(String, String)>, Bytes) + Send + Sync>;

#[derive(Default)]
struct StubInner {
    routes: Vec<(String, String, Handler)>,
    requests: Vec<RecordedRequest>,
}

/// A local HTTP server on `127.0.0.1:0`. A request with no registered route
/// answers 404 `stub: no route` and is still recorded.
pub struct UpstreamStub {
    addr: std::net::SocketAddr,
    inner: Arc<Mutex<StubInner>>,
    task: tokio::task::JoinHandle<()>,
}

impl UpstreamStub {
    pub async fn start() -> UpstreamStub {
        let inner = Arc::new(Mutex::new(StubInner::default()));
        let app = Router::new()
            .fallback(stub_handler)
            .with_state(Arc::clone(&inner));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        UpstreamStub { addr, inner, task }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Exact method + path-and-query match (a path ending in `?*` ignores
    /// the query); later registrations win.
    pub fn on(&self, method: &str, path: &str, status: u16, body: impl Into<Bytes>) {
        let body: Bytes = body.into();
        self.on_fn(method, path, move |_| (status, Vec::new(), body.clone()));
    }

    pub fn on_fn(
        &self,
        method: &str,
        path: &str,
        f: impl Fn(&RecordedRequest) -> (u16, Vec<(String, String)>, Bytes) + Send + Sync + 'static,
    ) {
        self.inner.lock().unwrap().routes.push((
            method.to_ascii_uppercase(),
            path.to_owned(),
            Arc::new(f),
        ));
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.inner.lock().unwrap().requests.clone()
    }
}

impl Drop for UpstreamStub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn stub_handler(State(inner): State<Arc<Mutex<StubInner>>>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let body = body
        .collect()
        .await
        .map(http_body_util::Collected::to_bytes)
        .unwrap_or_default();
    let recorded = RecordedRequest {
        method: parts.method.as_str().to_owned(),
        path_and_query: parts
            .uri
            .path_and_query()
            .map_or_else(|| parts.uri.path().to_owned(), |pq| pq.as_str().to_owned()),
        headers: parts.headers,
        body,
    };
    let handler = {
        let mut guard = inner.lock().unwrap();
        guard.requests.push(recorded.clone());
        guard
            .routes
            .iter()
            .rev()
            .find(|(m, p, _)| *m == recorded.method && path_matches(p, &recorded.path_and_query))
            .map(|(_, _, h)| Arc::clone(h))
    };
    let (status, headers, body) = match handler {
        Some(h) => h(&recorded),
        None => (404, Vec::new(), Bytes::from_static(b"stub: no route")),
    };
    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = StatusCode::from_u16(status).unwrap();
    for (k, v) in headers {
        resp.headers_mut().append(
            HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(&v).unwrap(),
        );
    }
    resp
}

/// A registered path ending in `?*` matches any query on that path.
fn path_matches(registered: &str, path_and_query: &str) -> bool {
    match registered.strip_suffix("?*") {
        Some(path) => path_and_query.split('?').next() == Some(path),
        None => registered == path_and_query,
    }
}

pub struct TestResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl TestResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("a JSON body")
    }
}

pub struct TestRelay {
    pub state: AppState,
    pub dir: tempfile::TempDir,
    pub upstream: UpstreamStub,
    /// The mailer: what the relay sent (`Swoosh.Adapters.Test`).
    pub notifier: Arc<RecordingNotifier>,
    app: Router,
}

impl TestRelay {
    pub async fn new() -> TestRelay {
        Self::with_env(&[]).await
    }

    /// Env `Test`, a temp SQLite file (player logs and backups next to it), no
    /// Redis, and every upstream at the stub. `vars` layer on top.
    pub async fn with_env(vars: &[(&str, &str)]) -> TestRelay {
        Self::with_routes(vars, mydia_relay::api_routes()).await
    }

    /// As [`TestRelay::with_env`], with `routes` as the API router's routes
    /// (behind the production layers) instead of the relay's own.
    pub async fn with_routes(vars: &[(&str, &str)], routes: Router<AppState>) -> TestRelay {
        let dir = tempfile::tempdir().unwrap();
        let upstream = UpstreamStub::start().await;
        let stub = upstream.url();
        let mut env: HashMap<String, String> = HashMap::new();
        env.insert("MYDIA_RELAY_ENV".into(), "test".into());
        env.insert(
            "SQLITE_DB_PATH".into(),
            dir.path().join("relay.db").display().to_string(),
        );
        for name in [
            "RELAY_UPSTREAM_TMDB_URL",
            "RELAY_UPSTREAM_TVDB_URL",
            "RELAY_UPSTREAM_MUSICBRAINZ_URL",
            "RELAY_UPSTREAM_COVERART_URL",
            "RELAY_UPSTREAM_OPENLIBRARY_URL",
            "RELAY_UPSTREAM_SUBDL_API_URL",
            "RELAY_UPSTREAM_SUBDL_DL_URL",
            "RELAY_UPSTREAM_GITHUB_URL",
        ] {
            env.insert(name.into(), stub.clone());
        }
        // The sign-in proxy: 202 for a member's session, 401 for anyone else.
        env.insert("DASHBOARD_AUTH_URL".into(), format!("{stub}/oauth2/auth"));
        env.insert("DASHBOARD_SIGN_IN_URL".into(), SIGN_IN_URL.into());
        upstream.on_fn("GET", "/oauth2/auth", |req| {
            let member = req
                .headers
                .get("cookie")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.split("; ").any(|c| c == MEMBER_COOKIE));
            (if member { 202 } else { 401 }, Vec::new(), Bytes::new())
        });
        for (k, v) in vars {
            env.insert((*k).into(), (*v).into());
        }
        let config = Config::from_env(|name| env.get(name).cloned()).expect("test config");
        let db = db::open(&config).await.expect("relay database");
        let upstreams = Upstreams::new(&config.upstream).with_retry_unit(Duration::ZERO);
        let clock: Arc<SystemClock> = Arc::new(SystemClock);
        let tvdb_auth = Arc::new(TvdbAuth::new(
            config.tvdb_api_key.clone(),
            upstreams.tvdb.clone(),
            clock.clone(),
        ));
        let report_budget = Arc::new(ReportBudget::new(config.player_logs_report_budget_bytes));
        let notifier = Arc::new(RecordingNotifier::new());
        let dashboard_gate = Arc::new(Gate::new(&config.dashboard_auth));
        let state = AppState {
            config: Arc::new(config),
            db,
            cache: Arc::new(Cache::new(None)),
            redis: None,
            pairing: Arc::new(Pairing::new(None, clock.clone())),
            clock,
            upstreams: Arc::new(upstreams),
            metrics: Arc::new(Metrics::new()),
            rate_limiter: Arc::new(RateLimiter::new()),
            tvdb_auth,
            report_budget,
            notifier: notifier.clone(),
            releases: Arc::new(Releases::new()),
            dashboard_gate,
        };
        let app = build_app_with_api_routes(state.clone(), routes);
        TestRelay {
            state,
            dir,
            upstream,
            notifier,
            app,
        }
    }

    /// Every mail the relay has sent so far, oldest first.
    pub fn sent_mails(&self) -> Vec<Mail> {
        self.notifier.sent()
    }

    pub async fn request(&self, req: Request<Body>) -> TestResponse {
        let resp = self.app.clone().oneshot(req).await.expect("infallible");
        let (parts, body) = resp.into_parts();
        TestResponse {
            status: parts.status,
            headers: parts.headers,
            body: body.collect().await.unwrap().to_bytes(),
        }
    }

    /// The app itself, for tests that read a response frame by frame.
    pub fn app(&self) -> Router {
        self.app.clone()
    }

    /// `GET path` as a signed-in maintainer.
    pub async fn dashboard_get(&self, path: &str) -> TestResponse {
        self.request(
            Request::get(path)
                .header("cookie", MEMBER_COOKIE)
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    pub async fn get(&self, path: &str) -> TestResponse {
        self.request(Request::get(path).body(Body::empty()).unwrap())
            .await
    }
}

/// The cookie the stubbed sign-in proxy takes for a member's session.
pub const MEMBER_COOKIE: &str = "_oauth2_proxy=member";
/// `DASHBOARD_SIGN_IN_URL` in tests.
pub const SIGN_IN_URL: &str = "https://auth.example.test/oauth2/start";

/// Runs `fut` next to a ticker task and returns its output, how long it took
/// and the longest the ticker went unscheduled. On the default
/// current-thread test runtime, work done inline in `fut` stalls the ticker
/// for that whole work; work on a blocking thread does not.
pub async fn with_stall<F: Future>(fut: F) -> (F::Output, Duration, Duration) {
    let worst = Arc::new(Mutex::new(Duration::ZERO));
    let ticker = {
        let worst = Arc::clone(&worst);
        tokio::spawn(async move {
            loop {
                let before = std::time::Instant::now();
                tokio::time::sleep(Duration::from_millis(2)).await;
                let gap = before.elapsed();
                let mut w = worst.lock().unwrap();
                *w = (*w).max(gap);
            }
        })
    };
    // Let the ticker start.
    tokio::time::sleep(Duration::from_millis(5)).await;
    let started = std::time::Instant::now();
    let out = fut.await;
    let took = started.elapsed();
    // Let the ticker record the gap that ends now.
    tokio::time::sleep(Duration::from_millis(10)).await;
    ticker.abort();
    let worst = *worst.lock().unwrap();
    (out, took, worst)
}
