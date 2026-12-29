//! HLS sessions over a synthesized 12 s file, on every backend: FULL and
//! WINDOW playlists, seek relocation, reuse, idle reaping, ending, boot
//! cleanup and the `/api/v1/hls` and stream routes. ffmpeg tests return
//! early without ffmpeg (`MYDIA_REQUIRE_FFMPEG=1` makes that a failure).
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use chrono::Utc;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_events::access::RestrictionsChanged;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::test_support::FakeS3;
use mydia_library::{FileRef, Library, PlayableFile};
use mydia_media::synth::{Synth, live_pids, require_ffmpeg, video};
use mydia_streaming::entities::transcode_jobs;
use mydia_streaming::hls::access;
use mydia_streaming::hls::args::PlaylistMode;
use mydia_streaming::hls::manager::{
    HlsManager, HlsMode, MAX_USER_SESSIONS, SEGMENT_WAIT, SessionEnded, SessionOpts, Timeouts,
};
use mydia_streaming::{StreamingError, StreamingFeature};
use mydia_subtitles::Subtitles;
use mydia_subtitles::fill::chunks_extracted;
use mydia_subtitles::image_track::image_dir;
use sea_orm::EntityTrait as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";
/// The one line of every subtitle track here.
const CUE: &str = "Paper lanterns at noon";
/// How long the background fill of a 12 s file may take.
const FILL_WAIT: Duration = Duration::from_secs(10);

/// Signs users in by cookie `mydia_session=<user id>`.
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

    /// Reloads the user as `users` holds them now (`None` once removed).
    async fn stream_link(&self, user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(self.users.lock().unwrap().get(&user_id).cloned())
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
    hls: Arc<HlsManager>,
    library: Uuid,
    dir: tempfile::TempDir,
    base: tempfile::TempDir,
    s3: Option<Uuid>,
    bucket: Option<FakeS3>,
}

impl Env {
    async fn new(backend: Backend, timeouts: Timeouts) -> Env {
        Env::build(backend, timeouts, false).await
    }

    async fn new_s3(backend: Backend, timeouts: Timeouts) -> Env {
        Env::build(backend, timeouts, true).await
    }

