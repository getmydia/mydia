//! `Mydia.Jobs.MediaRematch` on both backends against real temporary
//! libraries and a fake download importer.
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
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_jobs::{Job, JobState, Outcome, Worker as _};
use mydia_library::Library;
use mydia_library::hooks::DownloadRecord;
use mydia_library::imports::MediaRematchWorker;
use sea_orm::{ConnectionTrait as _, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap()
}

fn job(args: Value) -> Job {
    Job {
        id: 1,
        state: JobState::Executing,
        queue: "default".into(),
        worker: "Mydia.Jobs.MediaRematch".into(),
        args,
        meta: json!({}),
        tags: Vec::new(),
        errors: Vec::new(),
        attempt: 1,
        max_attempts: 10,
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

fn record(
    id: Uuid,
    media_item_id: Option<Uuid>,
    episode_id: Option<Uuid>,
    imported_at: Option<DateTime<Utc>>,
) -> DownloadRecord {
    DownloadRecord {
        id,
        media_item_id,
        episode_id,
        library_path_id: None,
        title: "Release".into(),
        download_client: None,
        download_client_id: None,
        completed_at: Some(now()),
        imported_at,
        removal_requested_at: None,
        match_status: None,
        metadata: Some(json!({"imported_from_download_id": id.to_string()})),
        path_mapping_remote_prefix: None,
        path_mapping_local_prefix: None,
        download_directory: None,
        job_folder_client: false,
    }
}

struct Env {
    _test_db: TestDb,
    db: Db,
    _root: tempfile::TempDir,
    lp_id: Uuid,
    library_root: PathBuf,
    importer: FakeImporter,
    notifier: RecordingNotifier,
    lib: Library,
}

async fn env(backend: mydia_db::Backend, kind: &str) -> Env {
    let test_db = TestDb::migrated(backend).await;
    let db = test_db.db().clone();
    let root = tempfile::tempdir().unwrap();
    let library_root = root.path().join("library");
    std::fs::create_dir_all(&library_root).unwrap();
    let lp_id = Uuid::new_v4();
    let library_path = library_root.display().to_string();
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
    let notifier = RecordingNotifier::default();
    let clock = Arc::new(FixedClock::new(now()));
    let lib = Library::new(db.clone(), clock, EventBus::new(16))
        .with_library_paths(paths)
        .with_download_importer(Arc::new(importer.clone()))
        .with_media_server_notifier(Arc::new(notifier.clone()));
    Env {
        _test_db: test_db,
        db,
        _root: root,
        lp_id,
        library_root,
        importer,
        notifier,
        lib,
    }
}

impl Env {
    async fn perform(&self, download_id: Uuid) -> Outcome {
        MediaRematchWorker::new(self.lib.clone())
            .perform(&job(json!({"download_id": download_id})))
            .await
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
                        });
                    map.insert(col.clone(), value.unwrap_or_default());
                }
                map
            })
            .collect()
    }

    async fn insert_media_file(
        &self,
        relative_path: &str,
        library_id: Uuid,
        media_item_id: Option<Uuid>,
        episode_id: Option<Uuid>,
        download_id: Uuid,
        size: i64,
    ) -> Uuid {
        let id = Uuid::new_v4();
        let metadata = json!({"imported_from_download_id": download_id.to_string()});
        let item = media_item_id.map_or_else(|| "NULL".into(), |i| format!("'{i}'"));
        let ep = episode_id.map_or_else(|| "NULL".into(), |e| format!("'{e}'"));
        execute_all(
            &self.db,
            &[&format!(
                "INSERT INTO media_files (id, media_item_id, episode_id, library_path_id, \
                 relative_path, size, metadata, inserted_at, updated_at) \
                 VALUES ('{id}', {item}, {ep}, '{library_id}', '{relative_path}', {size}, \
                 '{}', '{TS}', '{TS}')",
                metadata.to_string().replace('\'', "''")
            )],
        )
        .await;
        id
    }
}

