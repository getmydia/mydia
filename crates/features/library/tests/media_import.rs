//! `Mydia.Jobs.MediaImport` on both backends against real temporary
//! directories and a fake download importer.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::await_holding_lock,
    clippy::cast_possible_wrap,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, TimeZone as _, Utc};
use common::fakes::{FakeImporter, RecordingNotifier, TestPaths};
use common::{Episode, Fixture, Item, TS};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_jobs::{Job, JobState, JobState as State, Jobs, Outcome, UniqueStates, Worker as _};
use mydia_library::Library;
use mydia_library::hooks::{
    DownloadRecord, DownloadSourceFile, EpisodeSeasonKey, UpgradeDownloadInfo, UpgradeDownloads,
};
use mydia_library::imports::{MEDIA_IMPORT, MEDIA_REMATCH, MediaImportWorker};
use mydia_media::synth::{self, Synth};
use sea_orm::{ConnectionTrait as _, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap()
}

fn job(args: Value, attempt: i32, max_attempts: i32) -> Job {
    Job {
        id: 1,
        state: JobState::Executing,
        queue: "default".into(),
        worker: "Mydia.Jobs.MediaImport".into(),
        args,
        meta: json!({}),
        tags: Vec::new(),
        errors: Vec::new(),
        attempt,
        max_attempts,
        priority: 0,
        inserted_at: now(),
        scheduled_at: now(),
        attempted_at: Some(now()),
        attempted_by: Vec::new(),
        cancelled_at: None,
        completed_at: None,
        discarded_at: None,
    }
}

fn record(id: Uuid, media_item_id: Option<Uuid>, episode_id: Option<Uuid>) -> DownloadRecord {
    DownloadRecord {
        id,
        media_item_id,
        episode_id,
        library_path_id: None,
        title: "Release.Title.2024.1080p".into(),
        download_client: Some("TestClient".into()),
        download_client_id: Some("abc123".into()),
        completed_at: Some(now()),
        imported_at: None,
        removal_requested_at: None,
        match_status: None,
        metadata: Some(json!({})),
        path_mapping_remote_prefix: None,
        path_mapping_local_prefix: None,
        download_directory: None,
        job_folder_client: false,
    }
}

#[derive(Clone, Default)]
struct UpgradeDownloadsFixture {
    redundant_calls: Arc<std::sync::Mutex<Vec<(Uuid, Uuid)>>>,
}

#[async_trait::async_trait]
impl UpgradeDownloads for UpgradeDownloadsFixture {
    async fn occupying_media_item_ids(&self) -> Result<std::collections::HashSet<Uuid>, String> {
        Ok(std::collections::HashSet::new())
    }

    async fn occupying_episode_ids(&self) -> Result<std::collections::HashSet<Uuid>, String> {
        Ok(std::collections::HashSet::new())
    }

    async fn episodes_in_active_season_packs(
        &self,
        _episodes: &[EpisodeSeasonKey],
    ) -> Result<std::collections::HashSet<Uuid>, String> {
        Ok(std::collections::HashSet::new())
    }

    async fn upgrade_download(
        &self,
        _download_id: Uuid,
    ) -> Result<Option<UpgradeDownloadInfo>, String> {
        Ok(None)
    }

    async fn blacklist_upgrade_release(
        &self,
        _download_id: Uuid,
        _media_file_id: Option<Uuid>,
    ) -> Result<bool, String> {
        Ok(true)
    }

    async fn blacklist_redundant_upgrade(
        &self,
        download_id: Uuid,
        target_media_file_id: Uuid,
    ) -> Result<bool, String> {
        self.redundant_calls
            .lock()
            .unwrap()
            .push((download_id, target_media_file_id));
        Ok(true)
    }
}

struct Env {
    _test_db: TestDb,
    db: Db,
    _root: tempfile::TempDir,
    lp_id: Uuid,
    library_root: PathBuf,
    download_dir: PathBuf,
    importer: FakeImporter,
    upgrade: UpgradeDownloadsFixture,
    notifier: RecordingNotifier,
    lib: Library,
    jobs: Jobs,
    events: EventBus,
}

async fn env(backend: mydia_db::Backend, kind: &str) -> Env {
    env_at(backend, kind, None).await
}

/// `s3`: the library path is `s3://wasabi/media` on that fake server.
async fn env_at(
    backend: mydia_db::Backend,
    kind: &str,
    s3: Option<&mydia_library::test_support::FakeS3>,
) -> Env {
    let test_db = TestDb::migrated(backend).await;
    let db = test_db.db().clone();
    let root = tempfile::tempdir().unwrap();
    let library_root = root.path().join("library");
    let download_dir = root.path().join("downloads");
    std::fs::create_dir_all(&library_root).unwrap();
    std::fs::create_dir_all(&download_dir).unwrap();
    let lp_id = Uuid::new_v4();
    let library_path = if s3.is_some() {
        "s3://wasabi/media".to_owned()
    } else {
        library_root.display().to_string()
    };
    execute_all(
        &db,
        &[&format!(
            "INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at) \
             VALUES ('{lp_id}', '{library_path}', '{kind}', TRUE, '{TS}', '{TS}')"
        )],
    )
    .await;
    let paths = Arc::new(TestPaths::new(vec![TestPaths::lp(
        lp_id,
        &library_path,
        kind,
    )]));
    let importer = FakeImporter::default();
    let upgrade = UpgradeDownloadsFixture::default();
    let notifier = RecordingNotifier::default();
    let clock = Arc::new(FixedClock::new(now()));
    let events = EventBus::new(16);
    let lib = Library::new(db.clone(), clock.clone(), events.clone())
        .with_library_paths(paths)
        .with_download_importer(Arc::new(importer.clone()))
        .with_upgrade_downloads(Arc::new(upgrade.clone()))
        .with_media_server_notifier(Arc::new(notifier.clone()));
    let lib = match s3 {
        Some(fake) => lib.with_storage_backends(vec![fake.backend("wasabi")]),
        None => lib,
    };
    let jobs = Jobs::new(db.clone(), clock);
    Env {
        _test_db: test_db,
        db,
        _root: root,
        lp_id,
        library_root,
        download_dir,
        importer,
        upgrade,
        notifier,
        lib,
        jobs,
        events,
    }
}

/// The `media_file.imported` entries published since `rx` subscribed.
fn imported_events(
    rx: &mut tokio::sync::broadcast::Receiver<ActivityRecord>,
) -> Vec<ActivityRecord> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter(|record| record.kind == "media_file.imported")
        .collect()
}

impl Env {
    async fn perform(&self, args: Value, attempt: i32, max_attempts: i32) -> Outcome {
        let worker = MediaImportWorker::new(self.lib.clone()).with_jobs(self.jobs.clone());
        worker.perform(&job(args, attempt, max_attempts)).await
    }

    async fn query(&self, sql: &str) -> Vec<std::collections::HashMap<String, String>> {
        let rows = self
            .db
            .conn()
            .query_all_raw(Statement::from_string(
                self.db.conn().get_database_backend(),
                sql,
            ))
            .await
            .unwrap();
        rows.into_iter()
            .map(|row| {
                let mut map = std::collections::HashMap::new();
                for (i, col) in row.column_names().iter().enumerate() {
                    let value: Option<String> = row
                        .try_get_by_index::<Option<mydia_db::types::DbUuid>>(i)
                        .ok()
                        .flatten()
                        .map(|u| u.0.to_string())
                        .or_else(|| row.try_get_by_index::<Option<String>>(i).ok().flatten())
                        .or_else(|| {
                            row.try_get_by_index::<Option<i64>>(i)
                                .ok()
                                .flatten()
                                .map(|n| n.to_string())
                        })
                        .or_else(|| {
                            row.try_get_by_index::<Option<bool>>(i)
                                .ok()
                                .flatten()
                                .map(|b| b.to_string())
                        });
                    map.insert(col.clone(), value.unwrap_or_default());
                }
                map
            })
            .collect()
    }
}

fn write_source(env: &Env, relative: &str, bytes: &[u8]) -> DownloadSourceFile {
    let path = env.download_dir.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, bytes).unwrap();
    DownloadSourceFile {
        path: path.display().to_string(),
        size: Some(i64::try_from(bytes.len()).unwrap()),
    }
}

