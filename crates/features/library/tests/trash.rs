//! The library trash (Elixir `Mydia.Library` trash functions, `TrashStore`
//! and the `TrashCleanup` job) on both database backends, for local roots
//! and S3 roots (against the in-process [`FakeS3`]).
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use common::{File, Fixture, Item};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_http::Feature as _;
use mydia_jobs::{Engine, Jobs};
use mydia_library::entities::media_files;
use mydia_library::hooks::{
    ClientTorrentRef, LibraryPathData, LibraryPathDirectory, TorrentRemoval,
};
use mydia_library::test_support::FakeS3;
use mydia_library::trash::jobs::{
    TRASH_ACTION, TRASH_CLEANUP, TrashActionWorker, TrashCleanupWorker,
};
use mydia_library::trash::store::Restored;
use mydia_library::trash::{
    BulkAction, ReasonFilter, Selection, TrashActionDone, TrashActionProgress, TrashError,
    TrashReason, TrashedFileRestored,
};
use mydia_library::{Library, LibraryFeature};
use sea_orm::ActiveValue::Set;
use sea_orm::{ActiveModelTrait as _, EntityTrait as _};
use uuid::Uuid;

/// Library roots by id, as the settings slice would answer.
struct Roots(HashMap<Uuid, String>);

impl Roots {
    fn data(id: Uuid, path: &str) -> LibraryPathData {
        LibraryPathData {
            id: id.to_string(),
            path: path.to_owned(),
            r#type: "mixed".to_owned(),
            monitored: true,
            scan_interval: None,
            last_scan_at: None,
            auto_organize: false,
            auto_import: true,
            write_nfo: false,
            auto_rename: true,
            tv_metadata_source: None,
        }
    }
}

#[async_trait]
impl LibraryPathDirectory for Roots {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self.0.iter().map(|(id, p)| Roots::data(*id, p)).collect())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self
            .0
            .iter()
            .find(|(i, _)| i.to_string() == id)
            .map(|(i, p)| Roots::data(*i, p)))
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| self.0.get(id).map(|p| (*id, p.clone())))
            .collect())
    }
}

/// Two hours after the real time, so containers written by the test are
/// older than the sweep's one-hour floor.
fn start() -> DateTime<Utc> {
    Utc::now() + TimeDelta::hours(2)
}

struct Env {
    library: Library,
    clock: Arc<FixedClock>,
    events: EventBus,
}

fn env(db: &Db, roots: &[(Uuid, String)], s3: Option<&FakeS3>, trash_dir: Option<PathBuf>) -> Env {
    let clock = Arc::new(FixedClock::new(start()));
    let events = EventBus::new(16);
    let mut library = Library::new(db.clone(), clock.clone(), events.clone())
        .with_library_paths(Arc::new(Roots(roots.iter().cloned().collect())))
        .with_trash_dir(trash_dir);
    if let Some(fake) = s3 {
        library = library.with_storage_backends(vec![fake.backend("media")]);
    }
    Env {
        library,
        clock,
        events,
    }
}

/// A movie file row in `library`, at `f/<id>.mkv`; with `bytes`, also the
/// file itself under the local `root`.
async fn movie_file(db: &Db, library: Uuid, size: i64) -> Uuid {
    let fx = Fixture::new(db);
    let movie = fx.insert_movie(Item::new("Film").library(library)).await;
    fx.insert_movie_file(movie, File::new().library(library).size(size))
        .await
}

