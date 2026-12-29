//! Direct play routes, stream links and direct-play session rows, on every
//! backend, over real files in a temporary library directory. Rows in other
//! slices' tables are inserted with raw SQL in Elixir's encodings; users
//! sign in through a fake authenticator.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine as _;
use chrono::{TimeDelta, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::test_support::FakeS3;
use mydia_library::{FileRef, Library};
use mydia_media::synth::{self, Synth, require_ffmpeg};
use mydia_media::{Tools, probe};
use mydia_streaming::StreamingFeature;
use mydia_streaming::direct::{DirectSessions, SESSION_TIMEOUT};
use mydia_streaming::entities::transcode_jobs;
use mydia_streaming::hls::manager::HlsManager;
use mydia_streaming::stream_link::StreamLink;
use sea_orm::EntityTrait as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";
const SECRET_KEY_BASE: &str = "CuiGpJ9j+jd1Xb0aq51rBSKLxBYwqr3tvwvMyS2aXBUAlHRtSCT3/GX8fxFcV6UE";
/// 1000 bytes: byte `i` is `i % 251`.
fn content() -> Vec<u8> {
    (0..1000u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect()
}

/// Signs users in by cookie `mydia_session=<user id>` and reloads them for
/// stream links, from one shared table.
#[derive(Default)]
struct Fake {
    users: Mutex<HashMap<Uuid, Principal>>,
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
        _token: &str,
        _permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(self.get(user_id).map(|p| {
            Principal::new(
                p.user_id,
                p.role,
                p.restrictions,
                None,
                AuthMethod::StreamLink,
            )
        }))
    }
}

/// Library roots by id.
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

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|v| v.to_str().unwrap())
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&self.body)))
    }
}

struct Env {
    db: TestDb,
    state: AppState,
    router: Router,
    fake: Arc<Fake>,
    clock: Arc<FixedClock>,
    dir: tempfile::TempDir,
    local: Uuid,
    s3: Uuid,
    /// The bucket behind the `s3://bucket/media` library.
    bucket: FakeS3,
}

