//! `DownloadsImporter`: the downloads slice's implementation of the library's
//! `DownloadImporter` hook.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

mod common;

use chrono::TimeDelta;
use common::{ctx, ctx_with_env};
use mydia_core::clock::Clock as _;
use mydia_db::harness::backends;
use mydia_db::types::UtcSeconds;
use mydia_downloads::importer::DownloadsImporter;
use mydia_downloads::model::ClientConfigInput;
use mydia_library::hooks::{DownloadImportComplete, DownloadImportFailure, DownloadImporter};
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
            test_root
                .path()
                .join("completed/bh-1")
                .display()
                .to_string()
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
            Some(root_str.as_str())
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

        // Rematch metadata on a missing row is a no-op.
        assert!(
            importer
                .update_rematch_metadata(Uuid::new_v4(), json!({}))
                .await
                .is_ok()
        );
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
