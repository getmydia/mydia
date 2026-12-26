//! `Downloads.Queue.Rematch.rematch_imported_download/3` and the list's
//! `rematch_eligible` annotation.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use common::{Ctx, ctx, job_rows};
use mydia_db::Db;
use mydia_db::harness::{backends, execute_all};
use mydia_downloads::history::{ListDownloads, NewDownload};
use mydia_downloads::{DownloadUpdated, RematchOutcome};
use mydia_events::activity::ActivityRecord;
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use serde_json::Value;
use uuid::Uuid;

const TS: &str = "2026-01-01T00:00:00Z";

struct FakePaths {
    path: LibraryPathData,
}

fn library_path(id: Uuid, path: &str, kind: &str) -> LibraryPathData {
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
impl LibraryPathDirectory for FakePaths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(vec![self.path.clone()])
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok((id == self.path.id).then(|| self.path.clone()))
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter(|id| id.to_string() == self.path.id)
            .map(|id| (*id, self.path.path.clone()))
            .collect())
    }
}

fn service_with_paths(ctx: &Ctx, path: &LibraryPathData) -> mydia_downloads::Downloads {
    ctx.service
        .clone()
        .with_library_paths(Arc::new(FakePaths { path: path.clone() }))
}

async fn insert_library_path(db: &Db, id: Uuid, path: &str, kind: &str) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{path}', '{kind}', true, '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_media_item(db: &Db, id: Uuid, kind: &str, library_path_id: Option<Uuid>) {
    let lp = library_path_id.map_or_else(|| "NULL".to_owned(), |id| format!("'{id}'"));
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, library_path_id, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', 'Target {id}', 2020, {lp}, true, '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_imported_file(
    db: &Db,
    media_item_id: Uuid,
    download_id: Uuid,
    relative_path: &str,
) {
    let id = Uuid::new_v4();
    let metadata = format!(r#"{{"imported_from_download_id":"{download_id}"}}"#);
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, relative_path, metadata, size, inserted_at, updated_at) \
             VALUES ('{id}', '{media_item_id}', '{relative_path}', '{metadata}', 100, '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn imported_download(
    ctx: &Ctx,
    media_item_id: Option<Uuid>,
    episode_id: Option<Uuid>,
) -> Uuid {
    let download = ctx
        .service
        .create_download(NewDownload {
            media_item_id,
            episode_id,
            title: "Release".to_owned(),
            ..NewDownload::default()
        })
        .await
        .unwrap();
    execute_all(
        ctx.db.db(),
        &[&format!(
            "UPDATE downloads SET imported_at = '{TS}' WHERE id = '{}'",
            download.id.0
        )],
    )
    .await;
    download.id.0
}

fn message(error: &mydia_downloads::DownloadsError) -> String {
    error.to_string()
}

#[tokio::test]
async fn rematch_imported_download_enqueues_media_rematch_and_stamps_eligibility() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let path = library_path(Uuid::new_v4(), "/movies", "movies");
        let service = service_with_paths(&ctx, &path);
        let old_target = Uuid::new_v4();
        let new_target = Uuid::new_v4();
        insert_library_path(
            ctx.db.db(),
            Uuid::parse_str(&path.id).unwrap(),
            &path.path,
            "movies",
        )
        .await;
        insert_media_item(
            ctx.db.db(),
            old_target,
            "movie",
            Some(Uuid::parse_str(&path.id).unwrap()),
        )
        .await;
        insert_media_item(
            ctx.db.db(),
            new_target,
            "movie",
            Some(Uuid::parse_str(&path.id).unwrap()),
        )
        .await;
        let download_id = imported_download(&ctx, Some(old_target), None).await;
        insert_imported_file(
            ctx.db.db(),
            old_target,
            download_id,
            "Old Target (2020)/Old Target.mkv",
        )
        .await;

        // The imported row is eligible: exactly one non-trashed imported file.
        let views = service
            .list_downloads_with_status(&ListDownloads {
                filter: Some("all".to_owned()),
                ..ListDownloads::default()
            })
            .await
            .unwrap();
        let view = views.iter().find(|v| v.id == download_id).unwrap();
        assert_eq!(view.rematch_eligible, Some(true));

        let mut updates = ctx.events.subscribe::<DownloadUpdated>();
        let outcome = service
            .rematch_imported_download(download_id, Some(new_target), None)
            .await
            .unwrap();
        assert_eq!(outcome, RematchOutcome::Enqueued);

        // `History.update_download/2` broadcasts the download update.
        let update = updates.try_recv().expect("download.updated published");
        assert_eq!(update.download_id, download_id);
        assert_eq!(update.media_item_id, Some(new_target));
        assert!(updates.try_recv().is_err(), "{backend:?}: one update");

        // Row target updated, and `Mydia.Jobs.MediaRematch` queued for it.
        let row = service.get_download(download_id).await.unwrap().unwrap();
        assert_eq!(row.media_item_id.map(|id| id.0), Some(new_target));
        let jobs = job_rows(&ctx.db).await;
        let rematch = jobs
            .iter()
            .find(|(worker, _, _, _)| worker == "Mydia.Jobs.MediaRematch")
            .expect("MediaRematch job enqueued");
        assert_eq!(rematch.1, "default");
        assert_eq!(
            rematch.3.get("download_id").and_then(Value::as_str),
            Some(download_id.to_string().as_str())
        );

        // The target already matches: unchanged, no second job.
        let before = jobs.len();
        let unchanged = service
            .rematch_imported_download(download_id, Some(new_target), None)
            .await
            .unwrap();
        assert_eq!(unchanged, RematchOutcome::Unchanged);
        assert_eq!(job_rows(&ctx.db).await.len(), before);
        assert!(
            updates.try_recv().is_err(),
            "{backend:?}: unchanged publishes nothing"
        );
    }
}

