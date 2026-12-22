//! Offline downloads: options, the transcode job manager (two at a time,
//! FIFO), the legacy REST routes, the GraphQL fields and boot handling of
//! interrupted jobs, on every backend. Tests with a stand-in ffmpeg script
//! hold jobs open without encoding; the one real transcode returns early
//! without ffmpeg (`MYDIA_REQUIRE_FFMPEG=1` makes that a failure).
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]
#![cfg_attr(
    not(unix),
    allow(
        unused,
        reason = "most tests drive a bash stand-in for ffmpeg and only run on Unix"
    )
)]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_graphql::{EmptySubscription, Request, Schema};
use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request as HttpRequest, StatusCode, header};
use chrono::Utc;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_graphql::{GqlCtx, Source, errors, sdl};
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_media::Tools;
use mydia_media::synth::{Synth, live_pids, require_ffmpeg, video};
use mydia_streaming::DownloadJobUpdated;
use mydia_streaming::StreamingFeature;
use mydia_streaming::downloads::manager::Slot;
use mydia_streaming::downloads::{self, TranscodeJobs};
use mydia_streaming::entities::transcode_jobs;
use mydia_streaming::graphql::StreamingMutation;
use sea_orm::EntityTrait as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";
/// The media token `Fake` accepts for downloads only.
const DOWNLOAD_TOKEN: &str = "dl-token";
/// A media token with the stream permission, refused on download routes.
const STREAM_TOKEN: &str = "st-token";

/// Signs users in by cookie `mydia_session=<user id>`; media tokens map to
/// `token_user`.
#[derive(Default)]
struct Fake {
    users: Mutex<HashMap<Uuid, Principal>>,
    token_user: Mutex<Option<Uuid>>,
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