fn write(root: &Path, id: Uuid, body: &[u8]) -> PathBuf {
    let path = root.join("f").join(format!("{id}.mkv"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    path
}

async fn row(db: &Db, id: Uuid) -> Option<(Option<String>, Option<String>, Option<String>)> {
    let r = media_files::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()?;
    Some((
        r.trashed_at.map(|t| t.get().to_rfc3339()),
        r.trashed_reason,
        r.metadata,
    ))
}

fn trashed_path(meta: Option<&str>) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(meta?).ok()?;
    v.get("trashed_path")?.as_str().map(str::to_owned)
}

#[tokio::test]
async fn local_trash_restore_and_purge() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir_all(&root).unwrap();
        let fx = Fixture::new(db.db());
        let lib_id = fx.insert_library_path(root.to_str().unwrap()).await;
        let id = movie_file(db.db(), lib_id, 10).await;
        let file = write(&root, id, b"0123456789");
        let e = env(db.db(), &[(lib_id, root.display().to_string())], None, None);
        let mut restored_events = e.events.subscribe::<TrashedFileRestored>();

        // A file still on disk is refused unless the caller moves it.
        let refused = e
            .library
            .trash_media_file(id, Some(TrashReason::Manual), false)
            .await
            .unwrap_err();
        assert!(matches!(refused, TrashError::MoveFailed(_)), "{refused:?}");
        assert!(file.exists());

        let saved = e
            .library
            .trash_media_file(id, Some(TrashReason::Manual), true)
            .await
            .unwrap();
        assert!(saved.trashed_at.is_some());
        assert!(!file.exists());
        // Beside the library root: same filesystem, parent is not `/`.
        let in_trash = dir
            .path()
            .join(".mydia-trash")
            .join(id.to_string())
            .join(format!("{id}.mkv"));
        assert_eq!(std::fs::read(&in_trash).unwrap(), b"0123456789");
        let (_, reason, meta) = row(db.db(), id).await.unwrap();
        assert_eq!(reason.as_deref(), Some("manual"));
        assert_eq!(
            trashed_path(meta.as_deref()).as_deref(),
            Some(mydia_core::paths::to_stored(&in_trash).as_str())
        );

        let listed = e
            .library
            .list_trashed_media_files(ReasonFilter::All, Some(50), None)
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].label, "Film");
        assert_eq!(listed[0].trashed_reason.as_deref(), Some("manual"));
        let counts = e.library.count_trashed_media_files().await.unwrap();
        assert_eq!(counts.get(&Some("manual".to_owned())), Some(&1));
        let summary = e.library.trashed_summary().await.unwrap();
        assert_eq!((summary.count, summary.bytes), (1, 10));
        assert!(
            e.library
                .list_trashed_media_files(ReasonFilter::Reason(TrashReason::Upgraded), None, None)
                .await
                .unwrap()
                .is_empty()
        );

        assert_eq!(
            e.library.restore_media_file(id).await.unwrap(),
            Restored::Restored
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"0123456789");
        assert!(!in_trash.exists());
        let (at, reason, meta) = row(db.db(), id).await.unwrap();
        assert_eq!((at, reason), (None, None));
        assert_eq!(trashed_path(meta.as_deref()), None);
        let event = restored_events.try_recv().unwrap();
        assert_eq!(event.media_file_id, id);
        assert_eq!(event.reason.as_deref(), Some("manual"));

        // Purging needs a trashed row; then bytes and row are gone.
        assert!(matches!(
            e.library.purge_media_file(id).await,
            Err(TrashError::NotTrashed)
        ));
        e.library
            .trash_media_file(id, Some(TrashReason::Pruned), true)
            .await
            .unwrap();
        e.library.purge_media_file(id).await.unwrap();
        assert!(!in_trash.exists());
        assert!(!file.exists());
        assert!(row(db.db(), id).await.is_none());
    }
}

