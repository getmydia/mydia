//! `Mydia.Jobs.ThumbnailGeneration` on every backend, run through the jobs
//! engine (manual mode) with the worker `StreamingFeature` registers. The
//! generation tests need a real ffmpeg (`MYDIA_REQUIRE_FFMPEG=1` makes its
//! absence a failure); selection and retries run without.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, TimeDelta, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::{Clock as _, FixedClock};
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::{Audience, Envelope, Event as _, EventBus};
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_jobs::{Engine, JobState, Jobs, NewJob};
use mydia_library::entities::media_files;
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::test_support::FakeS3;
use mydia_library::{GeneratedMediaBase, Library};
use mydia_media::synth::{Synth, require_ffmpeg, video};
use mydia_media::{Tools, probe};
use mydia_streaming::StreamingFeature;
use mydia_streaming::thumbnail_generation::{
    Extras, THUMBNAIL_GENERATION, ThumbnailGenerationCancelled, ThumbnailGenerationCompleted,
    ThumbnailGenerationProgress, ThumbnailGenerationStarted, cancel_all, enqueue_batch,
    enqueue_file, enqueue_library, enqueue_missing,
};
use sea_orm::EntityTrait as _;
use serde_json::json;
use tower::ServiceExt as _;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

/// Every request is the one admin.
struct Admin(Principal);

#[async_trait]
impl Authenticator for Admin {
    async fn authenticate(&self, _c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        Ok(Some(self.0.clone()))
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

/// Stored libraries: id, root and type.
struct Libraries(Vec<(Uuid, String, &'static str)>);

fn data(id: Uuid, path: &str, kind: &str) -> LibraryPathData {
    LibraryPathData {
        id: id.to_string(),
        path: path.to_owned(),
        r#type: kind.to_owned(),
        monitored: true,
        scan_interval: None,
        last_scan_at: None,
        auto_organize: false,
        auto_import: false,
        write_nfo: false,
        auto_rename: false,
        tv_metadata_source: None,
    }
}

#[async_trait]
impl LibraryPathDirectory for Libraries {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self.0.iter().map(|(i, p, t)| data(*i, p, t)).collect())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self
            .0
            .iter()
            .find(|(i, _, _)| i.to_string() == id)
            .map(|(i, p, t)| data(*i, p, t)))
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(self
            .0
            .iter()
            .filter(|(i, _, _)| ids.contains(i))
            .map(|(i, p, _)| (*i, p.clone()))
            .collect())
    }
}

struct Env {
    db: TestDb,
    state: AppState,
    router: Router,
    jobs: Jobs,
    engine: Engine,
    clock: Arc<FixedClock>,
    movies: Uuid,
    series: Uuid,
    dir: tempfile::TempDir,
    generated: tempfile::TempDir,
    s3: Option<Uuid>,
    bucket: Option<FakeS3>,
}

impl Env {
    async fn new(backend: Backend) -> Env {
        Env::build(backend, false).await
    }

    async fn new_s3(backend: Backend) -> Env {
        Env::build(backend, true).await
    }