    async fn calendar_feed(&self, _t: &str, _ip: IpAddr) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        token: &str,
        permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        let user = (*self.token_user.lock().unwrap()).ok_or(MediaAuthFailure::Invalid)?;
        let principal = self.users.lock().unwrap().get(&user).cloned();
        match (token, permission, principal) {
            (DOWNLOAD_TOKEN, MediaPermission::Download, Some(p)) => {
                Ok(p.with_device(Some(Uuid::new_v4())))
            }
            (DOWNLOAD_TOKEN | STREAM_TOKEN, _, Some(_)) => {
                Err(MediaAuthFailure::InsufficientPermissions)
            }
            _ => Err(MediaAuthFailure::Invalid),
        }
    }

    async fn stream_link(&self, user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(self.users.lock().unwrap().get(&user_id).cloned())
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

#[derive(async_graphql::MergedObject, Default)]
#[graphql(name = "RootQueryType")]
struct Query(Hello);

#[derive(Default)]
struct Hello;

#[async_graphql::Object]
impl Hello {
    async fn hello(&self) -> bool {
        true
    }
}

#[derive(async_graphql::MergedObject, Default)]
#[graphql(name = "RootMutationType")]
struct Mutation(StreamingMutation);

fn schema() -> Schema<Query, Mutation, EmptySubscription> {
    Schema::build(Query::default(), Mutation::default(), EmptySubscription)
        .disable_suggestions()
        .finish()
}

/// How the manager of a test runs ffmpeg.
#[derive(Clone, Copy, PartialEq)]
enum Encoder {
    /// The one on `PATH`.
    Real,
    /// A script that writes a partial output and sleeps, so a job stays
    /// running until it is killed.
    Sleeper,
}

struct Env {
    db: TestDb,
    state: AppState,
    router: Router,
    fake: Arc<Fake>,
    jobs: Arc<TranscodeJobs>,
    library: Uuid,
    dir: tempfile::TempDir,
    out: tempfile::TempDir,
}

impl Env {
    async fn new(backend: Backend, encoder: Encoder) -> Env {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(Utc::now()));
        let events = EventBus::new(64);
        let fake = Arc::new(Fake::default());
        let mut manager = TranscodeJobs::new(db.db().clone(), events.clone(), clock.clone())
            .with_output_dir(out.path().to_owned());
        if encoder == Encoder::Sleeper {
            let script = out.path().join("fake-ffmpeg");
            // The last argument is the output; `tail -f` of it blocks until
            // killed and carries the path, so the process can be found.
            std::fs::write(
                &script,
                "#!/usr/bin/env bash\nfor last; do :; done\necho partial > \"$last\"\nexec tail -f \"$last\"\n",
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            manager = manager.with_tools(Tools::new(script, PathBuf::from("ffprobe")));
        }
        let jobs = Arc::new(manager);
        let library = Uuid::new_v4();
        let mut services = ServicesBuilder::default();
        services.insert::<dyn Authenticator>(fake.clone()).unwrap();
        services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Roots(
                dir.path().to_str().unwrap().to_owned(),
            )))
            .unwrap();
        services.insert(jobs.clone()).unwrap();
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
            jobs,
            library,
            dir,
            out,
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

    /// A movie in `category` with one `resolution` file of `size` bytes;
    /// the file on disk is `bytes` of filler, or a synthesized 12 s clip
    /// when `real`. Returns (movie, file, source path).
    async fn movie(
        &self,
        category: &str,
        resolution: Option<&str>,
        size: Option<i64>,
        real: bool,
    ) -> (Uuid, Uuid, PathBuf) {
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let folder = self.dir.path().join(file.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        let source = if real {
            video(
                &folder,
                "film",
                &Synth {
                    seconds: 12,
                    width: 320,
                    height: 240,
                    ..Synth::default()
                },
            )
        } else {
            let path = folder.join("film.mkv");
            std::fs::write(&path, b"0123456789").unwrap();
            path
        };
        let relative = format!("{file}/{}", source.file_name().unwrap().to_str().unwrap());
        let metadata = json!({"container": "mkv", "duration": 12.0, "width": 320, "height": 240});
        let q = |v: Option<&str>| v.map_or_else(|| "NULL".to_owned(), |v| format!("'{v}'"));
        self.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film {movie}', '{category}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 resolution, size, codec, audio_codec, metadata, inserted_at, updated_at) \
                 VALUES ('{file}', '{movie}', '{}', '{relative}', {}, {}, 'H.264 (High)', \
                 'AAC', '{metadata}', '{TS}', '{TS}')",
                self.library,
                q(resolution),
                size.map_or_else(|| "NULL".to_owned(), |s| s.to_string()),
            ),
        ])
        .await;
        (movie, file, source)
    }

    async fn rows(&self) -> Vec<transcode_jobs::Model> {
        transcode_jobs::Entity::find()
            .all(self.db.db().conn())
            .await
            .unwrap()
    }

    async fn request(
        &self,
        method: Method,
        uri: &str,
        cookie: Option<&Principal>,
        extra: &[(&str, &str)],
        body: Option<Value>,
    ) -> Reply {
        let mut req = HttpRequest::builder()
            .method(method)
            .uri(uri)
            .header("x-mydia-csrf", "1");
        if let Some(p) = cookie {
            req = req.header("cookie", format!("mydia_session={}", p.user_id));
        }
        for (name, value) in extra {
            req = req.header(*name, *value);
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

    async fn get(&self, uri: &str, who: &Principal) -> Reply {
        self.request(Method::GET, uri, Some(who), &[], None).await
    }

    async fn prepare(&self, who: &Principal, movie: Uuid, resolution: &str) -> Reply {
        self.request(
            Method::POST,
            &format!("/api/v1/download/movie/{movie}/prepare"),
            Some(who),
            &[],
            Some(json!({ "resolution": resolution })),
        )
        .await
    }

    async fn status(&self, who: &Principal, job: &str) -> Value {
        let res = self
            .get(&format!("/api/v1/download/job/{job}/status"), who)
            .await;
        assert_eq!(
            res.status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&res.body)
        );
        res.json()
    }

    async fn wait_status(&self, who: &Principal, job: &str, want: &str) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_mins(1);
        loop {
            let status = self.status(who, job).await;
            if status["status"] == want {
                return status;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "job {job} never became {want}: {status}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn gql(&self, who: &Principal, query: &str) -> Value {
        let ctx = GqlCtx::new(
            self.state.clone(),
            Some(who.clone()),
            Source::Http {
                ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            },
            None,
        );
        let mut resp = schema().execute(Request::new(query).data(ctx)).await;
        errors::absinthe_compat(&mut resp);
        errors::to_json(&resp)
    }
}

async fn eventually(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + timeout;
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn id(reply: &Reply) -> String {
    reply.json()["job_id"].as_str().unwrap().to_owned()
}

// The stand-in ffmpeg is a bash script.
/// `DownloadService.get_media_file/3` takes the first file its listing
/// answers, not the best one, and an episode's by `media_files.episode_id`.
#[cfg(unix)]
#[tokio::test]
async fn a_download_offers_the_first_stored_file() {
    for backend in backends() {
        let env = Env::new(backend, Encoder::Sleeper).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, ..) = env.movie("movie", Some("480p"), Some(4_000), false).await;
        let (show, first, later, file) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let later_ts = "2030-01-01T00:00:00Z";
        env.sql(&[
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 resolution, size, metadata, inserted_at, updated_at) VALUES ('{}', '{movie}', \
                 '{}', 'zz-better.mkv', '2160p', 9000, '{{}}', '{later_ts}', '{later_ts}'), \
                 ('{}', '{movie}', '{}', '!smaller.mkv', '360p', 2000, '{{}}', '{later_ts}', \
                 '{later_ts}')",
                Uuid::new_v4(),
                env.library,
                Uuid::new_v4(),
                env.library
            ),
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{show}', 'tv_show', 'Harbour Nine', 'tv_show', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, \
                 inserted_at, updated_at) VALUES ('{first}', '{show}', 1, 1, '{TS}', '{TS}'), \
                 ('{later}', '{show}', 1, 2, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, size, \
                 metadata, inserted_at, updated_at) VALUES ('{file}', '{first}', '{}', \
                 'both.mkv', 7000, '{{}}', '{TS}', '{TS}')",
                env.library
            ),
            format!(
                "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, \
                 updated_at) VALUES ('{}', '{file}', '{first}', '{TS}', '{TS}'), \
                 ('{}', '{file}', '{later}', '{TS}', '{TS}')",
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
        ])
        .await;
        // A movie's files come by path on SQLite, as stored on Postgres.
        let of_movie = match backend {
            Backend::Sqlite => 2_000,
            Backend::Postgres => 4_000,
        };
        for (target, size) in [
            (format!("movie/{movie}"), Some(of_movie)),
            (format!("episode/{first}"), Some(7_000)),
            (format!("episode/{later}"), None),
        ] {
            let res = env
                .get(&format!("/api/v1/download/{target}/options"), &p)
                .await;
            if let Some(size) = size {
                assert_eq!(res.status, StatusCode::OK, "{backend:?} {target}");
                assert_eq!(res.json()["options"][0]["estimated_size"], size);
            } else {
                assert_eq!(res.status, StatusCode::NOT_FOUND, "{backend:?}");
                assert_eq!(
                    res.json(),
                    json!({"error": "No media file available for download"})
                );
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn options_skip_resolutions_above_source_and_estimate_size() {
    for backend in backends() {
        let env = Env::new(backend, Encoder::Sleeper).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, ..) = env
            .movie("movie", Some("720p"), Some(1_000_000), false)
            .await;
        let res = env
            .get(&format!("/api/v1/download/movie/{movie}/options"), &p)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        let options = res.json();
        let options = options["options"].as_array().unwrap();
        let names: Vec<_> = options
            .iter()
            .map(|o| o["resolution"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["original", "720p", "480p"]);
        assert_eq!(options[0]["label"], "Original");
        assert_eq!(options[0]["estimated_size"], 1_000_000);
        assert_eq!(options[1]["label"], "720p (HD)");
        assert_eq!(options[1]["estimated_size"], 1_000_000);
        // 1_000_000 * (480 / 720)^2
        assert_eq!(options[2]["label"], "480p (SD)");
        assert_eq!(options[2]["estimated_size"], 444_444);
        assert_eq!(
            options[2],
            json!({
                "resolution": "480p", "label": "480p (SD)", "estimated_size": 444_444,
                "transcode_status": null, "transcode_progress": null, "actual_size": null
            })
        );

        // An unknown resolution counts as 1080; no size estimates 0.
        let (other, ..) = env.movie("movie", None, None, false).await;
        let res = env
            .get(&format!("/api/v1/download/movie/{other}/options"), &p)
            .await;
        let options = res.json();
        let names: Vec<_> = options["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["resolution"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["original", "1080p", "720p", "480p"]);
        assert_eq!(options["options"][1]["estimated_size"], 0);

        // An existing job's state shows on its option.
        let job = id(&env.prepare(&p, movie, "original").await);
        let res = env
            .get(&format!("/api/v1/download/movie/{movie}/options"), &p)
            .await;
        assert_eq!(res.json()["options"][0]["transcode_status"], "ready");
        assert_eq!(res.json()["options"][0]["transcode_progress"], 1.0);
        assert_eq!(res.json()["options"][0]["actual_size"], 1_000_000);
        assert!(!job.is_empty());

        // The pure function agrees.
        let file = mydia_library::Library::from_state(&env.state)
            .playable_file(&p, mydia_library::FileRef::Movie(movie))
            .await
            .unwrap();
        let pure = downloads::options(&file);
        assert_eq!(pure.len(), 3);
        assert_eq!(pure[2].estimated_size, 444_444);
        assert_eq!(pure[2].transcode_status, None);

        // Errors.
        let res = env
            .get("/api/v1/download/movie/not-a-uuid/options", &p)
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.json(), json!({"error": "Media not found"}));
        let res = env
            .get(&format!("/api/v1/download/book/{movie}/options"), &p)
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
    }
}

// The stand-in ffmpeg is a bash script.
#[cfg(unix)]
#[tokio::test]
async fn prepare_original_is_ready_immediately() {
    for backend in backends() {
        let env = Env::new(backend, Encoder::Sleeper).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, _, source) = env.movie("movie", Some("720p"), Some(10), false).await;
        let res = env.prepare(&p, movie, "original").await;
        assert_eq!(res.status, StatusCode::OK);
        let job = id(&res);
        assert_eq!(res.json()["status"], "ready");
        assert_eq!(res.json()["progress"], 1.0);
        // No process, no queue slot.
        assert_eq!(env.jobs.slot(job.parse().unwrap()), None);

        let status = env.status(&p, &job).await;
        assert_eq!(
            status,
            json!({"job_id": job, "status": "ready", "progress": 1.0, "error": null, "file_size": 10})
        );

        // The file route serves the source itself, ranged.
        let res = env
            .get(&format!("/api/v1/download/job/{job}/file"), &p)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, b"0123456789");
        assert_eq!(
            res.header("content-type"),
            Some("video/x-matroska; charset=utf-8")
        );
        assert_eq!(res.header("accept-ranges"), Some("bytes"));
        let res = env
            .request(
                Method::GET,
                &format!("/api/v1/download/job/{job}/file"),
                Some(&p),
                &[("range", "bytes=2-4")],
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.body, b"234");
        assert_eq!(res.header("content-range"), Some("bytes 2-4/10"));
        // A range past the end is the whole file here, not a 416.
        let res = env
            .request(
                Method::GET,
                &format!("/api/v1/download/job/{job}/file"),
                Some(&p),
                &[("range", "bytes=50-")],
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, b"0123456789");

        // Preparing again returns the same job.
        assert_eq!(id(&env.prepare(&p, movie, "original").await), job);
        assert_eq!(env.rows().await.len(), 1);

        // Cancelling removes the row and never the source.
        let res = env
            .request(
                Method::DELETE,
                &format!("/api/v1/download/job/{job}"),
                Some(&p),
                &[],
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.json(), json!({"status": "cancelled"}));
        assert!(env.rows().await.is_empty());
        assert_eq!(std::fs::read(&source).unwrap(), b"0123456789");
        let res = env
            .get(&format!("/api/v1/download/job/{job}/status"), &p)
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.json(), json!({"error": "Job not found"}));
    }
}

