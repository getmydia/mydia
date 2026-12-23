//! `Mydia.Jobs.SubtitleSearch` and `Mydia.Jobs.SubtitleResync` workers on both
//! SQLite and Postgres: season search, config-driven missing-language
//! filtering, auto-download enqueuing resync, resync validation/execution, and
//! worker uniqueness rules.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::unused_async,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use chrono::Utc;
use common::{Env, Options, TS, endpoints_at, serve};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_jobs::{Engine, HistoryFilter, JobState, Jobs};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_media::synth::{self, Synth};
use mydia_subtitles::SubtitlesFeature;
use mydia_subtitles::entities::{subtitle_track_settings, subtitles};
use mydia_subtitles::health::Health;
use mydia_subtitles::jobs::{SUBTITLE_RESYNC, SUBTITLE_SEARCH};
use mydia_subtitles::providers::Endpoints;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Value, json};
use uuid::Uuid;

const SRT: &str =
    "1\n00:00:01,000 --> 00:00:02,000\nHello\n\n2\n00:00:03,000 --> 00:00:04,000\nWorld\n";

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

struct JobEnv {
    _db: TestDb,
    state: AppState,
    jobs: Arc<Jobs>,
    dir: tempfile::TempDir,
    library: Uuid,
}

impl JobEnv {
    async fn new(backend: Backend, base: &str, env_vars: &[(&str, &str)]) -> Self {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let env_map: HashMap<String, String> = env_vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: env_map,
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(Utc::now()));
        let events = EventBus::new(16);
        let library = Uuid::new_v4();
        let jobs = Arc::new(Jobs::new(db.db().clone(), clock.clone()));

        let mut services = ServicesBuilder::default();
        services.insert::<Jobs>(jobs.clone()).unwrap();
        services
            .insert::<Endpoints>(Arc::new(endpoints_at(base)))
            .unwrap();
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
            clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        execute_all(
            db.db(),
            &[&format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{library}', '{}', 'series', '{TS}', '{TS}')",
                mydia_core::paths::to_stored(dir.path())
            )],
        )
        .await;

        Self {
            _db: db,
            state,
            jobs,
            dir,
            library,
        }
    }

    fn engine(&self) -> Engine {
        Engine::builder((*self.jobs).clone())
            .workers(SubtitlesFeature.workers(&self.state))
            .node("test-node")
            .manual()
            .build()
            .unwrap()
    }

    async fn exec(&self, sql: &str) {
        execute_all(&self.state.db, &[sql]).await;
    }

    async fn show(&self, tmdb: i32) -> Uuid {
        let id = Uuid::new_v4();
        self.exec(&format!(
            "INSERT INTO media_items (id, type, title, category, tmdb_id, imdb_id, inserted_at, updated_at) \
             VALUES ('{id}', 'tv_show', 'Show', 'tv', {tmdb}, 'tt1234567', '{TS}', '{TS}')"
        ))
        .await;
        id
    }

    async fn episode(&self, show: Uuid, season: i32, episode: i32) -> Uuid {
        let id = Uuid::new_v4();
        self.exec(&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', {season}, {episode}, '{TS}', '{TS}')"
        ))
        .await;
        id
    }

    async fn episode_file(&self, show: Uuid, season: i32, episode: i32, rel: &str) -> Uuid {
        let ep = self.episode(show, season, episode).await;
        let file = Uuid::new_v4();
        let disk = self.dir.path().join(rel);
        std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
        std::fs::write(&disk, b"video").unwrap();
        self.exec(&format!(
            "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, metadata, inserted_at, updated_at) \
             VALUES ('{file}', '{ep}', '{}', '{rel}', '{{}}', '{TS}', '{TS}')",
            self.library
        ))
        .await;
        self.link(file, ep).await;
        file
    }

    async fn link(&self, file: Uuid, episode: Uuid) {
        self.exec(&format!(
            "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at) \
             VALUES ('{}', '{file}', '{episode}', '{TS}', '{TS}')",
            Uuid::new_v4()
        ))
        .await;
    }

    async fn sidecar(&self, file: Uuid, lang: &str) -> Uuid {
        let id = Uuid::new_v4();
        let path = self.dir.path().join(format!("{id}.{lang}.srt"));
        std::fs::write(&path, SRT).unwrap();
        self.exec(&format!(
            "INSERT INTO subtitles (id, media_file_id, language, provider, subtitle_hash, \
             file_path, format, hearing_impaired, forced, origin, inserted_at, updated_at) \
             VALUES ('{id}', '{file}', '{lang}', 'relay', '{id}', '{}', 'srt', FALSE, FALSE, \
             'sidecar', '{TS}', '{TS}')",
            mydia_core::paths::to_stored(&path)
        ))
        .await;
        id
    }
}