    async fn build(backend: Backend, timeouts: Timeouts, s3: bool) -> Env {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let base = tempfile::tempdir().unwrap();
        let bucket = if s3 {
            Some(FakeS3::start("bucket").await)
        } else {
            None
        };
        let mut env_vars = HashMap::new();
        if let Some(bucket) = &bucket {
            env_vars.extend([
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
            ]);
        }
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: env_vars,
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(Utc::now()));
        let events = EventBus::new(64);
        let library = Uuid::new_v4();
        let s3_library = s3.then(Uuid::new_v4);
        let fake = Arc::new(Fake::default());
        let hls = Arc::new(
            HlsManager::new(
                db.db().clone(),
                events.clone(),
                config.clone(),
                clock.clone(),
            )
            .with_base_dir(base.path().to_owned())
            .with_timeouts(timeouts),
        );
        let mut roots = HashMap::from([(library, dir.path().to_str().unwrap().to_owned())]);
        if let Some(id) = s3_library {
            roots.insert(id, "s3://bucket/media".to_owned());
        }
        let mut services = ServicesBuilder::default();
        services.insert::<dyn Authenticator>(fake.clone()).unwrap();
        services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Roots(roots)))
            .unwrap();
        services.insert(hls.clone()).unwrap();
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
            .with_state(state.clone());
        let env = Env {
            db,
            state,
            router,
            fake,
            hls,
            library,
            dir,
            base,
            s3: s3_library,
            bucket,
        };
        let mut statements = vec![format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{library}', '{}', 'mixed', '{TS}', '{TS}')",
            env.dir.path().display()
        )];
        if let Some(id) = s3_library {
            statements.push(format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{id}', 's3://bucket/media', 'mixed', '{TS}', '{TS}')"
            ));
        }
        env.sql(&statements).await;
        env
    }

    /// A movie on the S3-backed library with a synthesized 12 s 320x240 mkv
    /// uploaded to the fake bucket.
    async fn s3_movie_file(&self) -> Uuid {
        let s3_library = self.s3.unwrap();
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let src = tempfile::tempdir().unwrap();
        let path = video(
            src.path(),
            "film",
            &Synth {
                seconds: 12,
                width: 320,
                height: 240,
                ..Synth::default()
            },
        );
        let metadata = json!({"container": "mkv", "duration": 12.0, "width": 320, "height": 240});
        self.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', 'movie', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 codec, audio_codec, metadata, analyzed_at, inserted_at, updated_at) VALUES \
                 ('{file}', '{movie}', '{s3_library}', '{file}/film.mkv', 'H.264 (High)', 'AAC', \
                 '{metadata}', '{TS}', '{TS}', '{TS}')"
            ),
        ])
        .await;
        self.bucket.as_ref().unwrap().put(
            &format!("media/{file}/film.mkv"),
            std::fs::read(path).unwrap(),
        );
        file
    }

    /// A movie on the S3-backed library whose object is not valid media.
    async fn s3_broken_movie_file(&self) -> Uuid {
        let s3_library = self.s3.unwrap();
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let metadata = json!({"container": "mkv", "duration": 12.0, "width": 320, "height": 240});
        self.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', 'movie', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 codec, audio_codec, metadata, analyzed_at, inserted_at, updated_at) VALUES \
                 ('{file}', '{movie}', '{s3_library}', '{file}/film.mkv', 'H.264 (High)', 'AAC', \
                 '{metadata}', '{TS}', '{TS}', '{TS}')"
            ),
        ])
        .await;
        self.bucket
            .as_ref()
            .unwrap()
            .put(&format!("media/{file}/film.mkv"), b"not a video".to_vec());
        file
    }

    async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    async fn user(&self) -> Principal {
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
        self.fake.users.lock().unwrap().insert(p.user_id, p.clone());
        p
    }

    /// A movie with a synthesized 12 s 320x240 H.264/AAC mkv. The codec is
    /// stored as a display name, so HLS encodes the video (as in Elixir).
    async fn movie_file(&self) -> Uuid {
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let synth = Synth {
            seconds: 12,
            width: 320,
            height: 240,
            ..Synth::default()
        };
        let folder = self.dir.path().join(file.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        video(&folder, "film", &synth);
        let metadata = json!({"container": "mkv", "duration": 12.0, "width": 320, "height": 240});
        self.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', 'movie', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 codec, audio_codec, metadata, analyzed_at, inserted_at, updated_at) VALUES \
                 ('{file}', '{movie}', '{}', '{file}/film.mkv', 'H.264 (High)', 'AAC', \
                 '{metadata}', '{TS}', '{TS}', '{TS}')",
                self.library
            ),
        ])
        .await;
        file
    }

    /// A movie of `seconds` whose stream 2 is an SRT track with [`CUE`] from
    /// 1 s to 3 s, and whose stored streams also name a bitmap track 3. On
    /// the S3 library when there is one.
    async fn subtitled_movie_file(&self, seconds: u32) -> Uuid {
        self.movie_file_listing_subtitles(seconds, true).await
    }

    /// [`Env::subtitled_movie_file`]; without `muxed` the stored streams
    /// still name the tracks but the file holds none.
    async fn movie_file_listing_subtitles(&self, seconds: u32, muxed: bool) -> Uuid {
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let srt = format!("1\n00:00:01,000 --> 00:00:03,000\n{CUE}\n");
        let synth = Synth {
            seconds,
            width: 160,
            height: 90,
            subtitle_srt: muxed.then_some(srt.as_str()),
            ..Synth::default()
        };
        let folder = self.dir.path().join(file.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        let path = video(&folder, "film", &synth);
        if let Some(bucket) = &self.bucket {
            bucket.put(
                &format!("media/{file}/film.mkv"),
                std::fs::read(path).unwrap(),
            );
        }
        let metadata = json!({
            "container": "mkv", "duration": f64::from(seconds), "width": 160, "height": 90,
            "streams": [
                {"index": 0, "type": "video", "codec": "h264"},
                {"index": 1, "type": "audio", "codec": "aac"},
                {"index": 2, "type": "subtitle", "codec": "subrip", "language": "eng"},
                {"index": 3, "type": "subtitle", "codec": "hdmv_pgs_subtitle", "language": "eng"},
            ],
        });
        let library = self.s3.unwrap_or(self.library);
        self.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', 'movie', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 codec, audio_codec, metadata, analyzed_at, inserted_at, updated_at) VALUES \
                 ('{file}', '{movie}', '{library}', '{file}/film.mkv', 'H.264 (High)', 'AAC', \
                 '{metadata}', '{TS}', '{TS}', '{TS}')"
            ),
        ])
        .await;
        file
    }

    /// Asks for `uri` every 100 ms while it is a 503, as a player polls.
    async fn poll(&self, uri: &str, who: &Principal, within: Duration) -> Reply {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let res = self.get(uri, who).await;
            if res.status != StatusCode::SERVICE_UNAVAILABLE {
                return res;
            }
            assert!(tokio::time::Instant::now() < deadline, "{uri} never came");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn playable(&self, p: &Principal, file: Uuid) -> PlayableFile {
        Library::from_state(&self.state)
            .playable_file(p, FileRef::File(file))
            .await
            .unwrap()
    }

    async fn jobs(&self) -> Vec<transcode_jobs::Model> {
        transcode_jobs::Entity::find()
            .all(self.db.db().conn())
            .await
            .unwrap()
    }

    async fn request(
        &self,
        method: Method,
        uri: &str,
        who: &Principal,
        body: Option<Value>,
    ) -> Reply {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", format!("mydia_session={}", who.user_id))
            .header("x-mydia-csrf", "1");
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

    async fn get(&self, uri: &str, who: &Principal) -> Reply {
        self.request(Method::GET, uri, who, None).await
    }

    /// Resolves a FULL segment, retrying "not ready" as a player does.
    async fn segment(&self, p: &Principal, sid: Uuid, index: u32) -> PathBuf {
        let name = format!("segment_{index:05}.ts");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            match self.hls.resolve(p, sid, &name, SEGMENT_WAIT).await {
                Ok(file) => {
                    assert_eq!(file.content_type, "video/mp2t");
                    assert_eq!(file.cache_control, "public, max-age=31536000, immutable");
                    return file.path;
                }
                Err(StreamingError::SegmentNotReady) => {
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "segment {index} never came"
                    );
                }
                Err(e) => panic!("segment {index}: {e}"),
            }
        }
    }
}

fn full(start_position: u64) -> SessionOpts {
    SessionOpts {
        playlist_mode: PlaylistMode::Full,
        start_position,
        ..SessionOpts::default()
    }
}