// The stand-in ffmpeg is a bash script.
#[cfg(unix)]
#[tokio::test]
async fn prepare_validates_resolution_and_defaults_to_720p() {
    for backend in backends() {
        let env = Env::new(backend, Encoder::Sleeper).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, ..) = env.movie("movie", Some("1080p"), Some(10), false).await;
        let res = env.prepare(&p, movie, "4k").await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            res.json(),
            json!({"error": "Invalid resolution. Must be one of: original, 1080p, 720p, 480p"})
        );
        assert!(env.rows().await.is_empty());
        // No body: 720p.
        let res = env
            .request(
                Method::POST,
                &format!("/api/v1/download/movie/{movie}/prepare"),
                Some(&p),
                &[],
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        let rows = env.rows().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].resolution, "720p");
        assert_eq!(rows[0].r#type, "download");
        assert_eq!(rows[0].user_id, None);
        env.jobs.stop_all().await;
    }
}

#[tokio::test]
async fn prepare_480p_transcodes_and_serves_file() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend, Encoder::Real).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, _, source) = env.movie("movie", Some("720p"), Some(1_000), true).await;
        let mut updates = env.state.events.subscribe::<DownloadJobUpdated>();
        let res = env.prepare(&p, movie, "480p").await;
        assert_eq!(res.status, StatusCode::OK);
        let job = id(&res);
        assert!(["pending", "transcoding"].contains(&res.json()["status"].as_str().unwrap()));
        let status = env.wait_status(&p, &job, "ready").await;
        assert_eq!(status["progress"], 1.0);
        let output = env.out.path().join(format!("{job}.mp4"));
        let size = i64::try_from(std::fs::metadata(&output).unwrap().len()).unwrap();
        assert!(size > 0);
        assert_eq!(status["file_size"], size);
        assert_eq!(updates.try_recv().unwrap().id.to_string(), job);

        let res = env
            .get(&format!("/api/v1/download/job/{job}/file"), &p)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.header("content-type"), Some("video/mp4; charset=utf-8"));
        assert_eq!(res.body.len(), usize::try_from(size).unwrap());
        // Fragmented MP4: it starts with the file type box.
        assert_eq!(&res.body[4..8], b"ftyp");
        let res = env
            .request(
                Method::GET,
                &format!("/api/v1/download/job/{job}/file"),
                Some(&p),
                &[("range", "bytes=0-99")],
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.body.len(), 100);
        assert_eq!(
            res.header("content-range"),
            Some(format!("bytes 0-99/{size}").as_str())
        );
        // last_accessed_at is touched.
        assert!(env.rows().await[0].last_accessed_at.is_some());

        // The same job is shared by (file, resolution).
        assert_eq!(id(&env.prepare(&p, movie, "480p").await), job);
        // Cancel deletes the output, never the source.
        let res = env
            .request(
                Method::DELETE,
                &format!("/api/v1/download/job/{job}"),
                Some(&p),
                &[],
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert!(!output.exists());
        assert!(source.exists());
        assert!(env.rows().await.is_empty());
    }
}