fn write_source(env: &Env, relative: &str, bytes: &[u8]) {
    let path = env.library_root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

#[tokio::test]
async fn movie_rematch_moves_relinks_and_stamps_provenance() {
    for backend in backends() {
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let old_movie = fx.insert_movie(Item::new("Wrong Movie").year(2020)).await;
        let new_movie = fx.insert_movie(Item::new("Right Movie").year(2021)).await;
        write_source(&e, "Wrong Movie (2020)/movie.mkv", b"video-bytes");
        let download_id = Uuid::new_v4();
        let file_id = e
            .insert_media_file(
                "Wrong Movie (2020)/movie.mkv",
                e.lp_id,
                Some(old_movie),
                None,
                download_id,
                b"video-bytes".len() as i64,
            )
            .await;
        e.importer.state.lock().unwrap().record =
            Some(record(download_id, Some(new_movie), None, Some(now())));

        assert_eq!(e.perform(download_id).await, Outcome::Ok, "{backend:?}");
        let rows = e
            .query("SELECT id, media_item_id, episode_id, relative_path FROM media_files")
            .await;
        assert_eq!(rows.len(), 1, "{backend:?}");
        assert_eq!(rows[0]["id"], file_id.to_string());
        assert_eq!(rows[0]["media_item_id"], new_movie.to_string());
        assert_eq!(rows[0]["relative_path"], "Right Movie (2021)/movie.mkv");
        assert!(e.library_root.join("Right Movie (2021)/movie.mkv").exists());
        assert!(!e.library_root.join("Wrong Movie (2020)/movie.mkv").exists());
        // `MediaRematch` notifies with the destination path (`notify_all(path: dest_path)`).
        assert_eq!(
            e.notifier.calls(),
            vec![Some(mydia_core::paths::to_stored(
                &e.library_root.join("Right Movie (2021)/movie.mkv")
            ))],
            "{backend:?}"
        );
        assert_eq!(
            e.query(&format!(
                "SELECT id FROM media_items WHERE id = '{old_movie}'"
            ))
            .await
            .len(),
            1
        );
        // `MediaRematch` ends with `Downloads.broadcast_download_update/1`.
        assert_eq!(
            e.importer.state.lock().unwrap().broadcasts,
            vec![download_id],
            "{backend:?}"
        );

        let state = e.importer.state.lock().unwrap();
        let stamp = &state.rematch_metadata_updates.last().unwrap().1;
        assert_eq!(
            stamp["rematched_from_media_item_id"],
            json!(old_movie.to_string())
        );
        assert_eq!(stamp["rematched_from_episode_id"], Value::Null);
        assert!(stamp["rematched_at"].is_string());
        assert_eq!(
            stamp["imported_from_download_id"],
            json!(download_id.to_string())
        );

        // Idempotent on retry.
        drop(state);
        assert_eq!(e.perform(download_id).await, Outcome::Ok, "{backend:?}");
        let rows = e
            .query("SELECT media_item_id, relative_path FROM media_files")
            .await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["relative_path"], "Right Movie (2021)/movie.mkv");
    }
}

