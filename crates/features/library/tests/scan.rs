//! Library scanning (`Mydia.Jobs.LibraryScanner`, `LibraryScanScheduler`)
//! on SQLite and Postgres, against real directories.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::{DbFloat, DbUuid};
use mydia_http::Feature as _;
use mydia_jobs::{Engine, Jobs, Worker};
use mydia_library::LibraryFeature;
use mydia_library::entities::media_segments;
use mydia_library::hooks::{
    LibraryPathData, LibraryPathDirectory, ScanRecord, SidecarReconcileFile, SidecarTally,
    SubtitleTrackData, SubtitleTracks,
};
use mydia_library::scan::{
    CandidateMatcher, LIBRARY_SCANNER, LibraryScanSchedulerWorker, LibraryScannerWorker,
    OutstandingCandidate, Scanner,
};
use mydia_library::{Library, PlayableFile};
use sea_orm::{
    ColumnTrait as _, ConnectionTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Statement,
};
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";
const FUTURE: &str = "2030-01-01T00:00:00Z";

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap()
}

#[derive(Default)]
struct Dir {
    paths: Mutex<Vec<LibraryPathData>>,
    records: Mutex<Vec<(Uuid, ScanRecord)>>,
}

#[async_trait]
impl LibraryPathDirectory for Dir {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self.paths.lock().unwrap().clone())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self
            .paths
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.id == id)
            .cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(self
            .paths
            .lock()
            .unwrap()
            .iter()
            .filter_map(|p| {
                let id = Uuid::parse_str(&p.id).ok()?;
                ids.contains(&id).then(|| (id, p.path.clone()))
            })
            .collect())
    }

    async fn record_scan(&self, id: Uuid, record: ScanRecord) -> Result<(), String> {
        self.records.lock().unwrap().push((id, record));
        Ok(())
    }
}

#[derive(Default)]
struct Matcher(Mutex<Vec<Vec<String>>>);

#[async_trait]
impl CandidateMatcher for Matcher {
    async fn match_and_ingest(
        &self,
        _lp: &LibraryPathData,
        candidates: Vec<OutstandingCandidate>,
    ) -> Result<usize, String> {
        self.0
            .lock()
            .unwrap()
            .push(candidates.into_iter().map(|c| c.relative_path).collect());
        Ok(1)
    }
}

fn data(id: Uuid, path: &str, kind: &str, auto_import: bool) -> LibraryPathData {
    LibraryPathData {
        id: id.to_string(),
        path: path.to_owned(),
        r#type: kind.to_owned(),
        monitored: true,
        scan_interval: None,
        last_scan_at: None,
        auto_organize: false,
        auto_import,
        write_nfo: false,
        auto_rename: false,
        tv_metadata_source: None,
    }
}

struct Env {
    _db: TestDb,
    db: Db,
    dir: Arc<Dir>,
    root: tempfile::TempDir,
    lib: Uuid,
    item: Uuid,
    scanner: Scanner,
    jobs: Arc<Jobs>,
}

async fn env(backend: mydia_db::Backend, kind: &str, auto_import: bool) -> Env {
    let test_db = TestDb::migrated(backend).await;
    let db = test_db.db().clone();
    let clock = Arc::new(FixedClock::new(now()));
    let root = tempfile::tempdir().unwrap();
    let lib = Uuid::new_v4();
    let item = Uuid::new_v4();
    let root_path = root.path().display().to_string();
    execute_all(
        &db,
        &[
            &format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{lib}', '{root_path}', '{kind}', '{TS}', '{TS}')"
            ),
            &format!(
                "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
                 VALUES ('{item}', 'movie', 'Parent', '{TS}', '{TS}')"
            ),
        ],
    )
    .await;
    let dir = Arc::new(Dir::default());
    dir.paths
        .lock()
        .unwrap()
        .push(data(lib, &root_path, kind, auto_import));
    let scanner = Scanner::new(db.clone(), clock.clone(), mydia_events::EventBus::new(16))
        .with_library_paths(dir.clone());
    let jobs = Arc::new(Jobs::new(db.clone(), clock));
    Env {
        _db: test_db,
        db,
        dir,
        root,
        lib,
        item,
        scanner,
        jobs,
    }
}