    async fn build(backend: Backend, s3: bool) -> Env {
        let db = TestDb::migrated(backend).await;
        let (dir, generated) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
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
        let now = DateTime::parse_from_rfc3339("2026-12-16T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let clock = Arc::new(FixedClock::new(now));
        let events = EventBus::new(64);
        let (movies, series) = (Uuid::new_v4(), Uuid::new_v4());
        let s3_library = s3.then(Uuid::new_v4);
        let root = dir.path().to_str().unwrap().to_owned();
        let series_root = format!("{root}/series");
        let mut libraries = vec![
            (movies, root.clone(), "movies"),
            (series, series_root.clone(), "series"),
        ];
        if let Some(id) = s3_library {
            libraries.push((id, "s3://bucket/media".to_owned(), "movies"));
        }
        let admin = Principal::new(
            Uuid::new_v4(),
            Role::Admin,
            Restrictions::default(),
            None,
            AuthMethod::Session,
        );
        let mut services = ServicesBuilder::default();
        services
            .insert::<dyn Authenticator>(Arc::new(Admin(admin)))
            .unwrap();
        services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Libraries(libraries.clone())))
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
            clock: clock.clone(),
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        let router = Router::new()
            .merge(StreamingFeature.legacy_routes())
            .with_state(state.clone());
        let jobs = Jobs::new(db.db().clone(), clock.clone());
        let engine = Engine::builder(jobs.clone())
            .workers(StreamingFeature.workers(&state))
            .node("test-node")
            .manual()
            .build()
            .unwrap();
        let env = Env {
            db,
            state,
            router,
            jobs,
            engine,
            clock,
            movies,
            series,
            dir,
            generated,
            s3: s3_library,
            bucket,
        };
        let mut sql = Vec::new();
        for (id, path, kind) in &libraries {
            sql.push(format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{id}', '{path}', '{kind}', '{TS}', '{TS}')"
            ));
        }
        env.sql(&sql).await;
        env
    }

    async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    fn library(&self) -> Library {
        Library::from_state(&self.state)
    }

    /// A movie file row in `library` (no media on disk), with an optional
    /// cover checksum and extra kind.
    async fn file(&self, library: Uuid, cover: Option<&str>, extra: Option<&str>) -> Uuid {
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let sql = |v: Option<&str>| v.map_or_else(|| "NULL".to_owned(), |s| format!("'{s}'"));
        self.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', 'movie', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 cover_blob, extra_kind, inserted_at, updated_at) VALUES ('{file}', '{movie}', \
                 '{library}', '{file}/film.mkv', {}, {}, '{TS}', '{TS}')",
                sql(cover),
                sql(extra)
            ),
        ])
        .await;
        file
    }

    /// A movie file with a synthesized 12 s 320x240 mkv on disk.
    async fn movie_file(&self) -> Uuid {
        let file = self.file(self.movies, None, None).await;
        let folder = self.dir.path().join(file.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        video(
            &folder,
            "film",
            &Synth {
                seconds: 12,
                width: 320,
                height: 240,
                ..Synth::default()
            },
        );
        file
    }

    async fn row(&self, id: Uuid) -> media_files::Model {
        media_files::Entity::find_by_id(mydia_db::types::DbUuid(id))
            .one(self.db.db().conn())
            .await
            .unwrap()
            .unwrap()
    }

    fn generated(&self, dir: &str, checksum: &str, ext: &str) -> PathBuf {
        self.generated
            .path()
            .join(dir)
            .join(&checksum[0..2])
            .join(&checksum[2..4])
            .join(format!("{checksum}.{ext}"))
    }

    async fn get(&self, path: &str) -> (StatusCode, Vec<u8>) {
        let res = self
            .router
            .clone()
            .oneshot(
                Request::get(path)
                    .header("authorization", "Bearer x")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let body = http_body_util::BodyExt::collect(res.into_body())
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, body)
    }
}

async fn dimensions(tools: &Tools, path: &Path) -> (Option<i64>, Option<i64>) {
    let p = probe(tools, path, Duration::from_secs(30)).await.unwrap();
    (p.width, p.height)
}

#[tokio::test]
async fn generates_cover_sprites_and_preview_served_by_the_thumbnail_routes() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = Env::new(backend).await;
        let file = env.movie_file().await;
        let extras = Extras {
            sprites: true,
            previews: true,
        };
        let job = enqueue_file(&env.jobs, file, extras).await.unwrap().job;
        assert_eq!(job.worker, "Mydia.Jobs.ThumbnailGeneration");
        assert_eq!(job.queue, "media");
        assert_eq!(job.max_attempts, 5);
        assert_eq!(job.priority, 2);
        assert_eq!(
            job.args,
            json!({"mode": "single", "media_file_id": file.to_string(),
                   "include_sprites": true, "include_previews": true})
        );
        assert_eq!(
            env.engine.drain("media").await.unwrap(),
            [(job.id, JobState::Completed)]
        );

        let row = env.row(file).await;
        let cover = row.cover_blob.clone().unwrap();
        let sprite = row.sprite_blob.clone().unwrap();
        let vtt = row.vtt_blob.clone().unwrap();
        let preview = row.preview_blob.clone().unwrap();
        assert_eq!(row.generated_at.unwrap().get(), env.clock_now());
        assert_eq!(row.updated_at.get(), env.clock_now());
        for checksum in [&cover, &sprite, &vtt, &preview] {
            assert_eq!(checksum.len(), 32);
            assert!(checksum.bytes().all(|b| b.is_ascii_hexdigit()));
        }

        // The cover: 480 px wide, aspect kept.
        let cover_path = env.generated("covers", &cover, "jpg");
        assert_eq!(
            dimensions(&tools, &cover_path).await,
            (Some(480), Some(360))
        );
        // The sprite sheet: 81 frames of 160x90 in 9 columns.
        let sprite_path = env.generated("sprites", &sprite, "jpg");
        assert_eq!(
            dimensions(&tools, &sprite_path).await,
            (Some(1440), Some(810))
        );
        // The preview: 640 px wide, five 2 s segments (12 s minus 5 % at
        // each end leaves 10.8 s).
        let preview_path = env.generated("previews", &preview, "mp4");
        let p = probe(&tools, &preview_path, Duration::from_secs(30))
            .await
            .unwrap();
        assert_eq!(p.width, Some(640));
        let seconds = p.duration_seconds.unwrap();
        assert!((9.0..=11.0).contains(&seconds), "preview lasts {seconds}");

        // The cue file, as the route serves it.
        let (status, body) = env
            .get(&format!("/api/v1/media/{file}/thumbnails.vtt"))
            .await;
        assert_eq!(status, StatusCode::OK);
        let text = String::from_utf8(body).unwrap();
        assert_eq!(
            text,
            std::fs::read_to_string(env.generated("vtt", &vtt, "vtt")).unwrap()
        );
        // 81 frames from 2 % of the duration on, one interval apart.
        assert!(text.starts_with("WEBVTT\n\n00:00:00.2"), "{text}");
        assert!(text.contains(" --> 00:00:00.3"), "{text}");
        assert!(text.contains(&format!("\n{sprite}.jpg#xywh=0,0,160,90\n\n")));
        assert_eq!(text.matches(" --> ").count(), 81);
        assert!(text.ends_with(&format!("{sprite}.jpg#xywh=1280,720,160,90\n")));
        let (status, body) = env
            .get(&format!("/api/v1/media/{file}/thumbnails.jpg"))
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, std::fs::read(&sprite_path).unwrap());
    }
}