#[tokio::test]
async fn episode_rematch_flips_parent_and_moves_to_season_folder() {
    for backend in backends() {
        let e = env(backend, "series").await;
        let fx = Fixture::new(&e.db);
        let show = fx.insert_show(Item::new("My Show")).await;
        let old_ep = fx
            .insert_episode_with(show, &Episode::new(1, 1).title("Old"))
            .await;
        let new_ep = fx
            .insert_episode_with(show, &Episode::new(2, 5).title("New"))
            .await;
        write_source(&e, "Wrong/ep.mkv", b"ep-bytes");
        let download_id = Uuid::new_v4();
        let file_id = e
            .insert_media_file(
                "Wrong/ep.mkv",
                e.lp_id,
                None,
                Some(old_ep),
                download_id,
                b"ep-bytes".len() as i64,
            )
            .await;
        // The old parent's join row, which must not survive the relink.
        execute_all(
            &e.db,
            &[&format!(
                "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at) \
                 VALUES ('{}', '{file_id}', '{old_ep}', '{TS}', '{TS}')",
                Uuid::new_v4()
            )],
        )
        .await;
        e.importer.state.lock().unwrap().record =
            Some(record(download_id, Some(show), Some(new_ep), Some(now())));
        assert_eq!(e.perform(download_id).await, Outcome::Ok, "{backend:?}");
        let rows = e
            .query("SELECT media_item_id, episode_id, relative_path FROM media_files")
            .await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["media_item_id"], "");
        assert_eq!(rows[0]["episode_id"], new_ep.to_string());
        assert_eq!(rows[0]["relative_path"], "My Show/Season 02/ep.mkv");
        assert!(e.library_root.join("My Show/Season 02/ep.mkv").exists());
        assert!(!e.library_root.join("Wrong/ep.mkv").exists());

        // The relink rewrote media_file_episodes to the corrected episode only.
        let links = e
            .query("SELECT media_file_id, episode_id FROM media_file_episodes")
            .await;
        assert_eq!(links.len(), 1, "{backend:?}");
        assert_eq!(links[0]["media_file_id"], file_id.to_string());
        assert_eq!(links[0]["episode_id"], new_ep.to_string());

        // Episode-facing detail reads through media_file_episodes, so the new
        // episode shows the file and the old one no longer does.
        let p = Principal::new(
            Uuid::nil(),
            Role::Admin,
            Restrictions::default(),
            None,
            AuthMethod::Session,
        );
        let detail = e.lib.detail(&p, show).await.unwrap();
        let episodes: Vec<_> = detail
            .seasons
            .iter()
            .flat_map(|s| s.episodes.iter())
            .collect();
        let old = episodes.iter().find(|ep| ep.id == old_ep).unwrap();
        assert!(old.files.is_empty(), "{old:?}");
        let new = episodes.iter().find(|ep| ep.id == new_ep).unwrap();
        assert_eq!(new.files.len(), 1, "{new:?}");
        assert_eq!(new.files[0].id, file_id);
    }
}

#[tokio::test]
async fn relink_failure_leaves_download_metadata_unchanged() {
    for backend in backends() {
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let old_movie = fx.insert_movie(Item::new("Wrong Movie").year(2020)).await;
        let new_movie = fx.insert_movie(Item::new("Right Movie").year(2021)).await;
        write_source(&e, "Wrong Movie (2020)/movie.mkv", b"video-bytes");
        write_source(&e, "Right Movie (2021)/movie.mkv", b"video-bytes");
        let download_id = Uuid::new_v4();
        let original_metadata = json!({"imported_from_download_id": download_id.to_string()});
        execute_all(
            &e.db,
            &[&format!(
                "INSERT INTO downloads (id, title, metadata, imported_at, inserted_at, updated_at) \
                 VALUES ('{download_id}', 'Release', '{}', '{TS}', '{TS}', '{TS}')",
                original_metadata.to_string().replace('\'', "''")
            )],
        )
        .await;
        e.insert_media_file(
            "Wrong Movie (2020)/movie.mkv",
            e.lp_id,
            Some(old_movie),
            None,
            download_id,
            b"video-bytes".len() as i64,
        )
        .await;
        let duplicate_id = Uuid::new_v4();
        execute_all(
            &e.db,
            &[&format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, size, \
                 metadata, trashed_at, inserted_at, updated_at) \
                 VALUES ('{duplicate_id}', '{old_movie}', '{}', 'Right Movie (2021)/movie.mkv', {}, \
                 '{{}}', '{TS}', '{TS}', '{TS}')",
                e.lp_id,
                b"video-bytes".len() as i64
            )],
        )
        .await;
        e.importer.state.lock().unwrap().record =
            Some(record(download_id, Some(new_movie), None, Some(now())));

        let outcome = e.perform(download_id).await;
        assert_eq!(outcome, Outcome::Error(":conflict".into()), "{backend:?}");

        let rows = e
            .query("SELECT id, media_item_id, relative_path FROM media_files")
            .await;
        assert_eq!(rows.len(), 2, "{backend:?}");
        let current = rows
            .iter()
            .find(|row| row["relative_path"] == "Wrong Movie (2020)/movie.mkv")
            .unwrap();
        assert_eq!(current["media_item_id"], old_movie.to_string());
        assert!(
            rows.iter().any(|row| {
                row["id"] == duplicate_id.to_string()
                    && row["relative_path"] == "Right Movie (2021)/movie.mkv"
                    && row["media_item_id"] == old_movie.to_string()
            }),
            "{backend:?}"
        );

        let downloads = e
            .query(&format!(
                "SELECT metadata FROM downloads WHERE id = '{download_id}'"
            ))
            .await;
        assert_eq!(downloads.len(), 1, "{backend:?}");
        let stored: Value = serde_json::from_str(&downloads[0]["metadata"]).unwrap();
        assert_eq!(stored, original_metadata, "{backend:?}");
        let state = e.importer.state.lock().unwrap();
        assert!(state.rematch_metadata_updates.is_empty(), "{backend:?}");
        assert_eq!(
            state
                .record
                .as_ref()
                .and_then(|record| record.metadata.clone()),
            Some(original_metadata),
            "{backend:?}"
        );
        assert_eq!(state.rematch_failures.len(), 1, "{backend:?}");
    }
}