impl Env {
    async fn new(backend: Backend) -> Env {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let bucket = FakeS3::start("bucket").await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::from([
                ("SECRET_KEY_BASE".to_owned(), SECRET_KEY_BASE.to_owned()),
                ("STORAGE_BACKEND_1_NAME".to_owned(), "bucket".to_owned()),
                ("STORAGE_BACKEND_1_BUCKET".to_owned(), "bucket".to_owned()),
                (
                    "STORAGE_BACKEND_1_ENDPOINT".to_owned(),
                    bucket.endpoint().to_owned(),
                ),
                (
                    "STORAGE_BACKEND_1_ACCESS_KEY_ID".to_owned(),
                    "AK".to_owned(),
                ),
                (
                    "STORAGE_BACKEND_1_SECRET_ACCESS_KEY".to_owned(),
                    "SK".to_owned(),
                ),
            ]),
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(Utc::now()));
        let events = EventBus::new(16);
        let (local, s3) = (Uuid::new_v4(), Uuid::new_v4());
        let fake = Arc::new(Fake::default());
        let mut services = ServicesBuilder::default();
        services.insert::<dyn Authenticator>(fake.clone()).unwrap();
        services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Roots(HashMap::from([
                (local, dir.path().to_str().unwrap().to_owned()),
                (s3, "s3://bucket/media".to_owned()),
            ]))))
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
            events,
            config,
            clock: clock.clone(),
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        let router = Router::new()
            .merge(StreamingFeature.legacy_routes())
            .merge(StreamingFeature.browser_routes())
            .nest("/api/v1/streaming", StreamingFeature.routes())
            .with_state(state.clone());
        let env = Env {
            db,
            state,
            router,
            fake,
            clock,
            dir,
            local,
            s3,
            bucket,
        };
        env.sql(&[
            format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{local}', '{}', 'mixed', '{TS}', '{TS}')",
                env.dir.path().display()
            ),
            format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{s3}', 's3://bucket/media', 'mixed', '{TS}', '{TS}')"
            ),
        ])
        .await;
        env
    }

    async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    async fn user(&self, restrictions: Restrictions) -> Principal {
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
        self.fake.users.lock().unwrap().insert(p.user_id, p.clone());
        p
    }

    fn restrict(&self, p: &Principal, categories: &[&str]) {
        let cats = categories.iter().map(|s| (*s).to_owned()).collect();
        let restricted = Principal::new(
            p.user_id,
            p.role,
            Restrictions::new(Some(cats), None),
            None,
            AuthMethod::Session,
        );
        self.fake
            .users
            .lock()
            .unwrap()
            .insert(p.user_id, restricted);
    }

    async fn movie(&self, category: &str) -> Uuid {
        let id = Uuid::new_v4();
        self.sql(&[format!(
            "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
             VALUES ('{id}', 'movie', 'Film', '{category}', '{TS}', '{TS}')"
        )])
        .await;
        id
    }

    async fn episode(&self, category: &str) -> Uuid {
        let (show, id) = (Uuid::new_v4(), Uuid::new_v4());
        self.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{show}', 'tv_show', 'Show', '{category}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, \
                 inserted_at, updated_at) VALUES ('{id}', '{show}', 1, 1, '{TS}', '{TS}')"
            ),
        ])
        .await;
        id
    }

    /// A file row under `library`; when `bytes` is given it is written to
    /// disk at its relative path.
    async fn file(&self, owner: Owner, spec: FileSpec<'_>) -> Uuid {
        let id = Uuid::new_v4();
        let relative = format!("{id}/{}", spec.name);
        if let Some(bytes) = spec.bytes {
            let path = self.dir.path().join(&relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let (item, episode) = match owner {
            Owner::Movie(m) => (format!("'{m}'"), "NULL".to_owned()),
            Owner::Episode(e) => ("NULL".to_owned(), format!("'{e}'")),
        };
        let sql = |v: Option<&str>| v.map_or_else(|| "NULL".to_owned(), |s| format!("'{s}'"));
        self.sql(&[format!(
            "INSERT INTO media_files (id, media_item_id, episode_id, library_path_id, \
             relative_path, resolution, bitrate, trashed_at, extra_kind, codec, audio_codec, \
             metadata, inserted_at, updated_at) \
             VALUES ('{id}', {item}, {episode}, '{}', '{relative}', {}, {}, {}, {}, \
             'H.264 (High)', 'AAC', '{{\"container\": \"mp4\"}}', '{TS}', '{TS}')",
            spec.library.unwrap_or(self.local),
            sql(spec.resolution),
            spec.bitrate
                .map_or_else(|| "NULL".to_owned(), |b| b.to_string()),
            sql(spec.trashed.then_some(TS)),
            sql(spec.extra),
        )])
        .await;
        id
    }

    async fn request(
        &self,
        method: Method,
        uri: &str,
        who: Option<&Principal>,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(p) = who {
            req = req
                .header("cookie", format!("mydia_session={}", p.user_id))
                .header("x-mydia-csrf", "1");
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let req = match body {
            Some(b) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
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

    async fn get(&self, uri: &str, who: &Principal, headers: &[(&str, &str)]) -> Reply {
        self.request(Method::GET, uri, Some(who), headers, None)
            .await
    }

    async fn anonymous(&self, uri: &str, headers: &[(&str, &str)]) -> Reply {
        self.request(Method::GET, uri, None, headers, None).await
    }

    async fn stream_link(&self, who: &Principal, file: Uuid) -> Reply {
        self.request(
            Method::POST,
            "/api/v1/streaming/stream-link",
            Some(who),
            &[],
            Some(json!({ "media_file_id": file })),
        )
        .await
    }

    async fn jobs(&self) -> Vec<transcode_jobs::Model> {
        transcode_jobs::Entity::find()
            .all(self.db.db().conn())
            .await
            .unwrap()
    }
}

#[derive(Clone, Copy)]
enum Owner {
    Movie(Uuid),
    Episode(Uuid),
}

#[derive(Clone, Copy)]
struct FileSpec<'a> {
    name: &'a str,
    bytes: Option<&'a [u8]>,
    resolution: Option<&'a str>,
    bitrate: Option<i32>,
    trashed: bool,
    extra: Option<&'a str>,
    library: Option<Uuid>,
}

impl<'a> FileSpec<'a> {
    fn on_disk(name: &'a str, bytes: &'a [u8]) -> Self {
        FileSpec {
            name,
            bytes: Some(bytes),
            resolution: None,
            bitrate: None,
            trashed: false,
            extra: None,
            library: None,
        }
    }
}

#[tokio::test]
async fn remux_follows_the_device_profile_audio_allowlist() {
    let Some(_) = require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let movie = env.movie("movie").await;
        let file = Uuid::new_v4();
        let folder = env.dir.path().join(file.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        synth::video(
            &folder,
            "Film",
            &Synth {
                audio: Some("flac"),
                ..Synth::default()
            },
        );
        let relative = format!("{file}/Film.mkv");
        let metadata = json!({
            "container": "mkv", "duration": 2.0, "width": 1280, "height": 720,
            "streams": [
                {"index": 0, "type": "video", "codec": "h264"},
                {"index": 1, "type": "audio", "codec": "flac", "language": "eng", "channels": 6}
            ]
        });
        env.sql(&[format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
             codec, audio_codec, metadata, analyzed_at, inserted_at, updated_at) \
             VALUES ('{file}', '{movie}', '{}', '{relative}', 'H.264 (High)', 'FLAC', \
             '{}', '{TS}', '{TS}', '{TS}')",
            env.local,
            metadata.to_string().replace('\'', "''")
        )])
        .await;
        let profile = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            json!({"containers": ["mkv"], "videoCodecs": ["h264"], "audioCodecs": ["flac"]})
                .to_string(),
        );
        let out = tempfile::tempdir().unwrap();
        let tools = Tools::from_env().unwrap();
        let uri = format!("/api/v1/stream/movie/{movie}?strategy=REMUX");

        // A profile that declares FLAC gets the stream copied (channels kept).
        let res = env
            .get(&uri, &ann, &[("x-mydia-device-profile", profile.as_str())])
            .await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        let path = out.path().join("copied.mp4");
        std::fs::write(&path, &res.body).unwrap();
        let probed = probe(&tools, &path, Duration::from_secs(20)).await.unwrap();
        assert_eq!(probed.audio_codec_name.as_deref(), Some("flac"));

        // The browser default does not accept FLAC: it is encoded to AAC.
        let res = env.get(&uri, &ann, &[]).await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        let path = out.path().join("encoded.mp4");
        std::fs::write(&path, &res.body).unwrap();
        let probed = probe(&tools, &path, Duration::from_secs(20)).await.unwrap();
        assert_eq!(probed.audio_codec_name.as_deref(), Some("aac"));
    }
}