#[tokio::test]
async fn missing_files_and_occupied_restores() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        let trash = dir.path().join("elsewhere");
        std::fs::create_dir_all(&root).unwrap();
        let fx = Fixture::new(db.db());
        let lib_id = fx.insert_library_path(root.to_str().unwrap()).await;
        let e = env(
            db.db(),
            &[(lib_id, root.display().to_string())],
            None,
            Some(trash.clone()),
        );

        // No bytes on disk: the row is stamped `trashed_missing`.
        let gone = movie_file(db.db(), lib_id, 5).await;
        e.library
            .trash_media_file(gone, Some(TrashReason::Missing), true)
            .await
            .unwrap();
        let (_, _, meta) = row(db.db(), gone).await.unwrap();
        let meta: serde_json::Value = serde_json::from_str(&meta.unwrap()).unwrap();
        assert_eq!(meta["trashed_missing"], serde_json::json!(true));
        // Reason `missing` is never shown on the trash page.
        assert!(
            e.library
                .get_trashed_media_file(gone)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(e.library.trashed_summary().await.unwrap().count, 0);

        // MYDIA_TRASH_DIR wins over the default root.
        let id = movie_file(db.db(), lib_id, 3).await;
        let file = write(&root, id, b"old");
        e.library.trash_media_file(id, None, true).await.unwrap();
        let in_trash = trash.join(id.to_string()).join(format!("{id}.mkv"));
        assert!(in_trash.exists());
        let counts = e.library.count_trashed_media_files().await.unwrap();
        assert_eq!(counts.get(&None), Some(&1));
        assert_eq!(
            e.library
                .list_trashed_media_files(ReasonFilter::Unknown, None, None)
                .await
                .unwrap()
                .len(),
            1
        );

        // A new file at the library path: the restore keeps the trashed
        // copy and the row still points at it.
        std::fs::write(&file, b"new").unwrap();
        assert_eq!(
            e.library.restore_media_file(id).await.unwrap(),
            Restored::TrashCopyRetained
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        assert_eq!(std::fs::read(&in_trash).unwrap(), b"old");
        let (at, _, meta) = row(db.db(), id).await.unwrap();
        assert!(at.is_none());
        assert_eq!(
            trashed_path(meta.as_deref()).as_deref(),
            Some(mydia_core::paths::to_stored(&in_trash).as_str())
        );

        // The audit sees the retained copy and an orphan nobody tracks.
        let orphan = trash.join(Uuid::new_v4().to_string());
        std::fs::create_dir_all(&orphan).unwrap();
        std::fs::write(orphan.join("x.mkv"), b"12345").unwrap();
        let audit = e.library.trash_audit().await.unwrap();
        assert_eq!(audit.retained.len(), 1);
        assert_eq!(
            audit.retained[0].media_file_id.as_deref(),
            Some(id.to_string().as_str())
        );
        assert_eq!(audit.orphaned.len(), 1);
        assert_eq!(audit.orphaned[0].bytes, 5);

        let swept = e.library.trash_sweep(&audit).await.unwrap();
        assert_eq!((swept.swept, swept.skipped), (2, 0));
        assert_eq!(swept.bytes, 8);
        assert!(!in_trash.exists());
        assert!(!orphan.exists());
        assert!(e.library.trash_audit().await.unwrap().orphaned.is_empty());
    }
}

#[tokio::test]
async fn sweep_acts_on_the_audit_shown_and_leaves_new_orphans_alone() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir_all(&root).unwrap();
        let fx = Fixture::new(db.db());
        let lib_id = fx.insert_library_path(root.to_str().unwrap()).await;
        let e = env(db.db(), &[(lib_id, root.display().to_string())], None, None);

        let id = movie_file(db.db(), lib_id, 5).await;
        write(&root, id, b"hello");
        e.library
            .trash_media_file(id, Some(TrashReason::Manual), true)
            .await
            .unwrap();
        let container = dir.path().join(".mydia-trash").join(id.to_string());
        assert!(container.exists());

        // The audit sees the container as tracked (no entries)...
        let audit = e.library.trash_audit().await.unwrap();
        assert_eq!(audit, mydia_library::trash::store::Audit::default());

        // ...then the row vanishes, making the container orphaned.
        media_files::Entity::delete_by_id(DbUuid(id))
            .exec(db.db().conn())
            .await
            .unwrap();
        let after = e.library.trash_audit().await.unwrap();
        assert_eq!(after.orphaned.len(), 1);
        assert_eq!(
            after.orphaned[0].path,
            mydia_core::paths::to_stored(&container)
        );

        // Sweeping the audit the page showed leaves the new orphan alone.
        let swept = e.library.trash_sweep(&audit).await.unwrap();
        assert_eq!((swept.swept, swept.bytes, swept.skipped), (0, 0, 0));
        assert!(container.exists());

        // A path outside the trash roots is never swept either.
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.mkv"), b"keep").unwrap();
        let forged = mydia_library::trash::store::Audit {
            retained: vec![],
            orphaned: vec![mydia_library::trash::store::AuditEntry {
                path: outside.display().to_string(),
                media_file_id: None,
                bytes: 4,
            }],
        };
        let swept = e.library.trash_sweep(&forged).await.unwrap();
        assert_eq!((swept.swept, swept.skipped), (0, 0));
        assert!(outside.join("keep.mkv").exists());

        // Sweeping the fresh audit it appeared in removes it.
        let swept = e.library.trash_sweep(&after).await.unwrap();
        assert_eq!((swept.swept, swept.bytes, swept.skipped), (1, 5, 0));
        assert!(!container.exists());
    }
}