async fn mock_relay() -> (String, Arc<Mutex<Vec<(String, Value)>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let router = Router::new().fallback(move |req: Request<Body>| {
        let log = log.clone();
        async move {
            let (parts, body) = req.into_parts();
            let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            let host = parts
                .headers
                .get("host")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("127.0.0.1")
                .to_owned();
            let json_body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let path = parts.uri.path().to_owned();
            log.lock().unwrap().push((path.clone(), json_body.clone()));

            if parts.method == "POST" && path == "/relay/api/v1/subtitles/search" {
                let lang = json_body["languages"]
                    .as_str()
                    .unwrap_or("en")
                    .split(',')
                    .next()
                    .unwrap_or("en");
                let hit = json!({
                    "id": 9001,
                    "language": lang,
                    "format": "srt",
                    "release": "Show.S01E01.1080p.WEB.x264-GRP",
                    "rating": 9.0,
                    "download_count": 5000,
                    "hearing_impaired": false,
                    "moviehash_match": true,
                    "source": "opensubtitles"
                });
                return Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "subtitles": [hit] }).to_string()))
                    .unwrap();
            }
            if parts.method == "GET" && path.starts_with("/relay/api/v1/subtitles/download-url/") {
                return Response::builder()
                    .status(200)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "download_url": format!("http://{host}/files/sub.srt") })
                            .to_string(),
                    ))
                    .unwrap();
            }
            if parts.method == "GET" && path == "/files/sub.srt" {
                return Response::builder()
                    .status(200)
                    .body(Body::from(SRT))
                    .unwrap();
            }
            Response::builder().status(404).body(Body::empty()).unwrap()
        }
    });
    (serve(router).await, seen)
}