async fn eventually(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + timeout;
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// `-flag value` in an argument list.
fn arg<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

#[tokio::test]
async fn full_mode_playlist_then_first_segment_served() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let p = env.user().await;
        let file_id = env.movie_file().await;
        let file = env.playable(&p, file_id).await;
        let info = env.hls.start(&p, &file, full(0)).await.unwrap();
        assert!(info.started);
        assert_eq!(info.playlist_mode, PlaylistMode::Full);
        assert_eq!(info.duration, Some(12.0));

        // The playlist is complete before ffmpeg has written anything.
        let playlist = env
            .hls
            .resolve(&p, info.id, "index.m3u8", Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(playlist.content_type, "application/vnd.apple.mpegurl");
        assert_eq!(playlist.cache_control, "no-cache");
        let text = std::fs::read_to_string(&playlist.path).unwrap();
        assert!(text.contains("#EXT-X-PLAYLIST-TYPE:VOD"), "{text}");
        assert!(text.ends_with("#EXT-X-ENDLIST\n"), "{text}");
        assert_eq!(text.matches("#EXTINF:4.000000,").count(), 3, "{text}");

        let segment = env.segment(&p, info.id, 0).await;
        assert!(std::fs::metadata(&segment).unwrap().len() > 0);
        // Served over HTTP too, with the segment headers.
        let res = env
            .get(&format!("/api/v1/hls/{}/segment_00000.ts", info.id), &p)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(
            res.header("content-type"),
            Some("video/mp2t; charset=utf-8")
        );
        assert_eq!(
            res.header("cache-control"),
            Some("public, max-age=31536000, immutable")
        );
        // Past the plan: never.
        let past = env
            .hls
            .resolve(&p, info.id, "segment_00003.ts", SEGMENT_WAIT)
            .await;
        assert!(matches!(past, Err(StreamingError::NotFound)), "{past:?}");

        let jobs = env.jobs().await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].r#type, "stream");
        assert_eq!(jobs[0].status, "transcoding");
        assert_eq!(jobs[0].media_file_id.0, file_id);
        env.hls.stop_all().await;
    }
}

#[tokio::test]
async fn relocate_restarts_ffmpeg_once() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let p = env.user().await;
        let file_id = env.movie_file().await;
        let file = env.playable(&p, file_id).await;
        // Resumed at 9 s: the encoder starts on the grid, at segment 2.
        let info = env.hls.start(&p, &file, full(9)).await.unwrap();
        assert_eq!(info.effective_start_position, 8);
        let args = env.hls.backend_args(info.id).await.unwrap();
        assert_eq!(arg(&args, "-start_number"), Some("2"));
        assert_eq!(arg(&args, "-ss"), Some("8"));
        assert!(args.iter().any(|a| a == "-copyts"));
        assert_eq!(env.hls.backend_starts(info.id).await, Some(1));

        // Segment 1 is behind the encoder: it moves there, once.
        env.segment(&p, info.id, 1).await;
        assert_eq!(env.hls.backend_starts(info.id).await, Some(2));
        let args = env.hls.backend_args(info.id).await.unwrap();
        assert_eq!(arg(&args, "-start_number"), Some("1"));
        assert_eq!(arg(&args, "-ss"), Some("4"));
        env.segment(&p, info.id, 1).await;
        env.segment(&p, info.id, 2).await;
        assert_eq!(env.hls.backend_starts(info.id).await, Some(2));

        // Never more than one encoder for the session.
        let dir = env.hls.session_dir(info.id).unwrap();
        assert!(live_pids(&mydia_core::paths::to_stored(&dir)).len() <= 1);
        env.hls.stop_all().await;
        assert!(live_pids(&mydia_core::paths::to_stored(&dir)).is_empty());
    }
}

#[tokio::test]
async fn window_mode_waits_for_playlist() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let p = env.user().await;
        let file_id = env.movie_file().await;
        let file = env.playable(&p, file_id).await;
        let info = env
            .hls
            .start(&p, &file, SessionOpts::default())
            .await
            .unwrap();
        assert_eq!(info.playlist_mode, PlaylistMode::Window);
        let args = env.hls.backend_args(info.id).await.unwrap();
        assert!(!args.iter().any(|a| a == "-copyts"));

        // ffmpeg's own playlist, once it has written one.
        let res = env
            .get(&format!("/api/v1/hls/{}/index.m3u8", info.id), &p)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(
            res.header("content-type"),
            Some("application/vnd.apple.mpegurl; charset=utf-8")
        );
        assert_eq!(res.header("cache-control"), Some("no-cache"));
        let text = String::from_utf8(res.body).unwrap();
        assert!(text.starts_with("#EXTM3U"), "{text}");
        assert!(!text.contains("#EXT-X-PLAYLIST-TYPE:VOD"), "{text}");
        let first = text
            .lines()
            .find(|l| l.starts_with("segment_"))
            .unwrap()
            .to_owned();
        let res = env
            .get(&format!("/api/v1/hls/{}/{first}", info.id), &p)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        // A missing file in a windowed session is a plain 404.
        let res = env
            .get(&format!("/api/v1/hls/{}/segment_00099.ts", info.id), &p)
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.json(), json!({"error": "Segment not found"}));
        // A name that leaves the session directory is refused.
        let res = env.get(&format!("/api/v1/hls/{}/..", info.id), &p).await;
        assert_ne!(res.status, StatusCode::OK);
        env.hls.stop_all().await;
    }
}