#[tokio::test]
async fn upgrade_import_resolves_supersedes_and_blacklists_redundant_target() {
    for backend in backends() {
        // Movie upgrade: no scorable current file, so the download's
        // upgrade_target_media_file_id is the fallback superseded pointer.
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let movie = fx
            .insert_movie(Item::new("The Matrix").year(1999).library(e.lp_id))
            .await;
        let old_id = Uuid::new_v4();
        execute_all(
            &e.db,
            &[&format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, size, inserted_at, updated_at)                  VALUES ('{old_id}', '{movie}', '{}', 'f/old.mkv', 5, '{TS}', '{TS}')",
                e.lp_id
            )],
        )
        .await;
        let download_id = Uuid::new_v4();
        let mut rec = record(download_id, Some(movie), None);
        rec.title = "The.Matrix.1999.1080p.BluRay".into();
        rec.metadata = Some(json!({"upgrade_target_media_file_id": old_id.to_string()}));
        e.importer.state.lock().unwrap().record = Some(rec);
        let source = write_source(&e, "The.Matrix.1999.1080p.x264.mkv", b"fresh-encode");
        e.importer.set_files(vec![source]);
        let outcome = e
            .perform(
                json!({"download_id": download_id, "partial": false}),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let rows = e
            .query("SELECT id, supersedes_media_file_id FROM media_files")
            .await;
        assert_eq!(rows.len(), 2, "{backend:?}");
        assert!(
            rows.iter().any(|row| row["id"] != old_id.to_string()
                && row["supersedes_media_file_id"] == old_id.to_string()),
            "{rows:?}"
        );

        // Episode upgrade: per-file lookup only, never the shared target.
        let e2 = env(backend, "series").await;
        let fx2 = Fixture::new(&e2.db);
        let show = fx2.insert_show(Item::new("Silo").library(e2.lp_id)).await;
        let episode = fx2
            .insert_episode_with(show, &Episode::new(1, 1).title("Pilot"))
            .await;
        let download_id = Uuid::new_v4();
        let mut rec = record(download_id, Some(show), Some(episode));
        rec.metadata = Some(json!({"upgrade_target_media_file_id": old_id.to_string()}));
        e2.importer.state.lock().unwrap().record = Some(rec);
        let source = write_source(&e2, "Silo.S01E01.Pilot.1080p.mkv", b"episode-one-payload");
        e2.importer.set_files(vec![source]);
        let outcome = e2
            .perform(
                json!({"download_id": download_id, "partial": false}),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let rows = e2
            .query("SELECT id, supersedes_media_file_id FROM media_files")
            .await;
        assert_eq!(rows.len(), 1, "{backend:?}");
        assert_eq!(rows[0]["supersedes_media_file_id"], "", "{rows:?}");

        // Redundant upgrade import onto the target at the same size:
        // blacklists the release and reuses the existing row.
        let e3 = env(backend, "movies").await;
        let fx3 = Fixture::new(&e3.db);
        let movie = fx3
            .insert_movie(Item::new("The Matrix").year(1999).library(e3.lp_id))
            .await;
        let target_id = Uuid::new_v4();
        let rel = "The Matrix (1999)/The.Matrix.1999.1080p.x264.mkv";
        let target_path = e3.library_root.join(rel);
        std::fs::create_dir_all(target_path.parent().unwrap()).unwrap();
        std::fs::write(&target_path, b"same-bytes").unwrap();
        execute_all(
            &e3.db,
            &[&format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, size, inserted_at, updated_at)                  VALUES ('{target_id}', '{movie}', '{}', '{rel}', 10, '{TS}', '{TS}')",
                e3.lp_id
            )],
        )
        .await;
        let download_id = Uuid::new_v4();
        let mut rec = record(download_id, Some(movie), None);
        rec.title = "The.Matrix.1999.1080p.BluRay".into();
        rec.metadata = Some(json!({"upgrade_target_media_file_id": target_id.to_string()}));
        e3.importer.state.lock().unwrap().record = Some(rec);
        let source = write_source(&e3, "The.Matrix.1999.1080p.x264.mkv", b"same-bytes");
        e3.importer.set_files(vec![source]);
        let outcome = e3
            .perform(
                json!({"download_id": download_id, "partial": false}),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        assert_eq!(
            e3.upgrade.redundant_calls.lock().unwrap().as_slice(),
            &[(download_id, target_id)],
            "{backend:?}"
        );
        let rows = e3.query("SELECT id FROM media_files").await;
        assert_eq!(rows.len(), 1, "{backend:?}");
        assert_eq!(rows[0]["id"], target_id.to_string());
    }
}

/// `Paths.build_destination_path/2` with `prefer_file_id: upgrade_target_id/1`:
/// a movie upgrade lands in the folder the replaced file occupies, while any
/// other import of the movie goes to the item's fullest folder.
#[tokio::test]
async fn upgrade_import_chooses_the_replaced_files_folder_over_the_fullest_one() {
    const FULL: &str = "The Matrix (1999)";
    const OLD: &str = "The Matrix (1999) [tmdbid-603]";
    for backend in backends() {
        for (upgrade, expected) in [(false, FULL), (true, OLD)] {
            let e = env(backend, "movies").await;
            let fx = Fixture::new(&e.db);
            let movie = fx
                .insert_movie(Item::new("The Matrix").year(1999).library(e.lp_id))
                .await;
            let target_id = Uuid::new_v4();
            // Two files in the fullest folder, the file to replace alone in the other.
            for (id, rel) in [
                (Uuid::new_v4(), format!("{FULL}/The.Matrix.1999.720p.mkv")),
                (Uuid::new_v4(), format!("{FULL}/The.Matrix.1999.480p.mkv")),
                (target_id, format!("{OLD}/The.Matrix.1999.1080p.mkv")),
            ] {
                execute_all(
                    &e.db,
                    &[&format!(
                        "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, size, inserted_at, updated_at) \
                         VALUES ('{id}', '{movie}', '{}', '{rel}', 5, '{TS}', '{TS}')",
                        e.lp_id
                    )],
                )
                .await;
            }
            let download_id = Uuid::new_v4();
            let mut rec = record(download_id, Some(movie), None);
            rec.title = "The.Matrix.1999.2160p.BluRay".into();
            rec.metadata = Some(if upgrade {
                json!({"upgrade_target_media_file_id": target_id.to_string()})
            } else {
                json!({})
            });
            e.importer.state.lock().unwrap().record = Some(rec);
            let source = write_source(&e, "The.Matrix.1999.2160p.x265.mkv", b"fresh-encode");
            e.importer.set_files(vec![source]);
            let outcome = e
                .perform(
                    json!({"download_id": download_id, "partial": false}),
                    1,
                    1000,
                )
                .await;
            assert_eq!(outcome, Outcome::Ok, "{backend:?} upgrade={upgrade}");
            let rows = e
                .query("SELECT relative_path FROM media_files WHERE relative_path LIKE '%2160p%'")
                .await;
            assert_eq!(rows.len(), 1, "{backend:?} upgrade={upgrade}: {rows:?}");
            assert_eq!(
                rows[0]["relative_path"]
                    .rsplit_once('/')
                    .map(|(dir, _)| dir),
                Some(expected),
                "{backend:?} upgrade={upgrade}"
            );
        }
    }
}

#[test]
fn worker_defs_match_elixir() {
    assert_eq!(MEDIA_IMPORT.name, "Mydia.Jobs.MediaImport");
    assert_eq!(MEDIA_IMPORT.queue, "default");
    assert_eq!(MEDIA_IMPORT.max_attempts, 1000);
    let unique = MEDIA_IMPORT.unique.expect("unique");
    assert_eq!(unique.period, mydia_jobs::Period::Seconds(600));
    assert_eq!(unique.keys, &["download_id", "partial"]);
    assert_eq!(unique.states, UniqueStates::Incomplete);

    assert_eq!(MEDIA_REMATCH.name, "Mydia.Jobs.MediaRematch");
    assert_eq!(MEDIA_REMATCH.queue, "default");
    assert_eq!(MEDIA_REMATCH.max_attempts, 10);
    let unique = MEDIA_REMATCH.unique.expect("unique");
    assert_eq!(unique.period, mydia_jobs::Period::Infinity);
    assert_eq!(unique.keys, &["download_id"]);
    assert_eq!(
        unique.states,
        UniqueStates::List(&[
            State::Suspended,
            State::Available,
            State::Scheduled,
            State::Retryable,
            State::Executing,
        ])
    );
}