impl Env {
    fn clock_now(&self) -> DateTime<Utc> {
        self.clock.now()
    }
}

#[tokio::test]
async fn cover_only_by_default_and_batches_go_on_past_a_failure() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend).await;
        let good = env.movie_file().await;
        let missing = env.file(env.movies, None, None).await;
        let job = enqueue_batch(
            &env.jobs,
            &[missing, Uuid::new_v4(), good],
            Extras::default(),
        )
        .await
        .unwrap()
        .job;
        assert_eq!(
            env.engine.drain("media").await.unwrap(),
            [(job.id, JobState::Completed)]
        );
        let row = env.row(good).await;
        assert!(row.cover_blob.is_some());
        assert!(row.sprite_blob.is_none() && row.vtt_blob.is_none());
        assert!(row.preview_blob.is_none());
        assert!(env.row(missing).await.cover_blob.is_none());
    }
}

#[tokio::test]
async fn library_and_missing_modes_select_files_as_elixir() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let plain = env.file(env.movies, None, None).await;
        let covered = env.file(env.movies, Some("ab12cd"), None).await;
        let extra = env.file(env.movies, None, Some("trailer")).await;
        let show = env.file(env.series, None, None).await;
        let orphan = {
            // A file without a library: the inner join drops it.
            let id = env.file(env.series, None, None).await;
            env.sql(&[format!(
                "UPDATE media_files SET library_path_id = NULL WHERE id = '{id}'"
            )])
            .await;
            id
        };
        let lib = env.library();
        let mut all = lib.generation_files_missing_cover(None).await.unwrap();
        all.sort();
        let mut want = vec![plain, show];
        want.sort();
        assert_eq!(all, want);
        assert!(!all.contains(&orphan) && !all.contains(&covered) && !all.contains(&extra));
        assert_eq!(
            lib.generation_files_missing_cover(Some("series"))
                .await
                .unwrap(),
            [show]
        );
        assert_eq!(
            lib.generation_files_in_library(env.movies, false)
                .await
                .unwrap(),
            [plain]
        );
        let mut regen = lib
            .generation_files_in_library(env.movies, true)
            .await
            .unwrap();
        regen.sort();
        let mut want = vec![plain, covered];
        want.sort();
        assert_eq!(regen, want);

        // Both modes complete even when every file fails (no media on disk).
        let a = enqueue_missing(&env.jobs, Extras::default(), Some("movies"))
            .await
            .unwrap()
            .job;
        assert_eq!(
            a.args,
            json!({"mode": "missing", "include_sprites": false,
                   "include_previews": false, "library_type": "movies"})
        );
        let b = enqueue_library(&env.jobs, env.series, Extras::default(), true)
            .await
            .unwrap()
            .job;
        let mut ran = env.engine.drain("media").await.unwrap();
        ran.sort_unstable();
        assert_eq!(
            ran,
            [(a.id, JobState::Completed), (b.id, JobState::Completed)]
        );
    }
}