#[tokio::test]
async fn stream_route_probes_a_never_analyzed_file() {
    let Some(_) = require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let movie = env.movie("movie").await;
        let file = Uuid::new_v4();
        let folder = env.dir.path().join(file.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        synth::video(&folder, "Film", &Synth::default());
        let relative = format!("{file}/Film.mkv");
        env.sql(&[format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
             metadata, inserted_at, updated_at) \
             VALUES ('{file}', '{movie}', '{}', '{relative}', '{{}}', '{TS}', '{TS}')",
            env.local
        )])
        .await;
        let res = env
            .get(
                &format!("/api/v1/stream/file/{file}?strategy=DIRECT_PLAY"),
                &ann,
                &[],
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        let probed = Library::from_state(&env.state)
            .playable_file(&ann, FileRef::File(file))
            .await
            .unwrap();
        assert_eq!(probed.container.as_deref(), Some("mkv"));
        assert_eq!(probed.video_codec.as_deref(), Some("h264"));
        assert_eq!(probed.audio_codec.as_deref(), Some("aac"));
        assert!(probed.duration.is_some_and(|d| (d - 2.0).abs() < 0.5));
    }
}

#[tokio::test]
async fn stream_file_range_206() {
    let Some(_) = require_ffmpeg() else {
        return;
    };
    let src = tempfile::TempDir::new().unwrap();
    let video = std::fs::read(synth::video(src.path(), "in", &Synth::default())).unwrap();
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let movie = env.movie("movie").await;
        let bytes = content();
        let file = env
            .file(Owner::Movie(movie), FileSpec::on_disk("Film.mkv", &bytes))
            .await;

        let res = env
            .get(
                &format!("/api/v1/stream/file/{file}"),
                &ann,
                &[("range", "bytes=10-19")],
            )
            .await;
        assert_eq!(res.status, StatusCode::PARTIAL_CONTENT, "{backend:?}");
        assert_eq!(res.header("content-range"), Some("bytes 10-19/1000"));
        assert_eq!(res.header("content-length"), Some("10"));
        assert_eq!(res.header("accept-ranges"), Some("bytes"));
        assert_eq!(res.header("content-type"), Some("video/x-matroska"));
        assert_eq!(res.header("x-streaming-mode"), Some("direct"));
        assert_eq!(res.body, bytes[10..20]);

        // The whole file without a range; `/stream/{id}` is the same route;
        // DIRECT_PLAY and an unknown strategy play directly.
        for uri in [
            format!("/api/v1/stream/file/{file}"),
            format!("/api/v1/stream/{file}"),
            format!("/api/v1/stream/{file}?strategy=DIRECT_PLAY"),
            format!("/api/v1/stream/{file}?strategy=bogus"),
        ] {
            let res = env.get(&uri, &ann, &[]).await;
            assert_eq!(res.status, StatusCode::OK, "{uri}");
            assert_eq!(res.header("content-length"), Some("1000"));
            assert_eq!(res.header("x-streaming-mode"), Some("direct"));
            assert_eq!(res.body, bytes);
        }

        // Range edges: suffix larger than the file, start past EOF, 0-0.
        let res = env
            .get(
                &format!("/api/v1/stream/{file}"),
                &ann,
                &[("range", "bytes=-5000")],
            )
            .await;
        assert_eq!(res.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.header("content-range"), Some("bytes 0-999/1000"));
        let res = env
            .get(
                &format!("/api/v1/stream/{file}"),
                &ann,
                &[("range", "bytes=1000-")],
            )
            .await;
        assert_eq!(res.status, StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(res.header("content-range"), Some("bytes */1000"));
        assert_eq!(res.json(), json!({"error": "Invalid range request"}));
        let res = env
            .get(
                &format!("/api/v1/stream/{file}"),
                &ann,
                &[("range", "bytes=0-0")],
            )
            .await;
        assert_eq!(res.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.body, bytes[0..1]);

        // HLS strategies redirect to the viewer's session playlist (one
        // session for the pair: the mode does not tell sessions apart). The
        // file is a real video, as a session ends once its ffmpeg fails.
        let playable = env
            .file(Owner::Movie(movie), FileSpec::on_disk("Real.mkv", &video))
            .await;
        let mut playlists = Vec::new();
        for (strategy, mode) in [("HLS_COPY", "copy"), ("TRANSCODE", "transcode")] {
            let res = env
                .get(
                    &format!("/api/v1/stream/{playable}?strategy={strategy}"),
                    &ann,
                    &[],
                )
                .await;
            assert_eq!(res.status, StatusCode::FOUND, "{strategy}");
            let location = res.header("location").unwrap();
            assert!(location.starts_with("/api/v1/hls/"), "{location}");
            assert!(
                location.ends_with(&format!("/index.m3u8?mode={mode}")),
                "{location}"
            );
            playlists.push(location.split('?').next().unwrap().to_owned());
        }
        assert_eq!(playlists[0], playlists[1]);
        env.state
            .services
            .get::<HlsManager>()
            .unwrap()
            .stop_all()
            .await;

        // Anonymous callers are refused before anything is looked up.
        let res = env.anonymous(&format!("/api/v1/stream/{file}"), &[]).await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);

        // One direct-play session row for (file, user), however many
        // requests; another user gets their own.
        let jobs = env.jobs().await;
        assert_eq!(jobs.len(), 1, "{jobs:?}");
        let job = &jobs[0];
        assert_eq!(job.r#type, "direct");
        assert_eq!(job.status, "playing");
        assert_eq!(job.resolution, "original");
        assert_eq!(job.media_file_id.0, file);
        assert_eq!(job.user_id.map(|u| u.0), Some(ann.user_id));
        assert!(job.started_at.is_some());

        let bob = env.user(Restrictions::default()).await;
        let res = env.get(&format!("/api/v1/stream/{file}"), &bob, &[]).await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(env.jobs().await.len(), 2);

        // Activity keeps a session; a session idle for the timeout is
        // removed with its row.
        let sessions = env.state.services.get::<DirectSessions>().unwrap();
        let timeout = TimeDelta::from_std(SESSION_TIMEOUT).unwrap();
        env.clock.advance(timeout - TimeDelta::seconds(1));
        let res = env.get(&format!("/api/v1/stream/{file}"), &ann, &[]).await;
        assert_eq!(res.status, StatusCode::OK);
        env.clock.advance(TimeDelta::seconds(1));
        assert_eq!(sessions.reap().await, 1);
        let jobs = env.jobs().await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].user_id.map(|u| u.0), Some(ann.user_id));
        env.clock.advance(timeout);
        assert_eq!(sessions.reap().await, 1);
        assert!(env.jobs().await.is_empty());

        // A new request after expiry starts a new row.
        env.get(&format!("/api/v1/stream/{file}"), &ann, &[]).await;
        assert_eq!(env.jobs().await.len(), 1);
        sessions.stop_all().await;
        assert!(env.jobs().await.is_empty());
    }
}