#[tokio::test]
async fn a_rematch_that_did_not_move_the_file_can_be_asked_for_again() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let path = library_path(Uuid::new_v4(), "/movies", "movies");
        let service = service_with_paths(&ctx, &path);
        let (old_target, new_target) = (Uuid::new_v4(), Uuid::new_v4());
        let lp_id = Uuid::parse_str(&path.id).unwrap();
        insert_library_path(ctx.db.db(), lp_id, &path.path, "movies").await;
        insert_media_item(ctx.db.db(), old_target, "movie", Some(lp_id)).await;
        insert_media_item(ctx.db.db(), new_target, "movie", Some(lp_id)).await;
        let rematches = async || {
            job_rows(&ctx.db)
                .await
                .into_iter()
                .filter(|(worker, _, _, _)| worker == "Mydia.Jobs.MediaRematch")
                .map(|(_, _, state, _)| state)
                .collect::<Vec<_>>()
        };

        // The row names the new title, the file is still filed under the old one.
        let id = imported_download(&ctx, Some(new_target), None).await;
        insert_imported_file(ctx.db.db(), old_target, id, "Old/Old.mkv").await;
        let again = service.rematch_imported_download(id, Some(new_target), None);
        assert_eq!(again.await.unwrap(), RematchOutcome::Enqueued);
        assert_eq!(rematches().await, ["available"], "{backend:?}");

        // A recorded failure is cleared and the waiting retry replaced.
        execute_all(
            ctx.db.db(),
            &[&format!(
                "UPDATE downloads SET import_failed_at = '{TS}', \
                 import_last_error = 'Re-match failed: x' WHERE id = '{id}'"
            )],
        )
        .await;
        let again = service.rematch_imported_download(id, Some(new_target), None);
        assert_eq!(again.await.unwrap(), RematchOutcome::Enqueued);
        assert_eq!(rematches().await, ["cancelled", "available"], "{backend:?}");
        let row = service.get_download(id).await.unwrap().unwrap();
        assert_eq!(row.import_failed_at, None, "{backend:?}");
        assert_eq!(row.import_last_error, None, "{backend:?}");

        // With the file at its title there is nothing to do.
        let there = imported_download(&ctx, Some(new_target), None).await;
        insert_imported_file(ctx.db.db(), new_target, there, "New/New.mkv").await;
        let same = service.rematch_imported_download(there, Some(new_target), None);
        assert_eq!(same.await.unwrap(), RematchOutcome::Unchanged);
    }
}

