#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test helpers: setup failures must fail the test"
)]

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use chrono::{TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::{Clock as _, FixedClock};
use mydia_db::harness::TestDb;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_indexers::cardigann::parse_definition;
use mydia_indexers::entities::cardigann_definitions;
use sea_orm::{ActiveModelTrait as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

pub struct Env {
    pub db: TestDb,
    pub config: ConfigHandle,
    pub clock: Arc<FixedClock>,
}

pub async fn test_env(backend: mydia_db::Backend, env: &[(&str, &str)], yaml: &str) -> Env {
    let db = TestDb::migrated(backend).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yml");
    std::fs::write(&file, yaml).unwrap();
    let opts = LoadOptions {
        config_file: file,
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap(),
    ));
    Env { db, config, clock }
}

/// Stores a library indexer that is enabled and was never used.
pub async fn insert_definition(
    env: &Env,
    yaml: &str,
    config: Option<Value>,
    active_link: Option<String>,
) -> cardigann_definitions::Model {
    let parsed = parse_definition(yaml).unwrap();
    let now = UtcSeconds::new(env.clock.now());
    cardigann_definitions::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        indexer_id: Set(parsed.id),
        name: Set(parsed.name),
        description: Set(None),
        language: Set(Some("en-US".to_owned())),
        r#type: Set(parsed.kind),
        encoding: Set(Some("UTF-8".to_owned())),
        links: Set(json!({}).to_string()),
        capabilities: Set(json!({}).to_string()),
        definition: Set(yaml.to_owned()),
        schema_version: Set("v11".to_owned()),
        enabled: Set(true),
        config: Set(config.map(|config| config.to_string())),
        last_synced_at: Set(Some(now)),
        inserted_at: Set(now),
        updated_at: Set(now),
        health_status: Set(Some("unknown".to_owned())),
        last_health_check_at: Set(None),
        last_successful_query_at: Set(None),
        consecutive_failures: Set(Some(0)),
        flaresolverr_required: Set(Some(false)),
        flaresolverr_enabled: Set(Some(false)),
        active_link: Set(active_link),
        link_status: Set(None),
        in_library: Set(true),
    }
    .insert(env.db.db().conn())
    .await
    .unwrap()
}

pub fn base_env() -> Vec<(&'static str, &'static str)> {
    vec![]
}

#[derive(Debug, Clone)]
pub struct RequestRecord {
    pub method: String,
    pub path: String,
    pub raw_query: Option<String>,
    pub query: HashMap<String, Vec<String>>,
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl RequestRecord {
    pub fn query_value(&self, key: &str) -> Option<&str> {
        self.query
            .get(key)
            .and_then(|v| v.first())
            .map(String::as_str)
    }
    pub fn path_and_query(&self) -> String {
        let mut pairs: Vec<String> = Vec::new();
        for (k, values) in &self.query {
            for v in values {
                pairs.push(format!("{k}={v}"));
            }
        }
        if pairs.is_empty() {
            self.path.clone()
        } else {
            format!("{}?{}", self.path, pairs.join("&"))
        }
    }
}

pub type FakeHandler =
    Arc<dyn Fn(&RequestRecord) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync>;

#[derive(Clone)]
struct FakeState {
    handler: FakeHandler,
    requests: Arc<Mutex<Vec<RequestRecord>>>,
    delay: Duration,
}

async fn fake_fallback(State(state): State<FakeState>, req: Request<Body>) -> Response {
    let method = req.method().to_string();
    let uri = req.uri().clone();
    let path = uri.path().to_owned();
    let raw_query = uri.query().map(str::to_owned);
    let mut query: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(raw) = uri.query() {
        for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
            query
                .entry(k.into_owned())
                .or_default()
                .push(v.into_owned());
        }
    }
    let headers: HashMap<String, String> = req
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_ascii_lowercase(), v.to_str().ok()?.to_owned())))
        .collect();
    let body = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let record = RequestRecord {
        method,
        path,
        raw_query,
        query,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    };
    state.requests.lock().unwrap().push(record.clone());
    if !state.delay.is_zero() {
        tokio::time::sleep(state.delay).await;
    }
    let (status, headers, body) = (state.handler)(&record);
    let mut builder = Response::builder().status(status);
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    builder
        .body(Body::from(body))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

pub struct FakeServer {
    pub base: String,
    pub requests: Arc<Mutex<Vec<RequestRecord>>>,
    pub addr: SocketAddr,
}

impl FakeServer {
    pub async fn start(handler: FakeHandler) -> Self {
        Self::start_delayed(Duration::ZERO, handler).await
    }

    /// Starts a server that answers every request `delay` later, for tests
    /// that need a slow response.
    pub async fn start_delayed(delay: Duration, handler: FakeHandler) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let state = FakeState {
            handler,
            requests: requests.clone(),
            delay,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = Router::new().fallback(fake_fallback).with_state(state);
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            base: format!("http://{addr}"),
            requests,
            addr,
        }
    }

    pub fn handler<F>(f: F) -> FakeHandler
    where
        F: Fn(&RequestRecord) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync + 'static,
    {
        Arc::new(f)
    }

    pub fn text(status: u16, body: impl Into<String>) -> (u16, Vec<(String, String)>, Vec<u8>) {
        (status, vec![], body.into().into_bytes())
    }

    pub fn json(status: u16, body: &Value) -> (u16, Vec<(String, String)>, Vec<u8>) {
        (
            status,
            vec![("content-type".to_owned(), "application/json".to_owned())],
            body.to_string().into_bytes(),
        )
    }

    pub fn last_request(&self) -> RequestRecord {
        self.requests.lock().unwrap().last().cloned().unwrap()
    }
}

pub fn xml_response(status: u16, body: impl Into<String>) -> (u16, Vec<(String, String)>, Vec<u8>) {
    (
        status,
        vec![("content-type".to_owned(), "application/xml".to_owned())],
        body.into().into_bytes(),
    )
}

pub async fn with_status<F, T>(status: StatusCode, future: F) -> (StatusCode, T)
where
    F: Future<Output = T>,
{
    (status, future.await)
}

/// Held by every test that uses what the whole process shares, the VPN's state
/// or the engine slots of the server: `cargo test` runs the tests of a binary
/// side by side.
pub async fn alone() -> tokio::sync::MutexGuard<'static, ()> {
    static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    ALONE.lock().await
}

/// Everything logged while `f` runs, on this thread.
pub async fn capture_logs<F: Future>(f: F) -> (F::Output, String) {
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

    let buffer = Buffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let output = f.await;
    drop(guard);
    let text = String::from_utf8_lossy(&buffer.0.lock().unwrap()).into_owned();
    (output, text)
}
