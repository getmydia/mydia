//! Shared setup for the playback tests: a migrated database, the streaming
//! feature's services (its hooks included), its legacy routes, a cookie
//! authenticator and a library directory.
#![allow(dead_code, reason = "each test binary uses part of it")]

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_graphql::{EmptySubscription, Request, Schema};
use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request as HttpRequest, StatusCode};
use chrono::DateTime;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, execute_all};
use mydia_events::EventBus;
use mydia_graphql::{GqlCtx, Source, errors};
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_streaming::StreamingFeature;
use mydia_streaming::graphql::{StreamingMutation, StreamingQuery};
use mydia_streaming::playback::Playback;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

pub const TS: &str = "2026-08-18T21:01:36Z";

/// Runs `f` with a thread-local tracing subscriber that writes every log line
/// into the returned string. Use a current-thread runtime: the subscriber is
/// thread-local.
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
    let out = f.await;
    drop(guard);
    let text = String::from_utf8_lossy(&buffer.0.lock().unwrap()).into_owned();
    (out, text)
}

/// Signs users in by cookie `mydia_session=<user id>`.
#[derive(Default)]
pub struct Fake(Mutex<HashMap<Uuid, Principal>>);

#[async_trait]
impl Authenticator for Fake {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        let Some(cookie) = c.session.as_deref() else {
            return Ok(None);
        };
        let id = Uuid::parse_str(cookie).map_err(|_| AuthFailure::InvalidToken)?;
        self.0
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .map(Some)
            .ok_or(AuthFailure::InvalidToken)
    }

    async fn calendar_feed(&self, _t: &str, _ip: IpAddr) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        _t: &str,
        _p: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(self.0.lock().unwrap().get(&user_id).cloned())
    }
}

struct Roots(String);

#[async_trait]
impl LibraryPathDirectory for Roots {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(vec![])
    }

    async fn get(&self, _id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(None)
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids.iter().map(|id| (*id, self.0.clone())).collect())
    }
}

pub struct Env {
    pub db: TestDb,
    pub state: AppState,
    pub router: Router,
    pub fake: Arc<Fake>,
    pub clock: Arc<FixedClock>,
    pub events: EventBus,
    pub library: Uuid,
    pub dir: tempfile::TempDir,
}

#[derive(async_graphql::MergedObject, Default)]
#[graphql(name = "RootQueryType")]
pub struct Query(StreamingQuery);

#[derive(async_graphql::MergedObject, Default)]
#[graphql(name = "RootMutationType")]
pub struct Mutation(StreamingMutation);

pub fn schema() -> Schema<Query, Mutation, EmptySubscription> {
    Schema::build(Query::default(), Mutation::default(), EmptySubscription)
        .disable_suggestions()
        .finish()
}