#[tokio::test]
async fn same_discriminators_reuse_session() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let p = env.user().await;
        let file_id = env.movie_file().await;
        let file = env.playable(&p, file_id).await;
        let first = env.hls.start(&p, &file, full(0)).await.unwrap();
        // Another offset, same shape: a FULL session moves its encoder instead.
        let again = env.hls.start(&p, &file, full(8)).await.unwrap();
        assert_eq!(again.id, first.id);
        assert!(!again.started);
        // The mode does not tell sessions apart either (as in Elixir).
        let copy = SessionOpts {
            mode: HlsMode::Copy,
            ..full(0)
        };
        assert_eq!(env.hls.start(&p, &file, copy).await.unwrap().id, first.id);
        assert_eq!(env.hls.backend_starts(first.id).await, Some(1));

        // Another quality replaces it: the old encoder and directory go.
        let old_dir = env.hls.session_dir(first.id).unwrap();
        let smaller = SessionOpts {
            max_height: Some(144),
            ..full(0)
        };
        let replaced = env.hls.start(&p, &file, smaller).await.unwrap();
        assert_ne!(replaced.id, first.id);
        assert!(replaced.started);
        assert!(!old_dir.exists());
        assert!(live_pids(&mydia_core::paths::to_stored(&old_dir)).is_empty());
        assert!(env.hls.get(&p, first.id).is_none());
        let jobs = env.jobs().await;
        assert_eq!(jobs.len(), 1, "{jobs:?}");

        // A windowed session at another offset cannot serve it either.
        let window = env
            .hls
            .start(&p, &file, SessionOpts::default())
            .await
            .unwrap();
        let later = SessionOpts {
            start_position: 4,
            ..SessionOpts::default()
        };
        let moved = env.hls.start(&p, &file, later).await.unwrap();
        assert_ne!(moved.id, window.id);
        assert_eq!(moved.start_position, 4);
        // Another user gets their own.
        let q = env.user().await;
        let theirs = env
            .hls
            .start(
                &q,
                &file,
                SessionOpts {
                    start_position: 4,
                    ..SessionOpts::default()
                },
            )
            .await
            .unwrap();
        assert_ne!(theirs.id, moved.id);
        assert_eq!(env.hls.list().await.len(), 2);
        env.hls.stop_all().await;
        assert!(env.jobs().await.is_empty());
    }
}

#[tokio::test]
async fn idle_session_is_reaped_and_dir_removed() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let timeouts = Timeouts {
            idle: Duration::from_secs(1),
            check_interval: Duration::from_millis(100),
            ..Timeouts::default()
        };
        let env = Env::new(backend, timeouts).await;
        let mut ended = env.state.events.subscribe::<SessionEnded>();
        env.hls.spawn_reaper();
        let p = env.user().await;
        let file_id = env.movie_file().await;
        let file = env.playable(&p, file_id).await;
        let info = env.hls.start(&p, &file, full(0)).await.unwrap();
        let dir = env.hls.session_dir(info.id).unwrap();
        // ffmpeg gets its output paths in stored form (`/` on Windows).
        let needle = mydia_core::paths::to_stored(&dir);
        assert!(dir.is_dir());
        // Requests keep it alive past the timeout.
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(400)).await;
            assert!(env.hls.get(&p, info.id).is_some());
        }
        eventually(
            "the idle session was not reaped",
            Duration::from_secs(5),
            || !dir.exists(),
        )
        .await;
        assert!(env.hls.get(&p, info.id).is_none());
        assert!(env.hls.list().await.is_empty());
        assert!(live_pids(&needle).is_empty());
        // The job row goes after the directory; the end event after both.
        assert_eq!(ended.recv().await.unwrap().id, info.id);
        assert!(env.jobs().await.is_empty());
    }
}

#[tokio::test]
async fn end_kills_ffmpeg_and_deletes_job_row() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let p = env.user().await;
        let file_id = env.movie_file().await;
        let file = env.playable(&p, file_id).await;
        let info = env.hls.start(&p, &file, full(0)).await.unwrap();
        let dir = env.hls.session_dir(info.id).unwrap();
        // ffmpeg gets its output paths in stored form (`/` on Windows).
        let needle = mydia_core::paths::to_stored(&dir);
        assert_eq!(live_pids(&needle).len(), 1, "one encoder while running");
        assert_eq!(env.jobs().await.len(), 1);

        let res = env
            .request(
                Method::DELETE,
                &format!("/api/v1/hls/{}", info.id),
                &p,
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(
            res.json(),
            json!({"status": "terminated", "session_id": info.id.to_string()})
        );
        assert!(live_pids(&needle).is_empty());
        assert!(!dir.exists());
        assert!(env.jobs().await.is_empty());
        // Gone: a second end is not found, and so is the playlist.
        assert!(!env.hls.end(&p, info.id).await);
        let res = env
            .get(&format!("/api/v1/hls/{}/index.m3u8", info.id), &p)
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.json(), json!({"error": "HLS session not found"}));
    }
}

#[tokio::test]
async fn boot_cleanup_removes_stale_dirs_and_jobs() {
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let p = env.user().await;
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let mut statements = vec![
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', 'movie', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 inserted_at, updated_at) VALUES ('{file}', '{movie}', '{}', 'x.mkv', \
                 '{TS}', '{TS}')",
                env.library
            ),
        ];
        for kind in ["stream", "direct", "remux", "download"] {
            statements.push(format!(
                "INSERT INTO transcode_jobs (id, media_file_id, user_id, type, status, \
                 resolution, inserted_at, updated_at) VALUES ('{}', '{file}', '{}', '{kind}', \
                 'transcoding', 'original', '{TS}', '{TS}')",
                Uuid::new_v4(),
                p.user_id
            ));
        }
        env.sql(&statements).await;

        let stale = env.base.path().join("stale-session");
        let fresh = env.base.path().join("fresh-session");
        for dir in [&stale, &fresh] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("segment_00000.ts"), b"ts").unwrap();
        }
        let day_ago = SystemTime::now() - Duration::from_hours(25);
        set_dir_modified(&stale, day_ago);

        StreamingFeature.after_start(&env.state).await;

        assert!(!stale.exists());
        assert!(fresh.is_dir());
        let mut kinds: Vec<String> = env.jobs().await.into_iter().map(|j| j.r#type).collect();
        kinds.sort();
        assert_eq!(kinds, ["download"], "only download jobs outlive a restart");
    }
}

