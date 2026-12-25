//! Trickplay files and the admin dashboard on every backend. The live
//! session needs a real ffmpeg (`MYDIA_REQUIRE_FFMPEG=1` makes its absence
//! a failure); the rest runs without.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use chrono::Utc;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials, SessionProfile, SessionProfiles};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::{FileRef, GeneratedMediaBase, Library};
use mydia_media::synth::{Synth, require_ffmpeg, video};
use mydia_streaming::StreamingFeature;
use mydia_streaming::direct::DirectSessions;
use mydia_streaming::entities::transcode_jobs;
use mydia_streaming::hls::manager::{HlsManager, HlsMode, SessionOpts};
use mydia_streaming::hls::plan::StreamPlan;
use mydia_system::hooks::{StreamingMetricsSource, StreamingSessionCounts};
use sea_orm::EntityTrait as _;
use serde_json::Value;
use tower::ServiceExt as _;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

#[derive(Default)]
struct Fake {
    users: Mutex<HashMap<Uuid, Principal>>,
}

#[async_trait]
impl Authenticator for Fake {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        let Some(cookie) = c.session.as_deref() else {
            return Ok(None);
        };
        let id = Uuid::parse_str(cookie).map_err(|_| AuthFailure::InvalidToken)?;
        self.users
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .map(Some)
            .ok_or(AuthFailure::InvalidToken)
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

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

/// Every known user is named `user-<first 8 of the id>`.
#[async_trait]
impl SessionProfiles for Fake {
    async fn profile(
        &self,
        user_id: Uuid,
        _accept_language: Option<&str>,
    ) -> Result<Option<SessionProfile>, String> {
        Ok(self
            .users
            .lock()
            .unwrap()
            .contains_key(&user_id)
            .then(|| SessionProfile {
                username: Some(name(user_id)),
                locale: "en".to_owned(),
            }))
    }

    fn issue_session_token(&self, _user_id: Uuid) -> String {
        String::new()
    }
}

fn name(id: Uuid) -> String {
    format!("user-{}", &id.to_string()[..8])
}

struct Roots(Uuid, String);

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
            .filter(|id| **id == self.0)
            .map(|id| (*id, self.1.clone()))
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
    library: Uuid,
    dir: tempfile::TempDir,
    generated: tempfile::TempDir,
}

