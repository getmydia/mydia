//! A router over the `subtitles` slice with rows in other slices' tables
//! inserted by raw SQL, and users signed in through a fake authenticator.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test support: a setup failure must fail the test; each test binary uses a subset"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_graphql::{EmptySubscription, Schema};
use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use chrono::Utc;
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
use mydia_jobs::Jobs;
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::{FileRef, Library, PlayableFile};
use mydia_subtitles::SubtitlesFeature;
use mydia_subtitles::graphql::{SubtitlesMutation, SubtitlesQuery};
use mydia_subtitles::health::Health;
use mydia_subtitles::providers::Endpoints;
use mydia_subtitles::search::SubtitleSearch;
use serde_json::Value;
use tower::ServiceExt as _;
use uuid::Uuid;

pub const TS: &str = "2026-08-18T21:01:36Z";
pub const MEDIA_TOKEN: &str = "media-token";

#[derive(Default)]
pub struct Fake {
    users: Mutex<HashMap<Uuid, Principal>>,
    media_user: Mutex<Option<Uuid>>,
}

impl Fake {
    fn get(&self, id: Uuid) -> Option<Principal> {
        self.users.lock().unwrap().get(&id).cloned()
    }
}

#[async_trait]
impl Authenticator for Fake {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        let Some(cookie) = c.session.as_deref() else {
            return Ok(None);
        };
        let id = Uuid::parse_str(cookie).map_err(|_| AuthFailure::InvalidToken)?;
        self.get(id).map(Some).ok_or(AuthFailure::InvalidToken)
    }

    async fn calendar_feed(
        &self,
        _token: &str,
        _ip: std::net::IpAddr,
    ) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        token: &str,
        permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        let user = *self.media_user.lock().unwrap();
        match (token, permission, user.and_then(|id| self.get(id))) {
            (MEDIA_TOKEN, MediaPermission::Stream, Some(p)) => Ok(Principal::new(
                p.user_id,
                p.role,
                p.restrictions.clone(),
                None,
                AuthMethod::MediaToken,
            )),
            _ => Err(MediaAuthFailure::Invalid),
        }
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

struct Roots(HashMap<Uuid, String>);

#[async_trait]
impl LibraryPathDirectory for Roots {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(vec![])
    }

    async fn get(&self, _id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(None)
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| self.0.get(id).map(|root| (*id, root.clone())))
            .collect())
    }
}

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|v| v.to_str().unwrap())
    }

    pub fn text(&self) -> String {
        String::from_utf8(self.body.clone()).unwrap()
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&self.body)))
    }
}

/// What a test changes about the environment.
#[derive(Default)]
pub struct Options {
    /// Provider base URLs; by default every one is a closed local port, so
    /// no test reaches the network.
    pub endpoints: Option<Endpoints>,
    /// The YAML configuration file's contents.
    pub yaml: Option<String>,
}

/// Every provider at `base` (a [`serve`]d mock): `/os`, `/gestdown`,
/// `/subdl`, `/subdl-dl`, `/relay`; provider retries without sleeping.
pub fn endpoints_at(base: &str) -> Endpoints {
    Endpoints {
        opensubtitles: format!("{base}/os"),
        gestdown: format!("{base}/gestdown"),
        subdl: format!("{base}/subdl"),
        subdl_download: format!("{base}/subdl-dl"),
        relay: Some(format!("{base}/relay")),
        backoff_scale: 0.0,
    }
}

/// Serves `router` on a loopback port; the base URL.
pub async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    format!("http://{addr}")
}

pub struct Env {
    pub db: TestDb,
    pub state: AppState,
    pub router: Router,
    pub fake: Arc<Fake>,
    pub dir: tempfile::TempDir,
    pub library: Uuid,
    pub clock: Arc<FixedClock>,
    pub jobs: Arc<Jobs>,
    _config_dir: tempfile::TempDir,
}

impl Env {
    pub async fn new(backend: Backend) -> Env {
        Self::with(backend, Options::default()).await
    }