#[tokio::test]
async fn rematch_imported_download_refuses_unimported_and_multi_target_rows() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let path = library_path(Uuid::new_v4(), "/movies", "movies");
        let service = service_with_paths(&ctx, &path);
        let old_target = Uuid::new_v4();
        let new_target = Uuid::new_v4();
        let lp_id = Uuid::parse_str(&path.id).unwrap();
        insert_library_path(ctx.db.db(), lp_id, &path.path, "movies").await;
        insert_media_item(ctx.db.db(), old_target, "movie", Some(lp_id)).await;
        insert_media_item(ctx.db.db(), new_target, "movie", Some(lp_id)).await;

        // Not imported yet.
        let pending = ctx
            .service
            .create_download(NewDownload {
                media_item_id: Some(old_target),
                title: "Pending".to_owned(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let error = service
            .rematch_imported_download(pending.id.0, Some(new_target), None)
            .await
            .unwrap_err();
        assert_eq!(message(&error), "not_imported");

        // A partial pack / unresolved_files row is not a single target.
        let partial = imported_download(&ctx, Some(old_target), None).await;
        execute_all(
            ctx.db.db(),
            &[&format!(
                "UPDATE downloads SET match_status = 'partial_pack' WHERE id = '{partial}'"
            )],
        )
        .await;
        let error = service
            .rematch_imported_download(partial, Some(new_target), None)
            .await
            .unwrap_err();
        assert_eq!(message(&error), "not_single_target");
    }
}

#[tokio::test]
async fn rematch_imported_download_refuses_bad_files_destinations_and_types() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let path = library_path(Uuid::new_v4(), "/movies", "movies");
        let service = service_with_paths(&ctx, &path);
        let old_target = Uuid::new_v4();
        let new_target = Uuid::new_v4();
        let lp_id = Uuid::parse_str(&path.id).unwrap();
        insert_library_path(ctx.db.db(), lp_id, &path.path, "movies").await;
        insert_media_item(ctx.db.db(), old_target, "movie", Some(lp_id)).await;
        insert_media_item(ctx.db.db(), new_target, "movie", Some(lp_id)).await;
        let episode_id = Uuid::new_v4();

        // No imported file recorded for this download.
        let no_file = imported_download(&ctx, Some(old_target), None).await;
        let error = service
            .rematch_imported_download(no_file, Some(new_target), None)
            .await
            .unwrap_err();
        assert_eq!(message(&error), "no_imported_file");

        // A pack: several imported files.
        let pack = imported_download(&ctx, Some(old_target), None).await;
        insert_imported_file(ctx.db.db(), old_target, pack, "Show/Season 01/S01E01.mkv").await;
        insert_imported_file(ctx.db.db(), old_target, pack, "Show/Season 01/S01E02.mkv").await;
        let error = service
            .rematch_imported_download(pack, Some(new_target), None)
            .await
            .unwrap_err();
        assert_eq!(message(&error), "multiple_files");
        // The pack's row is not re-match eligible either.
        let views = service
            .list_downloads_with_status(&ListDownloads {
                filter: Some("all".to_owned()),
                ..ListDownloads::default()
            })
            .await
            .unwrap();
        assert_eq!(
            views
                .iter()
                .find(|v| v.id == pack)
                .unwrap()
                .rematch_eligible,
            Some(false)
        );

        // A single file, but no resolvable destination: no media item named.
        let single = imported_download(&ctx, Some(old_target), None).await;
        insert_imported_file(ctx.db.db(), old_target, single, "Movie/Movie.mkv").await;
        let error = service
            .rematch_imported_download(single, None, None)
            .await
            .unwrap_err();
        assert_eq!(message(&error), "no_library_path");

        // An episode target in a movies-only library is a type mismatch.
        let error = service
            .rematch_imported_download(single, Some(new_target), Some(episode_id))
            .await
            .unwrap_err();
        assert_eq!(message(&error), "library_type_mismatch");
    }
}

#[tokio::test]
async fn record_download_adopted_writes_the_activity_entry() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let item = Uuid::new_v4();
        insert_media_item(ctx.db.db(), item, "movie", None).await;
        let download = ctx
            .service
            .create_download(NewDownload {
                media_item_id: Some(item),
                title: "Adopted.Release.2020".to_owned(),
                download_client: Some("qbit".to_owned()),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let mut records = ctx.events.subscribe::<ActivityRecord>();

        ctx.service.record_download_adopted(&download, 0.92).await;

        let record = records.try_recv().expect("download.adopted recorded");
        assert_eq!(record.kind, "download.adopted");
        assert_eq!(record.category, "downloads");
        assert_eq!(record.actor_type.as_deref(), Some("system"));
        assert_eq!(record.actor_id.as_deref(), Some("download_monitor"));
        assert_eq!(record.resource_type.as_deref(), Some("media_item"));
        assert_eq!(record.resource_id, Some(item));
        assert_eq!(record.metadata["title"], "Adopted.Release.2020");
        assert_eq!(record.metadata["download_client"], "qbit");
        assert_eq!(
            record.metadata["download_id"],
            download.id.0.to_string().as_str()
        );
        assert_eq!(record.metadata["match_confidence"], 0.92);
        assert_eq!(record.metadata["media_type"], "movie");
        assert_eq!(record.metadata["media_title"], format!("Target {item}"));
    }
}