impl Env {
    pub async fn new(backend: Backend) -> Env {
        let db = TestDb::migrated(backend).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            DateTime::parse_from_rfc3339(TS).unwrap().to_utc(),
        ));
        let events = EventBus::new(64);
        let dir = tempfile::tempdir().unwrap();
        let (library, fake) = (Uuid::new_v4(), Arc::new(Fake::default()));
        let mut services = ServicesBuilder::default();
        services.insert::<dyn Authenticator>(fake.clone()).unwrap();
        services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Roots(
                dir.path().to_str().unwrap().to_owned(),
            )))
            .unwrap();
        StreamingFeature
            .provide(
                &ProvideCtx {
                    db: db.db().clone(),
                    events: events.clone(),
                    clock: clock.clone(),
                    config: config.clone(),
                },
                &mut services,
            )
            .unwrap();
        let state = AppState {
            db: db.db().clone(),
            events: events.clone(),
            config,
            clock: clock.clone(),
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        let router = Router::new()
            .merge(StreamingFeature.legacy_routes())
            .with_state(state.clone());
        let env = Env {
            db,
            state,
            router,
            fake,
            clock,
            events,
            library,
            dir,
        };
        env.sql(&[format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{library}', '{}', 'mixed', '{TS}', '{TS}')",
            env.dir.path().display()
        )])
        .await;
        env
    }

    pub fn playback(&self) -> Playback {
        Playback::from_state(&self.state)
    }

    pub async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    pub async fn user(&self, restrictions: Restrictions) -> Principal {
        let p = Principal::new(
            Uuid::new_v4(),
            Role::User,
            restrictions,
            None,
            AuthMethod::Session,
        );
        self.sql(&[format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) \
             VALUES ('{}', 'user', '{TS}', '{TS}')",
            p.user_id
        )])
        .await;
        self.fake.0.lock().unwrap().insert(p.user_id, p.clone());
        p
    }

    /// A movie in `category` with one file; returns (movie, file).
    pub async fn movie(&self, title: &str, category: &str) -> (Uuid, Uuid) {
        let movie = Uuid::new_v4();
        self.sql(&[format!(
            "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
             VALUES ('{movie}', 'movie', '{title}', '{category}', '{TS}', '{TS}')"
        )])
        .await;
        let file = self.file(Some(movie), None).await;
        (movie, file)
    }

    /// A show in `category` with one file per `(season, episode)`; returns
    /// the show and the episode ids in the given order.
    pub async fn show(
        &self,
        title: &str,
        category: &str,
        episodes: &[(i32, i32)],
    ) -> (Uuid, Vec<Uuid>) {
        let show = Uuid::new_v4();
        self.sql(&[format!(
            "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
             VALUES ('{show}', 'tv_show', '{title}', '{category}', '{TS}', '{TS}')"
        )])
        .await;
        let mut ids = Vec::new();
        for (season, number) in episodes {
            let id = Uuid::new_v4();
            self.sql(&[format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, \
                 inserted_at, updated_at) VALUES ('{id}', '{show}', {season}, {number}, \
                 '{TS}', '{TS}')"
            )])
            .await;
            self.file(None, Some(id)).await;
            ids.push(id);
        }
        (show, ids)
    }

    /// A 12 s H.264/AAC mkv row (written to disk as a few bytes).
    async fn file(&self, item: Option<Uuid>, episode: Option<Uuid>) -> Uuid {
        let id = Uuid::new_v4();
        let relative = format!("{id}.mkv");
        std::fs::write(self.dir.path().join(&relative), b"0123456789").unwrap();
        let q = |v: Option<Uuid>| v.map_or_else(|| "NULL".to_owned(), |v| format!("'{v}'"));
        let metadata = json!({"container": "mkv", "duration": 12.0, "width": 1280, "height": 720});
        self.sql(&[format!(
            "INSERT INTO media_files (id, media_item_id, episode_id, library_path_id, \
             relative_path, resolution, bitrate, codec, audio_codec, metadata, inserted_at, \
             updated_at) VALUES ('{id}', {}, {}, '{}', '{relative}', '720p', 5000000, \
             'H.264 (High)', 'AAC', '{metadata}', '{TS}', '{TS}')",
            q(item),
            q(episode),
            self.library
        )])
        .await;
        id
    }

    pub async fn request(
        &self,
        method: Method,
        uri: &str,
        who: Option<&Principal>,
        body: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut req = HttpRequest::builder()
            .method(method)
            .uri(uri)
            .header("x-mydia-csrf", "1");
        if let Some(p) = who {
            req = req.header("cookie", format!("mydia_session={}", p.user_id));
        }
        let req = match body {
            Some(b) => req
                .header("content-type", "application/json")
                .body(Body::from(b.to_owned())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, value)
    }

    pub async fn gql(&self, who: &Principal, source: Source, query: &str) -> Value {
        self.gql_as(Some(who.clone()), source, query).await
    }

    /// Runs `query` signed out, as an anonymous player request.
    pub async fn gql_anonymous(&self, source: Source, query: &str) -> Value {
        self.gql_as(None, source, query).await
    }

    async fn gql_as(&self, who: Option<Principal>, source: Source, query: &str) -> Value {
        let ctx = GqlCtx::new(self.state.clone(), who, source, None);
        let mut resp = schema().execute(Request::new(query).data(ctx)).await;
        errors::absinthe_compat(&mut resp);
        errors::to_json(&resp)
    }
}

/// The first error message of a GraphQL response.
pub fn error(v: &Value) -> &str {
    v["errors"][0]["message"].as_str().unwrap_or_default()
}
