//! `DownloadsImporter`: the downloads slice's implementation of the library's
//! `DownloadImporter` hook.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cast_possible_wrap,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use chrono::TimeDelta;
use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use common::{ctx, ctx_with_env, job_rows, make_job};
use mydia_core::clock::Clock as _;
use mydia_db::harness::backends;
use mydia_db::harness::execute_all;
use mydia_db::types::UtcSeconds;
use mydia_downloads::importer::DownloadsImporter;
use mydia_downloads::jobs::DownloadMonitor;
use mydia_downloads::model::ClientConfigInput;
use mydia_jobs::{Outcome, Worker as _};
use mydia_library::Library;
use mydia_library::hooks::{
    DownloadImportComplete, DownloadImportFailure, DownloadImporter, LibraryPathData,
    LibraryPathDirectory,
};
use mydia_library::imports::MediaImportWorker;
use serde_json::json;
use uuid::Uuid;

async fn blackhole(
    ctx: &common::Ctx,
    name: &str,
    completed: &str,
    remove_completed: bool,
    download_directory: Option<String>,
) -> String {
    let watch = tempfile::tempdir().unwrap();
    let input = ClientConfigInput {
        name: Some(name.to_owned()),
        client_type: Some("blackhole".to_owned()),
        enabled: Some(true),
        priority: Some(1),
        download_directory,
        remove_completed: Some(remove_completed),
        connection_settings: Some(json!({
            "watch_folder": watch.path().display().to_string(),
            "completed_folder": completed,
        })),
        ..ClientConfigInput::default()
    };
    let config = ctx.service.create_client_config(input).await.unwrap();
    std::mem::forget(watch);
    config.name
}

#[tokio::test]
async fn lists_files_maps_paths_and_reads_record_fields() {
    for backend in backends() {
        let test_root = tempfile::tempdir().unwrap();
        let root = test_root.path().join("root");
        std::fs::create_dir_all(root.join("release")).unwrap();
        std::fs::write(root.join("release/movie.2030.1080p.mkv"), b"12345").unwrap();
        let root_str = root.display().to_string();
        let ctx = ctx_with_env(backend, &[("MYDIA_PATH_MAPPING_ROOTS", &root_str)]).await;
        let completed = test_root.path().join("completed");
        std::fs::create_dir_all(&completed).unwrap();
        let client_name = blackhole(
            &ctx,
            "Blackhole",
            &completed.display().to_string(),
            false,
            Some(completed.display().to_string()),
        )
        .await;
        let client_id = "bh-1";
        let folder = completed.join(client_id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("movie.2030.1080p.mkv"), b"12345").unwrap();

        let row = ctx
            .service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Movie".to_owned(),
                download_client: Some(client_name),
                download_client_id: Some(client_id.to_owned()),
                metadata: Some(json!({"save_path": folder.display().to_string()})),
                ..Default::default()
            })
            .await
            .unwrap();
        let importer = DownloadsImporter::new(ctx.service.clone());
        let record = importer.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(record.id, row.id.0);
        assert_eq!(record.title, "Movie");
        assert_eq!(
            record.download_directory.as_deref(),
            Some(completed.display().to_string().as_str())
        );
        assert!(!record.job_folder_client);
        let files = importer.list_download_files(&record, None).await.unwrap();
        assert_eq!(files.len(), 1, "{backend:?}");
        assert_eq!(files[0].size, Some(5));
        assert!(files[0].path.ends_with("movie.2030.1080p.mkv"));
        assert!(!importer.consumes_source(&record).await);

        // A path mapping rewrites the listed save path.
        ctx.service
            .create_path_mapping(mydia_downloads::model::PathMappingInput {
                remote_prefix: Some("/remote/downloads".to_owned()),
                local_prefix: Some(test_root.path().join("completed").display().to_string()),
            })
            .await
            .unwrap();
        let mapped = importer.map_path("/remote/downloads/bh-1").await;
        assert_eq!(
            mapped,
            format!(
                "{}/bh-1",
                mydia_core::paths::to_stored(&test_root.path().join("completed"))
            )
        );
    }
}