// The stand-in ffmpeg is a bash script.
#[cfg(unix)]
#[tokio::test]
async fn third_job_queues_until_slot_free() {
    for backend in backends() {
        let env = Env::new(backend, Encoder::Sleeper).await;
        let p = env.user(Restrictions::default()).await;
        let mut jobs = Vec::new();
        for _ in 0..3 {
            let (movie, ..) = env.movie("movie", Some("720p"), Some(10), false).await;
            let res = env.prepare(&p, movie, "480p").await;
            assert_eq!(res.status, StatusCode::OK);
            jobs.push(id(&res));
        }
        let ids: Vec<Uuid> = jobs.iter().map(|j| j.parse().unwrap()).collect();
        env.wait_status(&p, &jobs[0], "transcoding").await;
        env.wait_status(&p, &jobs[1], "transcoding").await;
        assert_eq!(env.jobs.slot(ids[0]), Some(Slot::Running));
        assert_eq!(env.jobs.slot(ids[1]), Some(Slot::Running));
        assert_eq!(env.jobs.slot(ids[2]), Some(Slot::Queued));
        assert_eq!(env.status(&p, &jobs[2]).await["status"], "pending");
        // Only two ffmpeg processes exist.
        let needle = env.out.path().display().to_string();
        eventually("two processes", Duration::from_secs(10), || {
            live_pids(&needle).len() == 2
        })
        .await;

        // The file route says "not yet" for pending and transcoding.
        let res = env
            .get(&format!("/api/v1/download/job/{}/file", jobs[2]), &p)
            .await;
        assert_eq!(res.status, StatusCode::ACCEPTED);
        assert_eq!(
            res.json(),
            json!({"error": "Transcode not started yet", "status": "pending"})
        );
        let res = env
            .get(&format!("/api/v1/download/job/{}/file", jobs[0]), &p)
            .await;
        assert_eq!(res.status, StatusCode::ACCEPTED);
        assert_eq!(
            res.json(),
            json!({"error": "Transcode in progress, file not yet available", "status": "transcoding"})
        );

        // Cancelling one running job frees its slot for the oldest queued.
        let res = env
            .request(
                Method::DELETE,
                &format!("/api/v1/download/job/{}", jobs[0]),
                Some(&p),
                &[],
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        env.wait_status(&p, &jobs[2], "transcoding").await;
        assert_eq!(env.jobs.slot(ids[2]), Some(Slot::Running));
        assert_eq!(env.jobs.slot(ids[0]), None);
        eventually("two processes again", Duration::from_secs(10), || {
            live_pids(&needle).len() == 2
        })
        .await;

        env.jobs.stop_all().await;
        eventually("no processes", Duration::from_secs(10), || {
            live_pids(&needle).is_empty()
        })
        .await;
        // Shutdown removed the partial outputs; boot marks the rows failed.
        assert_eq!(
            std::fs::read_dir(env.out.path())
                .unwrap()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "mp4"))
                .count(),
            0
        );
    }
}