    pub async fn with(backend: Backend, options: Options) -> Env {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let config_dir = tempfile::tempdir().unwrap();
        let config_file = match &options.yaml {
            Some(yaml) => {
                let path = config_dir.path().join("config.yml");
                std::fs::write(&path, yaml).unwrap();
                path
            }
            None => PathBuf::from("/nonexistent/mydia-config.yml"),
        };
        let opts = LoadOptions {
            config_file,
            env: HashMap::from([(
                "SECRET_KEY_BASE".to_owned(),
                "CuiGpJ9j+jd1Xb0aq51rBSKLxBYwqr3tvwvMyS2aXBUAlHRtSCT3/GX8fxFcV6UE".to_owned(),
            )]),
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(Utc::now()));
        let events = EventBus::new(16);
        let library = Uuid::new_v4();
        let fake = Arc::new(Fake::default());
        let jobs = Arc::new(Jobs::new(db.db().clone(), clock.clone()));
        let mut services = ServicesBuilder::default();
        services.insert::<dyn Authenticator>(fake.clone()).unwrap();
        services.insert::<Jobs>(jobs.clone()).unwrap();
        let endpoints = options
            .endpoints
            .unwrap_or_else(|| endpoints_at("http://127.0.0.1:1"));
        services.insert::<Endpoints>(Arc::new(endpoints)).unwrap();
        services
            .insert::<Health>(Arc::new(Health::default()))
            .unwrap();
        services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Roots(HashMap::from([(
                library,
                dir.path().to_str().unwrap().to_owned(),
            )]))))
            .unwrap();
        SubtitlesFeature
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
            events,
            config,
            clock: clock.clone(),
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        let router = Router::new()
            .nest("/api/v1/subtitles", SubtitlesFeature.routes())
            .merge(SubtitlesFeature.legacy_routes())
            .with_state(state.clone());
        let env = Env {
            db,
            state,
            router,
            fake,
            dir,
            library,
            clock: clock.clone(),
            jobs,
            _config_dir: config_dir,
        };
        env.sql(&[format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{library}', '{}', 'mixed', '{TS}', '{TS}')",
            mydia_core::paths::to_stored(env.dir.path())
        )])
        .await;
        env
    }

    pub async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    pub async fn user(&self, categories: Option<&[&str]>) -> Principal {
        self.user_with_role(Role::User, categories).await
    }

    pub async fn user_with_role(&self, role: Role, categories: Option<&[&str]>) -> Principal {
        let restrictions = Restrictions::new(
            categories.map(|c| c.iter().map(|s| (*s).to_owned()).collect()),
            None,
        );
        let p = Principal::new(
            Uuid::new_v4(),
            role,
            restrictions,
            None,
            AuthMethod::Session,
        );
        self.sql(&[format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) \
             VALUES ('{}', '{}', '{TS}', '{TS}')",
            p.user_id,
            role.as_str()
        )])
        .await;
        self.fake.users.lock().unwrap().insert(p.user_id, p.clone());
        p
    }

    /// The media token authenticates as `p`.
    pub fn issue_media_token(&self, p: &Principal) {
        *self.fake.media_user.lock().unwrap() = Some(p.user_id);
    }

    pub fn search(&self) -> SubtitleSearch {
        SubtitleSearch::from_state(&self.state)
    }

    pub fn health(&self) -> Arc<Health> {
        self.state.services.get::<Health>().unwrap()
    }

    /// A movie with external ids.
    pub async fn movie_ids(&self, imdb: Option<&str>, tmdb: Option<i32>) -> Uuid {
        let id = Uuid::new_v4();
        let imdb = imdb.map_or("NULL".to_owned(), |v| format!("'{v}'"));
        let tmdb = tmdb.map_or("NULL".to_owned(), |v| v.to_string());
        self.sql(&[format!(
            "INSERT INTO media_items (id, type, title, category, imdb_id, tmdb_id, inserted_at, \
             updated_at) VALUES ('{id}', 'movie', 'Film', 'movie', {imdb}, {tmdb}, '{TS}', '{TS}')"
        )])
        .await;
        id
    }

    /// A show (`tvdb`) with one episode `s`x`e` and its file; the file id.
    pub async fn episode_file(&self, tvdb: i32, s: i32, e: i32) -> Uuid {
        let (show, episode, file) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let relative = format!("{file}/show.s01e02.mkv");
        std::fs::create_dir_all(self.dir.path().join(file.to_string())).unwrap();
        self.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, tvdb_id, inserted_at, \
                 updated_at) VALUES ('{show}', 'tv_show', 'Show', 'tv', {tvdb}, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, \
                 inserted_at, updated_at) VALUES ('{episode}', '{show}', {s}, {e}, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, \
                 metadata, inserted_at, updated_at) \
                 VALUES ('{file}', '{episode}', '{}', '{relative}', '{{}}', '{TS}', '{TS}')",
                self.library
            ),
        ])
        .await;
        file
    }

    /// The file's `OpenSubtitles` hash row.
    pub async fn media_hash(&self, file: Uuid, hash: &str, size: i64) {
        self.sql(&[format!(
            "INSERT INTO media_hashes (media_file_id, opensubtitles_hash, file_size, \
             calculated_at) VALUES ('{file}', '{hash}', {size}, '{TS}')"
        )])
        .await;
    }

    /// A stored provider row; `extra` is `(column, SQL literal)` pairs.
    pub async fn provider_row(
        &self,
        name: &str,
        kind: &str,
        priority: i32,
        extra: &[(&str, &str)],
    ) -> Uuid {
        let id = Uuid::new_v4();
        let cols: String = extra.iter().map(|(c, _)| [", ", c].concat()).collect();
        let vals: String = extra.iter().map(|(_, v)| [", ", v].concat()).collect();
        self.sql(&[format!(
            "INSERT INTO subtitle_provider_configs (id, name, type, enabled, priority, vip_status, \
             inserted_at, updated_at{cols}) VALUES ('{id}', '{name}', '{kind}', TRUE, {priority}, \
             FALSE, '{TS}', '{TS}'{vals})"
        )])
        .await;
        id
    }

    /// Sends a JSON request as `who` (cookie plus the CSRF header).
    pub async fn send(
        &self,
        method: &str,
        uri: &str,
        who: Option<&Principal>,
        body: Option<Value>,
    ) -> Reply {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("x-mydia-csrf", "1");
        if let Some(p) = who {
            req = req.header("cookie", format!("mydia_session={}", p.user_id));
        }
        let body = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let res = self
            .router
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        Reply {
            status,
            headers,
            body,
        }
    }

    pub async fn movie(&self, category: &str) -> Uuid {
        let id = Uuid::new_v4();
        self.sql(&[format!(
            "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
             VALUES ('{id}', 'movie', 'Film', '{category}', '{TS}', '{TS}')"
        )])
        .await;
        id
    }

    /// A file row of `movie`, with `bytes` written to disk when given and
    /// `metadata` the stored JSON.
    pub async fn file(&self, movie: Uuid, bytes: Option<&[u8]>, metadata: &str) -> Uuid {
        let id = Uuid::new_v4();
        let relative = format!("{id}/film.mkv");
        if let Some(bytes) = bytes {
            let path = self.dir.path().join(&relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        self.sql(&[format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
             metadata, inserted_at, updated_at) \
             VALUES ('{id}', '{movie}', '{}', '{relative}', '{}', '{TS}', '{TS}')",
            self.library,
            metadata.replace('\'', "''")
        )])
        .await;
        id
    }

    /// A sidecar row whose file holds `body`.
    pub async fn sidecar(&self, file: Uuid, format: &str, body: &str) -> Uuid {
        let id = Uuid::new_v4();
        let path = self.dir.path().join(format!("{id}.{format}"));
        std::fs::write(&path, body).unwrap();
        self.sql(&[format!(
            "INSERT INTO subtitles (id, media_file_id, language, provider, subtitle_hash, \
             file_path, format, hearing_impaired, forced, origin, inserted_at, updated_at) \
             VALUES ('{id}', '{file}', 'en', 'relay', '{id}', '{}', '{format}', FALSE, FALSE, \
             'sidecar', '{TS}', '{TS}')",
            mydia_core::paths::to_stored(&path)
        )])
        .await;
        id
    }

    pub async fn offset(&self, file: Uuid, track_ref: &str, offset_ms: i32) {
        self.sql(&[format!(
            "INSERT INTO subtitle_track_settings (id, media_file_id, track_ref, offset_ms, \
             inserted_at, updated_at) VALUES ('{}', '{file}', '{track_ref}', {offset_ms}, \
             '{TS}', '{TS}')",
            Uuid::new_v4()
        )])
        .await;
    }

    /// The stored `(track_ref, offset_ms)` rows of a file.
    pub async fn offsets_of(&self, file: Uuid) -> Vec<(String, i32)> {
        mydia_subtitles::Subtitles::from_state(&self.state)
            .offsets(file)
            .await
            .unwrap()
    }

    pub async fn playable(&self, p: &Principal, file: Uuid) -> PlayableFile {
        Library::from_state(&self.state)
            .playable_file(p, FileRef::File(file))
            .await
            .unwrap()
    }

    /// Runs `query` against the slice's own GraphQL objects as `who`.
    pub async fn gql(&self, who: Option<&Principal>, query: &str) -> Value {
        #[derive(async_graphql::MergedObject, Default)]
        #[graphql(name = "RootQueryType")]
        struct Query(SubtitlesQuery);
        #[derive(async_graphql::MergedObject, Default)]
        #[graphql(name = "RootMutationType")]
        struct Mutation(SubtitlesMutation);
        let schema = Schema::build(Query::default(), Mutation::default(), EmptySubscription)
            .disable_suggestions()
            .finish();
        let source = Source::Http {
            ip: std::net::IpAddr::from([127, 0, 0, 1]),
        };
        let ctx = GqlCtx::new(self.state.clone(), who.cloned(), source, None);
        let mut resp = schema
            .execute(async_graphql::Request::new(query).data(ctx))
            .await;
        errors::absinthe_compat(&mut resp);
        errors::to_json(&resp)
    }

    pub async fn get(&self, uri: &str, who: Option<&Principal>) -> Reply {
        let mut req = Request::builder().uri(uri);
        if let Some(p) = who {
            req = req.header("cookie", format!("mydia_session={}", p.user_id));
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        Reply {
            status,
            headers,
            body,
        }
    }
}
