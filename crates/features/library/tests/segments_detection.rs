//! Segment detection (`mydia_library::segments`) on both backends: the
//! scheduler's season selection and its fpcalc gate, the two jobs through a
//! manual engine, fingerprint consensus with a stub fingerprinter, the real
//! `Fpcalc` fingerprinter with a stub `fpcalc` at a configured path (Chromaprint
//! is not in the dev shell), the fingerprint cache, failures and attempts,
//! chapter markers and the credits boundary on ffmpeg-made files.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::unused_async,
    reason = "test code: setup failures must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Episode, File, Fixture, Item, TS};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _};
use mydia_jobs::{Engine, JobState, Jobs, Worker};
use mydia_library::entities::{media_files, media_segments};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
#[cfg(unix)]
use mydia_library::segments::fingerprint::Fpcalc;
use mydia_library::segments::fingerprint::{Fingerprinter, FpResult};
use mydia_library::segments::{
    SEGMENT_DETECTION, SEGMENT_DETECTION_SCHEDULER, SegError, SegmentDetectionScheduler,
    SegmentDetectionWorker, SegmentDetector, Span, boundary, consensus, partners, window,
};
use mydia_library::{LibraryFeature, player_switch};
use mydia_media::synth::{self, Synth};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::json;
use uuid::Uuid;

const FRAME_MS: f64 = 100.0;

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

/// Every intro window holds the same 300-frame theme behind a file-specific
/// cold open; credits windows are noise. `fail` makes every call fail.
///
/// The noise is seeded by the order files are first seen, not by their random
/// paths: two random frames are similar enough to match about once in 3,700
/// pairs, which next to the theme moves its detected edge.
struct Stub {
    seen: Mutex<Vec<PathBuf>>,
    available: bool,
    fail: AtomicBool,
    calls: AtomicUsize,
}

impl Stub {
    fn new(available: bool) -> Arc<Stub> {
        Arc::new(Stub {
            seen: Mutex::new(Vec::new()),
            available,
            fail: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
        })
    }
}

fn noise(seed: u32, n: usize) -> Vec<u32> {
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        })
        .collect()
}

#[async_trait]
impl Fingerprinter for Stub {
    fn available(&self) -> bool {
        self.available
    }

    async fn fingerprint(
        &self,
        path: &Path,
        start_s: f64,
        _len: f64,
    ) -> Result<FpResult, SegError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return Err(SegError::Atom("no_fingerprint"));
        }
        let nth = {
            let mut seen = self.seen.lock().unwrap();
            seen.iter().position(|p| p == path).unwrap_or_else(|| {
                seen.push(path.to_path_buf());
                seen.len() - 1
            })
        };
        let seed = 1000 + 100 * u32::try_from(nth).unwrap();
        let hashes = if start_s == 0.0 {
            // Cold open of 100 frames (10 s), theme 300 frames (30 s).
            let mut h = noise(seed, 100);
            h.extend(noise(42, 300));
            h.extend(noise(seed.wrapping_add(1), 200));
            h
        } else {
            noise(seed.wrapping_add(7), 600)
        };
        Ok(FpResult {
            hashes,
            frame_ms: FRAME_MS,
            window_start_ms: 0,
        })
    }
}

struct Env {
    db: TestDb,
    dir: tempfile::TempDir,
    lib: Uuid,
    clock: Arc<FixedClock>,
}

fn t0() -> DateTime<Utc> {
    "2026-12-16T12:00:00Z".parse().unwrap()
}

impl Env {
    async fn new(backend: mydia_db::Backend) -> Env {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let lib = Fixture::new(db.db()).insert_library_path("/unused").await;
        Env {
            db,
            dir,
            lib,
            clock: Arc::new(FixedClock::new(t0())),
        }
    }

    fn db(&self) -> &Db {
        self.db.db()
    }

    fn detector(&self, fp: Arc<dyn Fingerprinter>) -> SegmentDetector {
        SegmentDetector::new(self.db().clone(), self.clock.clone(), fp)
            .with_library_paths(Arc::new(Roots(
                self.lib,
                self.dir.path().display().to_string(),
            )))
            .with_generated_media_base(self.dir.path().join("generated"))
            .with_tools(None)
    }