// The stand-in ffmpeg is a bash script.
#[cfg(unix)]
#[tokio::test]
async fn cancel_kills_transcode_and_deletes_output() {
    for backend in backends() {
        let env = Env::new(backend, Encoder::Sleeper).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, _, source) = env.movie("movie", Some("720p"), Some(10), false).await;
        let job = id(&env.prepare(&p, movie, "480p").await);
        let output = env.out.path().join(format!("{job}.mp4"));
        let needle = output.display().to_string();
        eventually(
            "ffmpeg running with partial output",
            Duration::from_secs(10),
            || output.exists() && live_pids(&needle).len() == 1,
        )
        .await;
        env.wait_status(&p, &job, "transcoding").await;

        let res = env
            .request(
                Method::DELETE,
                &format!("/api/v1/download/job/{job}"),
                Some(&p),
                &[],
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        // Gone by the time the request returns: the process, the output,
        // the row and the slot; the source is untouched.
        assert!(live_pids(&needle).is_empty(), "ffmpeg outlived the cancel");
        assert!(!output.exists());
        assert!(env.rows().await.is_empty());
        assert_eq!(env.jobs.slot(job.parse().unwrap()), None);
        assert_eq!(std::fs::read(&source).unwrap(), b"0123456789");

        // A queued job cancels without ever starting.
        let mut queued = Vec::new();
        for _ in 0..3 {
            let (movie, ..) = env.movie("movie", Some("720p"), Some(10), false).await;
            queued.push(id(&env.prepare(&p, movie, "480p").await));
        }
        let third: Uuid = queued[2].parse().unwrap();
        assert_eq!(env.jobs.slot(third), Some(Slot::Queued));
        env.request(
            Method::DELETE,
            &format!("/api/v1/download/job/{}", queued[2]),
            Some(&p),
            &[],
            None,
        )
        .await;
        assert_eq!(env.jobs.slot(third), None);
        assert!(!env.out.path().join(format!("{}.mp4", queued[2])).exists());
        env.jobs.stop_all().await;
        eventually("no processes", Duration::from_secs(10), || {
            live_pids(&env.out.path().display().to_string()).is_empty()
        })
        .await;
    }
}