impl Env {
    async fn new(backend: Backend) -> Env {
        let db = TestDb::migrated(backend).await;
        let (dir, generated) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(Utc::now()));
        let events = EventBus::new(64);
        let library = Uuid::new_v4();
        let fake = Arc::new(Fake::default());
        let mut services = ServicesBuilder::default();
        services.insert::<dyn Authenticator>(fake.clone()).unwrap();
        services
            .insert::<dyn SessionProfiles>(fake.clone())
            .unwrap();
        services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Roots(
                library,
                dir.path().to_str().unwrap().to_owned(),
            )))
            .unwrap();
        services
            .insert(Arc::new(GeneratedMediaBase(generated.path().to_owned())))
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
            clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        let router = Router::new()
            .merge(StreamingFeature.legacy_routes())
            .nest("/api/v1/streaming", StreamingFeature.routes())
            .with_state(state.clone());
        let env = Env {
            db,
            state,
            router,
            fake,
            library,
            dir,
            generated,
        };
        env.sql(&[format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{library}', '{}', 'mixed', '{TS}', '{TS}')",
            env.dir.path().display()
        )])
        .await;
        env
    }

    async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    async fn user(&self, role: Role) -> Principal {
        let p = Principal::new(
            Uuid::new_v4(),
            role,
            Restrictions::default(),
            None,
            AuthMethod::Session,
        );
        let role_name = if role == Role::Admin { "admin" } else { "user" };
        self.sql(&[format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) \
             VALUES ('{}', '{role_name}', '{TS}', '{TS}')",
            p.user_id
        )])
        .await;
        self.fake.users.lock().unwrap().insert(p.user_id, p.clone());
        p
    }

    fn restrict(&self, p: &Principal, categories: &[&str]) -> Principal {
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
            .insert(p.user_id, restricted.clone());
        restricted
    }

    /// A movie in `category` with one file row (no media on disk) carrying
    /// the given trickplay checksums.
    async fn file(&self, category: &str, vtt: Option<&str>, sprite: Option<&str>) -> Uuid {
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let sql = |v: Option<&str>| v.map_or_else(|| "NULL".to_owned(), |s| format!("'{s}'"));
        self.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', '{category}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 vtt_blob, sprite_blob, inserted_at, updated_at) VALUES ('{file}', '{movie}', \
                 '{}', '{file}/film.mkv', {}, {}, '{TS}', '{TS}')",
                self.library,
                sql(vtt),
                sql(sprite)
            ),
        ])
        .await;
        file
    }

    /// Puts bytes where `file`'s row says its media is.
    fn materialize(&self, file: Uuid, bytes: &[u8]) {
        let folder = self.dir.path().join(file.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("film.mkv"), bytes).unwrap();
    }

    /// A movie with a synthesized 12 s mkv.
    async fn movie_file(&self) -> Uuid {
        let file = self.file("movie", None, None).await;
        let synth = Synth {
            seconds: 12,
            width: 320,
            height: 240,
            ..Synth::default()
        };
        let folder = self.dir.path().join(file.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        video(&folder, "film", &synth);
        let metadata = r#"{"container": "mkv", "duration": 12.0, "width": 320, "height": 240}"#;
        self.sql(&[format!(
            "UPDATE media_files SET codec = 'H.264 (High)', audio_codec = 'AAC', \
             metadata = '{metadata}' WHERE id = '{file}'"
        )])
        .await;
        file
    }

    fn write_generated(&self, kind: &str, checksum: &str, ext: &str, bytes: &[u8]) {
        let dir = self
            .generated
            .path()
            .join(kind)
            .join(&checksum[0..2])
            .join(&checksum[2..4]);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{checksum}.{ext}")), bytes).unwrap();
    }

    async fn job(&self, file: Uuid, user: Uuid, status: &str, kind: &str, progress: f64) -> Uuid {
        self.job_at(file, user, status, kind, progress, "720p")
            .await
    }

    async fn job_at(
        &self,
        file: Uuid,
        user: Uuid,
        status: &str,
        kind: &str,
        progress: f64,
        resolution: &str,
    ) -> Uuid {
        let id = Uuid::new_v4();
        self.sql(&[format!(
            "INSERT INTO transcode_jobs (id, media_file_id, user_id, resolution, status, \
             type, progress, inserted_at, updated_at) VALUES ('{id}', '{file}', '{user}', \
             '{resolution}', '{status}', '{kind}', {progress}, '{TS}', '{TS}')"
        )])
        .await;
        id
    }

    async fn request(&self, method: Method, uri: &str, who: Option<&Principal>) -> Reply {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(p) = who {
            req = req
                .header("cookie", format!("mydia_session={}", p.user_id))
                .header("x-mydia-csrf", "1");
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

    async fn get(&self, uri: &str, who: &Principal) -> Reply {
        self.request(Method::GET, uri, Some(who)).await
    }
}

#[tokio::test]
async fn thumbnails_404_without_blob() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let user = env.user(Role::User).await;
        let bare = env.file("movie", None, None).await;
        for ext in ["vtt", "jpg"] {
            let res = env
                .get(&format!("/api/v1/media/{bare}/thumbnails.{ext}"), &user)
                .await;
            assert_eq!(res.status, StatusCode::NOT_FOUND);
            assert_eq!(
                res.json(),
                serde_json::json!({"error": "No thumbnails available for this file"})
            );
        }
        // A blob whose file is gone (Elixir's own texts).
        let gone = env.file("movie", Some("aabbccdd"), Some("aabbccdd")).await;
        let res = env
            .get(&format!("/api/v1/media/{gone}/thumbnails.vtt"), &user)
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.json()["error"], "VTT file not found on disk");
        let res = env
            .get(&format!("/api/v1/media/{gone}/thumbnails.jpg"), &user)
            .await;
        assert_eq!(res.json()["error"], "Sprite file not found on disk");
        // Unknown and malformed ids; anonymous callers.
        let res = env
            .get(
                &format!("/api/v1/media/{}/thumbnails.vtt", Uuid::new_v4()),
                &user,
            )
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.json()["error"], "Media file not found");
        let res = env.get("/api/v1/media/nope/thumbnails.jpg", &user).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        let res = env
            .request(
                Method::GET,
                &format!("/api/v1/media/{bare}/thumbnails.vtt"),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn thumbnails_served_with_cache_header() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let user = env.user(Role::User).await;
        let file = env
            .file("movie", Some("abcd1234vtt"), Some("ef567890jpg"))
            .await;
        env.write_generated("vtt", "abcd1234vtt", "vtt", b"WEBVTT\n");
        env.write_generated("sprites", "ef567890jpg", "jpg", b"\xff\xd8jpeg");

        let res = env
            .get(&format!("/api/v1/media/{file}/thumbnails.vtt"), &user)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, b"WEBVTT\n");
        assert_eq!(
            res.header("cache-control"),
            Some("public, max-age=31536000")
        );
        assert_eq!(res.header("content-type"), Some("text/vtt; charset=utf-8"));
        let res = env
            .get(&format!("/api/v1/media/{file}/thumbnails.jpg"), &user)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, b"\xff\xd8jpeg");
        assert_eq!(
            res.header("cache-control"),
            Some("public, max-age=31536000")
        );
        assert_eq!(
            res.header("content-type"),
            Some("image/jpeg; charset=utf-8")
        );

        // A restricted viewer never reaches hidden media.
        let restricted = env.restrict(&user, &["tv"]);
        let res = env
            .get(&format!("/api/v1/media/{file}/thumbnails.vtt"), &restricted)
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.json()["error"], "Media file not found");
    }
}