#[tokio::test]
async fn subtitle_search_worker_searches_missing_languages_and_enqueues_resync() {
    let (base, log) = mock_relay().await;
    for backend in backends() {
        log.lock().unwrap().clear();
        let env = JobEnv::new(backend, &base, &[("DOWNLOAD_SUBTITLE_LANGUAGE", "en,es")]).await;
        let show = env.show(55501).await;
        let f1 = env.episode_file(show, 1, 1, "s01e01/Show.S01E01.mkv").await;
        let f2 = env.episode_file(show, 1, 2, "s01e02/Show.S01E02.mkv").await;
        // File 2 already has English; only Spanish should be searched for it.
        env.sidecar(f2, "en").await;
        // A special whose file also covers the season's third episode.
        let special = env.episode_file(show, 0, 7, "s00e07/Show.S00E07.mkv").await;
        let third = env.episode(show, 1, 3).await;
        env.link(special, third).await;

        let engine = env.engine();
        let inserted = env
            .jobs
            .insert(SUBTITLE_SEARCH.new_job(json!({
                "mode": "season",
                "media_item_id": show.to_string(),
                "season_number": 1,
            })))
            .await
            .unwrap();
        assert_eq!(inserted.job.queue, "search");
        assert_eq!(
            engine.run_once("search").await.unwrap().len(),
            1,
            "{backend:?}"
        );

        let finished = env.jobs.get(inserted.job.id).await.unwrap().unwrap();
        assert_eq!(finished.state, JobState::Completed, "{backend:?}");

        let searches: Vec<(i64, String)> = log
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == "/relay/api/v1/subtitles/search")
            .map(|(_, b)| {
                (
                    b["episode_number"].as_i64().unwrap(),
                    b["languages"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        assert_eq!(
            searches,
            vec![
                (1, "en,es".to_owned()),
                (2, "es".to_owned()),
                (7, "en,es".to_owned())
            ],
            "{backend:?}"
        );

        // Every file auto-downloaded and enqueued SubtitleResync on :subsync.
        let downloaded_f1 = subtitles::Entity::find()
            .filter(subtitles::Column::MediaFileId.eq(DbUuid(f1)))
            .all(env.state.db.conn())
            .await
            .unwrap();
        assert_eq!(downloaded_f1.len(), 1, "{backend:?}");

        let resync_jobs = env
            .jobs
            .history(&HistoryFilter {
                worker: Some("Mydia.Jobs.SubtitleResync".to_owned()),
                ..HistoryFilter::default()
            })
            .await
            .unwrap();
        assert_eq!(resync_jobs.len(), 3, "{backend:?}");
        assert!(resync_jobs.iter().all(|j| j.queue == "subsync"));
    }
}

#[tokio::test]
async fn subtitle_resync_worker_handles_invalid_missing_and_real_files() {
    let Some(_tools) = synth::require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = JobEnv::new(backend, "http://127.0.0.1:1", &[]).await;
        let engine = env.engine();

        // Malformed UUID is a no-op success (matches Ecto.UUID.cast).
        let bad = env
            .jobs
            .insert(SUBTITLE_RESYNC.new_job(json!({
                "media_file_id": "not-a-uuid",
                "track_ref": "3",
            })))
            .await
            .unwrap();
        assert_eq!(bad.job.queue, "subsync");

        // Missing file is a no-op success.
        let missing = env
            .jobs
            .insert(SUBTITLE_RESYNC.new_job(json!({
                "media_file_id": Uuid::new_v4().to_string(),
                "track_ref": "3",
            })))
            .await
            .unwrap();

        // Real synthesized media file + sidecar -> runs resync and records result.
        let show = env.show(55502).await;
        let ep = Uuid::new_v4();
        let file = Uuid::new_v4();
        let folder = env.dir.path().join("synth");
        std::fs::create_dir_all(&folder).unwrap();
        synth::video(&folder, "clip", &Synth::default());
        env.exec(&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, inserted_at, updated_at) \
             VALUES ('{ep}', '{show}', 1, 1, '{TS}', '{TS}')"
        ))
        .await;
        env.exec(&format!(
            "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, metadata, inserted_at, updated_at) \
             VALUES ('{file}', '{ep}', '{}', 'synth/clip.mp4', '{{}}', '{TS}', '{TS}')",
            env.library
        ))
        .await;
        let sub_id = env.sidecar(file, "en").await;
        let real = env
            .jobs
            .insert(SUBTITLE_RESYNC.new_job(json!({
                "media_file_id": file.to_string(),
                "track_ref": sub_id.to_string(),
            })))
            .await
            .unwrap();

        assert_eq!(
            engine.drain("subsync").await.unwrap().len(),
            3,
            "{backend:?}"
        );

        for id in [bad.job.id, missing.job.id, real.job.id] {
            let row = env.jobs.get(id).await.unwrap().unwrap();
            assert_eq!(row.state, JobState::Completed, "{backend:?}");
        }

        let recorded = subtitle_track_settings::Entity::find()
            .filter(subtitle_track_settings::Column::MediaFileId.eq(DbUuid(file)))
            .filter(subtitle_track_settings::Column::TrackRef.eq(sub_id.to_string()))
            .one(env.state.db.conn())
            .await
            .unwrap()
            .expect("resync recorded");
        assert!(recorded.resync_at.is_some(), "{backend:?}");
        assert!(recorded.resync_state.is_some(), "{backend:?}");
    }
}

#[tokio::test]
async fn subtitle_workers_enforce_unique_dedup_rules() {
    for backend in backends() {
        let env = Env::with(backend, Options::default()).await;
        let jobs = Jobs::new(env.db.db().clone(), env.clock.clone());
        let show = Uuid::new_v4();

        // SubtitleSearch dedupes identical args for 60s.
        let s1 = jobs
            .insert(SUBTITLE_SEARCH.new_job(json!({
                "mode": "season",
                "media_item_id": show.to_string(),
                "season_number": 1,
            })))
            .await
            .unwrap();
        let s2 = jobs
            .insert(SUBTITLE_SEARCH.new_job(json!({
                "mode": "season",
                "media_item_id": show.to_string(),
                "season_number": 1,
            })))
            .await
            .unwrap();
        assert!(!s1.conflict);
        assert!(s2.conflict);
        assert_eq!(s1.job.id, s2.job.id);

        // SubtitleResync dedupes identical (media_file_id, track_ref) while incomplete.
        let file = Uuid::new_v4();
        let r1 = jobs
            .insert(SUBTITLE_RESYNC.new_job(json!({
                "media_file_id": file.to_string(),
                "track_ref": "3",
            })))
            .await
            .unwrap();
        let r2 = jobs
            .insert(SUBTITLE_RESYNC.new_job(json!({
                "media_file_id": file.to_string(),
                "track_ref": "3",
            })))
            .await
            .unwrap();
        assert!(!r1.conflict);
        assert!(r2.conflict);
        assert_eq!(r1.job.id, r2.job.id);
    }
}
