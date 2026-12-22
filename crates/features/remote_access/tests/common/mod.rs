//! Shared setup for the claim, pairing and device tests: a migrated
//! database, the `accounts` and `remote_access` services as the server
//! provides them, a fixed clock and a fake metadata relay on localhost.
#![allow(dead_code, reason = "each test binary uses part of it")]
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, post};
use chrono::{DateTime, Utc};
use mydia_accounts::AccountsFeature;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_remote_access::{Claims, Pairing, RemoteAccess, RemoteAccessFeature};
use serde_json::Value;
use uuid::Uuid;

pub const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
pub const TS: &str = "2026-08-18T21:01:36Z";
/// What the host's `Ready` event would carry.
pub const NODE_ADDR: &str = r#"{"id":"abc","addrs":[{"Relay":"https://relay.example/"}]}"#;

/// A fake metadata relay: records claim registrations and deletions.
#[derive(Default)]
pub struct Relay {
    pub claims: Mutex<Vec<Value>>,
    pub deleted: Mutex<Vec<String>>,
}

async fn register(
    State((relay, status)): State<(Arc<Relay>, StatusCode)>,
    axum::Json(body): axum::Json<Value>,
) -> StatusCode {
    relay.claims.lock().unwrap().push(body);
    status
}

async fn unregister(
    State((relay, _)): State<(Arc<Relay>, StatusCode)>,
    Path(key): Path<String>,
) -> StatusCode {
    relay.deleted.lock().unwrap().push(key);
    StatusCode::NO_CONTENT
}

/// Serves a fake relay answering `status` to registrations; returns its
/// base URL.
pub async fn relay(status: StatusCode) -> (String, Arc<Relay>) {
    let relay = Arc::new(Relay::default());
    let router = Router::new()
        .route("/pairing/v2/claim", post(register))
        .route("/pairing/v2/claim/{key}", delete(unregister))
        .with_state((relay.clone(), status));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://127.0.0.1:{port}"), relay)
}

/// A base URL nothing listens on.
pub async fn closed_port() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    format!("http://127.0.0.1:{port}")
}

pub struct Env {
    pub db: TestDb,
    pub state: AppState,
    pub clock: Arc<FixedClock>,
    pub events: EventBus,
}

impl Env {
    /// The services with the metadata relay at `relay_url`, remote access
    /// on, and the host marked ready (no node runs).
    pub async fn new(backend: Backend, relay_url: &str) -> Env {
        Env::with_env(backend, relay_url, &[]).await
    }

    pub async fn with_env(backend: Backend, relay_url: &str, extra: &[(&str, &str)]) -> Env {
        let db = TestDb::migrated(backend).await;
        let mut env = HashMap::from([
            ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
            ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
            ("METADATA_RELAY_URL".to_owned(), relay_url.to_owned()),
            ("PUBLIC_IP_ENABLED".to_owned(), "false".to_owned()),
        ]);
        for (k, v) in extra {
            env.insert((*k).to_owned(), (*v).to_owned());
        }
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            DateTime::parse_from_rfc3339("2026-12-15T12:00:00Z")
                .unwrap()
                .to_utc(),
        ));
        let events = EventBus::new(64);
        let ctx = ProvideCtx {
            db: db.db().clone(),
            events: events.clone(),
            clock: clock.clone(),
            config: config.clone(),
        };
        let mut services = ServicesBuilder::default();
        AccountsFeature.provide(&ctx, &mut services).unwrap();
        RemoteAccessFeature.provide(&ctx, &mut services).unwrap();
        let state = AppState {
            db: db.db().clone(),
            events: events.clone(),
            config,
            clock: clock.clone(),
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        // Picks up the device directory (media tokens need it).
        AccountsFeature.start(&state);
        let env = Env {
            db,
            state,
            clock,
            events,
        };
        env.remote().config().await.unwrap();
        env.remote().host().simulate_ready(NODE_ADDR);
        env
    }

    pub fn remote(&self) -> Arc<RemoteAccess> {
        self.state.services.get::<RemoteAccess>().unwrap()
    }

    pub fn claims(&self) -> Claims {
        Claims::from_state(&self.state).unwrap()
    }

    pub fn pairing(&self) -> Pairing {
        Pairing::from_state(&self.state).unwrap()
    }

    pub fn now(&self) -> DateTime<Utc> {
        use mydia_core::clock::Clock as _;
        self.clock.now()
    }

    pub async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    /// A new user, as its principal.
    pub async fn user(&self) -> Principal {
        let p = Principal::new(
            Uuid::new_v4(),
            Role::User,
            Restrictions::default(),
            None,
            AuthMethod::Session,
        );
        self.sql(&[format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) \
             VALUES ('{}', 'user', '{TS}', '{TS}')",
            p.user_id
        )])
        .await;
        p
    }
}