// The stand-in ffmpeg is a bash script.
#[cfg(unix)]
#[tokio::test]
async fn interrupted_jobs_marked_failed_on_boot() {
    for backend in backends() {
        let env = Env::new(backend, Encoder::Sleeper).await;
        let p = env.user(Restrictions::default()).await;
        let (_, file, _) = env.movie("movie", Some("720p"), Some(10), false).await;
        let (pending, transcoding, ready, other_type) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let row = |id: Uuid, resolution: &str, status: &str, kind: &str| {
            format!(
                "INSERT INTO transcode_jobs (id, media_file_id, resolution, status, type, \
                 inserted_at, updated_at) VALUES ('{id}', '{file}', '{resolution}', '{status}', \
                 '{kind}', '{TS}', '{TS}')"
            )
        };
        env.sql(&[
            row(pending, "480p", "pending", "download"),
            row(transcoding, "720p", "transcoding", "download"),
            row(ready, "1080p", "ready", "download"),
            row(other_type, "original", "transcoding", "stream"),
        ])
        .await;
        let partial = env.out.path().join(format!("{transcoding}.mp4"));
        std::fs::write(&partial, b"partial").unwrap();

        env.jobs.boot().await;

        for job in [pending, transcoding] {
            let status = env.status(&p, &job.to_string()).await;
            assert_eq!(status["status"], "failed", "{job}");
            assert_eq!(status["error"], "interrupted by restart");
        }
        assert_eq!(env.status(&p, &ready.to_string()).await["status"], "ready");
        // Not a download job: left to the HLS boot cleanup.
        let rows = env.rows().await;
        let stream = rows.iter().find(|r| r.id.0 == other_type).unwrap();
        assert_eq!(stream.status, "transcoding");
        assert!(!partial.exists());
        // Nothing runs again by itself.
        assert_eq!(env.jobs.slot(pending), None);

        let res = env
            .get(&format!("/api/v1/download/job/{pending}/file"), &p)
            .await;
        assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            res.json(),
            json!({"error": "Transcode failed: interrupted by restart"})
        );
    }
}

// The stand-in ffmpeg is a bash script.
#[cfg(unix)]
#[tokio::test]
async fn media_token_download_permission_on_file_route() {
    for backend in backends() {
        let env = Env::new(backend, Encoder::Sleeper).await;
        let p = env.user(Restrictions::default()).await;
        *env.fake.token_user.lock().unwrap() = Some(p.user_id);
        let (movie, ..) = env.movie("movie", Some("720p"), Some(10), false).await;
        let job = id(&env.prepare(&p, movie, "original").await);
        let file = format!("/api/v1/download/job/{job}/file");
        let anonymous = |uri: String, method: Method| {
            let env = &env;
            async move { env.request(method, &uri, None, &[], None).await }
        };

        // The download token opens the file route, by query and by bearer.
        let res = anonymous(format!("{file}?token={DOWNLOAD_TOKEN}"), Method::GET).await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, b"0123456789");
        let res = env
            .request(
                Method::GET,
                &file,
                None,
                &[("authorization", &format!("Bearer {DOWNLOAD_TOKEN}"))],
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        // A token with another permission is refused there...
        let res = anonymous(format!("{file}?token={STREAM_TOKEN}"), Method::GET).await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        // ...no token is a 401...
        let res = anonymous(file.clone(), Method::GET).await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        // ...and no media token opens the management routes.
        for (uri, method) in [
            (format!("/api/v1/download/job/{job}/status"), Method::GET),
            (format!("/api/v1/download/job/{job}"), Method::DELETE),
            (
                format!("/api/v1/download/movie/{movie}/options"),
                Method::GET,
            ),
            (
                format!("/api/v1/download/movie/{movie}/prepare"),
                Method::POST,
            ),
        ] {
            let res = anonymous(format!("{uri}?token={DOWNLOAD_TOKEN}"), method.clone()).await;
            assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{method} {uri}");
        }
        assert_eq!(env.rows().await.len(), 1);
    }
}