#[tokio::test]
async fn head_sends_headers_only() {
    let env = Env::new(Backend::Sqlite).await;
    let ann = env.user(Restrictions::default()).await;
    let movie = env.movie("movie").await;
    let bytes = content();
    let file = env
        .file(Owner::Movie(movie), FileSpec::on_disk("Film.mp4", &bytes))
        .await;
    let mut records = env.state.events.subscribe::<ActivityRecord>();
    let res = env
        .request(
            Method::HEAD,
            &format!("/api/v1/stream/{file}"),
            Some(&ann),
            &[("range", "bytes=0-99")],
            None,
        )
        .await;
    assert_eq!(res.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.header("content-length"), Some("100"));
    assert_eq!(res.header("content-type"), Some("video/mp4"));
    assert!(res.body.is_empty());
    // A HEAD is a probe, not a play: it creates no direct-play session row
    // and publishes no `playback.started` activity (`stream_file_direct/3`
    // guards on `method != "HEAD"`).
    assert!(env.jobs().await.is_empty(), "HEAD started a session");
    assert!(
        records.try_recv().is_err(),
        "HEAD published a playback event"
    );

    // The same request as GET plays and records the session.
    let res = env.get(&format!("/api/v1/stream/{file}"), &ann, &[]).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(env.jobs().await.len(), 1);
    assert!(records.try_recv().is_ok());
}