/// Without a marker the file is at its place in the library, and purging
/// deletes it there. Metadata nobody can read is no evidence of that.
#[tokio::test]
async fn a_purge_deletes_nothing_on_unreadable_metadata() {
    let huge = format!(
        r#"{{"trashed_path": "/tide/a.mkv", "n": 1{}}}"#,
        "0".repeat(400)
    );
    let cases = [
        (None, false),
        (Some(""), false),
        (Some("{}"), false),
        (Some(r#"{"container": "mkv"}"#), false),
        (Some(r#"{"trashed_missing": true}"#), true),
        (Some(r#"{"trashed_path": "/tide/.."#), true),
        (Some("not json"), true),
        (Some("[]"), true),
        (Some("null"), true),
        (Some(huge.as_str()), true),
    ];
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        let fx = Fixture::new(db.db());
        let lib_id = fx.insert_library_path(root.to_str().unwrap()).await;
        let e = env(db.db(), &[(lib_id, root.display().to_string())], None, None);
        for by_job in [false, true] {
            let mut files = Vec::new();
            for (metadata, stays) in cases {
                let id = movie_file(db.db(), lib_id, 1).await;
                let trashed = media_files::ActiveModel {
                    id: Set(DbUuid(id)),
                    trashed_at: Set(Some(UtcSeconds::new(start() - TimeDelta::days(90)))),
                    metadata: Set(metadata.map(str::to_owned)),
                    ..Default::default()
                };
                trashed.update(db.db().conn()).await.unwrap();
                files.push((id, write(&root, id, b"a"), metadata, stays));
            }
            if by_job {
                let purged = e.library.purge_old_trashed_media_files(30).await;
                assert_eq!(purged.unwrap(), cases.len() as u64);
            }
            for (id, file, metadata, stays) in files {
                if !by_job {
                    e.library.purge_media_file(id).await.unwrap();
                }
                assert!(row(db.db(), id).await.is_none());
                assert_eq!(file.exists(), stays, "{backend:?}: {metadata:?}");
            }
        }
    }
}

#[tokio::test]
async fn retention_empty_and_bulk_actions() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir_all(&root).unwrap();
        let fx = Fixture::new(db.db());
        let lib_id = fx.insert_library_path(root.to_str().unwrap()).await;
        let e = env(db.db(), &[(lib_id, root.display().to_string())], None, None);

        let old = movie_file(db.db(), lib_id, 1).await;
        write(&root, old, b"a");
        e.library
            .trash_media_file(old, Some(TrashReason::Upgraded), true)
            .await
            .unwrap();
        e.clock.advance(TimeDelta::days(20));
        let recent = movie_file(db.db(), lib_id, 1).await;
        write(&root, recent, b"b");
        e.library
            .trash_media_file(recent, Some(TrashReason::Manual), true)
            .await
            .unwrap();
        e.clock.advance(TimeDelta::days(11));

        // The TrashCleanup job: default 30 days purges only `old`.
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = load(&opts, db.db()).await.unwrap();
        assert_eq!(mydia_library::trash::retention_days(&config), 30);
        assert_eq!(e.library.trash_cleanup(&config).await.unwrap(), 1);
        assert!(row(db.db(), old).await.is_none());
        assert!(row(db.db(), recent).await.is_some());

        let env_opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::from([("TRASH_RETENTION_DAYS".to_owned(), "5".to_owned())]),
        };
        let config = load(&env_opts, db.db()).await.unwrap();
        assert_eq!(mydia_library::trash::retention_days(&config), 5);

        // Bulk restore by id, then bulk purge of everything matching.
        let a = movie_file(db.db(), lib_id, 1).await;
        let b = movie_file(db.db(), lib_id, 1).await;
        write(&root, a, b"a");
        write(&root, b, b"b");
        let batch = e
            .library
            .trash_media_files(&[a, b, Uuid::new_v4()], Some(TrashReason::Pruned))
            .await
            .unwrap();
        assert_eq!((batch.trashed.len(), batch.failed.len()), (2, 0));
        let result = e
            .library
            .bulk_trash_action(BulkAction::Restore, Selection::Ids(vec![a, Uuid::new_v4()]))
            .await
            .unwrap();
        assert_eq!((result.ok, result.retained, result.failed), (1, 0, 0));
        let result = e
            .library
            .bulk_trash_action(
                BulkAction::Purge,
                Selection::AllMatching(ReasonFilter::Reason(TrashReason::Pruned)),
            )
            .await
            .unwrap();
        assert_eq!(result.ok, 1);
        assert!(row(db.db(), b).await.is_none());
        assert!(row(db.db(), a).await.is_some());

        // Emptying the trash purges what the page shows, not `missing` rows.
        let missing = movie_file(db.db(), lib_id, 1).await;
        e.library
            .trash_media_file(missing, Some(TrashReason::Missing), true)
            .await
            .unwrap();
        assert_eq!(e.library.empty_trash().await.unwrap(), 1);
        assert!(row(db.db(), recent).await.is_none());
        assert!(row(db.db(), missing).await.is_some());
    }
}

#[tokio::test]
async fn s3_trash_restore_and_purge() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let fake = FakeS3::start("media").await;
        let fx = Fixture::new(db.db());
        let lib_id = fx.insert_library_path("s3://media/movies").await;
        let id = movie_file(db.db(), lib_id, 4).await;
        let key = format!("movies/f/{id}.mkv");
        fake.put(&key, b"s3!!".to_vec());
        let e = env(
            db.db(),
            &[(lib_id, "s3://media/movies".to_owned())],
            Some(&fake),
            // The trash dir override never applies to S3 roots.
            Some(PathBuf::from("/nonexistent/trash")),
        );

        e.library
            .trash_media_file(id, Some(TrashReason::Manual), true)
            .await
            .unwrap();
        let trash_key = format!("movies/.mydia-trash/{id}/{id}.mkv");
        assert!(fake.get(&key).is_none());
        assert_eq!(fake.get(&trash_key).unwrap().as_ref(), b"s3!!");
        let (_, _, meta) = row(db.db(), id).await.unwrap();
        assert_eq!(
            trashed_path(meta.as_deref()),
            Some(format!("s3://media/{trash_key}"))
        );

        assert_eq!(
            e.library.restore_media_file(id).await.unwrap(),
            Restored::Restored
        );
        assert_eq!(fake.get(&key).unwrap().as_ref(), b"s3!!");
        assert!(fake.get(&trash_key).is_none());

        e.library.trash_media_file(id, None, true).await.unwrap();
        e.library.purge_media_file(id).await.unwrap();
        assert!(fake.keys().is_empty(), "{:?}", fake.keys());
        assert!(row(db.db(), id).await.is_none());

        // An unreachable provider fails the move and leaves the row live.
        let other = movie_file(db.db(), lib_id, 1).await;
        fake.put(&format!("movies/f/{other}.mkv"), b"x".to_vec());
        fake.set_status_override(Some(403));
        let err = e
            .library
            .trash_media_file(other, None, true)
            .await
            .unwrap_err();
        assert!(matches!(err, TrashError::MoveFailed(_)), "{err:?}");
        fake.set_status_override(None);
        assert!(row(db.db(), other).await.unwrap().0.is_none());
    }
}