#[tokio::test]
async fn missing_client_and_unsafe_save_path_errors() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let importer = DownloadsImporter::new(ctx.service.clone());
        let row = ctx
            .service
            .create_download(mydia_downloads::history::NewDownload {
                title: "No client".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let record = importer.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            importer
                .list_download_files(&record, None)
                .await
                .unwrap_err(),
            "no_client"
        );

        // Unreachable client falls back to save_path, refusing a client root.
        let save_dir = tempfile::tempdir().unwrap();
        std::fs::write(save_dir.path().join("movie.mkv"), b"abc").unwrap();
        let save = save_dir.path().display().to_string();
        let config = ctx
            .service
            .create_client_config(ClientConfigInput {
                name: Some("QB".to_owned()),
                client_type: Some("qbittorrent".to_owned()),
                host: Some("127.0.0.1".to_owned()),
                port: Some(1),
                download_directory: Some(save.clone()),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        let row = ctx
            .service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Fallback".to_owned(),
                download_client: Some(config.name.clone()),
                download_client_id: Some("torrent-1".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let record = importer.get_download(row.id.0).await.unwrap().unwrap();
        let error = importer
            .list_download_files(&record, Some(&save))
            .await
            .unwrap_err();
        assert_eq!(error, format!("save_path_is_download_root:{save}"));

        // A per-download subfolder walks normally.
        let sub = save_dir.path().join("release");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("film.mkv"), b"abc").unwrap();
        let files = importer
            .list_download_files(&record, Some(&sub.display().to_string()))
            .await
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].size, Some(3));
    }
}