#[tokio::test]
async fn movie_ref_streams_best_version() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let movie = env.movie("movie").await;
        let spec = |name, bytes, resolution, bitrate| FileSpec {
            resolution: Some(resolution),
            bitrate: Some(bitrate),
            ..FileSpec::on_disk(name, bytes)
        };
        env.file(Owner::Movie(movie), spec("sd.mkv", b"sd", "720p", 9_000))
            .await;
        env.file(
            Owner::Movie(movie),
            spec("hd-low.mkv", b"hd-low", "1080p", 4_000),
        )
        .await;
        env.file(Owner::Movie(movie), spec("hd.mkv", b"hd", "1080p", 8_000))
            .await;
        // Higher, but an extra or in the trash: never the one to play.
        env.file(
            Owner::Movie(movie),
            FileSpec {
                extra: Some("featurette"),
                ..spec("extra.mkv", b"extra", "2160p", 50_000)
            },
        )
        .await;
        env.file(
            Owner::Movie(movie),
            FileSpec {
                trashed: true,
                ..spec("trash.mkv", b"trash", "2160p", 50_000)
            },
        )
        .await;
        let res = env
            .get(&format!("/api/v1/stream/movie/{movie}"), &ann, &[])
            .await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        assert_eq!(res.body, b"hd");

        let episode = env.episode("tv_show").await;
        env.file(
            Owner::Episode(episode),
            spec("e-sd.mkv", b"e-sd", "480p", 1),
        )
        .await;
        env.file(
            Owner::Episode(episode),
            spec("e-hd.mkv", b"e-hd", "1080p", 1),
        )
        .await;
        let res = env
            .get(&format!("/api/v1/stream/episode/{episode}"), &ann, &[])
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, b"e-hd");

        // Elixir's 404 texts.
        let empty = env.movie("movie").await;
        let res = env
            .get(&format!("/api/v1/stream/movie/{empty}"), &ann, &[])
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(
            res.json(),
            json!({"error": "No media files available for this movie"})
        );
        let empty = env.episode("tv_show").await;
        let res = env
            .get(&format!("/api/v1/stream/episode/{empty}"), &ann, &[])
            .await;
        assert_eq!(
            res.json(),
            json!({"error": "No media files available for this episode"})
        );
        for (uri, message) in [
            (
                format!("/api/v1/stream/movie/{}", Uuid::new_v4()),
                "Movie not found",
            ),
            (
                format!("/api/v1/stream/episode/{}", Uuid::new_v4()),
                "Episode not found",
            ),
            (
                format!("/api/v1/stream/file/{}", Uuid::new_v4()),
                "Media file not found",
            ),
            (
                "/api/v1/stream/not-a-uuid".to_owned(),
                "Media file not found",
            ),
        ] {
            let res = env.get(&uri, &ann, &[]).await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(res.json(), json!({ "error": message }), "{uri}");
        }
    }
}

#[tokio::test]
async fn missing_file_on_disk_is_404() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let movie = env.movie("movie").await;
        let file = env
            .file(
                Owner::Movie(movie),
                FileSpec {
                    bytes: None,
                    ..FileSpec::on_disk("Gone.mkv", b"")
                },
            )
            .await;
        for uri in [
            format!("/api/v1/stream/{file}"),
            format!("/api/v1/stream/movie/{movie}"),
        ] {
            let res = env.get(&uri, &ann, &[("range", "bytes=0-1")]).await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{backend:?} {uri}");
            assert_eq!(res.json(), json!({"error": "Media file not found on disk"}));
        }
        // No session row for a file that was not served.
        assert!(env.jobs().await.is_empty());
    }
}