#[test]
fn trash_workers_and_cron_are_registered() {
    assert_eq!(TRASH_CLEANUP.name, "Mydia.Jobs.TrashCleanup");
    assert_eq!(TRASH_CLEANUP.queue, "maintenance");
    assert_eq!(TRASH_CLEANUP.max_attempts, 3);
    assert_eq!(TRASH_ACTION.name, "Mydia.Jobs.TrashAction");
    assert_eq!(TRASH_ACTION.queue, "maintenance");
    assert_eq!(TRASH_ACTION.max_attempts, 1);

    let cron = LibraryFeature.cron();
    let entry = cron
        .iter()
        .find(|c| c.worker.name == "Mydia.Jobs.TrashCleanup")
        .expect("TrashCleanup cron entry");
    assert_eq!(entry.expr, "0 5 * * *");
    assert_eq!(entry.worker.queue, "maintenance");
}

#[tokio::test]
async fn trash_cleanup_and_trash_action_jobs_run_on_engine() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let root = tempfile::tempdir().unwrap();
        let fx = Fixture::new(db.db());
        let lib_id = fx
            .insert_library_path(&root.path().display().to_string())
            .await;
        let e = env(
            db.db(),
            &[(lib_id, root.path().display().to_string())],
            None,
            None,
        );

        let expired = movie_file(db.db(), lib_id, 5).await;
        let kept = movie_file(db.db(), lib_id, 5).await;
        let action_restore = movie_file(db.db(), lib_id, 5).await;
        let action_purge = movie_file(db.db(), lib_id, 5).await;
        for id in [expired, kept, action_restore, action_purge] {
            write(root.path(), id, b"hello");
        }

        e.library
            .trash_media_file(expired, Some(TrashReason::Manual), true)
            .await
            .unwrap();
        e.clock.advance(TimeDelta::days(35));
        for id in [kept, action_restore, action_purge] {
            e.library
                .trash_media_file(id, Some(TrashReason::Pruned), true)
                .await
                .unwrap();
        }

        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let jobs = Jobs::new(db.db().clone(), e.clock.clone());
        let workers: Vec<Arc<dyn mydia_jobs::Worker>> = vec![
            Arc::new(TrashCleanupWorker::new(e.library.clone(), config)),
            Arc::new(TrashActionWorker::new(e.library.clone(), e.events.clone())),
        ];
        let engine = Engine::builder(jobs.clone())
            .workers(workers)
            .node("test-node")
            .manual()
            .build()
            .unwrap();

        jobs.insert(TRASH_CLEANUP.new_job(serde_json::json!({})))
            .await
            .unwrap();
        let drained = engine.drain("maintenance").await.unwrap();
        assert_eq!(drained.len(), 1);
        assert!(row(db.db(), expired).await.is_none());
        assert!(row(db.db(), kept).await.is_some());

        let mut progress_rx = e.events.subscribe::<TrashActionProgress>();
        let mut done_rx = e.events.subscribe::<TrashActionDone>();
        jobs.insert(TRASH_ACTION.new_job(serde_json::json!({
            "action": "restore",
            "selection": { "type": "ids", "ids": [action_restore] }
        })))
        .await
        .unwrap();
        jobs.insert(TRASH_ACTION.new_job(serde_json::json!({
            "action": "purge",
            "selection": { "type": "all_matching", "reason": "pruned" }
        })))
        .await
        .unwrap();
        let drained = engine.drain("maintenance").await.unwrap();
        assert_eq!(drained.len(), 2);

        // First job restored `action_restore`; second purged remaining `pruned` (`kept` and `action_purge`).
        assert!(row(db.db(), action_restore).await.unwrap().0.is_none());
        assert!(row(db.db(), kept).await.is_none());
        assert!(row(db.db(), action_purge).await.is_none());

        let p1 = progress_rx.try_recv().unwrap();
        assert_eq!((p1.done, p1.total), (1, 1));
        let d1 = done_rx.try_recv().unwrap();
        assert_eq!(d1.action, BulkAction::Restore);
        assert_eq!(d1.result.ok, 1);
        let d2 = done_rx.try_recv().unwrap();
        assert_eq!(d2.action, BulkAction::Purge);
        assert_eq!(d2.result.ok, 2);
    }
}