    /// A season-`season` episode file of `show`, analysed with `duration`
    /// seconds, its bytes on disk (empty) under the library root.
    async fn episode_file(&self, show: Uuid, season: i32, n: i32, duration: Option<f64>) -> Uuid {
        let f = Fixture::new(self.db());
        let ep = f.insert_episode_with(show, &Episode::new(season, n)).await;
        let mut file = File::new().library(self.lib);
        if let Some(d) = duration {
            file = file.metadata(json!({"duration": d}));
        }
        let id = f.insert_episode_file(&[ep], file).await;
        execute_all(
            self.db(),
            &[&format!(
                "UPDATE media_files SET analyzed_at = '{TS}' WHERE id = '{id}'"
            )],
        )
        .await;
        let path = self.dir.path().join(format!("f/{id}.mkv"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"").unwrap();
        id
    }

    async fn file(&self, id: Uuid) -> media_files::Model {
        media_files::Entity::find_by_id(DbUuid(id))
            .one(self.db().conn())
            .await
            .unwrap()
            .unwrap()
    }

    async fn segments(&self, id: Uuid) -> Vec<media_segments::Model> {
        media_segments::Entity::find()
            .filter(media_segments::Column::MediaFileId.eq(DbUuid(id)))
            .all(self.db().conn())
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn scheduler_selects_pending_analysed_season_files() {
    for backend in backends() {
        let e = Env::new(backend).await;
        let f = Fixture::new(e.db());
        let show = f.insert_show(Item::new("Show")).await;
        e.episode_file(show, 1, 1, Some(1400.0)).await;
        e.episode_file(show, 2, 1, Some(1400.0)).await;
        // Not analysed, exhausted, settled or trashed: none selects season 3-6.
        let s3 = e.episode_file(show, 3, 1, Some(1400.0)).await;
        let s4 = e.episode_file(show, 4, 1, Some(1400.0)).await;
        let s5 = e.episode_file(show, 5, 1, Some(1400.0)).await;
        let s6 = e.episode_file(show, 6, 1, Some(1400.0)).await;
        execute_all(
            e.db(),
            &[
                &format!("UPDATE media_files SET analyzed_at = NULL WHERE id = '{s3}'"),
                &format!("UPDATE media_files SET segment_analysis_attempts = 3 WHERE id = '{s4}'"),
                &format!(
                    "UPDATE media_files SET segment_analysis_state = 'detected' WHERE id = '{s5}'"
                ),
                &format!("UPDATE media_files SET trashed_at = '{TS}' WHERE id = '{s6}'"),
            ],
        )
        .await;
        let d = e.detector(Stub::new(true));
        assert_eq!(
            d.pending_seasons().await.unwrap(),
            vec![(show, 1), (show, 2)]
        );

        let jobs = Jobs::new(e.db().clone(), e.clock.clone());
        // Without fingerprinting nothing is enqueued.
        let off = e.detector(Stub::new(false));
        assert_eq!(off.schedule(&jobs).await.unwrap(), 0);
        assert!(
            jobs.counts_by_state(SEGMENT_DETECTION.name)
                .await
                .unwrap()
                .is_empty()
        );

        assert_eq!(d.schedule(&jobs).await.unwrap(), 2);
        // A second tick is deduplicated by the unique options.
        assert_eq!(d.schedule(&jobs).await.unwrap(), 2);
        let counts = jobs.counts_by_worker_and_state().await.unwrap();
        let key = (SEGMENT_DETECTION.name.to_owned(), JobState::Available);
        assert_eq!(counts.get(&key), Some(&2), "{backend:?}");
        assert_eq!(counts.len(), 1);
    }
}

#[tokio::test]
async fn scheduler_and_detection_jobs_write_fingerprint_segments() {
    for backend in backends() {
        let e = Env::new(backend).await;
        let show = Fixture::new(e.db()).insert_show(Item::new("Show")).await;
        let mut ids = Vec::new();
        for n in 1..=3 {
            ids.push(e.episode_file(show, 1, n, Some(1440.0)).await);
        }
        let stub = Stub::new(true);
        let d = e.detector(stub.clone());
        let jobs = Jobs::new(e.db().clone(), e.clock.clone());
        let workers: Vec<Arc<dyn Worker>> = vec![
            Arc::new(SegmentDetectionScheduler::new(d.clone(), jobs.clone())),
            Arc::new(SegmentDetectionWorker::new(d.clone())),
        ];
        let engine = Engine::builder(jobs.clone())
            .manual()
            .workers(workers)
            .build()
            .unwrap();
        jobs.insert(SEGMENT_DETECTION_SCHEDULER.new_job(json!({})))
            .await
            .unwrap();
        let ran = engine.drain("segments").await.unwrap();
        assert_eq!(ran.len(), 2, "{backend:?}: scheduler then one season job");
        assert!(
            ran.iter().all(|(_, s)| *s == JobState::Completed),
            "{ran:?}"
        );

        for id in &ids {
            let segs = e.segments(*id).await;
            assert_eq!(segs.len(), 1, "{backend:?}");
            let s = &segs[0];
            assert_eq!(s.r#type, "intro");
            assert_eq!(s.source, "fingerprint");
            assert_eq!((s.start_ms, s.end_ms), (10_000, 40_000));
            assert!((s.confidence.0 - 1.0).abs() < 1e-9);
            let row = e.file(*id).await;
            assert_eq!(row.segment_analysis_state, "detected");
            assert_eq!(row.segments_analyzed_at, Some(UtcSeconds::new(t0())));
            assert!(row.fingerprint_blob.is_some());
        }
        // Each file was decoded once per window: 3 files x 2 windows.
        assert_eq!(stub.calls.load(Ordering::SeqCst), 6);
        let summary = d.season_status(show, 1).await.unwrap();
        assert_eq!(summary.state, "detected");
        assert_eq!(summary.files, 3);
        assert_eq!(summary.sources, vec!["fingerprint".to_owned()]);
        assert_eq!(summary.segments["intro"].files, 3);
        assert_eq!(d.season_statuses(show).await.unwrap()[&1], summary);

        // A reset keeps the cached fingerprints: no new decode.
        d.reset_season(show, 1).await.unwrap();
        assert!(e.segments(ids[0]).await.is_empty());
        assert_eq!(e.file(ids[0]).await.segment_analysis_state, "pending");
        d.analyze_season(show, 1).await.unwrap();
        assert_eq!(stub.calls.load(Ordering::SeqCst), 6);
        assert_eq!(e.segments(ids[0]).await.len(), 1);
    }
}

async fn feature_state(e: &Env, jobs: &Jobs) -> AppState {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, e.db()).await.unwrap(), opts);
    let mut builder = ServicesBuilder::default();
    builder.insert::<Jobs>(Arc::new(jobs.clone())).unwrap();
    AppState {
        db: e.db().clone(),
        config,
        clock: e.clock.clone(),
        events: EventBus::new(16),
        services: builder.build(),
        settings: Arc::new(SettingsRegistry::default()),
    }
}

#[tokio::test]
async fn player_disabled_skips_segment_cron_workers_and_jobs() {
    player_switch::set_for_test(false);
    for backend in backends() {
        let e = Env::new(backend).await;
        let jobs = Jobs::new(e.db().clone(), e.clock.clone());
        let detection = jobs
            .insert(SEGMENT_DETECTION.new_job(json!({
                "media_item_id": Uuid::new_v4().to_string(),
                "season_number": 1,
            })))
            .await
            .unwrap()
            .job;
        let scheduler = jobs
            .insert(SEGMENT_DETECTION_SCHEDULER.new_job(json!({})))
            .await
            .unwrap()
            .job;

        assert!(
            LibraryFeature
                .cron()
                .iter()
                .all(|entry| entry.worker.name != SEGMENT_DETECTION_SCHEDULER.name),
            "{backend:?}: the scheduler cron entry must be pruned"
        );
        let state = feature_state(&e, &jobs).await;
        let workers = LibraryFeature.workers(&state);
        assert!(
            workers.iter().all(|worker| {
                let name = worker.def().name;
                name != SEGMENT_DETECTION.name && name != SEGMENT_DETECTION_SCHEDULER.name
            }),
            "{backend:?}: segment workers must not be registered"
        );

        let engine = Engine::builder(jobs.clone())
            .workers(workers)
            .node("test-node")
            .manual()
            .build()
            .unwrap();
        assert!(
            engine.drain("segments").await.unwrap().is_empty(),
            "{backend:?}: the segments queue must run nothing"
        );
        for id in [detection.id, scheduler.id] {
            let row = jobs.get(id).await.unwrap().unwrap();
            assert_eq!(row.state, JobState::Available, "{backend:?}");
            assert_eq!(row.attempt, 0);
            assert!(row.attempted_at.is_none());
        }
    }
    player_switch::set_for_test(true);
}

#[tokio::test]
async fn player_enabled_registers_and_runs_the_segment_scheduler() {
    player_switch::set_for_test(true);
    for backend in backends() {
        let e = Env::new(backend).await;
        let jobs = Jobs::new(e.db().clone(), e.clock.clone());
        assert!(
            LibraryFeature.cron().iter().any(|entry| {
                entry.worker.name == SEGMENT_DETECTION_SCHEDULER.name && entry.expr == "*/5 * * * *"
            }),
            "{backend:?}: the scheduler cron entry must be registered"
        );
        let state = feature_state(&e, &jobs).await;
        let workers = LibraryFeature.workers(&state);
        for expected in [SEGMENT_DETECTION.name, SEGMENT_DETECTION_SCHEDULER.name] {
            assert!(
                workers.iter().any(|worker| worker.def().name == expected),
                "{backend:?}: {expected} must be registered"
            );
        }
        let job = jobs
            .insert(SEGMENT_DETECTION_SCHEDULER.new_job(json!({})))
            .await
            .unwrap()
            .job;
        let engine = Engine::builder(jobs.clone())
            .workers(workers)
            .node("test-node")
            .manual()
            .build()
            .unwrap();
        let ran = engine.drain("segments").await.unwrap();
        assert_eq!(ran, [(job.id, JobState::Completed)], "{backend:?}");
    }
}

#[tokio::test]
async fn failures_count_attempts_until_failed() {
    for backend in backends() {
        let e = Env::new(backend).await;
        let show = Fixture::new(e.db()).insert_show(Item::new("Show")).await;
        let a = e.episode_file(show, 1, 1, Some(1440.0)).await;
        e.episode_file(show, 1, 2, Some(1440.0)).await;
        e.episode_file(show, 1, 3, Some(1440.0)).await;
        let stub = Stub::new(true);
        stub.fail.store(true, Ordering::SeqCst);
        let d = e.detector(stub);
        for attempt in 1..=3 {
            d.analyze_season(show, 1).await.unwrap();
            let row = e.file(a).await;
            assert_eq!(row.segment_analysis_attempts, attempt, "{backend:?}");
            assert_eq!(
                row.last_segment_analysis_error.as_deref(),
                Some(":no_fingerprint")
            );
            let want = if attempt == 3 { "failed" } else { "pending" };
            assert_eq!(row.segment_analysis_state, want);
        }
        // A failed file is never retried.
        d.analyze_season(show, 1).await.unwrap();
        assert_eq!(e.file(a).await.segment_analysis_attempts, 3);
        assert_eq!(d.season_status(show, 1).await.unwrap().state, "failed");
    }
}

#[cfg(unix)]
static TOOL_LOOKUP_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(unix)]
struct LookupReset;

#[cfg(unix)]
impl Drop for LookupReset {
    fn drop(&mut self) {
        mydia_media::configure_tools(None);
    }
}

#[cfg(unix)]
fn write_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A detector built before tools exist resolves them on each analysis, so a
/// tool provisioned after boot works without a restart.
#[cfg(unix)]
#[tokio::test]
async fn detector_resolves_a_provisioned_tool_configured_after_construction() {
    let _guard = TOOL_LOOKUP_LOCK.lock().await;
    let tools_dir = tempfile::tempdir().unwrap();
    write_script(
        &tools_dir.path().join("ffprobe"),
        "#!/bin/sh\nprintf '%s' '{\"chapters\":[{\"start_time\":\"0\",\"end_time\":\"5\",\"tags\":{\"title\":\"Intro\"}}]}'\n",
    );
    let _reset = LookupReset;
    for backend in backends() {
        let e = Env::new(backend).await;
        let show = Fixture::new(e.db()).insert_show(Item::new("Show")).await;
        let id = e.episode_file(show, 1, 1, Some(30.0)).await;
        // No `with_tools`: tools are resolved per analysis rather than captured.
        let d = SegmentDetector::new(e.db().clone(), e.clock.clone(), Stub::new(true))
            .with_library_paths(Arc::new(Roots(e.lib, e.dir.path().display().to_string())))
            .with_generated_media_base(e.dir.path().join("generated"));
        // The provisioned copy appears only after the detector was built.
        mydia_media::configure_tools(Some(mydia_media::ToolLookup {
            tools_dir: tools_dir.path().to_path_buf(),
            ffmpeg: None,
            ffprobe: None,
            fpcalc: None,
        }));
        d.analyze_season(show, 1).await.unwrap();
        let segs = e.segments(id).await;
        assert_eq!(segs.len(), 1, "{backend:?}");
        assert_eq!(segs[0].r#type, "intro");
        assert_eq!(segs[0].source, "chapters");
        assert_eq!((segs[0].start_ms, segs[0].end_ms), (0, 5_000));
        assert_eq!(e.file(id).await.segment_analysis_state, "detected");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn failing_ffmpeg_error_includes_exit_code_and_redacts_presigned_url() {
    let _guard = TOOL_LOOKUP_LOCK.lock().await;
    let tools_dir = tempfile::tempdir().unwrap();
    write_script(
        &tools_dir.path().join("ffmpeg"),
        "#!/bin/sh\nprintf '%s\\n' 'Error opening input \"https://bucket.s3.amazonaws.com/show/ep1.mkv?X-Amz-Credential=AKIA&X-Amz-Signature=secret\": Invalid data found' >&2\nexit 7\n",
    );
    write_script(&tools_dir.path().join("ffprobe"), "#!/bin/sh\nexit 0\n");
    write_script(&tools_dir.path().join("fpcalc"), "#!/bin/sh\nexit 0\n");
    let _reset = LookupReset;
    mydia_media::configure_tools(Some(mydia_media::ToolLookup {
        tools_dir: tools_dir.path().to_path_buf(),
        ffmpeg: None,
        ffprobe: None,
        fpcalc: None,
    }));
    for backend in backends() {
        let e = Env::new(backend).await;
        let show = Fixture::new(e.db()).insert_show(Item::new("Show")).await;
        let a = e.episode_file(show, 1, 1, Some(1440.0)).await;
        e.episode_file(show, 1, 2, Some(1440.0)).await;
        e.episode_file(show, 1, 3, Some(1440.0)).await;
        let d = SegmentDetector::new(e.db().clone(), e.clock.clone(), Arc::new(Fpcalc))
            .with_library_paths(Arc::new(Roots(e.lib, e.dir.path().display().to_string())))
            .with_generated_media_base(e.dir.path().join("generated"));
        d.analyze_season(show, 1).await.unwrap();
        let row = e.file(a).await;
        let error = row.last_segment_analysis_error.unwrap();
        assert_eq!(
            error,
            r#"{:ffmpeg_error, 7, "Error opening input \"https://bucket.s3.amazonaws.com/show/ep1.mkv\": Invalid data found"}"#,
            "{backend:?}"
        );
        assert_eq!(row.segment_analysis_state, "pending");
        assert_eq!(row.segment_analysis_attempts, 1);
    }
}

/// A stub `fpcalc` that records its arguments (and the size of the WAV it was
/// handed) and prints a fingerprint no real Chromaprint would produce.
#[cfg(unix)]
fn write_fpcalc_stub(dir: &Path, name: &str, fingerprint: &str) -> (PathBuf, PathBuf) {
    let stub = dir.join(name);
    let marker = dir.join(format!("{name}.invocation"));
    write_script(
        &stub,
        &format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$@\" > '{marker}'\n\
             for arg in \"$@\"; do last=\"$arg\"; done\n\
             wc -c < \"$last\" | tr -d ' ' >> '{marker}'\n\
             printf 'DURATION=30\\nFINGERPRINT={fingerprint}\\n'\n",
            marker = marker.display()
        ),
    );
    (stub, marker)
}

/// The configured `fpcalc` path (`tools.fpcalc_path`: `FPCALC_PATH` in the
/// environment, or a stored setting row — Elixir's `:fpcalc_path` override)
/// wins over `PATH`: ffmpeg decodes the window and a stub `fpcalc` outside
/// `PATH` fingerprints it.
#[cfg(unix)]
#[tokio::test]
async fn fingerprint_uses_the_configured_fpcalc_path_before_path() {
    let Some(_tools) = synth::require_ffmpeg() else {
        return;
    };
    let _guard = TOOL_LOOKUP_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let source = synth::video(
        dir.path(),
        "episode",
        &Synth {
            seconds: 4,
            width: 160,
            height: 120,
            ..Synth::default()
        },
    );
    let data_dir = dir.path().join("data").display().to_string();
    let _reset = LookupReset;

    // The environment: `FPCALC_PATH` for the `tools.fpcalc_path` setting.
    let (stub, marker) = write_fpcalc_stub(dir.path(), "configured-fpcalc", "111,222,333");
    let opts = LoadOptions {
        config_file: dir.path().join("missing-config.yml"),
        env: HashMap::from([
            ("MYDIA_DATA_DIR".to_owned(), data_dir.clone()),
            ("FPCALC_PATH".to_owned(), stub.display().to_string()),
        ]),
    };
    let config = load(&opts, db.db()).await.unwrap();
    let lookup = mydia_system::lookup_from_config(&config);
    assert_eq!(lookup.fpcalc.as_deref(), Some(stub.as_path()));

    // Even a `fpcalc` on `PATH` loses to the configured path.
    let path_dir = dir.path().join("path-bin");
    std::fs::create_dir_all(&path_dir).unwrap();
    write_script(&path_dir.join("fpcalc"), "#!/bin/sh\nexit 1\n");
    let path = std::env::join_paths([&path_dir]).unwrap();
    assert_eq!(
        mydia_media::find_tool_with("fpcalc", Some(&lookup), &path, None),
        Some(stub.clone())
    );

    mydia_media::configure_tools(Some(lookup));
    assert_eq!(mydia_media::find_tool("fpcalc"), Some(stub.clone()));
    assert!(Fpcalc.available());
    let result = Fpcalc
        .fingerprint(&source, 1.0, 3.0)
        .await
        .expect("the stub fingerprint");
    assert_eq!(result.hashes, vec![111, 222, 333]);
    assert!((result.frame_ms - 10_000.0).abs() < 1e-9);
    assert_eq!(result.window_start_ms, 1_000);

    // The stub ran with `fpcalc -raw -length <window> <wav>` on the WAV ffmpeg
    // decoded the window into.
    let invoked = std::fs::read_to_string(&marker).unwrap();
    let lines: Vec<&str> = invoked.lines().collect();
    assert_eq!(&lines[..3], ["-raw", "-length", "4"], "{invoked}");
    assert!(
        Path::new(lines[3])
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wav")),
        "{invoked}"
    );
    let decoded: u64 = lines[4].parse().unwrap();
    assert!(decoded > 1_000, "{decoded} bytes decoded for the stub");

    // The same setting stored in `config_settings`, with no `FPCALC_PATH`.
    let (stored, stored_marker) = write_fpcalc_stub(dir.path(), "stored-fpcalc", "444,555,666");
    execute_all(
        db.db(),
        &[&format!(
            "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
             VALUES ('{}', 'tools.fpcalc_path', '{}', 'tools', '{TS}', '{TS}')",
            Uuid::new_v4(),
            stored.display()
        )],
    )
    .await;
    let opts = LoadOptions {
        config_file: dir.path().join("missing-config.yml"),
        env: HashMap::from([("MYDIA_DATA_DIR".to_owned(), data_dir)]),
    };
    let config = load(&opts, db.db()).await.unwrap();
    let lookup = mydia_system::lookup_from_config(&config);
    assert_eq!(lookup.fpcalc.as_deref(), Some(stored.as_path()));
    mydia_media::configure_tools(Some(lookup));
    let result = Fpcalc
        .fingerprint(&source, 0.0, 3.0)
        .await
        .expect("the stored stub fingerprint");
    assert_eq!(result.hashes, vec![444, 555, 666]);
    assert!(
        std::fs::read_to_string(&stored_marker).is_ok(),
        "the stored path's stub ran"
    );
}

#[tokio::test]
async fn seasons_wait_for_durations_and_lone_files_need_chapters() {
    for backend in backends() {
        let e = Env::new(backend).await;
        let show = Fixture::new(e.db()).insert_show(Item::new("Show")).await;
        // Two of three files have no duration yet: the season waits.
        let ready = e.episode_file(show, 1, 1, Some(1440.0)).await;
        e.episode_file(show, 1, 2, None).await;
        e.episode_file(show, 1, 3, None).await;
        // A season of one file with no chapters settles on not_found.
        let lone = e.episode_file(show, 2, 1, Some(1440.0)).await;
        let stub = Stub::new(true);
        let d = e.detector(stub.clone());
        d.analyze_season(show, 1).await.unwrap();
        d.analyze_season(show, 2).await.unwrap();
        assert_eq!(
            e.file(ready).await.segment_analysis_state,
            "pending",
            "{backend:?}"
        );
        assert_eq!(e.file(lone).await.segment_analysis_state, "not_found");
        assert_eq!(stub.calls.load(Ordering::SeqCst), 0);
        assert_eq!(d.season_status(show, 2).await.unwrap().state, "not_found");
    }
}

fn ffmpeg(args: &[&str]) {
    let out = Command::new("ffmpeg").args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A 30 s file with `Intro` (0-5 s), `Part A` and `Credits` (25-30 s).
fn chaptered(dir: &Path) -> PathBuf {
    let src = synth::video(
        dir,
        "src",
        &Synth {
            seconds: 30,
            width: 160,
            height: 120,
            ..Synth::default()
        },
    );
    let meta = dir.join("chapters.txt");
    std::fs::write(
        &meta,
        ";FFMETADATA1\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=5000\ntitle=Intro\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=5000\nEND=25000\ntitle=Part A\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=25000\nEND=30000\ntitle=Credits\n",
    )
    .unwrap();
    let out = dir.join("chaptered.mkv");
    ffmpeg(&[
        "-v",
        "error",
        "-y",
        "-i",
        &src.display().to_string(),
        "-i",
        &meta.display().to_string(),
        "-map_metadata",
        "1",
        "-map_chapters",
        "1",
        "-c",
        "copy",
        &out.display().to_string(),
    ]);
    out
}

#[tokio::test]
async fn chapter_markers_resolve_a_lone_episode() {
    let Some(tools) = synth::require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = chaptered(scratch.path());
    for backend in backends() {
        let e = Env::new(backend).await;
        let show = Fixture::new(e.db()).insert_show(Item::new("Show")).await;
        let id = e.episode_file(show, 1, 1, Some(30.0)).await;
        std::fs::copy(&source, e.dir.path().join(format!("f/{id}.mkv"))).unwrap();
        let stub = Stub::new(true);
        let d = e.detector(stub.clone()).with_tools(Some(tools.clone()));
        d.analyze_season(show, 1).await.unwrap();
        let mut segs = e.segments(id).await;
        segs.sort_by_key(|s| s.start_ms);
        let got: Vec<_> = segs
            .iter()
            .map(|s| {
                (
                    s.r#type.as_str(),
                    s.start_ms,
                    s.end_ms,
                    s.source.as_str(),
                    s.confidence.0,
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("intro", 0, 5_000, "chapters", 1.0),
                ("credits", 25_000, 30_000, "chapters", 1.0)
            ],
            "{backend:?}"
        );
        assert_eq!(e.file(id).await.segment_analysis_state, "detected");
        assert_eq!(stub.calls.load(Ordering::SeqCst), 0);
    }
}

struct MapRoots(HashMap<Uuid, String>);

#[async_trait]
impl LibraryPathDirectory for MapRoots {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(vec![])
    }
    async fn get(&self, _id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(None)
    }
    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| self.0.get(id).map(|r| (*id, r.clone())))
            .collect())
    }
}

/// `Storage.media_input/1`: an episode on an `s3://` root resolves to a
/// presigned URL, so its chapters are read from the object.
#[tokio::test]
async fn chapter_markers_resolve_an_episode_on_an_s3_library() {
    let Some(tools) = synth::require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = chaptered(scratch.path());
    let fake = mydia_library::test_support::FakeS3::start("media").await;
    for backend in backends() {
        let e = Env::new(backend).await;
        let f = Fixture::new(e.db());
        let s3_lib = f.insert_library_path("s3://wasabi/media").await;
        let show = f.insert_show(Item::new("Show")).await;
        let ep = f.insert_episode_with(show, &Episode::new(1, 1)).await;
        let id = f
            .insert_episode_file(
                &[ep],
                File::new()
                    .library(s3_lib)
                    .metadata(json!({"duration": 30.0})),
            )
            .await;
        execute_all(
            e.db(),
            &[&format!(
                "UPDATE media_files SET analyzed_at = '{TS}' WHERE id = '{id}'"
            )],
        )
        .await;
        fake.put(
            &format!("media/f/{id}.mkv"),
            std::fs::read(&source).unwrap(),
        );
        let library =
            mydia_library::Library::new(e.db().clone(), e.clock.clone(), EventBus::new(16))
                .with_storage_backends(vec![fake.backend("wasabi")]);
        let d = SegmentDetector::new(e.db().clone(), e.clock.clone(), Stub::new(true))
            .with_library_paths(Arc::new(MapRoots(HashMap::from([(
                s3_lib,
                "s3://wasabi/media".to_owned(),
            )]))))
            .with_library(library)
            .with_generated_media_base(e.dir.path().join("generated"))
            .with_tools(Some(tools.clone()));
        d.analyze_season(show, 1).await.unwrap();
        let mut segs = e.segments(id).await;
        segs.sort_by_key(|s| s.start_ms);
        let got: Vec<_> = segs
            .iter()
            .map(|s| (s.r#type.as_str(), s.start_ms, s.end_ms, s.source.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("intro", 0, 5_000, "chapters"),
                ("credits", 25_000, 30_000, "chapters")
            ],
            "{backend:?}"
        );
        assert_eq!(e.file(id).await.segment_analysis_state, "detected");
    }
}

#[tokio::test]
async fn credits_end_snaps_to_the_last_black_frame() {
    let Some(tools) = synth::require_ffmpeg() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fade.mkv");
    ffmpeg(&[
        "-v",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=160x120:rate=24:duration=4",
        "-f",
        "lavfi",
        "-i",
        "color=black:size=160x120:rate=24:duration=2",
        "-filter_complex",
        "[0:v][1:v]concat=n=2:v=1[v]",
        "-map",
        "[v]",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        &path.display().to_string(),
    ]);
    let refined = boundary::refine_end(&tools, &path, 3_000).await;
    assert!((3_950..=4_050).contains(&refined), "refined to {refined}");
    // An unreadable file keeps the detected end.
    assert_eq!(
        boundary::refine_end(&tools, &dir.path().join("missing.mkv"), 3_000).await,
        3_000
    );
}

#[test]
fn consensus_needs_two_agreeing_matches() {
    let m = |s, e| Span {
        start_ms: s,
        end_ms: e,
    };
    let c = consensus(
        &[
            m(120_000, 210_000),
            m(121_000, 211_000),
            m(900_000, 990_000),
        ],
        5,
    )
    .unwrap();
    assert_eq!((c.start_ms, c.end_ms), (120_500, 210_500));
    assert!((c.confidence - 0.4).abs() < 1e-9);
    // A correct match and a spurious one do not agree.
    assert!(consensus(&[m(120_000, 210_000), m(900_000, 990_000)], 5).is_none());
    assert!(consensus(&[m(1, 2), m(1, 2)], 0).is_none());
    assert!(consensus(&[], 3).is_none());
}

#[test]
fn partners_spread_across_the_season() {
    let files: Vec<i32> = (1..=12).collect();
    assert_eq!(partners(&files, &1, 5), vec![2, 4, 6, 8, 10]);
    assert_eq!(partners(&[1, 2, 3], &2, 5), vec![1, 3]);
    assert!(partners(&[1], &1, 5).is_empty());
}

#[test]
fn windows_follow_the_runtime() {
    assert_eq!(window("intro", 1440.0), (0.0, 576.0));
    assert_eq!(window("intro", 3600.0), (0.0, 900.0));
    assert_eq!(window("credits", 1440.0), (1008.0, 432.0));
    assert_eq!(window("credits", 3600.0), (3000.0, 600.0));
}

#[test]
fn errors_render_as_elixir_terms() {
    assert_eq!(
        SegError::Atom("path_not_resolved").elixir(),
        ":path_not_resolved"
    );
    let e = SegError::Tool {
        tag: "fpcalc_error",
        code: 2,
        output: "bad \"file\"\n".into(),
    };
    assert_eq!(e.elixir(), r#"{:fpcalc_error, 2, "bad \"file\"\n"}"#);
}