#[tokio::test]
async fn restricted_user_stream_is_404() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let kid = env
            .user(Restrictions::new(Some(vec!["tv_show".to_owned()]), None))
            .await;
        let movie = env.movie("movie").await;
        let file = env
            .file(Owner::Movie(movie), FileSpec::on_disk("Film.mkv", b"film"))
            .await;
        let episode = env.episode("tv_show").await;
        let allowed = env
            .file(Owner::Episode(episode), FileSpec::on_disk("Ep.mkv", b"ep"))
            .await;
        let hidden_episode = env.episode("anime_series").await;
        let hidden = env
            .file(
                Owner::Episode(hidden_episode),
                FileSpec::on_disk("An.mkv", b"an"),
            )
            .await;

        for (uri, message) in [
            (format!("/api/v1/stream/{file}"), "Media file not found"),
            (
                format!("/api/v1/stream/file/{file}"),
                "Media file not found",
            ),
            (format!("/api/v1/stream/movie/{movie}"), "Movie not found"),
            (format!("/api/v1/stream/{hidden}"), "Media file not found"),
            (
                format!("/api/v1/stream/episode/{hidden_episode}"),
                "Episode not found",
            ),
            (
                format!("/api/v1/stream/{file}?strategy=TRANSCODE"),
                "Media file not found",
            ),
        ] {
            let res = env.get(&uri, &kid, &[]).await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{backend:?} {uri}");
            assert_eq!(res.json(), json!({ "error": message }), "{uri}");
        }
        // The same user plays what they may see.
        let res = env
            .get(&format!("/api/v1/stream/{allowed}"), &kid, &[])
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, b"ep");
        // A stream link is refused for a hidden file.
        let res = env.stream_link(&kid, file).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(env.jobs().await.len(), 1);
    }
}

#[tokio::test]
async fn restricted_user_stream_link_is_404() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let movie = env.movie("movie").await;
        let bytes = content();
        let file = env
            .file(
                Owner::Movie(movie),
                FileSpec::on_disk("Amélie (2001) #1.mkv", &bytes),
            )
            .await;

        let res = env.stream_link(&ann, file).await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        let url = res.json()["url"].as_str().unwrap().to_owned();
        assert!(url.starts_with("/stream/SFMyNTY."), "{url}");
        assert!(
            url.ends_with("/Am%C3%A9lie%20%282001%29%20%231.mkv"),
            "{url}"
        );

        // No session needed: the token is the credential.
        let res = env.anonymous(&url, &[("range", "bytes=0-9")]).await;
        assert_eq!(res.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.header("cache-control"), Some("private, no-store"));
        assert_eq!(res.header("content-range"), Some("bytes 0-9/1000"));
        assert_eq!(res.body, bytes[0..10]);
        let res = env.anonymous(&url, &[]).await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, bytes);
        // The filename is cosmetic.
        let token = url.split('/').nth(2).unwrap();
        let res = env
            .anonymous(&format!("/stream/{token}/other.mp4"), &[])
            .await;
        assert_eq!(res.status, StatusCode::OK);
        // A bad range keeps the no-store header.
        let res = env.anonymous(&url, &[("range", "bytes=5000-")]).await;
        assert_eq!(res.status, StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(res.header("cache-control"), Some("private, no-store"));

        // A restriction set after the link was issued applies at once.
        env.restrict(&ann, &["tv_show"]);
        let res = env.anonymous(&url, &[]).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.body, b"Not found");
        // A deleted user's links stop too.
        env.fake.users.lock().unwrap().remove(&ann.user_id);
        let res = env.anonymous(&url, &[]).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);

        // A tampered or foreign token is the same bare 404.
        let bob = env.user(Restrictions::default()).await;
        let forged = StreamLink::new("another secret key base".repeat(3), env.clock.clone()).url(
            bob.user_id,
            file,
            "x.mkv",
        );
        for uri in [
            forged,
            format!("/stream/{token}x/Film.mkv"),
            "/stream/garbage/Film.mkv".to_owned(),
        ] {
            let res = env.anonymous(&uri, &[]).await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(res.body, b"Not found");
        }
        // Stream links never start a direct-play session.
        assert!(env.jobs().await.is_empty());
    }
}