#[tokio::test]
async fn s3_backed_file_generates_a_cover_from_a_presigned_url() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = Env::new_s3(backend).await;
        let file = env.file(env.s3.expect("s3 env"), None, None).await;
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
        let key = format!("media/{file}/film.mkv");
        env.bucket
            .as_ref()
            .unwrap()
            .put(&key, std::fs::read(path).unwrap());
        let job = enqueue_file(&env.jobs, file, Extras::default())
            .await
            .unwrap()
            .job;
        assert_eq!(
            env.engine.drain("media").await.unwrap(),
            [(job.id, JobState::Completed)]
        );
        let row = env.row(file).await;
        let cover = row.cover_blob.clone().unwrap();
        let cover_path = env.generated("covers", &cover, "jpg");
        assert_eq!(
            dimensions(&tools, &cover_path).await,
            (Some(480), Some(360))
        );
        assert!(
            env.bucket
                .as_ref()
                .unwrap()
                .log()
                .iter()
                .any(|(method, key_seen)| method == "GET" && key_seen == &key),
            "{:?}",
            env.bucket.as_ref().unwrap().log()
        );
    }
}

/// ffmpeg and ffprobe echo the presigned URL in their errors; the job's
/// error and the logs must not keep the credentials.
#[tokio::test(flavor = "current_thread")]
async fn s3_thumbnail_errors_and_logs_redact_presigned_urls() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new_s3(backend).await;
        let file = env.file(env.s3.expect("s3 env"), None, None).await;
        let key = format!("media/{file}/film.mkv");
        env.bucket
            .as_ref()
            .unwrap()
            .put(&key, b"not a video".to_vec());
        let job = enqueue_file(&env.jobs, file, Extras::default())
            .await
            .unwrap()
            .job;
        let (ran, logs) =
            crate::support::capture_logs(async { env.engine.drain("media").await.unwrap() }).await;
        assert_eq!(ran, [(job.id, JobState::Retryable)]);
        let row = env.jobs.get(job.id).await.unwrap().unwrap();
        let errors = row.error_entries();
        let error = errors.last().unwrap().error.as_str();
        assert!(
            error.starts_with(
                "** (Oban.PerformError) Mydia.Jobs.ThumbnailGeneration failed with {:error, {:ffmpeg_error, "
            ),
            "{error}"
        );
        assert!(!error.contains("X-Amz-Signature"), "{error}");
        assert!(!error.contains("X-Amz-Credential"), "{error}");
        assert!(!error.contains("?X-Amz"), "{error}");
        assert!(logs.contains("Failed to generate cover"), "{logs}");
        assert!(!logs.contains("X-Amz-Signature"), "{logs}");
        assert!(!logs.contains("X-Amz-Credential"), "{logs}");
        assert!(!logs.contains("?X-Amz"), "{logs}");
    }
}

#[tokio::test]
async fn stored_errors_read_as_elixirs_terms() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let missing = enqueue_file(&env.jobs, Uuid::new_v4(), Extras::default())
            .await
            .unwrap()
            .job;
        let bad_args = env
            .jobs
            .insert(THUMBNAIL_GENERATION.new_job(json!({"mode": "bogus"})))
            .await
            .unwrap()
            .job;
        let mut ran = env.engine.drain("media").await.unwrap();
        ran.sort_unstable();
        assert_eq!(
            ran,
            [
                (missing.id, JobState::Retryable),
                (bad_args.id, JobState::Retryable)
            ],
            "{backend:?}"
        );

        let missing_row = env.jobs.get(missing.id).await.unwrap().unwrap();
        assert_eq!(
            missing_row.error_entries().last().unwrap().error,
            "** (Oban.PerformError) Mydia.Jobs.ThumbnailGeneration failed with {:error, :file_not_found}",
            "{backend:?}"
        );
        let bad_row = env.jobs.get(bad_args.id).await.unwrap().unwrap();
        assert_eq!(
            bad_row.error_entries().last().unwrap().error,
            "** (FunctionClauseError) no function clause matching in Mydia.Jobs.ThumbnailGeneration.perform/1",
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn single_file_failures_retry_on_elixirs_schedule() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let missing = Uuid::new_v4();
        let job = enqueue_file(&env.jobs, missing, Extras::default())
            .await
            .unwrap()
            .job;
        let mut waits = Vec::new();
        for attempt in 1..=5 {
            let ran = env.engine.drain("media").await.unwrap();
            let row = env.jobs.get(job.id).await.unwrap().unwrap();
            assert_eq!(row.attempt, attempt);
            let errors = row.error_entries();
            assert_eq!(
                errors.last().unwrap().error,
                "** (Oban.PerformError) Mydia.Jobs.ThumbnailGeneration failed with {:error, :file_not_found}",
                "{backend:?}"
            );
            if attempt == 5 {
                assert_eq!(ran, [(job.id, JobState::Discarded)]);
                break;
            }
            assert_eq!(ran, [(job.id, JobState::Retryable)]);
            let wait = row.scheduled_at - env.clock_now();
            waits.push(wait.num_seconds());
            env.clock.advance(wait + TimeDelta::seconds(1));
            env.engine.stage().await.unwrap();
        }
        assert_eq!(waits, [30, 120, 300, 900]);
        assert_eq!(THUMBNAIL_GENERATION.name, "Mydia.Jobs.ThumbnailGeneration");
    }
}