/// `Accounts.revoke_stale_access/1`: a restriction change ends the user's
/// sessions on files the new scope hides and keeps the others; a removed
/// user loses every session. Other users are untouched.
#[tokio::test]
async fn restriction_change_ends_sessions_the_new_scope_hides() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        // `start` runs the reaper and the restriction watcher.
        StreamingFeature.start(&env.state);
        let p = env.user().await;
        let other = env.user().await;
        let hidden = env.movie_file().await;
        let kept = env.movie_file().await;
        env.sql(&[format!(
            "UPDATE media_items SET category = 'anime_movie' WHERE id = \
             (SELECT media_item_id FROM media_files WHERE id = '{kept}')"
        )])
        .await;
        let mut sessions = Vec::new();
        for file_id in [hidden, kept] {
            let file = env.playable(&p, file_id).await;
            sessions.push(env.hls.start(&p, &file, full(0)).await.unwrap().id);
        }
        let file = env.playable(&other, hidden).await;
        let others = env.hls.start(&other, &file, full(0)).await.unwrap().id;
        let (hidden_sid, kept_sid) = (sessions[0], sessions[1]);
        let hidden_dir = env.hls.session_dir(hidden_sid).unwrap();
        let mut ended = env.state.events.subscribe::<SessionEnded>();

        let restricted = Principal::new(
            p.user_id,
            Role::User,
            Restrictions::new(Some(vec!["anime_movie".to_owned()]), None),
            None,
            AuthMethod::Session,
        );
        env.fake
            .users
            .lock()
            .unwrap()
            .insert(p.user_id, restricted.clone());
        env.state
            .events
            .publish(RestrictionsChanged { user_id: p.user_id });

        let event = tokio::time::timeout(Duration::from_secs(10), ended.recv())
            .await
            .expect("the hidden file's session ends")
            .unwrap();
        assert_eq!(event.id, hidden_sid, "{backend:?}");
        assert!(env.hls.get(&restricted, hidden_sid).is_none());
        assert!(!hidden_dir.exists());
        assert!(env.hls.get(&restricted, kept_sid).is_some(), "kept");
        assert!(env.hls.get(&other, others).is_some(), "other user");
        let res = env
            .get(&format!("/api/v1/hls/{hidden_sid}/index.m3u8"), &restricted)
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);

        // A user that is gone loses every session.
        env.fake.users.lock().unwrap().remove(&p.user_id);
        env.state
            .events
            .publish(RestrictionsChanged { user_id: p.user_id });
        let event = tokio::time::timeout(Duration::from_secs(10), ended.recv())
            .await
            .expect("the remaining session ends")
            .unwrap();
        assert_eq!(event.id, kept_sid);
        assert!(env.hls.get(&other, others).is_some(), "other user");
        env.hls.stop_all().await;
    }
}

/// A file hidden between its authorization and the end of its start, when no
/// session is there yet for the watcher to end, is not served.
#[tokio::test]
async fn a_start_checks_again_once_its_session_exists() {
    if require_ffmpeg().is_none() {
        return;
    }
    let env = Env::new(backends()[0], Timeouts::default()).await;
    let p = env.user().await;
    let movie = env.movie_file().await;
    let file = env.playable(&p, movie).await;
    let restricted = Principal::new(
        p.user_id,
        Role::User,
        Restrictions::new(Some(vec!["anime_movie".to_owned()]), None),
        None,
        AuthMethod::Session,
    );
    let as_authorized = env.fake.users.lock().unwrap().insert(p.user_id, restricted);
    let refused = access::start(&env.state, &env.hls, &p, &file, full(0)).await;
    assert!(
        matches!(refused, Err(StreamingError::MediaFileNotFound)),
        "{refused:?}"
    );
    assert!(env.hls.list().await.is_empty());

    // The same when the caller gives up while the session starts: the next
    // start, which waits for that one, finds no session to reuse.
    let given_up = access::start(&env.state, &env.hls, &p, &file, full(0));
    assert!(
        tokio::time::timeout(Duration::ZERO, given_up)
            .await
            .is_err()
    );
    let next = env.hls.start(&p, &file, full(0)).await.unwrap();
    assert!(next.started, "the refused session was left running");

    // Nor does a refused start end another session of a user at the limit.
    for _ in 1..MAX_USER_SESSIONS {
        let other = env.movie_file().await;
        let other = env.playable(&p, other).await;
        env.hls.start(&p, &other, full(0)).await.unwrap();
    }
    let hidden = env.movie_file().await;
    let hidden = env.playable(&p, hidden).await;
    let refused = access::start(&env.state, &env.hls, &p, &hidden, full(0)).await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(env.hls.list().await.len(), MAX_USER_SESSIONS);
    assert!(env.hls.get(&p, next.id).is_some());

    env.fake
        .users
        .lock()
        .unwrap()
        .insert(p.user_id, as_authorized.unwrap());
    access::start(&env.state, &env.hls, &p, &file, full(0))
        .await
        .unwrap();
    env.hls.stop_all().await;
}