#[tokio::test]
async fn non_admin_dashboard_403() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let user = env.user(Role::User).await;
        let editor = env.user(Role::Admin).await;
        let file = env.file("movie", None, None).await;
        let job = env
            .job(file, user.user_id, "pending", "download", 0.0)
            .await;
        let res = env.get("/api/v1/streaming/dashboard", &user).await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        let res = env
            .request(
                Method::DELETE,
                &format!("/api/v1/streaming/jobs/{job}"),
                Some(&user),
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        assert_eq!(
            env.request(Method::GET, "/api/v1/streaming/dashboard", None)
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
        // Still there; an admin sees it.
        let res = env.get("/api/v1/streaming/dashboard", &editor).await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.json()["jobs"].as_array().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn dashboard_lists_jobs_and_cancels_one() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let admin = env.user(Role::Admin).await;
        let viewer = env.user(Role::User).await;
        let file = env.file("movie", None, None).await;
        let queued = env
            .job(file, viewer.user_id, "pending", "download", 0.0)
            .await;
        let running = env
            .job_at(
                file,
                viewer.user_id,
                "transcoding",
                "download",
                0.5,
                "1080p",
            )
            .await;
        // Not downloads, or not in flight: not in `jobs`.
        env.job_at(
            file,
            viewer.user_id,
            "transcoding",
            "stream",
            0.1,
            "original",
        )
        .await;
        let failed = env
            .job_at(file, viewer.user_id, "failed", "download", 0.2, "480p")
            .await;
        let ready = env
            .job_at(file, viewer.user_id, "ready", "download", 1.0, "360p")
            .await;

        let body = env.get("/api/v1/streaming/dashboard", &admin).await.json();
        assert_eq!(body["sessions"], serde_json::json!([]));
        let ids = |key: &str| -> Vec<String> {
            let mut ids: Vec<String> = body[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|j| j["id"].as_str().unwrap().to_owned())
                .collect();
            ids.sort();
            ids
        };
        let mut expect = vec![queued.to_string(), running.to_string()];
        expect.sort();
        assert_eq!(ids("jobs"), expect);
        let mut expect = vec![failed.to_string(), ready.to_string()];
        expect.sort();
        assert_eq!(ids("recent"), expect);
        let job = body["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == running.to_string())
            .unwrap();
        assert_eq!(job["title"], "Film");
        assert_eq!(job["status"], "transcoding");
        assert_eq!(job["progress"], 0.5);
        assert_eq!(job["user"]["username"], name(viewer.user_id));

        let res = env
            .request(
                Method::DELETE,
                &format!("/api/v1/streaming/jobs/{queued}"),
                Some(&admin),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.json(), serde_json::json!({"status": "cancelled"}));
        let rows = transcode_jobs::Entity::find()
            .all(env.db.db().conn())
            .await
            .unwrap();
        assert!(rows.iter().all(|r| r.id.0 != queued));
        let res = env
            .request(
                Method::DELETE,
                &format!("/api/v1/streaming/jobs/{queued}"),
                Some(&admin),
            )
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn dashboard_lists_live_session_and_queued_job() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend).await;
        let admin = env.user(Role::Admin).await;
        let viewer = env.user(Role::User).await;
        let file_id = env.movie_file().await;
        let queued = env
            .job(file_id, viewer.user_id, "pending", "download", 0.0)
            .await;
        let file = Library::from_state(&env.state)
            .playable_file(&viewer, FileRef::File(file_id))
            .await
            .unwrap();
        let hls = env.state.services.get::<HlsManager>().unwrap();
        let info = hls
            .start(&viewer, &file, SessionOpts::default())
            .await
            .unwrap();

        let body = env.get("/api/v1/streaming/dashboard", &admin).await.json();
        let sessions = body["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1, "{body}");
        let s = &sessions[0];
        assert_eq!(s["id"], info.id.to_string());
        assert_eq!(s["media_file_id"], file_id.to_string());
        assert_eq!(s["title"], "Film");
        assert_eq!(s["mode"], "transcode");
        assert_eq!(s["user"]["id"], viewer.user_id.to_string());
        assert_eq!(s["user"]["username"], name(viewer.user_id));
        assert_eq!(s["plan"]["encode_video"], true);
        assert!(s["progress"].is_null());
        assert!(s["started_at"].is_string());
        // The session's own `stream` row is not a download job.
        let jobs = body["jobs"].as_array().unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["id"], queued.to_string());
        assert_eq!(jobs[0]["status"], "pending");
        hls.stop_all().await;
    }
}