// The stand-in ffmpeg is a bash script.
#[cfg(unix)]
#[tokio::test]
async fn restricted_user_cannot_prepare_hidden_item() {
    for backend in backends() {
        let env = Env::new(backend, Encoder::Sleeper).await;
        let owner = env.user(Restrictions::default()).await;
        let limited = env
            .user(Restrictions::new(Some(vec!["anime".to_owned()]), None))
            .await;
        *env.fake.token_user.lock().unwrap() = Some(limited.user_id);
        let (hidden, ..) = env.movie("movie", Some("720p"), Some(10), false).await;
        let (visible, ..) = env.movie("anime", Some("720p"), Some(10), false).await;

        // Options and prepare of the hidden item are the 404 of a missing one.
        let res = env
            .get(
                &format!("/api/v1/download/movie/{hidden}/options"),
                &limited,
            )
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.json(), json!({"error": "Media not found"}));
        let res = env.prepare(&limited, hidden, "original").await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert!(env.rows().await.is_empty());
        let res = env
            .gql(
                &limited,
                &format!(r#"mutation {{ prepareDownload(contentType: "movie", id: "{hidden}") {{ jobId }} }}"#),
            )
            .await;
        assert_eq!(res["errors"][0]["message"], "Media not found");
        assert!(env.rows().await.is_empty());
        // The visible one works.
        assert_eq!(
            env.prepare(&limited, visible, "original").await.status,
            StatusCode::OK
        );

        // A job another user made for a hidden file is not found, however
        // it is reached.
        let job = id(&env.prepare(&owner, hidden, "original").await);
        for (uri, method) in [
            (format!("/api/v1/download/job/{job}/status"), Method::GET),
            (format!("/api/v1/download/job/{job}"), Method::DELETE),
            (format!("/api/v1/download/job/{job}/file"), Method::GET),
        ] {
            let res = env
                .request(method.clone(), &uri, Some(&limited), &[], None)
                .await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{method} {uri}");
            assert_eq!(res.json(), json!({"error": "Job not found"}));
        }
        // Also with the media token of the restricted user.
        let res = env
            .request(
                Method::GET,
                &format!("/api/v1/download/job/{job}/file?token={DOWNLOAD_TOKEN}"),
                None,
                &[],
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        let res = env
            .gql(
                &limited,
                &format!(r#"mutation {{ downloadJobStatus(jobId: "{job}") {{ status }} }}"#),
            )
            .await;
        assert_eq!(res["errors"][0]["message"], "Job not found");
        let res = env
            .gql(
                &limited,
                &format!(r#"mutation {{ cancelDownloadJob(jobId: "{job}") {{ success }} }}"#),
            )
            .await;
        assert_eq!(res["errors"][0]["message"], "Job not found");
        // The owner's job is intact.
        assert_eq!(env.status(&owner, &job).await["status"], "ready");
    }
}

// The stand-in ffmpeg is a bash script.
#[cfg(unix)]
#[tokio::test]
async fn graphql_download_fields() {
    for backend in backends() {
        let env = Env::new(backend, Encoder::Sleeper).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, ..) = env
            .movie("movie", Some("720p"), Some(1_000_000), false)
            .await;
        let res = env
            .gql(
                &p,
                &format!(
                    r#"mutation {{ downloadOptions(contentType: "movie", id: "{movie}") {{
                        resolution label estimatedSize transcodeStatus transcodeProgress actualSize }} }}"#
                ),
            )
            .await;
        assert_eq!(res["errors"], Value::Null, "{res}");
        assert_eq!(
            res["data"]["downloadOptions"][2],
            json!({"resolution": "480p", "label": "480p (SD)", "estimatedSize": 444_444,
                   "transcodeStatus": null, "transcodeProgress": null, "actualSize": null})
        );
        // The resolution defaults to 720p; a job starts pending/transcoding.
        let res = env
            .gql(
                &p,
                &format!(
                    r#"mutation {{ prepareDownload(contentType: "movie", id: "{movie}") {{
                        jobId status progress fileSize }} }}"#
                ),
            )
            .await;
        let prepared = &res["data"]["prepareDownload"];
        let job = prepared["jobId"].as_str().unwrap().to_owned();
        assert!(["pending", "transcoding"].contains(&prepared["status"].as_str().unwrap()));
        assert_eq!(env.rows().await[0].resolution, "720p");
        let res = env
            .gql(
                &p,
                &format!(
                    r#"mutation {{ downloadJobStatus(jobId: "{job}") {{ jobId status progress error fileSize }} }}"#
                ),
            )
            .await;
        assert_eq!(res["data"]["downloadJobStatus"]["jobId"], job);
        assert_eq!(res["data"]["downloadJobStatus"]["error"], Value::Null);
        let res = env
            .gql(
                &p,
                &format!(r#"mutation {{ cancelDownloadJob(jobId: "{job}") {{ success }} }}"#),
            )
            .await;
        assert_eq!(res["data"]["cancelDownloadJob"], json!({"success": true}));
        assert!(env.rows().await.is_empty());
        let res = env
            .gql(
                &p,
                &format!(r#"mutation {{ downloadJobStatus(jobId: "{job}") {{ status }} }}"#),
            )
            .await;
        assert_eq!(res["errors"][0]["message"], "Job not found");
        let res = env
            .gql(
                &p,
                &format!(
                    r#"mutation {{ prepareDownload(contentType: "movie", id: "{movie}", resolution: "9p") {{ jobId }} }}"#
                ),
            )
            .await;
        assert_eq!(
            res["errors"][0]["message"],
            "Invalid resolution. Must be one of: original, 1080p, 720p, 480p"
        );
        env.jobs.stop_all().await;
    }
}