/// Drains this job's events from `rx` and compares topic and payload in
/// order; every event must be internal (`Nobody`).
fn thumbnail_events(rx: &mut tokio::sync::broadcast::Receiver<Envelope>) -> Vec<Envelope> {
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if event.topic.starts_with("streaming.thumbnail_generation") {
            assert_eq!(event.audience, Audience::Nobody);
            events.push(event);
        }
    }
    events
}

fn assert_events(events: &[Envelope], want: &[(&str, serde_json::Value)]) {
    let got: Vec<(&str, &serde_json::Value)> = events
        .iter()
        .map(|event| (event.topic, &event.payload))
        .collect();
    let expected: Vec<(&str, &serde_json::Value)> = want
        .iter()
        .map(|(topic, payload)| (*topic, payload))
        .collect();
    assert_eq!(got, expected);
}

#[tokio::test]
async fn progress_events_match_elixirs_started_progress_completed_shape() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend).await;
        let good = env.movie_file().await;
        let missing = env.file(env.movies, None, None).await;

        let mut rx = env.state.events.subscribe_all();
        let job = enqueue_file(&env.jobs, good, Extras::default())
            .await
            .unwrap()
            .job;
        assert_eq!(
            env.engine.drain("media").await.unwrap(),
            [(job.id, JobState::Completed)]
        );
        assert_events(
            &thumbnail_events(&mut rx),
            &[
                (
                    ThumbnailGenerationStarted::TOPIC,
                    json!({"total": 1, "completed": 0}),
                ),
                (
                    ThumbnailGenerationCompleted::TOPIC,
                    json!({"total": 1, "completed": 1, "failed": 0}),
                ),
            ],
        );

        let mut rx = env.state.events.subscribe_all();
        let job = enqueue_batch(&env.jobs, &[good, missing], Extras::default())
            .await
            .unwrap()
            .job;
        assert_eq!(
            env.engine.drain("media").await.unwrap(),
            [(job.id, JobState::Completed)]
        );
        assert_events(
            &thumbnail_events(&mut rx),
            &[
                (
                    ThumbnailGenerationStarted::TOPIC,
                    json!({"total": 2, "completed": 0}),
                ),
                (
                    ThumbnailGenerationProgress::TOPIC,
                    json!({"total": 2, "completed": 1, "current": 1}),
                ),
                (
                    ThumbnailGenerationCompleted::TOPIC,
                    json!({"total": 2, "completed": 1, "failed": 1}),
                ),
            ],
        );
    }
}

#[tokio::test]
async fn single_failures_and_library_modes_publish_progress_events() {
    for backend in backends() {
        let env = Env::new(backend).await;

        let mut rx = env.state.events.subscribe_all();
        let job = enqueue_file(&env.jobs, Uuid::new_v4(), Extras::default())
            .await
            .unwrap()
            .job;
        assert_eq!(
            env.engine.drain("media").await.unwrap(),
            [(job.id, JobState::Retryable)]
        );
        assert_events(
            &thumbnail_events(&mut rx),
            &[
                (
                    ThumbnailGenerationStarted::TOPIC,
                    json!({"total": 1, "completed": 0}),
                ),
                (
                    ThumbnailGenerationCompleted::TOPIC,
                    json!({"total": 1, "completed": 0, "failed": 1}),
                ),
            ],
        );

        let mut rx = env.state.events.subscribe_all();
        let job = enqueue_library(&env.jobs, env.movies, Extras::default(), false)
            .await
            .unwrap()
            .job;
        assert_eq!(
            env.engine.drain("media").await.unwrap(),
            [(job.id, JobState::Completed)]
        );
        assert_events(
            &thumbnail_events(&mut rx),
            &[(
                ThumbnailGenerationCompleted::TOPIC,
                json!({"total": 0, "completed": 0, "failed": 0}),
            )],
        );

        env.file(env.movies, None, None).await;
        let mut rx = env.state.events.subscribe_all();
        let job = enqueue_library(&env.jobs, env.movies, Extras::default(), false)
            .await
            .unwrap()
            .job;
        assert_eq!(
            env.engine.drain("media").await.unwrap(),
            [(job.id, JobState::Completed)]
        );
        assert_events(
            &thumbnail_events(&mut rx),
            &[
                (
                    ThumbnailGenerationStarted::TOPIC,
                    json!({"total": 1, "completed": 0}),
                ),
                (
                    ThumbnailGenerationCompleted::TOPIC,
                    json!({"total": 1, "completed": 0, "failed": 1}),
                ),
            ],
        );
    }
}