#[tokio::test]
async fn dashboard_lists_direct_and_remux_sessions() {
    // The dashboard enumerates every session type, not just HLS
    // (`Streaming.list_active_sessions/0`).
    for backend in backends() {
        let env = Env::new(backend).await;
        let admin = env.user(Role::Admin).await;
        let viewer = env.user(Role::User).await;
        let file = env.file("movie", None, None).await;
        env.materialize(file, b"0123456789");

        // Direct play through the real route creates a direct session.
        let res = env
            .get(
                &format!("/api/v1/stream/{file}?strategy=DIRECT_PLAY"),
                &viewer,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");

        // A remux session carries its stream plan.
        let playable = Library::from_state(&env.state)
            .playable_file(&viewer, FileRef::File(file))
            .await
            .unwrap();
        let sessions = env.state.services.get::<DirectSessions>().unwrap();
        let plan = StreamPlan::for_remux(&playable, None, false);
        sessions
            .touch_remux(file, viewer.user_id, plan)
            .await
            .unwrap();

        let body = env.get("/api/v1/streaming/dashboard", &admin).await.json();
        let listed = body["sessions"].as_array().unwrap();
        assert_eq!(listed.len(), 2, "{body}");
        let direct = listed.iter().find(|s| s["mode"] == "direct").unwrap();
        assert_eq!(direct["media_file_id"], file.to_string());
        assert_eq!(direct["title"], "Film");
        assert_eq!(direct["user"]["id"], viewer.user_id.to_string());
        assert_eq!(direct["user"]["username"], name(viewer.user_id));
        assert!(direct["plan"].is_null(), "direct play runs no ffmpeg plan");
        assert!(direct["started_at"].is_string());
        let remux = listed.iter().find(|s| s["mode"] == "remux").unwrap();
        assert_eq!(remux["media_file_id"], file.to_string());
        assert_eq!(remux["title"], "Film");
        assert_eq!(remux["plan"]["encode_video"], false);
        assert_eq!(remux["plan"]["encode_audio"], false);

        // The session's rows are direct/remux jobs, not download jobs.
        assert!(body["jobs"].as_array().unwrap().is_empty());
        sessions.stop_all().await;

        let body = env.get("/api/v1/streaming/dashboard", &admin).await.json();
        assert!(body["sessions"].as_array().unwrap().is_empty());
    }
}

#[tokio::test]
async fn dashboard_names_transcode_jobs_with_their_episode() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let admin = env.user(Role::Admin).await;
        let (show, episode) = (Uuid::new_v4(), Uuid::new_v4());
        let file = env.file("movie", None, None).await;
        env.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
                 VALUES ('{show}', 'tv_show', 'Harbor Lights', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, \
                 inserted_at, updated_at) VALUES ('{episode}', '{show}', 2, 7, 'Fog Bank', \
                 '{TS}', '{TS}')"
            ),
            format!(
                "UPDATE media_files SET media_item_id = NULL, episode_id = '{episode}' \
                 WHERE id = '{file}'"
            ),
        ])
        .await;
        env.job(file, admin.user_id, "ready", "stream", 1.0).await;

        let body = env.get("/api/v1/streaming/dashboard", &admin).await.json();
        let recent = body["recent"].as_array().unwrap();
        assert_eq!(recent.len(), 1, "{body}");
        assert_eq!(recent[0]["title"], "Harbor Lights - S02E07");
        assert_eq!(recent[0]["type"], "stream");
    }
}