#[tokio::test]
async fn stream_link_for_trashed_file_is_404() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let movie = env.movie("movie").await;
        let file = env
            .file(Owner::Movie(movie), FileSpec::on_disk("Film.mkv", b"film"))
            .await;
        let url = env.stream_link(&ann, file).await.json()["url"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(env.anonymous(&url, &[]).await.status, StatusCode::OK);

        env.sql(&[format!(
            "UPDATE media_files SET trashed_at = '{TS}' WHERE id = '{file}'"
        )])
        .await;
        let res = env.anonymous(&url, &[]).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{backend:?}");
        assert_eq!(res.body, b"Not found");
        // Not issued either, and not streamed by id.
        assert_eq!(
            env.stream_link(&ann, file).await.status,
            StatusCode::NOT_FOUND
        );
        let res = env.get(&format!("/api/v1/stream/{file}"), &ann, &[]).await;
        assert_eq!(res.json(), json!({"error": "Media file not found"}));

        // A file deleted from disk behind a valid link is a bare 404 too.
        let other = env
            .file(
                Owner::Movie(movie),
                FileSpec::on_disk("Other.mkv", b"other"),
            )
            .await;
        let url = env.stream_link(&ann, other).await.json()["url"]
            .as_str()
            .unwrap()
            .to_owned();
        std::fs::remove_dir_all(env.dir.path().join(other.to_string())).unwrap();
        let res = env.anonymous(&url, &[]).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.body, b"Not found");
    }
}

#[tokio::test]
async fn s3_backed_file_plays_directly_through_a_ranged_proxy() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let movie = env.movie("movie").await;
        let file = env
            .file(
                Owner::Movie(movie),
                FileSpec {
                    library: Some(env.s3),
                    bytes: None,
                    ..FileSpec::on_disk("Cloud.mkv", b"")
                },
            )
            .await;
        let uris = [
            format!("/api/v1/stream/{file}"),
            format!("/api/v1/stream/movie/{movie}"),
        ];
        // No object yet: Elixir's `exists?` answer.
        for uri in &uris {
            let res = env.get(uri, &ann, &[]).await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{backend:?} {uri}");
            assert_eq!(res.json(), json!({"error": "Media file not found on disk"}));
        }

        let bytes = content();
        env.bucket
            .put(&format!("media/{file}/Cloud.mkv"), bytes.clone());
        for uri in &uris {
            let res = env.get(uri, &ann, &[]).await;
            assert_eq!(res.status, StatusCode::OK, "{backend:?} {uri}");
            assert_eq!(res.header("x-streaming-mode"), Some("direct"));
            assert_eq!(res.body, bytes);
        }
        let res = env.get(&uris[0], &ann, &[("range", "bytes=10-19")]).await;
        assert_eq!(res.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            res.header("content-range"),
            Some(format!("bytes 10-19/{}", bytes.len()).as_str())
        );
        assert_eq!(res.body, &bytes[10..20]);
        let res = env.get(&uris[0], &ann, &[("range", "bytes=999999-")]).await;
        assert_eq!(res.status, StatusCode::RANGE_NOT_SATISFIABLE);

        // A stream link proxies it too.
        let res = env.stream_link(&ann, file).await;
        assert_eq!(res.status, StatusCode::OK);
        let url = res.json()["url"].as_str().unwrap().to_owned();
        assert!(url.ends_with("/Cloud.mkv"), "{url}");
        let res = env.anonymous(&url, &[("range", "bytes=0-3")]).await;
        assert_eq!(res.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.body, &bytes[0..4]);

        // A failing bucket reads as missing, as Elixir's `exists?`.
        env.bucket.set_status_override(Some(500));
        let res = env.get(&uris[0], &ann, &[]).await;
        assert_eq!(
            res.status,
            StatusCode::NOT_FOUND,
            "exists? is false on any error"
        );
        env.bucket.set_status_override(None);
    }
}

#[tokio::test]
async fn s3_backed_file_remuxes_through_a_presigned_url() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let movie = env.movie("movie").await;
        let src = tempfile::tempdir().unwrap();
        let mkv = synth::video(src.path(), "cloud", &Synth::default());
        let bytes = std::fs::read(mkv).unwrap();
        let file = env
            .file(
                Owner::Movie(movie),
                FileSpec {
                    library: Some(env.s3),
                    bytes: None,
                    ..FileSpec::on_disk("Cloud.mkv", b"")
                },
            )
            .await;
        let key = format!("media/{file}/Cloud.mkv");
        env.bucket.put(&key, bytes);
        let uri = format!("/api/v1/stream/file/{file}?strategy=REMUX");
        let res = env.get(&uri, &ann, &[]).await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        assert_eq!(res.header("content-type"), Some("video/mp4"));
        assert_eq!(res.header("x-streaming-mode"), Some("remux"));
        assert!(res.body.windows(4).any(|w| w == b"moof"));
        let probed = probe_body(&tools, &env.dir, &res.body).await;
        assert!(
            probed
                .duration_seconds
                .is_some_and(|duration| (duration - 2.0).abs() < 0.5),
            "{:?}",
            probed.duration_seconds
        );
        // ffmpeg read the object over HTTP with the presigned GET.
        assert!(
            env.bucket
                .log()
                .iter()
                .any(|(method, key_seen)| method == "GET" && key_seen == &key),
            "{:?}",
            env.bucket.log()
        );
        env.state
            .services
            .get::<DirectSessions>()
            .unwrap()
            .stop_all()
            .await;
    }
}