#[tokio::test]
async fn cancel_all_cancels_pending_thumbnail_jobs_and_broadcasts_the_count() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let args = || json!({"mode": "single", "media_file_id": Uuid::new_v4().to_string()});
        let insert = |args: serde_json::Value| {
            let jobs = env.jobs.clone();
            async move {
                jobs.insert(THUMBNAIL_GENERATION.new_job(args))
                    .await
                    .unwrap()
                    .job
                    .id
            }
        };

        let available = insert(args()).await;
        let scheduled = {
            env.jobs
                .insert(THUMBNAIL_GENERATION.new_job(args()).schedule_in(60))
                .await
                .unwrap()
                .job
                .id
        };
        let retryable = insert(args()).await;
        let executing = insert(args()).await;
        let completed = insert(args()).await;
        let discarded = insert(args()).await;
        let already_cancelled = insert(args()).await;
        let other_worker = env
            .jobs
            .insert(NewJob::new("Mydia.Jobs.Other", json!({})).queue("media"))
            .await
            .unwrap()
            .job
            .id;
        env.sql(&[
            format!("UPDATE oban_jobs SET state = 'retryable' WHERE id = {retryable}"),
            format!("UPDATE oban_jobs SET state = 'executing', attempt = 1 WHERE id = {executing}"),
            format!(
                "UPDATE oban_jobs SET state = 'completed', completed_at = '{TS}' WHERE id = {completed}"
            ),
            format!("UPDATE oban_jobs SET state = 'discarded' WHERE id = {discarded}"),
            format!(
                "UPDATE oban_jobs SET state = 'cancelled', cancelled_at = '{TS}' WHERE id = {already_cancelled}"
            ),
        ])
        .await;

        let mut rx = env.state.events.subscribe_all();
        assert_eq!(cancel_all(&env.jobs, &env.state.events).await.unwrap(), 3);
        assert_events(
            &thumbnail_events(&mut rx),
            &[(ThumbnailGenerationCancelled::TOPIC, json!({"count": 3}))],
        );
        for id in [available, scheduled, retryable] {
            let job = env.jobs.get(id).await.unwrap().unwrap();
            assert_eq!(job.state, JobState::Cancelled);
            assert_eq!(job.cancelled_at, Some(env.clock_now()));
        }
        let executing = env.jobs.get(executing).await.unwrap().unwrap();
        assert_eq!(executing.state, JobState::Executing);
        assert_eq!(executing.cancelled_at, None);
        for (id, state) in [
            (completed, JobState::Completed),
            (discarded, JobState::Discarded),
        ] {
            let job = env.jobs.get(id).await.unwrap().unwrap();
            assert_eq!(job.state, state);
            assert_eq!(job.cancelled_at, None);
        }
        let previously_cancelled = env.jobs.get(already_cancelled).await.unwrap().unwrap();
        assert_eq!(previously_cancelled.state, JobState::Cancelled);
        assert_eq!(
            previously_cancelled.cancelled_at,
            Some(
                DateTime::parse_from_rfc3339(TS)
                    .unwrap()
                    .with_timezone(&Utc)
            )
        );
        let other = env.jobs.get(other_worker).await.unwrap().unwrap();
        assert_eq!(other.state, JobState::Available);

        let mut rx = env.state.events.subscribe_all();
        assert_eq!(cancel_all(&env.jobs, &env.state.events).await.unwrap(), 0);
        assert_events(
            &thumbnail_events(&mut rx),
            &[(ThumbnailGenerationCancelled::TOPIC, json!({"count": 0}))],
        );
    }
}