impl Env {
    fn put(&self, rel: &str, bytes: usize) {
        let path = self.root.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![0u8; bytes]).unwrap();
    }

    async fn row(&self, rel: &str, size: i64, extra: &str) -> Uuid {
        let id = Uuid::new_v4();
        let (names, values) = if extra.is_empty() {
            (String::new(), String::new())
        } else {
            let (n, v) = extra.split_once('=').unwrap();
            (format!(", {n}"), format!(", {v}"))
        };
        execute_all(
            &self.db,
            &[&format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, size, \
                 inserted_at, updated_at{names}) VALUES ('{id}', '{}', '{}', '{rel}', {size}, \
                 '{TS}', '{TS}'{values})",
                self.item, self.lib
            )],
        )
        .await;
        id
    }

    async fn query(&self, sql: &str) -> Vec<HashMap<String, Value>> {
        let backend = self.db.conn().get_database_backend();
        let rows = self
            .db
            .conn()
            .query_all_raw(Statement::from_string(backend, sql.to_owned()))
            .await
            .unwrap();
        rows.iter()
            .map(|r| {
                r.column_names()
                    .into_iter()
                    .map(|c| {
                        let v = r
                            .try_get::<Option<String>>("", &c)
                            .ok()
                            .flatten()
                            .map(Value::from)
                            .or_else(|| {
                                r.try_get::<Option<i64>>("", &c)
                                    .ok()
                                    .flatten()
                                    .map(Value::from)
                            })
                            .unwrap_or(Value::Null);
                        (c, v)
                    })
                    .collect()
            })
            .collect()
    }

    async fn file(&self, id: Uuid) -> HashMap<String, Value> {
        self.query(&format!(
            "SELECT relative_path, size, CAST(trashed_at AS TEXT) AS trashed_at, trashed_reason, \
             metadata, CAST(verified_at AS TEXT) AS verified_at FROM media_files WHERE id = '{id}'"
        ))
        .await
        .remove(0)
    }

    fn lp(&self) -> LibraryPathData {
        self.dir.paths.lock().unwrap()[0].clone()
    }

    fn statuses(&self) -> Vec<&'static str> {
        self.dir
            .records
            .lock()
            .unwrap()
            .iter()
            .map(|(_, r)| r.status)
            .collect()
    }
}

fn is_now(v: &Value) -> bool {
    let t = v.as_str().unwrap_or_default();
    t.starts_with("2026-09-01T12:00:00") || t.starts_with("2026-09-01 12:00:00")
}

#[tokio::test]
async fn scan_detects_new_modified_and_missing_files() {
    for backend in backends() {
        let e = env(backend, "movies", false).await;
        e.put("A/a.mkv", 10);
        e.put("B/b.MP4", 20);
        e.put("D/d.mkv", 5);
        e.put("D/d.srt", 5);
        e.put(".mydia-trash/x/x.mkv", 5);
        let a = e
            .row("A/a.mkv", 10, &format!("verified_at='{FUTURE}'"))
            .await;
        let b = e
            .row("B/b.MP4", 99, &format!("verified_at='{FUTURE}'"))
            .await;
        let c = e.row("C/c.mkv", 7, "metadata='{\"duration\":3.5}'").await;

        let summary = e.scanner.scan_library_path(&e.lp()).await.unwrap();
        assert_eq!(
            (
                summary.new_files,
                summary.modified_files,
                summary.deleted_files
            ),
            (1, 1, 1),
            "{backend:?}"
        );
        assert!(e.file(a).await["trashed_at"].is_null());
        let b = e.file(b).await;
        assert_eq!(b["size"], json!(20));
        assert!(is_now(&b["verified_at"]));
        let c = e.file(c).await;
        assert!(is_now(&c["trashed_at"]));
        assert_eq!(c["trashed_reason"], json!("missing"));
        let meta: Value = serde_json::from_str(c["metadata"].as_str().unwrap()).unwrap();
        assert_eq!(meta, json!({"duration": 3.5, "trashed_missing": true}));
        // auto_import is off: no candidate for the unknown d.mkv.
        assert!(e.query("SELECT id FROM import_candidates").await.is_empty());
        assert_eq!(e.statuses(), vec!["in_progress", "success"]);
        let records = e.dir.records.lock().unwrap();
        assert_eq!(records[1].1.at, Some(now()));
        assert_eq!(records[1].0, e.lib);
    }
}