/// A session whose files cannot be removed yet does not keep the user's other
/// sessions, or the next revocation, waiting. Shutdown does wait for it.
#[tokio::test]
async fn revoking_sessions_does_not_wait_for_their_files() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let p = env.user().await;
        let mut sessions = Vec::new();
        let mut held = Vec::new();
        for _ in 0..2 {
            let file_id = env.movie_file().await;
            let file = env.playable(&p, file_id).await;
            let sid = env.hls.start(&p, &file, full(0)).await.unwrap().id;
            let dir = env.hls.session_dir(sid).unwrap();
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            // No FILE_SHARE_DELETE: Windows cannot remove the directory.
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1);
            held.push(options.open(dir.join("held")).unwrap());
            sessions.push((sid, dir));
        }
        let revoke = env.hls.stop_user_sessions(p.user_id, |_| async { false });
        let ended = tokio::time::timeout(Duration::from_secs(1), revoke)
            .await
            .expect("revocation waited for the files");
        assert_eq!(ended, 2);
        for (sid, _) in &sessions {
            assert!(env.hls.get(&p, *sid).is_none());
        }
        drop(held);
        env.hls.stop_all().await;
        for (_, dir) in &sessions {
            assert!(!dir.exists());
        }
        assert!(env.jobs().await.is_empty());
    }
}

/// The URL names the origin the client reached, as Elixir's endpoint URL did
/// behind a TLS proxy: the port this server listens on is not public there.
#[tokio::test]
async fn playlist_url_names_the_origin_the_client_used() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let owner = env.user().await;
        let file_id = env.movie_file().await;
        let start = async |proxied: bool| {
            let mut req = Request::builder()
                .method(Method::POST)
                .uri("/api/v1/hls/start")
                .header("cookie", format!("mydia_session={}", owner.user_id))
                .header("x-mydia-csrf", "1")
                .header(header::CONTENT_TYPE, "application/json");
            req = if proxied {
                req.header(header::HOST, "media.example")
                    .header("x-forwarded-proto", "https")
            } else {
                req.header(header::HOST, "192.0.2.7:4000")
            };
            let body = Body::from(json!({"media_file_id": file_id}).to_string());
            let res = env
                .router
                .clone()
                .oneshot(req.body(body).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            body["master_playlist_url"].as_str().unwrap().to_owned()
        };
        let url = start(true).await;
        assert!(
            url.starts_with("https://media.example/api/v1/hls/"),
            "{url}"
        );
        let url = start(false).await;
        assert!(
            url.starts_with("http://192.0.2.7:4000/api/v1/hls/"),
            "{url}"
        );
        env.hls.stop_all().await;
    }
}

#[tokio::test]
async fn other_users_session_is_404() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let (owner, other) = (env.user().await, env.user().await);
        let file_id = env.movie_file().await;
        let res = env
            .request(
                Method::POST,
                "/api/v1/hls/start",
                &owner,
                Some(json!({"media_file_id": file_id})),
            )
            .await;
        assert_eq!(
            res.status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&res.body)
        );
        let body = res.json();
        assert_eq!(body["status"], "ready");
        let sid = body["session_id"].as_str().unwrap().to_owned();
        let url = body["master_playlist_url"].as_str().unwrap();
        assert!(url.starts_with("http"), "{url}");
        assert!(
            url.ends_with(&format!("/api/v1/hls/{sid}/index.m3u8")),
            "{url}"
        );

        for uri in [
            format!("/api/v1/hls/{sid}/index.m3u8"),
            format!("/api/v1/hls/{sid}/segment_00000.ts"),
            format!("/api/v1/hls/{sid}/0/index.m3u8"),
            format!("/api/v1/hls/{sid}/0/segment_00000.ts"),
        ] {
            let res = env.get(&uri, &other).await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(
                res.json(),
                json!({"error": "HLS session not found"}),
                "{uri}"
            );
        }
        // Another user cannot end it either.
        let res = env
            .request(Method::DELETE, &format!("/api/v1/hls/{sid}"), &other, None)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(
            res.json(),
            json!({"status": "not_found", "session_id": sid})
        );
        let res = env
            .get(&format!("/api/v1/hls/{sid}/index.m3u8"), &owner)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        // An unknown file is the same 404 as a hidden one.
        let res = env
            .request(
                Method::POST,
                "/api/v1/hls/start",
                &owner,
                Some(json!({"media_file_id": Uuid::new_v4()})),
            )
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.json(), json!({"error": "Media file not found"}));
        env.hls.stop_all().await;
    }
}

#[tokio::test]
async fn stream_route_hls_strategy_redirects_to_playlist() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let p = env.user().await;
        let file_id = env.movie_file().await;
        let res = env
            .get(
                &format!("/api/v1/stream/file/{file_id}?strategy=HLS_COPY"),
                &p,
            )
            .await;
        assert_eq!(res.status, StatusCode::FOUND);
        let location = res.header("location").unwrap().to_owned();
        let sid = location
            .strip_prefix("/api/v1/hls/")
            .and_then(|rest| rest.strip_suffix("/index.m3u8?mode=copy"))
            .unwrap_or_else(|| panic!("{location}"));
        assert!(Uuid::parse_str(sid).is_ok());

        let res = env.get(&location, &p).await;
        assert_eq!(res.status, StatusCode::OK);
        assert!(String::from_utf8(res.body).unwrap().starts_with("#EXTM3U"));

        let res = env
            .get(
                &format!("/api/v1/stream/file/{file_id}?strategy=TRANSCODE&resolve=json"),
                &p,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(
            res.json(),
            json!({
                "hls_url": format!("/api/v1/hls/{sid}/index.m3u8?mode=transcode"),
                "duration": 12.0,
            })
        );
        env.hls.stop_all().await;
        assert!(!env.base.path().join(sid).exists());
    }
}