#[tokio::test]
async fn records_success_failure_and_metadata_updates() {
    for backend in backends() {
        let test_root = tempfile::tempdir().unwrap();
        let root = test_root.path();
        std::fs::create_dir_all(test_root.path().join("Fictional.Salt.Meridian.S01E01")).unwrap();
        let root_str = root.display().to_string();
        let ctx = ctx_with_env(backend, &[("MYDIA_PATH_MAPPING_ROOTS", &root_str)]).await;
        let service = &ctx.service;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Release".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = ctx.clock.now();
        let importer = DownloadsImporter::new(service.clone());

        // Failure with a path mapping mismatch stores the suggestion search.
        let failure = DownloadImportFailure::new("cannot access".into(), 2, false)
            .with_reason("path_mapping_mismatch")
            .with_reported_path("/downloads/complete/Fictional.Salt.Meridian.S01E01");
        importer
            .record_import_failure(row.id.0, failure)
            .await
            .unwrap();
        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(updated.import_retry_count, Some(2));
        assert_eq!(updated.import_last_error.as_deref(), Some("cannot access"));
        assert_eq!(
            updated.import_failure_reason.as_deref(),
            Some("path_mapping_mismatch")
        );
        assert_eq!(
            updated.import_reported_path.as_deref(),
            Some("/downloads/complete/Fictional.Salt.Meridian.S01E01")
        );
        assert_eq!(
            updated.import_next_retry_at.map(UtcSeconds::get),
            Some(now + TimeDelta::seconds(300))
        );
        assert_eq!(updated.import_failed_at.map(UtcSeconds::get), Some(now));
        assert_eq!(
            updated.path_mapping_remote_prefix.as_deref(),
            Some("/downloads/complete")
        );
        assert_eq!(
            updated.path_mapping_local_prefix.as_deref(),
            Some(mydia_core::paths::to_stored(root).as_str())
        );
        assert_eq!(
            updated.path_mapping_searched_at.map(UtcSeconds::get),
            Some(now)
        );

        // Terminal failure clears next retry; other failures clear a suggestion.
        importer
            .record_import_failure(
                row.id.0,
                DownloadImportFailure::new("no files".into(), 3, true)
                    .with_reason("no_files")
                    .with_reported_path("/x"),
            )
            .await
            .unwrap();
        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(updated.import_retry_count, Some(3));
        assert!(updated.import_next_retry_at.is_none());
        assert_eq!(updated.import_failed_at.map(UtcSeconds::get), Some(now));
        assert_eq!(updated.import_failure_reason.as_deref(), Some("no_files"));
        assert_eq!(updated.import_reported_path.as_deref(), Some("/x"));
        assert!(updated.path_mapping_remote_prefix.is_none());
        assert!(updated.path_mapping_local_prefix.is_none());
        assert!(updated.path_mapping_searched_at.is_none());

        // Success imports and clears the retry metadata.
        importer
            .record_import_success(
                row.id.0,
                DownloadImportComplete {
                    imported_at: now,
                    match_status: Some("partial_pack".into()),
                    metadata: Some(json!({"import_placement": {"method": "copy"}})),
                    clear_retry: true,
                },
            )
            .await
            .unwrap();
        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(updated.imported_at.map(UtcSeconds::get), Some(now));
        assert_eq!(updated.match_status.as_deref(), Some("partial_pack"));
        assert_eq!(
            updated.metadata.as_deref(),
            Some(r#"{"import_placement":{"method":"copy"}}"#)
        );
        assert_eq!(updated.import_retry_count, Some(0));
        assert!(updated.import_last_error.is_none());
        assert!(updated.import_failed_at.is_none());
        // `clear_retry_metadata` touches only the four retry fields, as in Elixir.
        assert_eq!(updated.import_failure_reason.as_deref(), Some("no_files"));

        // Metadata updates and unresolved flag.
        importer
            .update_download_metadata(row.id.0, json!({"early_imported_paths": ["a"]}))
            .await
            .unwrap();
        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            updated.metadata.as_deref(),
            Some(r#"{"early_imported_paths":["a"]}"#)
        );
        importer
            .set_unresolved_files(row.id.0, json!({"unresolved_files": []}))
            .await
            .unwrap();
        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(updated.match_status.as_deref(), Some("unresolved_files"));
        assert_eq!(
            updated.metadata.as_deref(),
            Some(r#"{"unresolved_files":[]}"#)
        );
        importer
            .update_rematch_metadata(row.id.0, json!({"rematched_at": "2026-01-01T00:00:00Z"}))
            .await
            .unwrap();
        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            updated.metadata.as_deref(),
            Some(r#"{"rematched_at":"2026-01-01T00:00:00Z"}"#)
        );
        importer
            .record_rematch_failure(row.id.0, "re-match failed: :conflict")
            .await
            .unwrap();
        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            updated.import_last_error.as_deref(),
            Some("re-match failed: :conflict")
        );
        assert!(updated.import_failed_at.is_some());

        // Rematch metadata written inside a caller's transaction commits with it.
        let in_txn = importer.clone();
        let download_id = row.id.0;
        ctx.db
            .db()
            .write_txn(move |txn| {
                Box::pin(async move {
                    in_txn
                        .update_rematch_metadata_in(
                            txn,
                            download_id,
                            json!({"rematched_at": "2026-02-01T00:00:00Z"}),
                        )
                        .await
                        .map_err(mydia_db::DbError::UnknownState)
                })
            })
            .await
            .unwrap();
        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            updated.metadata.as_deref(),
            Some(r#"{"rematched_at":"2026-02-01T00:00:00Z"}"#)
        );
        // And rolls back with it.
        let in_txn = importer.clone();
        let rolled_back: Result<(), mydia_db::DbError> = ctx
            .db
            .db()
            .write_txn(move |txn| {
                Box::pin(async move {
                    in_txn
                        .update_rematch_metadata_in(
                            txn,
                            download_id,
                            json!({"rematched_at": "2026-03-01T00:00:00Z"}),
                        )
                        .await
                        .map_err(mydia_db::DbError::UnknownState)?;
                    Err(mydia_db::DbError::UnknownState("rollback".to_owned()))
                })
            })
            .await;
        assert!(rolled_back.is_err());
        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            updated.metadata.as_deref(),
            Some(r#"{"rematched_at":"2026-02-01T00:00:00Z"}"#)
        );
        // Rematch metadata on a missing row is a no-op.
        assert!(
            importer
                .update_rematch_metadata(Uuid::new_v4(), json!({}))
                .await
                .is_ok()
        );
        let in_txn = importer.clone();
        ctx.db
            .db()
            .write_txn(move |txn| {
                Box::pin(async move {
                    in_txn
                        .update_rematch_metadata_in(txn, Uuid::new_v4(), json!({}))
                        .await
                        .map_err(mydia_db::DbError::UnknownState)
                })
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn remove_from_client_runs_client_removal() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let completed = tempfile::tempdir().unwrap();
        let completed_str = completed.path().display().to_string();
        let client_name = blackhole(&ctx, "BlackholeRemove", &completed_str, true, None).await;
        let folder = completed.path().join("bh-remove-1");
        std::fs::create_dir_all(&folder).unwrap();
        let row = ctx
            .service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Remove".to_owned(),
                download_client: Some(client_name),
                download_client_id: Some("bh-remove-1".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let importer = DownloadsImporter::new(ctx.service.clone());
        let record = importer.get_download(row.id.0).await.unwrap().unwrap();
        importer.remove_from_client(&record).await.unwrap();
        let updated = ctx.service.get_download(row.id.0).await.unwrap().unwrap();
        assert!(updated.client_removed_at.is_some(), "{backend:?}");
        assert!(!folder.exists());
    }
}

#[tokio::test]
async fn job_folder_client_and_download_directory_records() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let temp = tempfile::tempdir().unwrap();
        let config = ctx
            .service
            .create_client_config(ClientConfigInput {
                name: Some("SAB".to_owned()),
                client_type: Some("sabnzbd".to_owned()),
                host: Some("localhost".to_owned()),
                port: Some(8080),
                api_key: Some("key".to_owned()),
                download_directory: Some(temp.path().display().to_string()),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        let row = ctx
            .service
            .create_download(mydia_downloads::history::NewDownload {
                title: "NZB".to_owned(),
                download_client: Some(config.name.clone()),
                download_client_id: Some("nzb-1".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let importer = DownloadsImporter::new(ctx.service.clone());
        let record = importer.get_download(row.id.0).await.unwrap().unwrap();
        assert!(record.job_folder_client, "{backend:?}");
        assert_eq!(
            record.download_directory.as_deref(),
            Some(temp.path().display().to_string().as_str())
        );
        assert!(importer.consumes_source(&record).await);
    }
}

const HANDOFF_TS: &str = "2026-01-01T00:00:00Z";

struct TestPaths {
    data: LibraryPathData,
}

#[async_trait]
impl LibraryPathDirectory for TestPaths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(vec![self.data.clone()])
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok((id == self.data.id).then(|| self.data.clone()))
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        let mut map = HashMap::new();
        if let Ok(id) = Uuid::parse_str(&self.data.id)
            && ids.contains(&id)
        {
            map.insert(id, self.data.path.clone());
        }
        Ok(map)
    }
}

#[tokio::test]
async fn real_download_to_import_handoff_imports_file_and_emits_imported_event() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let root = tempfile::tempdir().unwrap();
        let library_root = root.path().join("library");
        let completed = root.path().join("completed");
        std::fs::create_dir_all(&library_root).unwrap();
        std::fs::create_dir_all(completed.join("handoff1")).unwrap();
        std::fs::write(
            completed.join("handoff1/The.Matrix.1999.1080p.BluRay.x264.mkv"),
            b"movie-bytes",
        )
        .unwrap();

        let lp = Uuid::new_v4();
        let movie = Uuid::new_v4();
        execute_all(
            ctx.db.db(),
            &[
                &format!(
                    "INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at) \
                     VALUES ('{lp}', '{}', 'movies', TRUE, '{HANDOFF_TS}', '{HANDOFF_TS}')",
                    library_root.display()
                ),
                &format!(
                    "INSERT INTO media_items (id, type, title, year, monitored, library_path_id, inserted_at, updated_at) \
                     VALUES ('{movie}', 'movie', 'The Matrix', 1999, TRUE, '{lp}', '{HANDOFF_TS}', '{HANDOFF_TS}')"
                ),
            ],
        )
        .await;
        let client_name = blackhole(
            &ctx,
            "HandoffBlackhole",
            &completed.display().to_string(),
            false,
            Some(completed.display().to_string()),
        )
        .await;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(movie),
                library_path_id: Some(lp),
                title: "The.Matrix.1999.1080p.BluRay".to_owned(),
                download_client: Some(client_name),
                download_client_id: Some("handoff1".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();

        // Monitor sees the completed blackhole folder and enqueues MediaImport.
        let monitor = DownloadMonitor::new(service.clone());
        let monitor_job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(
            monitor.perform(&monitor_job).await,
            Outcome::Ok,
            "{backend:?}"
        );
        let jobs = job_rows(&ctx.db).await;
        let import_args = jobs
            .iter()
            .find(|(worker, _, _, args)| {
                worker == "Mydia.Jobs.MediaImport" && args["download_id"] == json!(row.id.0)
            })
            .map(|(_, _, _, args)| args.clone())
            .expect("monitor enqueued MediaImport");

        // Run the real MediaImport worker over the real DownloadsImporter hook.
        let paths = Arc::new(TestPaths {
            data: LibraryPathData {
                id: lp.to_string(),
                path: library_root.display().to_string(),
                r#type: "movies".to_owned(),
                monitored: true,
                scan_interval: None,
                last_scan_at: None,
                auto_organize: false,
                auto_import: false,
                write_nfo: false,
                auto_rename: false,
                tv_metadata_source: None,
            },
        });
        let lib = Library::new(ctx.db.db().clone(), ctx.clock.clone(), ctx.events.clone())
            .with_library_paths(paths)
            .with_download_importer(Arc::new(DownloadsImporter::new(service.clone())));
        let mut imported_events = ctx.events.subscribe::<mydia_downloads::DownloadImported>();
        let import_worker = MediaImportWorker::new(lib);
        let import_job = make_job("Mydia.Jobs.MediaImport", import_args, 1, 1000);
        assert_eq!(
            import_worker.perform(&import_job).await,
            Outcome::Ok,
            "{backend:?}"
        );

        let imported_row = service.get_download(row.id.0).await.unwrap().unwrap();
        assert!(imported_row.imported_at.is_some(), "{backend:?}");
        let placed = library_root.join("The Matrix (1999)/The.Matrix.1999.1080p.BluRay.x264.mkv");
        assert!(placed.is_file(), "{backend:?} missing {}", placed.display());
        assert_eq!(std::fs::read(&placed).unwrap(), b"movie-bytes");
        let files = job_rows(&ctx.db).await;
        assert!(files.iter().any(|(worker, _, _, args)| {
            worker == "Mydia.Jobs.MediaImport" && args["download_id"] == json!(row.id.0)
        }));
        let event = imported_events.try_recv().expect("DownloadImported event");
        assert_eq!(event.download_id, row.id.0);
        assert_eq!(event.media_item_id, Some(movie));
    }
}

#[tokio::test]
async fn real_rematch_moves_the_file_and_publishes_download_updated() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let root = tempfile::tempdir().unwrap();
        let library_root = root.path().join("library");
        std::fs::create_dir_all(library_root.join("Wrong Movie (2020)")).unwrap();
        std::fs::write(
            library_root.join("Wrong Movie (2020)/movie.mkv"),
            b"movie-bytes",
        )
        .unwrap();

        let lp = Uuid::new_v4();
        let old_movie = Uuid::new_v4();
        let new_movie = Uuid::new_v4();
        execute_all(
            ctx.db.db(),
            &[
                &format!(
                    "INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at) \
                     VALUES ('{lp}', '{}', 'movies', TRUE, '{HANDOFF_TS}', '{HANDOFF_TS}')",
                    library_root.display()
                ),
                &format!(
                    "INSERT INTO media_items (id, type, title, year, monitored, library_path_id, inserted_at, updated_at) \
                     VALUES ('{old_movie}', 'movie', 'Wrong Movie', 2020, TRUE, '{lp}', '{HANDOFF_TS}', '{HANDOFF_TS}')"
                ),
                &format!(
                    "INSERT INTO media_items (id, type, title, year, monitored, library_path_id, inserted_at, updated_at) \
                     VALUES ('{new_movie}', 'movie', 'Right Movie', 2021, TRUE, '{lp}', '{HANDOFF_TS}', '{HANDOFF_TS}')"
                ),
            ],
        )
        .await;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(new_movie),
                title: "Release".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        execute_all(
            ctx.db.db(),
            &[&format!(
                "UPDATE downloads SET imported_at = '{HANDOFF_TS}' WHERE id = '{}'",
                row.id.0
            )],
        )
        .await;
        execute_all(
            ctx.db.db(),
            &[&format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, size, \
                 metadata, inserted_at, updated_at) \
                 VALUES ('{}', '{old_movie}', '{lp}', 'Wrong Movie (2020)/movie.mkv', {}, \
                 '{}', '{HANDOFF_TS}', '{HANDOFF_TS}')",
                Uuid::new_v4(),
                b"movie-bytes".len() as i64,
                json!({"imported_from_download_id": row.id.0.to_string()})
            )],
        )
        .await;

        let paths = Arc::new(TestPaths {
            data: LibraryPathData {
                id: lp.to_string(),
                path: library_root.display().to_string(),
                r#type: "movies".to_owned(),
                monitored: true,
                scan_interval: None,
                last_scan_at: None,
                auto_organize: false,
                auto_import: false,
                write_nfo: false,
                auto_rename: false,
                tv_metadata_source: None,
            },
        });
        let lib = Library::new(ctx.db.db().clone(), ctx.clock.clone(), ctx.events.clone())
            .with_library_paths(paths)
            .with_download_importer(Arc::new(DownloadsImporter::new(service.clone())));
        let mut updates = ctx.events.subscribe::<mydia_downloads::DownloadUpdated>();
        let rematch_job = make_job(
            "Mydia.Jobs.MediaRematch",
            json!({"download_id": row.id.0}),
            1,
            10,
        );
        assert_eq!(
            mydia_library::imports::MediaRematchWorker::new(lib)
                .perform(&rematch_job)
                .await,
            Outcome::Ok,
            "{backend:?}"
        );

        let placed = library_root.join("Right Movie (2021)/movie.mkv");
        assert!(placed.is_file(), "{backend:?} missing {}", placed.display());
        assert!(!library_root.join("Wrong Movie (2020)/movie.mkv").exists());
        let events: Vec<_> = std::iter::from_fn(|| updates.try_recv().ok()).collect();
        let last = events
            .last()
            .expect("download.updated published after the re-match");
        assert_eq!(last.download_id, row.id.0);
        assert_eq!(last.media_item_id, Some(new_movie));
        assert_eq!(last.title, "Release");
        assert_eq!(last.status, "updated");
        assert!(last.imported_at.is_some(), "{backend:?}");
    }
}