#[tokio::test]
async fn scan_relinks_a_renamed_file_and_restores_a_reappearing_one() {
    for backend in backends() {
        let e = env(backend, "mixed", false).await;
        e.put("Heat (1995)/Heat.1995.1080p.mkv", 42);
        e.put("Alien/Alien.mkv", 8);
        let renamed = e.row("Heat (1995)/Heat (1995).mkv", 42, "").await;
        let trashed = e
            .row("Alien/Alien.mkv", 8, &format!("trashed_at='{TS}'"))
            .await;
        execute_all(
            &e.db,
            &[&format!(
                "UPDATE media_files SET trashed_reason = 'missing', \
                 metadata = '{{\"trashed_missing\":true,\"width\":1}}' WHERE id = '{trashed}'"
            )],
        )
        .await;

        let summary = e.scanner.scan_library_path(&e.lp()).await.unwrap();
        assert_eq!(
            (summary.new_files, summary.deleted_files),
            (1, 0),
            "{backend:?}: Elixir counts the restored path as new"
        );
        assert_eq!(summary.restored, 1);
        let r = e.file(renamed).await;
        assert_eq!(r["relative_path"], json!("Heat (1995)/Heat.1995.1080p.mkv"));
        assert!(r["trashed_at"].is_null());
        let t = e.file(trashed).await;
        assert!(t["trashed_at"].is_null());
        assert!(t["trashed_reason"].is_null());
        assert_eq!(t["metadata"], json!("{\"width\":1}"));
    }
}

#[tokio::test]
async fn auto_import_discovers_candidates_and_reaps_missing_ones() {
    for backend in backends() {
        let e = env(backend, "series", true).await;
        let matcher = Arc::new(Matcher::default());
        let scanner = e.scanner.clone().with_matcher(matcher.clone());
        e.put("The Office (2005)/Season 02/The.Office.S02E03.mkv", 3);
        e.put("Heat (1995)/Heat (1995).mkv", 4);
        execute_all(
            &e.db,
            &[&format!(
                "INSERT INTO import_candidates (id, library_path_id, relative_path, anchor_key, \
                 attempts, discovered_at, inserted_at, updated_at) VALUES ('{}', '{}', \
                 'gone.mkv', 'gone', 0, '{TS}', '{TS}', '{TS}')",
                Uuid::new_v4(),
                e.lib
            )],
        )
        .await;

        let summary = scanner.scan_library_path(&e.lp()).await.unwrap();
        assert_eq!(summary.reaped_candidates, 1, "{backend:?}");
        assert_eq!(summary.candidates, 1);
        assert_eq!(summary.auto_linked, 1);
        let rows = e
            .query(
                "SELECT relative_path, anchor_key, media_type, parsed_info, size, \
                 CAST(discovered_at AS TEXT) AS discovered_at FROM import_candidates",
            )
            .await;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(
            row["relative_path"],
            json!("The Office (2005)/Season 02/The.Office.S02E03.mkv")
        );
        assert_eq!(row["anchor_key"], json!("the office"));
        assert_eq!(row["media_type"], json!("tv_show"));
        assert_eq!(
            row["parsed_info"],
            json!(
                "{\"episodes\":[3],\"is_extra\":false,\"is_sample\":false,\"is_trailer\":false,\"season\":2,\"type\":\"tv_show\"}"
            )
        );
        assert!(is_now(&row["discovered_at"]));
        assert_eq!(
            *matcher.0.lock().unwrap(),
            vec![vec![
                "The Office (2005)/Season 02/The.Office.S02E03.mkv".to_owned()
            ]]
        );

        // A rescan keeps the candidate (first-seen time and all).
        execute_all(
            &e.db,
            &["UPDATE import_candidates SET provider_id = 'tmdb:1'"],
        )
        .await;
        let summary = scanner.scan_library_path(&e.lp()).await.unwrap();
        assert_eq!(summary.candidates, 1);
        let rows = e.query("SELECT provider_id FROM import_candidates").await;
        assert_eq!(rows[0]["provider_id"], json!("tmdb:1"));
    }
}