#[tokio::test]
async fn s3_backed_file_hls_session_reads_a_presigned_url() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new_s3(backend, Timeouts::default()).await;
        let p = env.user().await;
        let file_id = env.s3_movie_file().await;
        let file = env.playable(&p, file_id).await;
        assert!(file.local_path.is_none(), "S3 file has no local path");

        let info = env.hls.start(&p, &file, full(0)).await.unwrap();
        assert_eq!(info.playlist_mode, PlaylistMode::Full);
        let playlist = env
            .hls
            .resolve(&p, info.id, "index.m3u8", Duration::ZERO)
            .await
            .unwrap();
        let text = std::fs::read_to_string(&playlist.path).unwrap();
        assert!(text.contains("#EXT-X-PLAYLIST-TYPE:VOD"), "{text}");
        let segment = env.segment(&p, info.id, 0).await;
        assert!(std::fs::metadata(&segment).unwrap().len() > 0);

        let args = env.hls.backend_args(info.id).await.unwrap();
        let input = arg(&args, "-i").unwrap();
        assert!(
            input.starts_with(&format!(
                "{}/bucket/media/{file_id}/film.mkv?",
                env.bucket.as_ref().unwrap().endpoint()
            )),
            "{input}"
        );
        assert!(input.contains("X-Amz-Signature="), "{input}");
        env.hls.stop_all().await;
    }
}

/// ffmpeg echoes the presigned URL in its errors; the session logs must not
/// keep the credentials.
#[tokio::test(flavor = "current_thread")]
async fn s3_hls_encoder_failure_logs_redact_presigned_urls() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new_s3(backend, Timeouts::default()).await;
        let p = env.user().await;
        let file_id = env.s3_broken_movie_file().await;
        let file = env.playable(&p, file_id).await;
        let (info, logs) = crate::support::capture_logs(async {
            let info = env.hls.start(&p, &file, full(0)).await.unwrap();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            while env.hls.get(&p, info.id).is_some() && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            info
        })
        .await;
        let _ = info;
        assert!(logs.contains("HLS encoder failed"), "{logs}");
        assert!(!logs.contains("X-Amz-Signature"), "{logs}");
        assert!(!logs.contains("X-Amz-Credential"), "{logs}");
        assert!(!logs.contains("?X-Amz"), "{logs}");
        env.hls.stop_all().await;
    }
}

/// A 200 `WebVTT` reply showing [`CUE`] from `start` (`MM:SS.mmm`).
fn assert_cue(res: &Reply, start: &str) {
    let body = String::from_utf8_lossy(&res.body);
    assert_eq!(res.status, StatusCode::OK, "{body}");
    assert_eq!(res.header("content-type"), Some("text/vtt; charset=utf-8"));
    assert_eq!(res.header("cache-control"), Some("no-cache"));
    assert!(body.starts_with("WEBVTT"), "{body}");
    assert!(body.contains(CUE), "{body}");
    assert!(body.contains(&format!("{start} --> ")), "{body}");
}

#[tokio::test]
async fn subtitle_window_then_full() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let (p, other) = (env.user().await, env.user().await);
        let file_id = env.subtitled_movie_file(12).await;
        let file = env.playable(&p, file_id).await;
        let sid = env.hls.start(&p, &file, full(0)).await.unwrap().id;
        let base = format!("/api/v1/hls/{sid}");
        let (window, whole) = (
            format!("{base}/subs_2.at_0.vtt"),
            format!("{base}/subs_2.full.vtt"),
        );

        assert_cue(&env.get(&window, &p).await, "00:01.000");
        let res = env.get(&whole, &p).await;
        assert_eq!(res.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(res.json(), json!({"error": "Subtitle not ready"}));
        assert_eq!(res.header("retry-after"), Some("2"));
        assert_cue(&env.poll(&whole, &p, FILL_WAIT).await, "00:01.000");

        // An offset saved during playback shows in the next answers.
        env.sql(&[format!(
            "INSERT INTO subtitle_track_settings (id, media_file_id, track_ref, offset_ms, \
             inserted_at, updated_at) VALUES ('{}', '{file_id}', '2', 5000, '{TS}', '{TS}')",
            Uuid::new_v4()
        )])
        .await;
        assert_cue(&env.get(&window, &p).await, "00:06.000");
        assert_cue(&env.poll(&whole, &p, FILL_WAIT).await, "00:06.000");

        for (name, status, error) in [
            ("subs_99.at_0.vtt", 404, "Segment not found"),
            ("subs_99.full.vtt", 404, "Segment not found"),
            ("subs_2.at_-1.vtt", 404, "Segment not found"),
            (
                "subs_3.at_0.vtt",
                415,
                "Image-based subtitles cannot be converted to text",
            ),
            (
                "subs_3.full.vtt",
                415,
                "Image-based subtitles cannot be converted to text",
            ),
        ] {
            let res = env.get(&format!("{base}/{name}"), &p).await;
            assert_eq!(res.status.as_u16(), status, "{name}");
            assert_eq!(res.json(), json!({"error": error}), "{name}");
        }
        // Only its own name serves a window: the file on disk may be older
        // than the track's offset.
        for name in [
            "x/subs_2.at_0.vtt",
            "x/subs_2.full.vtt",
            "x/.%2Fsubs_2.at_0.vtt",
            ".%2Fsubs_2.at_0.vtt",
        ] {
            let res = env.get(&format!("{base}/{name}"), &p).await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{name}");
            assert_eq!(res.json(), json!({"error": "Segment not found"}), "{name}");
        }
        for uri in [&window, &whole] {
            let res = env.get(uri, &other).await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(
                res.json(),
                json!({"error": "HLS session not found"}),
                "{uri}"
            );
        }
        env.hls.stop_all().await;
        assert!(!env.base.path().join(sid.to_string()).exists());
    }
}