/// Records the torrents released, by client id.
#[derive(Default)]
struct Released(Mutex<Vec<String>>);

#[async_trait]
impl TorrentRemoval for Released {
    async fn enqueue_removals_in(
        &self,
        _txn: &sea_orm::DatabaseTransaction,
        _media_item_id: Uuid,
        _episode_ids: &[Uuid],
        _torrents: &[ClientTorrentRef],
        _delete_files: bool,
    ) -> Result<(), String> {
        unreachable!("no item is deleted")
    }

    async fn files_deleted(&self, torrents: &[ClientTorrentRef]) -> Result<(), String> {
        let mut released = self.0.lock().unwrap();
        released.extend(torrents.iter().map(|torrent| torrent.client_id.clone()));
        Ok(())
    }
}

#[tokio::test]
async fn deleting_a_file_for_good_releases_its_torrent() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("movies");
        std::fs::create_dir(&root).unwrap();
        let library = Fixture::new(db.db())
            .insert_library_path(&root.to_string_lossy())
            .await;
        let e = env(
            db.db(),
            &[(library, mydia_core::paths::to_stored(&root))],
            None,
            None,
        );
        let hook = Arc::new(Released::default());
        let lib = e.library.clone().with_torrent_removal(hook.clone());
        let released = || std::mem::take(&mut *hook.0.lock().unwrap());
        let file = async |client_id: &str| {
            let id = movie_file(db.db(), library, 4).await;
            write(&root, id, b"film");
            let row = media_files::Entity::find_by_id(DbUuid(id))
                .one(db.db().conn())
                .await
                .unwrap()
                .unwrap();
            let mut row: media_files::ActiveModel = row.into();
            row.metadata = Set(Some(
                serde_json::json!({ "download_client": "c", "download_client_id": client_id })
                    .to_string(),
            ));
            row.update(db.db().conn()).await.unwrap();
            id
        };

        let kept = file("library-only").await;
        lib.delete_media_file(kept, false).await.unwrap();
        let deleted = file("deleted").await;
        lib.delete_media_file(deleted, true).await.unwrap();
        assert_eq!(released(), ["deleted"], "{backend:?}");

        let purged = file("purged").await;
        lib.trash_media_file(purged, Some(TrashReason::Manual), true)
            .await
            .unwrap();
        assert!(released().is_empty(), "the trash can still give it back");
        lib.purge_media_file(purged).await.unwrap();
        assert_eq!(released(), ["purged"], "{backend:?}");

        // Its library may only have been unmounted.
        let missing = file("missing").await;
        std::fs::remove_file(root.join("f").join(format!("{missing}.mkv"))).unwrap();
        lib.trash_media_file(missing, Some(TrashReason::Missing), false)
            .await
            .unwrap();
        let expired = file("expired").await;
        lib.trash_media_file(expired, Some(TrashReason::Upgraded), true)
            .await
            .unwrap();
        e.clock.advance(TimeDelta::days(31));
        assert_eq!(lib.purge_old_trashed_media_files(30).await.unwrap(), 2);
        assert_eq!(released(), ["expired"], "{backend:?}");
    }
}
