//! A fake metadata relay on loopback, serving `tests/fixtures/relay`, and
//! the config and service pointed at it. No test reaches the network.
#![allow(dead_code, reason = "each test binary uses part of the harness")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::FixedClock;
use mydia_db::harness::TestDb;
use mydia_metadata::Metadata;
use serde_json::Value;

/// One request the relay saw: its path and its decoded query pairs.
#[derive(Debug, Clone)]
pub struct Seen {
    pub path: String,
    pub query: Vec<(String, String)>,
}

impl Seen {
    pub fn param(&self, key: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

type QueryBodyKey = (String, String, String);

#[derive(Clone, Default)]
struct Shared {
    seen: Arc<Mutex<Vec<Seen>>>,
    status: Arc<Mutex<HashMap<String, u16>>>,
    bodies: Arc<Mutex<HashMap<String, Value>>>,
    query_bodies: Arc<Mutex<HashMap<QueryBodyKey, Value>>>,
}

/// The fake relay. A request for `/a/b?page=N` answers
/// `fixtures/relay/a/b.json` (`a/b@pageN.json` for N > 1), or 404.
#[derive(Clone)]
pub struct FakeRelay {
    pub url: String,
    shared: Shared,
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay")
}

async fn serve(State(shared): State<Shared>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let query: Vec<(String, String)> = request
        .uri()
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .into_owned()
                .collect()
        })
        .unwrap_or_default();
    let page = query
        .iter()
        .find(|(k, _)| k == "page")
        .and_then(|(_, v)| v.parse::<u32>().ok())
        .unwrap_or(1);
    shared.seen.lock().unwrap().push(Seen {
        path: path.clone(),
        query: query.clone(),
    });
    if let Some(body) = shared
        .query_bodies
        .lock()
        .unwrap()
        .iter()
        .find(|((p, k, v), _)| *p == path && query.iter().any(|(qk, qv)| qk == k && qv == v))
        .map(|(_, body)| body.clone())
    {
        return axum::Json(body).into_response();
    }
    if let Some(status) = shared.status.lock().unwrap().get(&path) {
        return StatusCode::from_u16(*status).unwrap().into_response();
    }
    if let Some(body) = shared.bodies.lock().unwrap().get(&path) {
        return axum::Json(body.clone()).into_response();
    }
    let name = if page > 1 {
        format!("{}@page{page}.json", path.trim_start_matches('/'))
    } else {
        format!("{}.json", path.trim_start_matches('/'))
    };
    match std::fs::read(fixtures().join(name)) {
        Ok(bytes) => {
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            axum::Json(body).into_response()
        }
        Err(_) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({"status_message": "not found"})),
        )
            .into_response(),
    }
}

impl FakeRelay {
    pub async fn start() -> Self {
        let shared = Shared::default();
        let router = Router::new().fallback(serve).with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            url: format!("http://127.0.0.1:{port}"),
            shared,
        }
    }

    /// Every request so far.
    pub fn seen(&self) -> Vec<Seen> {
        self.shared.seen.lock().unwrap().clone()
    }

    /// The requests for `path`.
    pub fn hits(&self, path: &str) -> Vec<Seen> {
        self.seen().into_iter().filter(|s| s.path == path).collect()
    }

    /// Answers `status` for `path` from now on.
    pub fn fail(&self, path: &str, status: u16) {
        self.shared
            .status
            .lock()
            .unwrap()
            .insert(path.to_owned(), status);
    }

    /// Serves `path` from its fixture again.
    pub fn heal(&self, path: &str) {
        self.shared.status.lock().unwrap().remove(path);
    }

    /// Answers `path` with `body` instead of its fixture.
    pub fn answer(&self, path: &str, body: Value) {
        self.shared
            .bodies
            .lock()
            .unwrap()
            .insert(path.to_owned(), body);
    }

    /// Answers `path` with `body` when its query carries `param=value`.
    pub fn answer_query(&self, path: &str, param: &str, value: &str, body: Value) {
        self.shared
            .query_bodies
            .lock()
            .unwrap()
            .insert((path.to_owned(), param.to_owned(), value.to_owned()), body);
    }

    /// Drops a [`FakeRelay::answer`] override.
    pub fn clear_answer(&self, path: &str) {
        self.shared.bodies.lock().unwrap().remove(path);
    }
}

pub fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap()
}

/// A config handle with `env` (plus `METADATA_RELAY_URL` when given).
pub async fn config(db: &TestDb, relay: Option<&FakeRelay>, env: &[(&str, &str)]) -> ConfigHandle {
    let mut vars: HashMap<String, String> = env
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    if let Some(relay) = relay {
        vars.insert("METADATA_RELAY_URL".into(), relay.url.clone());
    }
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: vars,
    };
    ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts)
}

/// A service against `relay`, with a clock frozen at [`now`].
pub async fn service(db: &TestDb, relay: &FakeRelay, env: &[(&str, &str)]) -> Metadata {
    Metadata::new(
        db.db().clone(),
        Arc::new(FixedClock::new(now())),
        config(db, Some(relay), env).await,
    )
}