#[tokio::test]
async fn an_empty_or_missing_library_marks_nothing_missing() {
    for backend in backends() {
        let e = env(backend, "movies", false).await;
        let row = e.row("A/a.mkv", 10, "").await;
        let summary = e.scanner.scan_library_path(&e.lp()).await.unwrap();
        assert_eq!(summary.deleted_files, 0, "{backend:?}");
        assert!(e.file(row).await["trashed_at"].is_null());

        let mut lp = e.lp();
        lp.path = e.root.path().join("nope").display().to_string();
        let err = e.scanner.scan_library_path(&lp).await.unwrap_err();
        assert_eq!(err, format!("Library path does not exist: {}", lp.path));
        assert_eq!(
            e.statuses(),
            vec!["in_progress", "success", "in_progress", "failed"]
        );
        let records = e.dir.records.lock().unwrap();
        assert_eq!(records[3].1.error.as_deref(), Some(err.as_str()));
    }
}

#[tokio::test]
async fn the_scanner_job_scans_by_id_by_type_and_all_monitored() {
    for backend in backends() {
        let e = env(backend, "movies", false).await;
        e.put("a.mkv", 1);
        let engine = Engine::builder((*e.jobs).clone())
            .workers(vec![
                Arc::new(LibraryScannerWorker::new(e.scanner.clone())) as Arc<dyn Worker>
            ])
            .node("test")
            .manual()
            .build()
            .unwrap();
        for args in [
            json!({"library_path_id": e.lib.to_string()}),
            json!({"library_type": "movies"}),
            json!({}),
        ] {
            e.jobs.insert(LIBRARY_SCANNER.new_job(args)).await.unwrap();
            engine.drain("media").await.unwrap();
        }
        assert_eq!(e.statuses().len(), 6, "{backend:?}");
        // A second manual scan of a library already queued is a conflict.
        let first = e
            .jobs
            .insert(LIBRARY_SCANNER.new_job(json!({"library_path_id": "x"})))
            .await
            .unwrap();
        let second = e
            .jobs
            .insert(LIBRARY_SCANNER.new_job(json!({"library_path_id": "x"})))
            .await
            .unwrap();
        assert!(!first.conflict);
        assert!(second.conflict);
    }
}