#[tokio::test]
async fn dashboard_names_recent_plays_and_drops_deleted_titles() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let admin = env.user(Role::Admin).await;
        let (show, episode, gone) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let play = |actor: String, id: Uuid, minute: u32| {
            format!(
                "INSERT INTO events (id, category, type, actor_type, actor_id, resource_type, \
                 resource_id, severity, metadata, inserted_at) VALUES ('{}', 'playback', \
                 'playback.started', 'user', '{actor}', 'episode', '{id}', 'info', '{{}}', \
                 '2026-08-18T21:{minute:02}:00Z')",
                Uuid::new_v4()
            )
        };
        env.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, metadata, inserted_at, updated_at) \
                 VALUES ('{show}', 'tv_show', 'Harbor Lights', \
                 '{{\"poster_path\": \"/harbor.jpg\"}}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, \
                 inserted_at, updated_at) VALUES ('{episode}', '{show}', 2, 7, 'Fog', '{TS}', \
                 '{TS}')"
            ),
            play(admin.user_id.to_string(), episode, 1),
            play(admin.user_id.to_string(), gone, 2),
            play(Uuid::new_v4().to_string(), episode, 3),
        ])
        .await;

        let body = env.get("/api/v1/streaming/dashboard", &admin).await.json();
        let plays = body["plays"].as_array().unwrap();
        assert_eq!(plays.len(), 2, "{plays:?}");
        assert_eq!(plays[0]["user"], Value::Null, "an unknown viewer");
        assert_eq!(plays[1]["user"]["username"], name(admin.user_id));
        assert_eq!(plays[1]["title"], "Harbor Lights - S02E07");
        assert_eq!(plays[1]["poster_path"], "/harbor.jpg");
        assert_eq!(plays[1]["played_at"], "2026-08-18T21:01:00Z");
    }
}

#[tokio::test]
async fn session_metrics_count_direct_and_remux_sessions() {
    let env = Env::new(Backend::Sqlite).await;
    let metrics = env.state.services.get::<dyn StreamingMetricsSource>();
    let metrics = metrics.unwrap();
    assert_eq!(
        metrics.session_counts().await,
        StreamingSessionCounts::default()
    );
    let user = env.user(Role::User).await.user_id;
    let direct = env.state.services.get::<DirectSessions>().unwrap();
    for _ in 0..2 {
        let file = env.file("movie", None, None).await;
        direct.touch(file, user).await.unwrap();
        // A heartbeat is not another session.
        direct.touch(file, user).await.unwrap();
    }
    let file = env.file("movie", None, None).await;
    direct.touch_kind(file, user, "remux").await.unwrap();
    assert_eq!(
        metrics.session_counts().await,
        StreamingSessionCounts {
            direct: 2,
            remux: 1,
            ..StreamingSessionCounts::default()
        }
    );
    direct.stop_all().await;
    assert_eq!(
        metrics.session_counts().await,
        StreamingSessionCounts::default()
    );
}

#[tokio::test]
async fn session_metrics_count_hls_sessions_by_mode() {
    if require_ffmpeg().is_none() {
        return;
    }
    let env = Env::new(Backend::Sqlite).await;
    let file_id = env.movie_file().await;
    let library = Library::from_state(&env.state);
    let hls = env.state.services.get::<HlsManager>().unwrap();
    for mode in [HlsMode::Copy, HlsMode::Transcode, HlsMode::Transcode] {
        let user = env.user(Role::User).await;
        let file = library
            .playable_file(&user, FileRef::File(file_id))
            .await
            .unwrap();
        let opts = SessionOpts {
            mode,
            ..SessionOpts::default()
        };
        hls.start(&user, &file, opts).await.unwrap();
    }
    let metrics = env.state.services.get::<dyn StreamingMetricsSource>();
    let metrics = metrics.unwrap();
    assert_eq!(
        metrics.session_counts().await,
        StreamingSessionCounts {
            hls_copy: 1,
            hls_transcode: 2,
            ..StreamingSessionCounts::default()
        }
    );
    hls.stop_all().await;
    assert_eq!(
        metrics.session_counts().await,
        StreamingSessionCounts::default()
    );
}