#[tokio::test]
async fn subtitle_full_starts_at_the_last_window() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let p = env.user().await;
        // Three chunks of two minutes.
        let file_id = env.subtitled_movie_file(300).await;
        let file = env.playable(&p, file_id).await;
        let sid = env.hls.start(&p, &file, full(0)).await.unwrap().id;
        for position in [130, 250] {
            let uri = format!("/api/v1/hls/{sid}/subs_2.at_{position}.vtt");
            let res = env.get(&uri, &p).await;
            assert_eq!(res.status, StatusCode::OK, "{uri}");
        }
        assert!(chunks_extracted(file_id).is_empty());
        let whole = format!("/api/v1/hls/{sid}/subs_2.full.vtt");
        assert_cue(
            &env.poll(&whole, &p, Duration::from_mins(1)).await,
            "00:01.000",
        );
        assert_eq!(chunks_extracted(file_id), [2, 0, 1]);
        env.hls.stop_all().await;
    }
}

#[tokio::test]
async fn subtitle_files_of_an_s3_movie_are_served() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new_s3(backend, Timeouts::default()).await;
        let p = env.user().await;
        let file_id = env.subtitled_movie_file(12).await;
        let file = env.playable(&p, file_id).await;
        assert!(file.local_path.is_none(), "S3 file has no local path");
        let sid = env.hls.start(&p, &file, full(0)).await.unwrap().id;
        for name in ["subs_2.at_0.vtt", "subs_2.full.vtt", "subs_2.vtt"] {
            let uri = format!("/api/v1/hls/{sid}/{name}");
            assert_cue(&env.poll(&uri, &p, FILL_WAIT).await, "00:01.000");
        }
        env.hls.stop_all().await;
    }
}

/// ffmpeg names its input when it fails, and a presigned URL holds
/// credentials.
#[tokio::test(flavor = "current_thread")]
async fn subtitle_failures_on_s3_name_no_presigned_url() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new_s3(backend, Timeouts::default()).await;
        let p = env.user().await;
        let file_id = env.subtitled_movie_file(12).await;
        let file = env.playable(&p, file_id).await;
        let sid = env.hls.start(&p, &file, full(0)).await.unwrap().id;
        env.segment(&p, sid, 0).await;
        env.bucket.as_ref().unwrap().put(
            &format!("media/{file_id}/film.mkv"),
            b"not a video".to_vec(),
        );

        let uri = format!("/api/v1/hls/{sid}/subs_3.mks");
        let (res, logs) = crate::support::capture_logs(env.poll(&uri, &p, FILL_WAIT)).await;
        assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(logs.contains("image subtitle copy failed"), "{logs}");
        assert!(!logs.contains("X-Amz"), "{logs}");
        let marker = image_dir(&file).join("subs_3.mks.failed");
        let reason = std::fs::read_to_string(marker).unwrap();
        assert!(reason.contains("<input>"), "{reason}");
        assert!(!reason.contains("X-Amz"), "{reason}");

        let subtitles = Subtitles::from_state(&env.state);
        let (_, logs) = crate::support::capture_logs(subtitles.resync(&file, "2")).await;
        assert!(
            logs.contains("Subtitle re-sync could not read input"),
            "{logs}"
        );
        assert!(logs.contains("<input>"), "{logs}");
        assert!(!logs.contains("X-Amz"), "{logs}");
        env.hls.stop_all().await;
    }
}

/// A track whose extraction fails is a 415 with a fixed text, never a 404 or
/// ffmpeg's own words.
#[tokio::test]
async fn subtitle_extraction_failures_are_415() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Timeouts::default()).await;
        let p = env.user().await;
        // ffmpeg cannot map a listed track that the file does not hold.
        let file_id = env.movie_file_listing_subtitles(12, false).await;
        let file = env.playable(&p, file_id).await;
        let sid = env.hls.start(&p, &file, full(0)).await.unwrap().id;
        for name in ["subs_2.at_0.vtt", "subs_2.full.vtt"] {
            let res = env
                .poll(&format!("/api/v1/hls/{sid}/{name}"), &p, FILL_WAIT)
                .await;
            assert_eq!(
                res.status,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "{name}: {}",
                String::from_utf8_lossy(&res.body)
            );
            assert_eq!(
                res.json(),
                json!({"error": "Subtitle track could not be extracted"}),
                "{name}"
            );
        }
        env.hls.stop_all().await;
    }
}

/// Sets a directory's modification time (Windows opens a directory only
/// with backup semantics).
fn set_dir_modified(dir: &std::path::Path, time: SystemTime) {
    #[cfg(windows)]
    let handle = {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)
            .unwrap()
    };
    #[cfg(not(windows))]
    let handle = std::fs::File::open(dir).unwrap();
    handle.set_modified(time).unwrap();
}

#[tokio::test]
async fn a_users_oldest_sessions_end_over_the_limit() {
    if require_ffmpeg().is_none() {
        return;
    }
    let env = Env::new(backends()[0], Timeouts::default()).await;
    let (p, other) = (env.user().await, env.user().await);
    let first_file = env.movie_file().await;
    let file = env.playable(&p, first_file).await;
    let theirs = env.hls.start(&other, &file, full(0)).await.unwrap();
    let first = env.hls.start(&p, &file, full(0)).await.unwrap();
    let mut started = Vec::new();
    for _ in 0..MAX_USER_SESSIONS {
        let next = env.movie_file().await;
        let file = env.playable(&p, next).await;
        started.push(env.hls.start(&p, &file, full(0)).await.unwrap().id);
    }
    // One over: the least recently used is gone, the rest and the other
    // user's are not.
    assert!(env.hls.get(&p, first.id).is_none());
    assert!(started.iter().all(|id| env.hls.get(&p, *id).is_some()));
    assert!(env.hls.get(&other, theirs.id).is_some());
    env.hls.stop_all().await;
}