#[tokio::test]
async fn rematch_failures_and_deleted_stamp_edge_cases() {
    for backend in backends() {
        // Not imported refuses and records the failure on the row.
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let movie = fx.insert_movie(Item::new("Film").year(2020)).await;
        let download_id = Uuid::new_v4();
        e.importer.state.lock().unwrap().record =
            Some(record(download_id, Some(movie), None, None));
        let outcome = e.perform(download_id).await;
        assert_eq!(outcome, Outcome::Error(":not_imported".into()));
        let state = e.importer.state.lock().unwrap();
        assert_eq!(state.rematch_failures.len(), 1, "{backend:?}");
        assert_eq!(
            state.rematch_failures[0].1,
            "Re-match failed: the download has not been imported yet"
        );
        assert!(
            state.broadcasts.is_empty(),
            "{backend:?}: a failed re-match broadcasts nothing"
        );
        drop(state);

        // The download row vanishing mid-job keeps a correct relink.
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let old_movie = fx.insert_movie(Item::new("Wrong Movie").year(2020)).await;
        let new_movie = fx.insert_movie(Item::new("Right Movie").year(2021)).await;
        write_source(&e, "Wrong Movie (2020)/movie.mkv", b"video-bytes");
        let download_id = Uuid::new_v4();
        e.insert_media_file(
            "Wrong Movie (2020)/movie.mkv",
            e.lp_id,
            Some(old_movie),
            None,
            download_id,
            b"video-bytes".len() as i64,
        )
        .await;
        let rec = record(download_id, Some(new_movie), None, Some(now()));
        let fake = e.importer.clone();
        fake.state.lock().unwrap().record = Some(rec);
        fake.state.lock().unwrap().deleted_mid_rematch = true;
        assert_eq!(e.perform(download_id).await, Outcome::Ok, "{backend:?}");
        let rows = e
            .query("SELECT media_item_id, relative_path FROM media_files")
            .await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["media_item_id"], new_movie.to_string());
        assert_eq!(rows[0]["relative_path"], "Right Movie (2021)/movie.mkv");

        // Provenance failure aborts before the relink.
        let e = env(backend, "movies").await;
        let fx = Fixture::new(&e.db);
        let old_movie = fx.insert_movie(Item::new("Wrong Movie").year(2020)).await;
        let new_movie = fx.insert_movie(Item::new("Right Movie").year(2021)).await;
        write_source(&e, "Wrong Movie (2020)/movie.mkv", b"video-bytes");
        let download_id = Uuid::new_v4();
        e.insert_media_file(
            "Wrong Movie (2020)/movie.mkv",
            e.lp_id,
            Some(old_movie),
            None,
            download_id,
            b"video-bytes".len() as i64,
        )
        .await;
        e.importer.state.lock().unwrap().record =
            Some(record(download_id, Some(new_movie), None, Some(now())));
        e.importer.state.lock().unwrap().fail_rematch_metadata = true;
        let outcome = e.perform(download_id).await;
        assert_eq!(
            outcome,
            Outcome::Error("{:provenance_failed, \"provenance failed\"}".into())
        );
        let rows = e
            .query("SELECT media_item_id, relative_path FROM media_files")
            .await;
        assert_eq!(rows[0]["media_item_id"], old_movie.to_string());
        assert_eq!(rows[0]["relative_path"], "Wrong Movie (2020)/movie.mkv");
        assert!(
            e.library_root.join("Right Movie (2021)/movie.mkv").exists(),
            "placement happened before the provenance failure"
        );
    }
}