#[tokio::test]
async fn movie_import_places_file_and_updates_download() {
    for backend in backends() {
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let movie = fx
            .insert_movie(Item::new("The Matrix").year(1999).library(e.lp_id))
            .await;
        let download_id = Uuid::new_v4();
        let mut rec = record(download_id, Some(movie), None);
        rec.title = "The.Matrix.1999.1080p.BluRay".into();
        e.importer.state.lock().unwrap().record = Some(rec);
        let source = write_source(&e, "The.Matrix.1999.1080p.x264.mkv", b"video-bytes");
        e.importer.set_files(vec![source.clone()]);

        let outcome = e
            .perform(
                json!({"download_id": download_id, "partial": false}),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        let rel = "The Matrix (1999)/The.Matrix.1999.1080p.x264.mkv";
        assert!(
            e.library_root.join(rel).exists(),
            "{backend:?} destination missing"
        );
        assert!(
            std::path::Path::new(&source.path).exists(),
            "seeding torrent source kept"
        );
        let files = e
            .query(
                "SELECT relative_path, media_item_id, episode_id, size, resolution, codec, metadata \
                 FROM media_files",
            )
            .await;
        assert_eq!(files.len(), 1, "{backend:?}");
        assert_eq!(files[0]["relative_path"], rel);
        assert_eq!(files[0]["media_item_id"], movie.to_string());
        assert_eq!(files[0]["episode_id"], "");
        assert_eq!(files[0]["size"], source.size.unwrap().to_string());
        assert_eq!(files[0]["resolution"], "1080p");
        assert_eq!(files[0]["codec"], "x264");
        let metadata: Value = serde_json::from_str(&files[0]["metadata"]).unwrap();
        assert_eq!(
            metadata["imported_from_download_id"],
            json!(download_id.to_string())
        );
        assert_eq!(metadata["download_client"], json!("TestClient"));

        let state = e.importer.state.lock().unwrap();
        assert_eq!(state.successes.len(), 1, "{backend:?}");
        let success = &state.successes[0];
        assert_eq!(success.imported_at, now());
        assert_eq!(success.match_status, None);
        assert!(success.clear_retry);
        assert_eq!(
            success.metadata.as_ref().unwrap()["import_placement"],
            json!({"method": "hardlink"})
        );
        assert!(state.removed_from_client, "{backend:?}");
        assert!(state.failures.is_empty());
        // `MediaImport.finish_import/6` ends with `MediaServerNotifier.notify_all()`.
        assert_eq!(e.notifier.calls(), vec![None], "{backend:?}");
    }
}

/// Recording the import comes before anything that lets go of the torrent, and
/// a failure to record it fails the attempt, so the import runs again.
#[tokio::test]
async fn an_import_that_cannot_be_recorded_fails_and_keeps_the_torrent() {
    for backend in backends() {
        for targeted in [false, true] {
            let label = format!("{backend:?} targeted: {targeted}");
            let e = env(backend, "movies").await;
            let fx = Fixture::new(&e.db);
            let movie = fx
                .insert_movie(Item::new("Harbor Lights").year(1999).library(e.lp_id))
                .await;
            let download_id = Uuid::new_v4();
            e.importer.state.lock().unwrap().record = Some(record(download_id, Some(movie), None));
            e.importer.set_consumes(true);
            let source = write_source(&e, "Harbor.Lights.1999.1080p.x264.mkv", b"video-bytes");
            e.importer.set_files(vec![source.clone()]);
            let mut args = json!({"download_id": download_id, "partial": false});
            if targeted {
                args["target_files"] = json!([{"path": source.path}]);
            }

            e.importer.state.lock().unwrap().fail_import_success = true;
            let outcome = e.perform(args.clone(), 1, 1000).await;
            assert!(matches!(outcome, Outcome::Error(_)), "{label}: {outcome:?}");
            {
                let state = e.importer.state.lock().unwrap();
                assert!(!state.removed_from_client, "{label}");
                assert_eq!(state.failures.len(), 1, "{label}");
                assert!(!state.failures[0].1.terminal, "{label}");
            }
            assert!(std::path::Path::new(&source.path).exists(), "{label}");

            // The next attempt finds the file in place and finishes.
            e.importer.state.lock().unwrap().fail_import_success = false;
            let outcome = e.perform(args, 2, 1000).await;
            assert_eq!(outcome, Outcome::Ok, "{label}");
            let state = e.importer.state.lock().unwrap();
            assert_eq!(state.successes.len(), 1, "{label}");
            if !targeted {
                assert!(state.removed_after_import, "{label}");
            }
            drop(state);
            let files = e.query("SELECT relative_path FROM media_files").await;
            assert_eq!(files.len(), 1, "{label}");
        }
    }
}

/// The retry finds the episodes the failed attempt placed and finishes with
/// them.
#[tokio::test]
async fn a_season_pack_that_could_not_be_recorded_finishes_on_the_retry() {
    for backend in backends() {
        let e = env(backend, "series").await;
        let fx = Fixture::new(&e.db);
        let show = Item::new("Quiet Harbor").library(e.lp_id);
        let show = fx.insert_show(show).await;
        for number in 1..=2 {
            fx.insert_episode_with(show, &Episode::new(1, number)).await;
        }
        let files = vec![
            write_source(&e, "Quiet.Harbor.S01E01.1080p.mkv", b"episode-one"),
            write_source(&e, "Quiet.Harbor.S01E02.1080p.mkv", b"episode-two!"),
        ];
        let download_id = Uuid::new_v4();
        let mut rec = record(download_id, Some(show), None);
        rec.metadata = Some(json!({"season_pack": true, "season_number": 1}));
        e.importer.state.lock().unwrap().record = Some(rec);
        e.importer.set_files(files);
        let args = json!({"download_id": download_id, "partial": false});

        e.importer.state.lock().unwrap().fail_import_success = true;
        let outcome = e.perform(args, 1, 1000).await;
        assert!(matches!(outcome, Outcome::Error(_)), "{backend:?}");
        e.importer.state.lock().unwrap().fail_import_success = false;
        // A job queued before full imports said `"partial": false`.
        let args = json!({"download_id": download_id});
        let outcome = e.perform(args, 2, 1000).await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        assert_eq!(e.importer.state.lock().unwrap().successes.len(), 1);
        let rows = e.query("SELECT id FROM media_files").await;
        assert_eq!(rows.len(), 2, "{backend:?}");
    }
}

/// Neither is a verdict about the files: one waits for them, the other asks
/// again.
#[tokio::test]
async fn an_unfetched_download_waits_and_unreadable_settings_are_retried() {
    for backend in backends() {
        let e = env(backend, "movies").await;
        let download_id = Uuid::new_v4();
        e.importer.state.lock().unwrap().record = Some(record(download_id, None, None));
        let args = json!({"download_id": download_id, "partial": false});

        e.importer.set_list_error("remote_fetch_pending");
        let outcome = e.perform(args.clone(), 5, 1000).await;
        assert_eq!(outcome, Outcome::Snooze(300), "{backend:?}");
        // The fetch gave up and recorded why, which the import leaves alone.
        e.importer.set_list_error("remote_fetch_failed");
        let outcome = e.perform(args.clone(), 5, 1000).await;
        let expected = Outcome::Cancel(":remote_fetch_failed".into());
        assert_eq!(outcome, expected, "{backend:?}");
        assert!(e.importer.state.lock().unwrap().failures.is_empty());

        // The fifth attempt, past the third that ends a "client removed".
        e.importer.set_list_error("database_error");
        let outcome = e.perform(args.clone(), 5, 1000).await;
        assert_eq!(outcome, Outcome::Error(":database_error".into()));
        e.importer.state.lock().unwrap().consumes_error = Some("database_error".into());
        let outcome = e.perform(args, 5, 1000).await;
        assert_eq!(outcome, Outcome::Error(":database_error".into()));
        let state = e.importer.state.lock().unwrap();
        assert_eq!(state.failures.len(), 2, "{backend:?}");
        assert!(state.failures.iter().all(|(_, failure)| !failure.terminal));
    }
}

/// An early import a stopped server left `executing` runs nowhere, so the full
/// import must not wait for it.
#[tokio::test]
async fn a_left_behind_early_import_does_not_hold_the_full_import() {
    for backend in backends() {
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let movie = fx
            .insert_movie(Item::new("Harbor Lights").year(1999).library(e.lp_id))
            .await;
        let download_id = Uuid::new_v4();
        e.importer.state.lock().unwrap().record = Some(record(download_id, Some(movie), None));
        let source = write_source(&e, "Harbor.Lights.1999.1080p.x264.mkv", b"video-bytes");
        e.importer.set_files(vec![source]);
        let early = MEDIA_IMPORT.new_job(json!({"download_id": download_id, "partial": true}));
        let early = e.jobs.insert(early).await.unwrap().job.id;
        let sql = format!("UPDATE oban_jobs SET state = 'executing' WHERE id = {early}");
        execute_all(&e.db, &[&sql]).await;

        let args = json!({"download_id": download_id, "partial": false});
        assert_eq!(e.perform(args, 1, 1000).await, Outcome::Ok, "{backend:?}");
        assert_eq!(e.importer.state.lock().unwrap().successes.len(), 1);
    }
}

#[tokio::test]
async fn tv_episode_resolves_and_unresolved_files_are_flagged() {
    for backend in backends() {
        let e = env(backend, "series").await;
        let fx = Fixture::new(&e.db);
        let show = fx.insert_show(Item::new("Silo").library(e.lp_id)).await;
        let episode = fx
            .insert_episode_with(show, &Episode::new(1, 1).title("Pilot"))
            .await;
        let download_id = Uuid::new_v4();
        e.importer.state.lock().unwrap().record =
            Some(record(download_id, Some(show), Some(episode)));
        let source = write_source(&e, "Silo.S01E01.Pilot.1080p.mkv", b"episode-one-payload");
        e.importer.set_files(vec![source]);

        let outcome = e
            .perform(
                json!({"download_id": download_id, "partial": false}),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let files = e
            .query("SELECT relative_path, episode_id, media_item_id FROM media_files")
            .await;
        assert_eq!(files.len(), 1, "{backend:?}");
        assert_eq!(
            files[0]["relative_path"],
            "Silo/Season 01/Silo.S01E01.Pilot.1080p.mkv"
        );
        assert_eq!(files[0]["episode_id"], episode.to_string());
        assert_eq!(files[0]["media_item_id"], "");
        let links = e
            .query("SELECT media_file_id, episode_id FROM media_file_episodes")
            .await;
        assert_eq!(links.len(), 1, "{backend:?}");
        assert_eq!(links[0]["episode_id"], episode.to_string());

        // A file naming an episode the show lacks is unresolved.
        let e2 = env(backend, "series").await;
        let fx = Fixture::new(&e2.db);
        let show = fx
            .insert_show(Item::new("Quiet Harbor").library(e2.lp_id))
            .await;
        let download_id = Uuid::new_v4();
        e2.importer.state.lock().unwrap().record = Some(record(download_id, Some(show), None));
        let source = write_source(&e2, "Quiet.Harbor.S02E05.1080p.WEB.mkv", b"episode-payload");
        e2.importer.set_files(vec![source]);
        let outcome = e2
            .perform(
                json!({"download_id": download_id, "partial": false}),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Error(":all_files_unresolved".into()));
        assert!(e2.query("SELECT id FROM media_files").await.is_empty());
        let state = e2.importer.state.lock().unwrap();
        assert_eq!(state.unresolved_updates.len(), 1, "{backend:?}");
        let metadata = &state.unresolved_updates[0].1;
        let unresolved = metadata["unresolved_files"].as_array().unwrap();
        assert_eq!(unresolved.len(), 1);
        assert_eq!(unresolved[0]["name"], "Quiet.Harbor.S02E05.1080p.WEB.mkv");
        assert_eq!(unresolved[0]["parsed_season"], 2);
        assert_eq!(unresolved[0]["parsed_episode"], 5);
        let snapshot = &state.metadata_updates.last().unwrap().1;
        assert_eq!(snapshot["import_candidates"][0]["skip_reason"], Value::Null);
        assert!(snapshot["import_candidates_at"].is_string());
        assert_eq!(state.successes.len(), 0);
        assert!(!state.failures.last().unwrap().1.terminal);
    }
}

#[tokio::test]
async fn failures_classify_terminal_and_record_reason() {
    for backend in backends() {
        // Path mapping mismatch is terminal on the first attempt.
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let movie = fx.insert_movie(Item::new("Film").library(e.lp_id)).await;
        let download_id = Uuid::new_v4();
        e.importer.state.lock().unwrap().record = Some(record(download_id, Some(movie), None));
        e.importer
            .set_list_error("path_mapping_mismatch:/no/such/path");
        let outcome = e
            .perform(json!({"download_id": download_id}), 1, 1000)
            .await;
        assert_eq!(
            outcome,
            Outcome::Cancel("{:path_mapping_mismatch, \"/no/such/path\"}".into())
        );
        let state = e.importer.state.lock().unwrap();
        let failure = &state.failures[0].1;
        assert!(failure.terminal);
        assert_eq!(failure.attempt, 1);
        assert_eq!(
            failure.failure_reason.as_deref(),
            Some("path_mapping_mismatch")
        );
        assert_eq!(failure.reported_path.as_deref(), Some("/no/such/path"));
        assert!(failure.message.contains("can't access the download path"));
        drop(state);

        // No importable files: terminal, snapshot candidates stored.
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let movie = fx.insert_movie(Item::new("Film").library(e.lp_id)).await;
        let download_id = Uuid::new_v4();
        e.importer.state.lock().unwrap().record = Some(record(download_id, Some(movie), None));
        let source = write_source(&e, "Movie.2024.1080p.exe", b"not video");
        e.importer.set_files(vec![source]);
        let outcome = e
            .perform(json!({"download_id": download_id}), 1, 1000)
            .await;
        assert_eq!(outcome, Outcome::Cancel(":no_importable_files".into()));
        let state = e.importer.state.lock().unwrap();
        let failure = &state.failures[0].1;
        assert!(failure.terminal);
        assert_eq!(
            failure.failure_reason.as_deref(),
            Some("no_importable_files")
        );
        assert!(
            failure
                .message
                .starts_with("No importable files found for movie")
        );
        let snapshot = &state.metadata_updates.last().unwrap().1;
        assert_eq!(
            snapshot["import_candidates"][0]["skip_reason"],
            "not_video_extension"
        );
        assert!(snapshot["import_candidates"][0].get("probe").is_none());
        drop(state);

        // path_not_found retries until attempt 3, then cancels.
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let movie = fx.insert_movie(Item::new("Film").library(e.lp_id)).await;
        let download_id = Uuid::new_v4();
        e.importer.state.lock().unwrap().record = Some(record(download_id, Some(movie), None));
        e.importer.set_list_error("path_not_found:/missing/leaf");
        let first = e
            .perform(json!({"download_id": download_id}), 1, 1000)
            .await;
        assert_eq!(
            first,
            Outcome::Error("{:path_not_found, \"/missing/leaf\"}".into())
        );
        let second = e
            .perform(json!({"download_id": download_id}), 3, 1000)
            .await;
        assert_eq!(
            second,
            Outcome::Cancel("{:path_not_found, \"/missing/leaf\"}".into())
        );
        let state = e.importer.state.lock().unwrap();
        assert!(!state.failures[0].1.terminal);
        assert!(state.failures[1].1.terminal);
        assert!(
            state.failures[0]
                .1
                .message
                .contains("Download path not found")
        );
        drop(state);

        // Snooze retry scheduling for incomplete downloads.
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let movie = fx.insert_movie(Item::new("Film").library(e.lp_id)).await;
        let download_id = Uuid::new_v4();
        let mut rec = record(download_id, Some(movie), None);
        rec.completed_at = None;
        e.importer.state.lock().unwrap().record = Some(rec);
        let outcome = e
            .perform(
                json!({"download_id": download_id, "partial": false}),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Ok);
        let scheduled = e
            .jobs
            .history(&mydia_jobs::HistoryFilter {
                worker: Some("Mydia.Jobs.MediaImport".into()),
                state: Some(State::Scheduled),
                limit: 10,
                offset: 0,
            })
            .await
            .unwrap();
        assert_eq!(scheduled.len(), 1, "{backend:?}");
        assert_eq!(scheduled[0].arg("snooze_count"), Some(&json!(1)));
        assert_eq!(scheduled[0].arg("partial"), Some(&json!(false)));
        assert_eq!(scheduled[0].queue, "default");

        // 12th snooze marks failure and errors.
        let outcome = e
            .perform(
                json!({"download_id": download_id, "snooze_count": 12}),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Error(":download_not_completed".into()));
        let state = e.importer.state.lock().unwrap();
        let failure = &state.failures[0].1;
        assert_eq!(
            failure.failure_reason.as_deref(),
            Some("download_not_completed")
        );
        assert!(!failure.terminal);
        assert!(failure.message.contains("not yet complete"));
    }
}

#[tokio::test]
async fn extension_rejected_video_file_records_content_probe_verdict() {
    let Some(_tools) = synth::require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let movie = fx.insert_movie(Item::new("Film").library(e.lp_id)).await;
        let download_id = Uuid::new_v4();
        e.importer.state.lock().unwrap().record = Some(record(download_id, Some(movie), None));

        let generated = synth::video(
            &e.download_dir,
            "payload",
            &Synth {
                container: "mp4",
                ..Synth::default()
            },
        );
        let rejected = e.download_dir.join("Obfuscated.Release.bin");
        std::fs::rename(&generated, &rejected).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&rejected)
            .unwrap()
            .set_len(10_485_761)
            .unwrap();
        let size = i64::try_from(std::fs::metadata(&rejected).unwrap().len()).unwrap();
        e.importer.set_files(vec![DownloadSourceFile {
            path: rejected.display().to_string(),
            size: Some(size),
        }]);

        let outcome = e
            .perform(json!({"download_id": download_id}), 1, 1000)
            .await;
        assert_eq!(
            outcome,
            Outcome::Cancel(":no_importable_files".into()),
            "{backend:?}"
        );
        let state = e.importer.state.lock().unwrap();
        let snapshot = &state.metadata_updates.last().unwrap().1;
        let candidate = &snapshot["import_candidates"][0];
        assert_eq!(
            candidate["skip_reason"], "not_video_extension",
            "{backend:?}"
        );
        assert_eq!(candidate["probe"]["status"], "media", "{backend:?}");
        assert_eq!(
            candidate["probe"]["detail"], "mov,mp4,m4a,3gp,3g2,mj2, 0:02, h264",
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn targeted_and_early_imports_use_target_files() {
    for backend in backends() {
        // Targeted import: bypasses the extension filter and clears retry metadata.
        let e = env(backend, "series").await;
        let fx = Fixture::new(&e.db);
        let show = fx.insert_show(Item::new("Silo").library(e.lp_id)).await;
        let episode = fx
            .insert_episode_with(show, &Episode::new(1, 1).title("Pilot"))
            .await;
        let download_id = Uuid::new_v4();
        e.importer.state.lock().unwrap().record = Some(record(download_id, Some(show), None));
        let source = write_source(&e, "A1B2C3.bin", b"obfuscated-payload");
        let outcome = e
            .perform(
                json!({
                    "download_id": download_id,
                    "target_files": [{"path": source.path, "episode_id": episode}],
                    "use_hardlinks": true,
                }),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let files = e
            .query("SELECT relative_path, episode_id FROM media_files")
            .await;
        assert_eq!(files.len(), 1, "{backend:?}");
        assert_eq!(files[0]["relative_path"], "Silo/Season 01/A1B2C3.bin");
        assert_eq!(files[0]["episode_id"], episode.to_string());
        let state = e.importer.state.lock().unwrap();
        assert_eq!(state.successes.len(), 1);
        let metadata = state.successes[0].metadata.as_ref().unwrap();
        assert!(metadata.get("unresolved_files").is_none());
        assert!(metadata.get("import_candidates").is_none());
        drop(state);
        // A targeted import notifies the media servers too.
        assert_eq!(e.notifier.calls(), vec![None], "{backend:?}");

        // Partial (early) import: places files, keeps imported_at nil and
        // records early_imported metadata.
        let e = env(backend, "series").await;
        let fx = Fixture::new(&e.db);
        let show = fx.insert_show(Item::new("Silo").library(e.lp_id)).await;
        let ep1 = fx
            .insert_episode_with(show, &Episode::new(1, 1).title("Pilot"))
            .await;
        let ep2 = fx
            .insert_episode_with(show, &Episode::new(1, 2).title("Second"))
            .await;
        let download_id = Uuid::new_v4();
        let mut rec = record(download_id, Some(show), None);
        rec.completed_at = None;
        rec.metadata = Some(json!({"season_pack": true, "season_number": 1}));
        e.importer.state.lock().unwrap().record = Some(rec);
        let source = write_source(&e, "Silo.S01E01.Pilot.1080p.mkv", b"early-episode-payload");
        let missing = e
            .download_dir
            .join("Silo.S01E02.gone.mkv")
            .display()
            .to_string();
        let outcome = e
            .perform(
                json!({
                    "download_id": download_id,
                    "target_files": [
                        {"path": source.path, "episode_id": ep1},
                        {"path": missing, "episode_id": ep2},
                    ],
                    "partial": true,
                    "use_hardlinks": true,
                }),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let state = e.importer.state.lock().unwrap();
        assert!(state.successes.is_empty());
        assert_eq!(state.metadata_updates.len(), 1, "{backend:?}");
        let metadata = &state.metadata_updates[0].1;
        assert_eq!(metadata["early_imported_paths"], json!([source.path]));
        assert_eq!(
            metadata["early_imported_episode_ids"],
            json!([ep1.to_string()])
        );
        assert_eq!(metadata["early_import_failed_paths"], json!([missing]));
        assert_eq!(metadata["season_pack"], true);
        drop(state);
        // A partial import that placed a file notifies once.
        assert_eq!(e.notifier.calls(), vec![None], "{backend:?}");
        assert!(std::path::Path::new(&source.path).exists());
        assert_eq!(e.query("SELECT id FROM media_files").await.len(), 1);
        assert_eq!(
            e.query("SELECT episode_id FROM media_files").await[0]["episode_id"],
            ep1.to_string()
        );
    }
}

#[tokio::test]
async fn a_partial_import_that_places_nothing_does_not_notify_media_servers() {
    for backend in backends() {
        let e = env(backend, "series").await;
        let fx = Fixture::new(&e.db);
        let show = fx.insert_show(Item::new("Silo").library(e.lp_id)).await;
        let ep1 = fx
            .insert_episode_with(show, &Episode::new(1, 1).title("Pilot"))
            .await;
        let download_id = Uuid::new_v4();
        let mut rec = record(download_id, Some(show), None);
        rec.completed_at = None;
        rec.metadata = Some(json!({"season_pack": true, "season_number": 1}));
        e.importer.state.lock().unwrap().record = Some(rec);
        let missing = e
            .download_dir
            .join("Silo.S01E01.gone.mkv")
            .display()
            .to_string();
        let outcome = e
            .perform(
                json!({
                    "download_id": download_id,
                    "target_files": [{"path": missing, "episode_id": ep1}],
                    "partial": true,
                    "use_hardlinks": true,
                }),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        // `if placed != [], do: MediaServerNotifier.notify_all()`.
        assert!(e.notifier.calls().is_empty(), "{backend:?}");
    }
}

/// Placement into an `s3://` library: the file is copied to the object
/// store under the item folder (no local directory is made), the row names
/// the library path and relative path, and the source stays for a seeding
/// client.
#[tokio::test]
async fn movie_import_places_file_into_an_s3_library() {
    for backend in backends() {
        let fake = mydia_library::test_support::FakeS3::start("media").await;
        let e = env_at(backend, "movies", Some(&fake)).await;
        let fx = Fixture::new(&e.db);
        let movie = fx
            .insert_movie(Item::new("The Matrix").year(1999).library(e.lp_id))
            .await;
        let download_id = Uuid::new_v4();
        let mut rec = record(download_id, Some(movie), None);
        rec.title = "The.Matrix.1999.1080p.BluRay".into();
        e.importer.state.lock().unwrap().record = Some(rec);
        let source = write_source(&e, "The.Matrix.1999.1080p.x264.mkv", b"video-bytes");
        e.importer.set_files(vec![source.clone()]);

        let outcome = e
            .perform(
                json!({"download_id": download_id, "partial": false}),
                1,
                1000,
            )
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        let rel = "The Matrix (1999)/The.Matrix.1999.1080p.x264.mkv";
        let key = format!("media/{rel}");
        assert_eq!(
            fake.get(&key).as_deref(),
            Some(&b"video-bytes"[..]),
            "{backend:?}: object missing, keys {:?}",
            fake.keys()
        );
        assert!(std::path::Path::new(&source.path).exists());
        assert!(!e.library_root.join(rel).exists());
        let files = e
            .query("SELECT relative_path, library_path_id, media_item_id, size FROM media_files")
            .await;
        assert_eq!(files.len(), 1, "{backend:?}");
        assert_eq!(files[0]["relative_path"], rel);
        assert_eq!(files[0]["library_path_id"], e.lp_id.to_string());
        assert_eq!(files[0]["media_item_id"], movie.to_string());
        assert_eq!(files[0]["size"], source.size.unwrap().to_string());
        let state = e.importer.state.lock().unwrap();
        assert_eq!(state.successes.len(), 1, "{backend:?}");
        assert!(state.failures.is_empty(), "{:?}", state.failures);
        // An object copy has no local hardlink/copy summary to report.
        assert!(
            state.successes[0]
                .metadata
                .as_ref()
                .is_none_or(|m| m.get("import_placement").is_none()),
            "{backend:?}"
        );
    }
}

/// "Episode 13 Title.mkv" names no season: a show with one season (specials
/// aside) leaves no doubt, one with several does.
#[tokio::test]
async fn files_with_only_an_episode_number_use_the_shows_only_season() {
    for backend in backends() {
        for (seasons, resolves) in [(vec![0, 1], true), (vec![1, 2], false)] {
            let e = env(backend, "series").await;
            let fx = Fixture::new(&e.db);
            let show = fx
                .insert_show(Item::new("Glass Harbor").library(e.lp_id))
                .await;
            let mut ids = Vec::new();
            for season in seasons {
                ids.push(
                    fx.insert_episode_with(show, &Episode::new(season, 13))
                        .await,
                );
            }
            let download_id = Uuid::new_v4();
            e.importer.state.lock().unwrap().record = Some(record(download_id, Some(show), None));
            let source = write_source(
                &e,
                "Episode 13 The Lantern! Harbor vs. Tide!.mkv",
                b"thirteen",
            );
            e.importer.set_files(vec![source]);
            let outcome = e
                .perform(
                    json!({"download_id": download_id, "partial": false}),
                    1,
                    1000,
                )
                .await;
            let files = e.query("SELECT episode_id FROM media_files").await;
            if resolves {
                assert_eq!(outcome, Outcome::Ok, "{backend:?}");
                assert_eq!(files.len(), 1, "{backend:?}");
                assert_eq!(files[0]["episode_id"], ids[1].to_string());
            } else {
                assert_eq!(outcome, Outcome::Error(":all_files_unresolved".into()));
                assert!(files.is_empty(), "{backend:?}");
                let state = e.importer.state.lock().unwrap();
                let file = &state.unresolved_updates[0].1["unresolved_files"][0];
                assert_eq!(file["parsed_season"], Value::Null);
                assert_eq!(file["parsed_episode"], 13);
            }
        }
    }
}

#[tokio::test]
async fn an_import_publishes_one_media_file_imported_per_new_file() {
    for backend in backends() {
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let movie = fx
            .insert_movie(Item::new("Harbor Lights").year(2021).library(e.lp_id))
            .await;
        let download_id = Uuid::new_v4();
        e.importer.state.lock().unwrap().record = Some(record(download_id, Some(movie), None));
        let source = write_source(&e, "Harbor.Lights.2021.1080p.x264.mkv", b"video-bytes");
        e.importer.set_files(vec![source]);
        let mut rx = e.events.subscribe::<ActivityRecord>();
        let args = json!({"download_id": download_id, "partial": false});
        assert_eq!(e.perform(args.clone(), 1, 1000).await, Outcome::Ok);

        let events = imported_events(&mut rx);
        assert_eq!(events.len(), 1, "{backend:?}: {events:?}");
        let event = &events[0];
        assert_eq!(event.category, "media");
        assert_eq!(event.actor_type.as_deref(), Some("job"));
        assert_eq!(event.actor_id.as_deref(), Some("media_import"));
        assert_eq!(event.resource_type.as_deref(), Some("media_item"));
        assert_eq!(event.resource_id, Some(movie));
        assert_eq!(
            event.metadata,
            json!({
                "file_path": "Harbor.Lights.2021.1080p.x264.mkv",
                "resolution": "1080p",
                "codec": "x264",
                "size": 11,
                "media_title": "Harbor Lights",
                "media_type": "movie",
            })
        );

        // A retry finds the file in place and reports nothing new.
        assert_eq!(e.perform(args, 2, 1000).await, Outcome::Ok);
        assert_eq!(e.query("SELECT id FROM media_files").await.len(), 1);
        assert!(imported_events(&mut rx).is_empty(), "{backend:?}");
    }
}

#[tokio::test]
async fn an_early_import_and_the_full_one_publish_each_episode_once() {
    for backend in backends() {
        let e = env(backend, "series").await;
        let fx = Fixture::new(&e.db);
        let show = fx
            .insert_show(Item::new("Quiet Harbor").library(e.lp_id))
            .await;
        let mut episodes = Vec::new();
        for number in 1..=2 {
            episodes.push(fx.insert_episode_with(show, &Episode::new(1, number)).await);
        }
        let download_id = Uuid::new_v4();
        let mut rec = record(download_id, Some(show), None);
        rec.completed_at = None;
        rec.metadata = Some(json!({"season_pack": true, "season_number": 1}));
        e.importer.state.lock().unwrap().record = Some(rec);
        let first = write_source(&e, "Quiet.Harbor.S01E01.1080p.mkv", b"episode-one");
        let second = write_source(&e, "Quiet.Harbor.S01E02.1080p.mkv", b"episode-two!");
        let mut rx = e.events.subscribe::<ActivityRecord>();
        let early = json!({
            "download_id": download_id,
            "target_files": [{"path": first.path, "episode_id": episodes[0]}],
            "partial": true,
        });
        assert_eq!(e.perform(early, 1, 1000).await, Outcome::Ok);
        let names = |events: Vec<ActivityRecord>| -> Vec<Value> {
            events
                .into_iter()
                .inspect(|event| {
                    assert_eq!(event.resource_id, Some(show));
                    assert_eq!(event.metadata["media_title"], "Quiet Harbor");
                    assert_eq!(event.metadata["media_type"], "tv_show");
                })
                .map(|event| event.metadata["file_path"].clone())
                .collect()
        };
        assert_eq!(
            names(imported_events(&mut rx)),
            ["Quiet.Harbor.S01E01.1080p.mkv"],
            "{backend:?}"
        );

        if let Some(rec) = e.importer.state.lock().unwrap().record.as_mut() {
            rec.completed_at = Some(now());
        }
        e.importer.set_files(vec![first, second]);
        let full = json!({"download_id": download_id, "partial": false});
        assert_eq!(e.perform(full, 1, 1000).await, Outcome::Ok);
        assert_eq!(
            names(imported_events(&mut rx)),
            ["Quiet.Harbor.S01E02.1080p.mkv"],
            "{backend:?}"
        );
    }
}

/// The show "Quiet Harbor" with `episodes` episodes of season 1, and a
/// download of it.
async fn show_download(
    backend: mydia_db::Backend,
    episodes: i32,
    metadata: Value,
) -> (Env, Uuid, Vec<Uuid>, Uuid) {
    let e = env(backend, "series").await;
    let fx = Fixture::new(&e.db);
    let show = fx
        .insert_show(Item::new("Quiet Harbor").library(e.lp_id))
        .await;
    let mut ids = Vec::new();
    for number in 1..=episodes {
        ids.push(fx.insert_episode_with(show, &Episode::new(1, number)).await);
    }
    let id = Uuid::new_v4();
    let mut download = record(id, Some(show), None);
    download.metadata = Some(metadata);
    e.set_record(download);
    (e, show, ids, id)
}

/// The film "Harbor Lights (2021)" and a download of it.
async fn movie_download(backend: mydia_db::Backend) -> (Env, Uuid, Uuid) {
    let e = env(backend, "movies").await;
    let movie = Fixture::new(&e.db)
        .insert_movie(Item::new("Harbor Lights").year(2021).library(e.lp_id))
        .await;
    let id = Uuid::new_v4();
    e.set_record(record(id, Some(movie), None));
    (e, movie, id)
}

impl Env {
    fn set_record(&self, record: DownloadRecord) {
        self.importer.state.lock().unwrap().record = Some(record);
    }

    async fn full_import(&self, id: Uuid, attempt: i32) -> Outcome {
        self.perform(json!({"download_id": id, "partial": false}), attempt, 1000)
            .await
    }

    /// The library-relative paths of the media file rows, sorted.
    async fn placed(&self) -> Vec<String> {
        let mut paths: Vec<String> = self
            .query("SELECT relative_path FROM media_files")
            .await
            .into_iter()
            .map(|row| row["relative_path"].clone())
            .collect();
        paths.sort();
        paths
    }

    async fn linked_episodes(&self) -> std::collections::HashSet<String> {
        self.query("SELECT episode_id FROM media_file_episodes")
            .await
            .into_iter()
            .map(|row| row["episode_id"].clone())
            .collect()
    }
}

fn strings(ids: &[Uuid]) -> std::collections::HashSet<String> {
    ids.iter().map(Uuid::to_string).collect()
}

#[tokio::test]
async fn a_capitalised_sample_name_is_not_imported() {
    for backend in backends() {
        let (e, _, id) = movie_download(backend).await;
        e.importer.set_files(vec![
            write_source(&e, "Harbor.Lights.2021.1080p.mkv", b"the-movie"),
            write_source(&e, "Harbor.Lights.2021.1080p-Sample.mkv", b"smp"),
        ]);
        assert_eq!(e.full_import(id, 1).await, Outcome::Ok);
        assert_eq!(
            e.placed().await,
            ["Harbor Lights (2021)/Harbor.Lights.2021.1080p.mkv"],
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn a_ts_file_is_importable() {
    for backend in backends() {
        let (e, _, id) = movie_download(backend).await;
        e.importer
            .set_files(vec![write_source(&e, "Harbor.Lights.2021.1080p.ts", b"m")]);
        assert_eq!(e.full_import(id, 1).await, Outcome::Ok, "{backend:?}");
    }
}

#[tokio::test]
async fn only_folders_inside_the_download_mark_extras() {
    for backend in backends() {
        // The client's folder is called "other": without a save path the
        // files' own common folder is the download.
        let (e, _, id) = movie_download(backend).await;
        e.importer.set_files(vec![
            write_source(&e, "other/Harbor.Lights/Harbor.Lights.2021.mkv", b"film"),
            write_source(&e, "other/Harbor.Lights/Extras/Making.Of.mkv", b"extra"),
        ]);
        assert_eq!(e.full_import(id, 1).await, Outcome::Ok, "{backend:?}");
        assert_eq!(
            e.placed().await,
            ["Harbor Lights (2021)/Harbor.Lights.2021.mkv"]
        );

        // With one, a folder below it still counts when nothing else is there.
        let (e, _, id) = movie_download(backend).await;
        e.importer.set_files(vec![write_source(
            &e,
            "other/set/Extras/Making.Of.mkv",
            b"x",
        )]);
        let save_path = e.download_dir.join("other/set").display().to_string();
        let outcome = e
            .perform(json!({"download_id": id, "save_path": save_path}), 1, 1000)
            .await;
        assert_eq!(outcome, Outcome::Cancel(":no_importable_files".into()));
        let state = e.importer.state.lock().unwrap();
        assert_eq!(
            state.metadata_updates.last().unwrap().1["import_candidates"][0]["skip_reason"],
            "Extra content (in Extras folder)"
        );
        drop(state);

        // A listing of nothing but the sample folder is no film.
        let (e, _, id) = movie_download(backend).await;
        e.importer
            .set_files(vec![write_source(&e, "Harbor.Lights/Sample/hl.mkv", b"x")]);
        assert_eq!(
            e.full_import(id, 1).await,
            Outcome::Cancel(":no_importable_files".into())
        );
    }
}

#[tokio::test]
async fn a_double_episode_file_links_every_episode_it_names() {
    for backend in backends() {
        let (e, _, episodes, id) = show_download(
            backend,
            2,
            json!({"season_pack": true, "season_number": 1, "episode_count": 2}),
        )
        .await;
        e.importer.set_files(vec![write_source(
            &e,
            "Quiet.Harbor.S01E01E02.1080p.mkv",
            b"both",
        )]);
        assert_eq!(e.full_import(id, 1).await, Outcome::Ok);
        assert_eq!(e.linked_episodes().await, strings(&episodes), "{backend:?}");
        // The pack delivered both episodes.
        let state = e.importer.state.lock().unwrap();
        assert_eq!(state.successes[0].match_status, None, "{backend:?}");
        drop(state);

        // An existing row that lacks a link gets it when the file is reused.
        execute_all(
            &e.db,
            &[&format!(
                "DELETE FROM media_file_episodes WHERE episode_id = '{}'",
                episodes[1]
            )],
        )
        .await;
        let again = Uuid::new_v4();
        let mut download = e.importer.state.lock().unwrap().record.clone().unwrap();
        download.id = again;
        download.imported_at = None;
        download.metadata = Some(json!({}));
        e.set_record(download);
        assert_eq!(e.full_import(again, 1).await, Outcome::Ok);
        assert_eq!(e.placed().await.len(), 1);
        assert_eq!(e.linked_episodes().await, strings(&episodes), "{backend:?}");
    }
}

#[tokio::test]
async fn a_double_episode_file_links_only_episodes_the_show_has() {
    for backend in backends() {
        let (e, _, episodes, id) = show_download(backend, 1, json!({})).await;
        e.importer.set_files(vec![write_source(
            &e,
            "Quiet.Harbor.S01E01E02.1080p.mkv",
            b"both",
        )]);
        assert_eq!(e.full_import(id, 1).await, Outcome::Ok);
        assert_eq!(e.linked_episodes().await, strings(&episodes), "{backend:?}");
    }
}

#[tokio::test]
async fn a_season_pack_double_episode_is_placed_while_one_of_its_episodes_is_missing() {
    for backend in backends() {
        let (e, show, episodes, first) = show_download(backend, 2, json!({})).await;
        e.importer.set_files(vec![write_source(
            &e,
            "Quiet.Harbor.S01E01.720p.mkv",
            b"owned",
        )]);
        assert_eq!(e.full_import(first, 1).await, Outcome::Ok);

        let pack = Uuid::new_v4();
        let mut download = record(pack, Some(show), None);
        download.metadata = Some(json!({"season_pack": true, "season_number": 1}));
        e.set_record(download);
        e.importer.set_files(vec![write_source(
            &e,
            "Quiet.Harbor.S01E01E02.1080p.mkv",
            b"both",
        )]);
        assert_eq!(e.full_import(pack, 1).await, Outcome::Ok);
        assert_eq!(e.placed().await.len(), 2, "{backend:?}");
        assert_eq!(e.linked_episodes().await, strings(&episodes));
    }
}

#[tokio::test]
async fn a_pack_of_owned_episodes_is_done() {
    for backend in backends() {
        let pack = json!({"season_pack": true, "season_number": 1, "episode_count": 2});
        let (e, show, _, id) = show_download(backend, 2, pack.clone()).await;
        e.importer.set_files(vec![
            write_source(&e, "Quiet.Harbor.S01E01.1080p.mkv", b"one"),
            write_source(&e, "Quiet.Harbor.S01E02.1080p.mkv", b"two2"),
        ]);
        assert_eq!(e.full_import(id, 1).await, Outcome::Ok);

        // Another release of a season that is complete by now.
        let other = Uuid::new_v4();
        let mut download = record(other, Some(show), None);
        download.metadata = Some(pack);
        e.set_record(download);
        e.importer.set_files(vec![
            write_source(&e, "Quiet.Harbor.S01E01.2160p.mkv", b"one-again"),
            write_source(&e, "Quiet.Harbor.S01E02.2160p.mkv", b"two-again"),
        ]);
        assert_eq!(e.full_import(other, 1).await, Outcome::Ok, "{backend:?}");
        assert_eq!(e.placed().await.len(), 2);
        let state = e.importer.state.lock().unwrap();
        assert!(state.failures.is_empty(), "{backend:?}");
        assert_eq!(state.successes.last().unwrap().match_status, None);
    }
}

#[tokio::test]
async fn a_pack_file_with_an_episode_the_show_lacks_is_not_skipped_as_owned() {
    for backend in backends() {
        let (e, show, episodes, first) = show_download(backend, 1, json!({})).await;
        e.importer.set_files(vec![write_source(
            &e,
            "Quiet.Harbor.S01E01.720p.mkv",
            b"owned",
        )]);
        assert_eq!(e.full_import(first, 1).await, Outcome::Ok);

        let pack = Uuid::new_v4();
        let mut download = record(pack, Some(show), None);
        download.metadata = Some(json!({"season_pack": true, "season_number": 1}));
        e.set_record(download);
        e.importer.set_files(vec![write_source(
            &e,
            "Quiet.Harbor.S01E01E02.1080p.mkv",
            b"both",
        )]);
        assert_eq!(e.full_import(pack, 1).await, Outcome::Ok);
        assert_eq!(e.placed().await.len(), 2, "{backend:?}");
        assert_eq!(e.linked_episodes().await, strings(&episodes));
    }
}

#[tokio::test]
async fn a_pack_replaces_an_episode_whose_library_file_is_gone() {
    for backend in backends() {
        let pack = json!({"season_pack": true, "season_number": 1, "episode_count": 2});
        let (e, show, _, id) = show_download(backend, 2, pack.clone()).await;
        e.importer.set_files(vec![
            write_source(&e, "Quiet.Harbor.S01E01.1080p.mkv", b"one"),
            write_source(&e, "Quiet.Harbor.S01E02.1080p.mkv", b"two2"),
        ]);
        assert_eq!(e.full_import(id, 1).await, Outcome::Ok);
        let placed = e.placed().await;
        let gone = placed.iter().find(|path| path.contains("S01E01")).unwrap();
        std::fs::remove_file(e.library_root.join(gone)).unwrap();

        let other = Uuid::new_v4();
        let mut download = record(other, Some(show), None);
        download.metadata = Some(pack);
        e.set_record(download);
        e.importer.set_files(vec![
            write_source(&e, "Quiet.Harbor.S01E01.2160p.mkv", b"one-again"),
            write_source(&e, "Quiet.Harbor.S01E02.2160p.mkv", b"two-again"),
        ]);
        assert_eq!(e.full_import(other, 1).await, Outcome::Ok, "{backend:?}");
        let present = |paths: &[String], episode: &str| {
            paths
                .iter()
                .filter(|path| path.contains(episode) && e.library_root.join(path).exists())
                .count()
        };
        let placed = e.placed().await;
        assert_eq!(present(&placed, "S01E01"), 1, "{backend:?} {placed:?}");
        assert_eq!(present(&placed, "S01E02"), 1, "{backend:?} {placed:?}");
    }
}

#[tokio::test]
async fn a_retried_pack_restores_the_episode_links_a_failed_attempt_left_out() {
    for backend in backends() {
        let pack = json!({"season_pack": true, "season_number": 1, "episode_count": 1});
        let (e, _, episodes, id) = show_download(backend, 1, pack).await;
        e.importer.set_files(vec![write_source(
            &e,
            "Quiet.Harbor.S01E01.1080p.mkv",
            b"one",
        )]);
        assert_eq!(e.full_import(id, 1).await, Outcome::Ok);
        execute_all(&e.db, &["DELETE FROM media_file_episodes"]).await;
        e.importer
            .state
            .lock()
            .unwrap()
            .record
            .as_mut()
            .unwrap()
            .imported_at = None;
        assert_eq!(e.full_import(id, 2).await, Outcome::Ok);
        assert_eq!(e.linked_episodes().await, strings(&episodes), "{backend:?}");
    }
}

#[tokio::test]
async fn an_import_is_retried_when_its_unresolved_files_could_not_be_stored() {
    for backend in backends() {
        let (e, _, _, id) = show_download(backend, 1, json!({})).await;
        e.importer.set_files(vec![
            write_source(&e, "Quiet.Harbor.S01E01.1080p.mkv", b"one"),
            write_source(&e, "Quiet.Harbor.S01E09.1080p.mkv", b"nine"),
        ]);
        e.importer.state.lock().unwrap().fail_unresolved_files = true;
        assert!(matches!(e.full_import(id, 1).await, Outcome::Error(_)));
        assert!(e.importer.state.lock().unwrap().successes.is_empty());

        // Stored, but the row they are on cannot be read back.
        {
            let mut state = e.importer.state.lock().unwrap();
            state.fail_unresolved_files = false;
            state.fail_reread = true;
        }
        let outcome = e.full_import(id, 1).await;
        assert!(matches!(outcome, Outcome::Error(_)), "{backend:?}");
        assert!(e.importer.state.lock().unwrap().successes.is_empty());

        e.importer.state.lock().unwrap().fail_reread = false;
        assert_eq!(e.full_import(id, 2).await, Outcome::Ok, "{backend:?}");
        assert_eq!(e.placed().await.len(), 1);
        let state = e.importer.state.lock().unwrap();
        let download = state.record.as_ref().unwrap();
        assert_eq!(download.match_status.as_deref(), Some("unresolved_files"));
    }
}

#[tokio::test]
async fn a_retried_pack_consumes_what_its_earlier_attempt_placed() {
    for backend in backends() {
        let (e, _, _, id) = show_download(
            backend,
            2,
            json!({"season_pack": true, "season_number": 1, "episode_count": 2}),
        )
        .await;
        e.importer.set_consumes(true);
        let one = write_source(&e, "Quiet.Harbor.S01E01.1080p.mkv", b"one");
        let mut two = write_source(&e, "Quiet.Harbor.S01E02.1080p.mkv", b"two2");
        std::fs::remove_file(&two.path).unwrap();
        two.size = Some(4);
        e.importer.set_files(vec![one.clone(), two.clone()]);
        assert!(matches!(e.full_import(id, 1).await, Outcome::Error(_)));
        assert!(std::path::Path::new(&one.path).exists());

        std::fs::write(&two.path, b"two2").unwrap();
        assert_eq!(e.full_import(id, 2).await, Outcome::Ok, "{backend:?}");
        assert_eq!(e.placed().await.len(), 2);
        assert!(!std::path::Path::new(&one.path).exists(), "{backend:?}");
        assert!(!std::path::Path::new(&two.path).exists(), "{backend:?}");
        let state = e.importer.state.lock().unwrap();
        assert_eq!(state.successes.last().unwrap().match_status, None);
    }
}

#[tokio::test]
async fn a_failed_file_beside_unresolved_ones_is_reported_and_retried() {
    for backend in backends() {
        let (e, _, _, id) = show_download(backend, 2, json!({})).await;
        let one = write_source(&e, "Quiet.Harbor.S01E01.1080p.mkv", b"one");
        let mut two = write_source(&e, "Quiet.Harbor.S01E02.1080p.mkv", b"two");
        std::fs::remove_file(&two.path).unwrap();
        two.size = Some(3);
        let nine = write_source(&e, "Quiet.Harbor.S01E09.1080p.mkv", b"nine");
        e.importer.set_files(vec![one, two.clone(), nine]);
        let outcome = e.full_import(id, 1).await;
        assert!(
            matches!(&outcome, Outcome::Error(reason) if reason.starts_with("{:partial_import")),
            "{backend:?} {outcome:?}"
        );
        {
            let state = e.importer.state.lock().unwrap();
            assert_eq!(state.failures.len(), 1, "{backend:?}");
            assert!(state.successes.is_empty());
            let download = state.record.as_ref().unwrap();
            assert_eq!(download.match_status.as_deref(), Some("unresolved_files"));
            let metadata = download.metadata.as_ref().unwrap();
            assert_eq!(metadata["unresolved_files"].as_array().unwrap().len(), 1);
        }

        // The retry places the file that failed and only that one.
        std::fs::write(&two.path, b"two").unwrap();
        assert_eq!(e.full_import(id, 2).await, Outcome::Ok, "{backend:?}");
        assert_eq!(e.placed().await.len(), 2, "{backend:?}");
        let state = e.importer.state.lock().unwrap();
        assert_eq!(
            state.record.as_ref().unwrap().match_status.as_deref(),
            Some("unresolved_files")
        );
        assert!(!state.removed_from_client);
    }
}

#[tokio::test]
async fn a_retry_that_resolves_everything_clears_the_unresolved_files() {
    for backend in backends() {
        let (e, show, _, id) = show_download(backend, 1, json!({"kept": true})).await;
        e.importer.set_files(vec![write_source(
            &e,
            "Quiet.Harbor.S01E02.1080p.mkv",
            b"two",
        )]);
        assert_eq!(
            e.full_import(id, 1).await,
            Outcome::Error(":all_files_unresolved".into())
        );
        Fixture::new(&e.db)
            .insert_episode_with(show, &Episode::new(1, 2))
            .await;
        assert_eq!(e.full_import(id, 2).await, Outcome::Ok);
        let state = e.importer.state.lock().unwrap();
        let download = state.record.as_ref().unwrap();
        assert_eq!(download.match_status, None, "{backend:?}");
        let metadata = download.metadata.as_ref().unwrap();
        assert!(metadata.get("unresolved_files").is_none(), "{backend:?}");
        assert_eq!(metadata["kept"], true);
        assert!(state.removed_from_client, "{backend:?}");
    }
}

#[tokio::test]
async fn another_release_of_the_same_name_is_placed_beside_the_first() {
    for backend in backends() {
        let (e, movie, id) = movie_download(backend).await;
        let first = write_source(&e, "Harbor.Lights.2021.1080p.mkv", b"first");
        e.importer.set_files(vec![first.clone()]);
        assert_eq!(e.full_import(id, 1).await, Outcome::Ok);

        std::fs::remove_file(&first.path).unwrap();
        let second = write_source(&e, "Harbor.Lights.2021.1080p.mkv", b"a-longer-release");
        e.importer.set_files(vec![second.clone()]);
        let id = Uuid::new_v4();
        e.set_record(record(id, Some(movie), None));
        let both = [
            "Harbor Lights (2021)/Harbor.Lights.2021.1080p.1.mkv",
            "Harbor Lights (2021)/Harbor.Lights.2021.1080p.mkv",
        ];
        assert_eq!(e.full_import(id, 1).await, Outcome::Ok);
        assert_eq!(e.placed().await, both, "{backend:?}");
        assert_eq!(
            std::fs::read(e.library_root.join(both[0])).unwrap(),
            b"a-longer-release"
        );

        // Running the same import again reuses its copy.
        e.set_record(record(id, Some(movie), None));
        assert_eq!(e.full_import(id, 2).await, Outcome::Ok);
        assert_eq!(e.placed().await, both, "{backend:?}");
    }
}

#[tokio::test]
async fn a_stale_recorded_size_does_not_hide_the_same_file() {
    for backend in backends() {
        for stale in ["NULL", "99"] {
            let (e, movie, id) = movie_download(backend).await;
            let source = write_source(&e, "Harbor.Lights.2021.1080p.mkv", b"first");
            e.importer.set_files(vec![source.clone()]);
            assert_eq!(e.full_import(id, 1).await, Outcome::Ok);
            execute_all(&e.db, &[&format!("UPDATE media_files SET size = {stale}")]).await;

            // The same release again, from a client whose files are consumed.
            e.importer.set_consumes(true);
            let id = Uuid::new_v4();
            e.set_record(record(id, Some(movie), None));
            assert_eq!(e.full_import(id, 1).await, Outcome::Ok);
            assert_eq!(e.placed().await.len(), 1, "{backend:?} {stale}");
            assert!(!std::path::Path::new(&source.path).exists());
        }
    }
}

#[tokio::test]
async fn a_library_file_edited_since_its_import_is_reused_and_keeps_the_source() {
    for backend in backends() {
        let (e, _, id) = movie_download(backend).await;
        let source = write_source(&e, "Harbor.Lights.2021.1080p.mkv", b"first");
        e.importer.set_files(vec![source.clone()]);
        // Copied, so that editing the library file leaves the source alone.
        let args = json!({"download_id": id, "use_hardlinks": false});
        assert_eq!(e.perform(args.clone(), 1, 1000).await, Outcome::Ok);
        let placed = &e.placed().await[0];
        std::fs::write(e.library_root.join(placed), b"first-with-subtitles").unwrap();

        e.importer.set_consumes(true);
        e.importer
            .state
            .lock()
            .unwrap()
            .record
            .as_mut()
            .unwrap()
            .imported_at = None;
        assert_eq!(e.perform(args, 2, 1000).await, Outcome::Ok);
        assert_eq!(e.placed().await.len(), 1, "{backend:?}");
        assert!(std::path::Path::new(&source.path).exists(), "{backend:?}");
    }
}