#[tokio::test]
async fn the_scheduler_enqueues_jittered_scans_for_due_paths() {
    for backend in backends() {
        let e = env(backend, "movies", false).await;
        let never = Uuid::new_v4();
        let recent = Uuid::new_v4();
        let stale = Uuid::new_v4();
        {
            let mut paths = e.dir.paths.lock().unwrap();
            paths[0].scan_interval = None; // manual only
            let mut p = data(never, "/n", "movies", false);
            p.scan_interval = Some(3600);
            paths.push(p);
            let mut p = data(recent, "/r", "movies", false);
            p.scan_interval = Some(3600);
            p.last_scan_at = Some(now() - chrono::TimeDelta::seconds(60));
            paths.push(p);
            let mut p = data(stale, "/s", "movies", false);
            p.scan_interval = Some(3600);
            p.last_scan_at = Some(now() - chrono::TimeDelta::seconds(3600));
            paths.push(p);
            let mut p = data(Uuid::new_v4(), "/u", "movies", false);
            p.scan_interval = Some(1);
            p.monitored = false;
            paths.push(p);
        }
        let worker = LibraryScanSchedulerWorker::new(e.scanner.clone(), e.jobs.clone());
        let engine = Engine::builder((*e.jobs).clone())
            .workers(vec![Arc::new(worker) as Arc<dyn Worker>])
            .node("test")
            .manual()
            .build()
            .unwrap();
        e.jobs
            .insert(mydia_library::scan::LIBRARY_SCAN_SCHEDULER.new_job(json!({})))
            .await
            .unwrap();
        engine.drain("maintenance").await.unwrap();
        let rows = e
            .query(
                "SELECT CAST(args AS TEXT) AS args, CAST(state AS TEXT) AS state, queue, max_attempts FROM oban_jobs \
                 WHERE worker = 'Mydia.Jobs.LibraryScanner' ORDER BY id",
            )
            .await;
        let ids: Vec<String> = rows
            .iter()
            .map(|r| {
                let args: Value = serde_json::from_str(r["args"].as_str().unwrap()).unwrap();
                args["library_path_id"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(
            ids,
            vec![never.to_string(), stale.to_string()],
            "{backend:?}"
        );
        assert!(rows.iter().all(|r| r["state"] == json!("scheduled")));
        assert!(rows.iter().all(|r| r["queue"] == json!("media")));
    }
}

#[test]
fn the_feature_registers_the_scan_scheduler_cron() {
    let cron = LibraryFeature.cron();
    assert!(
        cron.iter()
            .any(|c| c.expr == "*/15 * * * *" && c.worker.name == "Mydia.Jobs.LibraryScanScheduler")
    );
}

#[derive(Default)]
struct SidecarHook(Mutex<Vec<SidecarReconcileFile>>);

#[async_trait]
impl SubtitleTracks for SidecarHook {
    async fn tracks(
        &self,
        _files: &[PlayableFile],
    ) -> Result<HashMap<Uuid, Vec<SubtitleTrackData>>, String> {
        Ok(HashMap::new())
    }

    async fn external(
        &self,
        _media_file_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<SubtitleTrackData>>, String> {
        Ok(HashMap::new())
    }

    async fn content(
        &self,
        _file: &PlayableFile,
        _track_id: &str,
        _format: &str,
    ) -> Option<String> {
        None
    }

    async fn reconcile_sidecars(
        &self,
        files: &[SidecarReconcileFile],
    ) -> Result<SidecarTally, String> {
        self.0.lock().unwrap().extend(files.iter().cloned());
        Ok(SidecarTally::default())
    }
}

#[tokio::test]
async fn scan_reconciles_sidecar_subtitles_through_the_library_service() {
    for backend in backends() {
        let e = env(backend, "movies", false).await;
        e.put("Movie (2010)/Movie.mkv", 4);
        e.put("Movie (2010)/Movie.en.srt", 20);
        let file_id = e.row("Movie (2010)/Movie.mkv", 4, "").await;
        let hook = Arc::new(SidecarHook::default());
        let lib = Library::new(
            e.db.clone(),
            Arc::new(FixedClock::new(now())),
            mydia_events::EventBus::new(16),
        )
        .with_library_paths(e.dir.clone())
        .with_subtitle_tracks(hook.clone());
        let scanner = e.scanner.clone().with_library(lib);
        scanner.scan_library_path(&e.lp()).await.unwrap();
        let calls = hook.0.lock().unwrap();
        assert_eq!(calls.len(), 1, "{backend:?}");
        assert_eq!(calls[0].media_file_id, file_id);
        assert_eq!(calls[0].media_basename, "Movie");
        assert_eq!(calls[0].entries.len(), 1);
        assert_eq!(calls[0].entries[0].name, "Movie.en.srt");
        assert_eq!(
            calls[0].entries[0].path,
            mydia_core::paths::to_stored(&e.root.path().join("Movie (2010)/Movie.en.srt"))
        );
        assert_eq!(calls[0].entries[0].content.as_deref(), Some(&[0u8; 20][..]));
    }
}

async fn edl_rows(e: &Env, file_id: Uuid) -> Vec<media_segments::Model> {
    media_segments::Entity::find()
        .filter(media_segments::Column::MediaFileId.eq(DbUuid(file_id)))
        .filter(media_segments::Column::Source.eq("edl"))
        .order_by_asc(media_segments::Column::StartMs)
        .all(e.db.conn())
        .await
        .unwrap()
}

fn edl_ranges(rows: &[media_segments::Model]) -> Vec<(i32, i32)> {
    rows.iter().map(|row| (row.start_ms, row.end_ms)).collect()
}

/// A successful scan adopts a `.edl` sidecar's commercial breaks, replaces
/// them when the sidecar changes, and reaps them when it is removed
/// (`EdlSidecars.reconcile_library/2`).
#[tokio::test]
async fn scan_reconciles_edl_commercial_segments() {
    for backend in backends() {
        let e = env(backend, "movies", false).await;
        e.put("Movie (2010)/Movie.mkv", 4);
        let sidecar = e.root.path().join("Movie (2010)/Movie.edl");
        std::fs::write(&sidecar, "0.00\t25.03\t0\r\n612.48\t735.10\t3\r\n").unwrap();
        let file_id = e.row("Movie (2010)/Movie.mkv", 4, "").await;
        let lib = Library::new(
            e.db.clone(),
            Arc::new(FixedClock::new(now())),
            mydia_events::EventBus::new(16),
        )
        .with_library_paths(e.dir.clone());
        let scanner = e.scanner.clone().with_library(lib);

        scanner.scan_library_path(&e.lp()).await.unwrap();
        let rows = edl_rows(&e, file_id).await;
        assert_eq!(
            edl_ranges(&rows),
            vec![(0, 25_030), (612_480, 735_100)],
            "{backend:?}"
        );
        for row in &rows {
            assert_eq!(row.r#type, "commercial", "{backend:?}");
            assert_eq!(row.source, "edl", "{backend:?}");
            assert_eq!(row.confidence, DbFloat(1.0), "{backend:?}");
        }

        std::fs::write(&sidecar, "100 200 3\n").unwrap();
        scanner.scan_library_path(&e.lp()).await.unwrap();
        assert_eq!(
            edl_ranges(&edl_rows(&e, file_id).await),
            vec![(100_000, 200_000)],
            "{backend:?}"
        );

        std::fs::remove_file(&sidecar).unwrap();
        scanner.scan_library_path(&e.lp()).await.unwrap();
        assert!(
            edl_rows(&e, file_id).await.is_empty(),
            "{backend:?}: a removed sidecar reaps its breaks"
        );
    }
}

/// An `s3://` library scans through the storage backend (one prefix
/// listing), detects new and missing objects, and reconciles sidecar
/// subtitles from the listed objects' bytes.
#[tokio::test]
async fn scan_walks_an_s3_library_and_reconciles_its_sidecars() {
    let fake = mydia_library::test_support::FakeS3::start("media").await;
    fake.put("media/Movie (2010)/Movie.mkv", vec![0u8; 4]);
    fake.put("media/Movie (2010)/Movie.en.srt", vec![7u8; 20]);
    fake.put("media/Other (2011)/Other.mkv", vec![0u8; 6]);
    for backend in backends() {
        let e = env(backend, "movies", false).await;
        let s3_lib = Uuid::new_v4();
        execute_all(
            &e.db,
            &[
                &format!(
                    "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                     VALUES ('{s3_lib}', 's3://wasabi/media', 'movies', '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                     size, verified_at, inserted_at, updated_at) VALUES ('{}', '{}', \
                     '{s3_lib}', 'Movie (2010)/Movie.mkv', 4, '{FUTURE}', '{TS}', '{TS}')",
                    Uuid::new_v4(),
                    e.item
                ),
            ],
        )
        .await;
        let gone = Uuid::new_v4();
        execute_all(
            &e.db,
            &[&format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 size, inserted_at, updated_at) VALUES ('{gone}', '{}', '{s3_lib}', \
                 'Gone (2001)/Gone.mkv', 9, '{TS}', '{TS}')",
                e.item
            )],
        )
        .await;
        let lp = data(s3_lib, "s3://wasabi/media", "movies", false);
        e.dir.paths.lock().unwrap().push(lp.clone());
        let hook = Arc::new(SidecarHook::default());
        let lib = Library::new(
            e.db.clone(),
            Arc::new(FixedClock::new(now())),
            mydia_events::EventBus::new(16),
        )
        .with_library_paths(e.dir.clone())
        .with_storage_backends(vec![fake.backend("wasabi")])
        .with_subtitle_tracks(hook.clone());
        let scanner = e.scanner.clone().with_library(lib);

        let summary = scanner.scan_library_path(&lp).await.unwrap();
        assert_eq!(
            (
                summary.new_files,
                summary.modified_files,
                summary.deleted_files
            ),
            (1, 0, 1),
            "{backend:?}"
        );
        let g = e.file(gone).await;
        assert!(is_now(&g["trashed_at"]), "{backend:?}");
        assert_eq!(g["trashed_reason"], json!("missing"));
        let calls = hook.0.lock().unwrap();
        let call = calls
            .iter()
            .find(|c| c.media_basename == "Movie")
            .expect("the S3 file's sidecars reach the subtitles hook");
        assert_eq!(call.entries.len(), 1);
        assert_eq!(call.entries[0].name, "Movie.en.srt");
        assert_eq!(
            call.entries[0].path,
            "s3://wasabi/media/Movie (2010)/Movie.en.srt"
        );
        assert_eq!(call.entries[0].content.as_deref(), Some(&[7u8; 20][..]));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_folder_loses_neither_files_nor_candidates() {
    use std::os::unix::fs::PermissionsExt as _;
    let set_mode = |path: &std::path::Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    for backend in backends() {
        let e = env(backend, "movies", false).await;
        e.put("Open/open.mkv", 10);
        e.put("Closed/film.mkv", 7);
        // The same size and file name as the hidden row: a rename, were the
        // hidden file known to be gone.
        e.put("Elsewhere/film.mkv", 7);
        let hidden = e.row("Closed/film.mkv", 7, "").await;
        let gone = e.row("Open/gone.mkv", 9, "").await;
        // A neighbour whose name only starts like the closed folder's.
        let neighbour = e.row("Closed Two/gone.mkv", 9, "").await;
        for path in ["Closed/new.mkv", "Open/new.mkv"] {
            execute_all(
                &e.db,
                &[&format!(
                    "INSERT INTO import_candidates (id, library_path_id, relative_path, \
                     anchor_key, attempts, dismissed_at, discovered_at, inserted_at, updated_at) \
                     VALUES ('{}', '{}', '{path}', 'k', 0, '{TS}', '{TS}', '{TS}', '{TS}')",
                    Uuid::new_v4(),
                    e.lib
                )],
            )
            .await;
        }
        let closed = e.root.path().join("Closed");
        set_mode(&closed, 0o000);
        if std::fs::read_dir(&closed).is_ok() {
            // Root reads everything.
            set_mode(&closed, 0o755);
            return;
        }

        let summary = e.scanner.scan_library_path(&e.lp()).await;
        set_mode(&closed, 0o755);
        let summary = summary.unwrap();
        assert_eq!(summary.deleted_files, 2, "{backend:?}");
        let row = e.file(hidden).await;
        assert!(row["trashed_at"].is_null(), "{backend:?}");
        assert_eq!(row["relative_path"], json!("Closed/film.mkv"));
        assert!(!e.file(gone).await["trashed_at"].is_null());
        assert!(!e.file(neighbour).await["trashed_at"].is_null());
        assert_eq!(summary.reaped_candidates, 1, "{backend:?}");
        let candidates = e.query("SELECT relative_path FROM import_candidates").await;
        assert_eq!(candidates[0]["relative_path"], json!("Closed/new.mkv"));
    }
}

/// The listing leaves the row's object out, and storage does not say whether
/// it exists.
#[tokio::test]
async fn an_s3_outage_marks_no_file_missing() {
    let fake = mydia_library::test_support::FakeS3::start("media").await;
    fake.put("media/Other (2011)/Other.mkv", vec![0u8; 6]);
    fake.set_object_status_override(Some(403));
    for backend in backends() {
        let e = env(backend, "movies", false).await;
        execute_all(
            &e.db,
            &["UPDATE library_paths SET path = 's3://wasabi/media'"],
        )
        .await;
        let row = e.row("Gone (2001)/Gone.mkv", 9, "").await;
        let lp = data(e.lib, "s3://wasabi/media", "movies", false);
        *e.dir.paths.lock().unwrap() = vec![lp.clone()];
        let lib = Library::new(
            e.db.clone(),
            Arc::new(FixedClock::new(now())),
            mydia_events::EventBus::new(16),
        )
        .with_library_paths(e.dir.clone())
        .with_storage_backends(vec![fake.backend("wasabi")]);
        let scanner = e.scanner.clone().with_library(lib);
        let summary = scanner.scan_library_path(&lp).await.unwrap();
        assert!(e.file(row).await["trashed_at"].is_null(), "{backend:?}");
        assert_eq!(summary.deleted_files, 0, "{backend:?}");
    }
}