#[test]
fn sdl_matches_elixir_for_download_types() {
    let snapshot = include_str!("../../../../parity/graphql/schema.graphql");
    let ours = sdl::canonicalize(&schema().sdl()).unwrap();
    let theirs = sdl::canonicalize(snapshot).unwrap();
    let names = [
        "downloadOptions",
        "prepareDownload",
        "downloadJobStatus",
        "cancelDownloadJob",
        "DownloadOption",
        "PrepareDownloadResult",
        "DownloadJobStatus",
        "CancelDownloadResult",
    ];
    for name in names {
        assert!(
            !sdl::definitions(&ours, &[name]).is_empty(),
            "{name} is not defined"
        );
    }
    assert_eq!(
        sdl::definitions(&ours, &names),
        sdl::definitions(&theirs, &names)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_chosen_file_is_transcoded_ahead_and_listed_with_its_item() {
    for backend in backends() {
        let env = Env::new(backend, Encoder::Sleeper).await;
        let user = env.user(Restrictions::default()).await;
        let kept_out = env
            .user(Restrictions::new(
                Some(vec!["anime_movie".to_owned()]),
                None,
            ))
            .await;
        let (movie, file, _) = env.movie("movie", Some("1080p"), Some(10), false).await;
        let list = format!("/api/v1/streaming/items/{movie}/transcodes");
        let start = async |who: &Principal, resolution: &str| {
            env.request(
                Method::POST,
                &format!("/api/v1/streaming/files/{file}/transcodes"),
                Some(who),
                &[],
                Some(json!({ "resolution": resolution })),
            )
            .await
        };
        assert_eq!(
            env.get(&list, &user).await.json(),
            json!({"transcodes": []})
        );

        let started = start(&user, "720p").await;
        assert_eq!(started.status, StatusCode::OK);
        let started = started.json();
        assert_eq!(started["media_file_id"], json!(file));
        let job = started["job_id"].as_str().unwrap().to_owned();
        env.wait_status(&user, &job, "transcoding").await;
        // The same shared job as an offline download of the title.
        assert_eq!(
            env.prepare(&user, movie, "720p").await.json()["job_id"],
            json!(job)
        );
        // The source itself is not a transcode.
        env.prepare(&user, movie, "original").await;
        let listed = env.get(&list, &user).await.json();
        assert_eq!(listed["transcodes"].as_array().unwrap().len(), 1);
        assert_eq!(listed["transcodes"][0]["resolution"], "720p");
        assert_eq!(listed["transcodes"][0]["status"], "transcoding");

        assert_eq!(
            start(&user, "original").await.status,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(start(&kept_out, "480p").await.status, StatusCode::NOT_FOUND);
        assert_eq!(
            env.get(&list, &kept_out).await.status,
            StatusCode::NOT_FOUND
        );

        let path = format!("/api/v1/download/job/{job}");
        env.request(Method::DELETE, &path, Some(&user), &[], None)
            .await;
        assert_eq!(
            env.get(&list, &user).await.json(),
            json!({"transcodes": []})
        );
    }
}