/// ffmpeg echoes the presigned URL in its errors; logs must not keep the
/// credentials.
#[tokio::test(flavor = "current_thread")]
async fn s3_remux_logs_redact_presigned_urls() {
    let Some(_) = require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let movie = env.movie("movie").await;
        let file = env
            .file(
                Owner::Movie(movie),
                FileSpec {
                    library: Some(env.s3),
                    bytes: None,
                    ..FileSpec::on_disk("Broken.mkv", b"")
                },
            )
            .await;
        let key = format!("media/{file}/Broken.mkv");
        env.bucket.put(&key, b"not a video".to_vec());
        let uri = format!("/api/v1/stream/file/{file}?strategy=REMUX");
        let (res, logs) =
            crate::support::capture_logs(async { env.get(&uri, &ann, &[]).await }).await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        assert!(logs.contains("ffmpeg remux exited with an error"), "{logs}");
        assert!(!logs.contains("X-Amz-Signature"), "{logs}");
        assert!(!logs.contains("X-Amz-Credential"), "{logs}");
        assert!(!logs.contains("X-Amz"), "{logs}");
        env.state
            .services
            .get::<DirectSessions>()
            .unwrap()
            .stop_all()
            .await;
    }
}

#[tokio::test]
async fn remux_strategy_streams_fragmented_mp4() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let env = Env::new(Backend::Sqlite).await;
    let ann = env.user(Restrictions::default()).await;
    let movie = env.movie("movie").await;
    let src = tempfile::tempdir().unwrap();
    let mkv = synth::video(src.path(), "in", &Synth::default());
    let bytes = std::fs::read(mkv).unwrap();
    let file = env
        .file(Owner::Movie(movie), FileSpec::on_disk("Film.mkv", &bytes))
        .await;
    let uri = format!("/api/v1/stream/file/{file}?strategy=REMUX");
    let res = env.get(&uri, &ann, &[("range", "bytes=0-99")]).await;
    assert_eq!(res.status, StatusCode::OK, "no ranges");
    assert_eq!(res.header("content-type"), Some("video/mp4"));
    assert_eq!(res.header("x-streaming-mode"), Some("remux"));
    assert!(res.headers.get("content-length").is_none());
    assert!(res.body.windows(4).any(|w| w == b"moof"));
    // No metadata duration: the route probes the 2 s source and passes `-t`,
    // so the fragmented MP4 declares the duration to the player.
    let probed = probe_body(&tools, &env.dir, &res.body).await;
    let duration = probed.duration_seconds.expect("output duration");
    assert!((duration - 2.0).abs() < 0.5, "fallback duration {duration}");
    let jobs = env.jobs().await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        (jobs[0].r#type.as_str(), jobs[0].status.as_str()),
        ("remux", "playing")
    );
    // The session listing carries it with its remux plan for the dashboard.
    let sessions = env.state.services.get::<DirectSessions>().unwrap();
    let listed = sessions.list().await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].kind, "remux");
    assert_eq!(listed[0].file_id, file);
    assert_eq!(listed[0].user_id, ann.user_id);
    assert!(listed[0].plan.is_some());

    // Metadata duration wins over the probe: `-t` trims the output to it.
    env.sql(&[format!(
        "UPDATE media_files SET metadata = '{{\"container\": \"mkv\", \"duration\": 1.0}}' \
         WHERE id = '{file}'"
    )])
    .await;
    let res = env.get(&uri, &ann, &[]).await;
    assert_eq!(res.status, StatusCode::OK);
    let probed = probe_body(&tools, &env.dir, &res.body).await;
    let duration = probed.duration_seconds.expect("output duration");
    assert!((duration - 1.0).abs() < 0.5, "metadata duration {duration}");

    let head = env.request(Method::HEAD, &uri, Some(&ann), &[], None).await;
    assert_eq!(head.status, StatusCode::OK);
    assert_eq!(head.header("x-streaming-mode"), Some("remux"));
    assert!(head.body.is_empty());
    assert_eq!(env.jobs().await.len(), 1, "HEAD starts no session");

    env.restrict(&ann, &["tv"]);
    let hidden = env.get(&uri, &ann, &[]).await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
}

async fn probe_body(tools: &Tools, dir: &tempfile::TempDir, body: &[u8]) -> mydia_media::Probe {
    let out = dir.path().join("remux-output.mp4");
    std::fs::write(&out, body).unwrap();
    probe(tools, &out, Duration::from_secs(20)).await.unwrap()
}
