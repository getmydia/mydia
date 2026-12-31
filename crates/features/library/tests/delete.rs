//! Media item deletion: client-torrent cleanup (`Mydia.Media.Deletion`) and
//! folder removal (`ItemFolders.finish`, local and S3).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, TimeZone as _, Utc};
use common::fakes::TestPaths;
use common::{Fixture, Item, TS};
use mydia_core::auth::Principal;
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::delete::DeleteMediaItemResult;
use mydia_library::entities::{import_candidates, media_files, media_items};
use mydia_library::hooks::{
    ActiveDownloads, ClientTorrentRef, DownloadActivity, FavoriteState, ItemKey, ProgressData,
    RequestAutoApprover, TorrentRemoval, WatchState,
};
#[cfg(unix)]
use mydia_library::hooks::{PlannedSidecar, SubtitleRemoval};
use mydia_library::test_support::FakeS3;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Value, json};
use uuid::Uuid;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap()
}

type ActivityCalls = Vec<(Uuid, Vec<Uuid>)>;

#[derive(Default, Clone)]
struct FakeActivity {
    torrents: Arc<Mutex<Vec<ClientTorrentRef>>>,
    calls: Arc<Mutex<ActivityCalls>>,
    db: Option<Db>,
    item_visible_at_read: Arc<AtomicBool>,
}

#[async_trait]
impl DownloadActivity for FakeActivity {
    async fn active(&self, _media_item_ids: &[Uuid]) -> Result<ActiveDownloads, String> {
        Ok(ActiveDownloads::default())
    }

    async fn in_flight_episodes(&self, _episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn in_flight_items(&self, _media_item_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn occupying_episodes(&self, _episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn occupying_items(&self, _media_item_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn client_torrents(
        &self,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
    ) -> Result<Vec<ClientTorrentRef>, String> {
        self.calls
            .lock()
            .unwrap()
            .push((media_item_id, episode_ids.to_vec()));
        if let Some(db) = &self.db {
            let visible = media_items::Entity::find_by_id(DbUuid(media_item_id))
                .one(db.conn())
                .await
                .unwrap()
                .is_some();
            self.item_visible_at_read.store(visible, Ordering::SeqCst);
        }
        Ok(self.torrents.lock().unwrap().clone())
    }
}

#[derive(Default)]
struct UsageHooks {
    downloads: AtomicBool,
    progress: AtomicBool,
    progress_args: Mutex<Option<(Uuid, Uuid, Vec<Uuid>)>>,
    collection: AtomicBool,
    collection_args: Mutex<Option<(Uuid, Uuid)>>,
    request: AtomicBool,
    request_args: Mutex<Option<(Uuid, Uuid)>>,
}

#[async_trait]
impl DownloadActivity for UsageHooks {
    async fn active(&self, _media_item_ids: &[Uuid]) -> Result<ActiveDownloads, String> {
        Ok(ActiveDownloads::default())
    }

    async fn in_flight_episodes(&self, _episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn in_flight_items(&self, _media_item_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn occupying_episodes(&self, _episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn occupying_items(&self, _media_item_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn references_item(
        &self,
        _media_item_id: Uuid,
        _episode_ids: &[Uuid],
    ) -> Result<bool, String> {
        Ok(self.downloads.load(Ordering::SeqCst))
    }
}

#[async_trait]
impl WatchState for UsageHooks {
    async fn progress(
        &self,
        _user: &Principal,
        _keys: &[ItemKey],
    ) -> Result<HashMap<ItemKey, ProgressData>, String> {
        Ok(HashMap::new())
    }

    async fn progress_by_others(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
    ) -> Result<bool, String> {
        *self.progress_args.lock().unwrap() = Some((user_id, media_item_id, episode_ids.to_vec()));
        Ok(self.progress.load(Ordering::SeqCst))
    }
}

#[async_trait]
impl FavoriteState for UsageHooks {
    async fn is_favorite(
        &self,
        _user: &Principal,
        _media_item_ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn in_other_users_collection(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<bool, String> {
        *self.collection_args.lock().unwrap() = Some((user_id, media_item_id));
        Ok(self.collection.load(Ordering::SeqCst))
    }
}

#[async_trait]
impl RequestAutoApprover for UsageHooks {
    async fn auto_approve(
        &self,
        _media_type: &str,
        _tmdb_id: Option<i32>,
        _tvdb_id: Option<i32>,
        _media_item_id: Uuid,
        _approved_by: Option<Uuid>,
    ) -> Result<usize, String> {
        Ok(0)
    }

    async fn requested_by_others(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<bool, String> {
        *self.request_args.lock().unwrap() = Some((user_id, media_item_id));
        Ok(self.request.load(Ordering::SeqCst))
    }
}

#[tokio::test]
async fn in_use_checks_media_files_and_other_slices() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db().clone();
        let fx = Fixture::new(&db);
        let lp_id = fx.insert_library_path("/media/mixed").await;
        let movie = fx.insert_movie(Item::new("Film").library(lp_id)).await;
        let show = fx.insert_show(Item::new("Show").library(lp_id)).await;
        let episode = fx
            .insert_episode_with(show, &common::Episode::new(1, 1))
            .await;
        let linked_show = fx
            .insert_show(Item::new("Linked Show").library(lp_id))
            .await;
        let linked_episode = fx
            .insert_episode_with(linked_show, &common::Episode::new(1, 1))
            .await;

        let usage = Arc::new(UsageHooks::default());
        let lib = Library::new(db.clone(), format_clock(), EventBus::new(16))
            .with_download_activity(usage.clone())
            .with_watch_state(usage.clone())
            .with_favorite_state(usage.clone())
            .with_request_auto_approver(usage.clone());
        let user = Uuid::new_v4();
        assert!(!lib.in_use(movie, user).await.unwrap(), "{backend:?}");
        assert!(!lib.in_use(show, user).await.unwrap(), "{backend:?}");

        usage.downloads.store(true, Ordering::SeqCst);
        assert!(lib.in_use(movie, user).await.unwrap(), "{backend:?}");
        usage.downloads.store(false, Ordering::SeqCst);

        usage.progress.store(true, Ordering::SeqCst);
        assert!(lib.in_use(show, user).await.unwrap(), "{backend:?}");
        assert_eq!(
            *usage.progress_args.lock().unwrap(),
            Some((user, show, vec![episode])),
            "{backend:?}"
        );
        usage.progress.store(false, Ordering::SeqCst);

        usage.collection.store(true, Ordering::SeqCst);
        assert!(lib.in_use(movie, user).await.unwrap(), "{backend:?}");
        assert_eq!(
            *usage.collection_args.lock().unwrap(),
            Some((user, movie)),
            "{backend:?}"
        );
        usage.collection.store(false, Ordering::SeqCst);

        usage.request.store(true, Ordering::SeqCst);
        assert!(lib.in_use(movie, user).await.unwrap(), "{backend:?}");
        assert_eq!(
            *usage.request_args.lock().unwrap(),
            Some((user, movie)),
            "{backend:?}"
        );
        usage.request.store(false, Ordering::SeqCst);

        insert_file_row(&db, lp_id, movie, "Film/film.mkv", None, 4).await;
        assert!(lib.in_use(movie, user).await.unwrap(), "{backend:?}");

        let episode_file = Uuid::new_v4();
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, size, \
                 metadata, inserted_at, updated_at) \
                 VALUES ('{episode_file}', '{episode}', '{lp_id}', 'Show/e.mkv', 4, NULL, \
                 '{TS}', '{TS}')"
            )],
        )
        .await;
        assert!(lib.in_use(show, user).await.unwrap(), "{backend:?}");

        let linked_file = Uuid::new_v4();
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, size, \
                 metadata, inserted_at, updated_at) \
                 VALUES ('{linked_file}', '{episode}', '{lp_id}', 'Linked/l.mkv', 4, NULL, \
                 '{TS}', '{TS}')"
            )],
        )
        .await;
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, \
                 updated_at) VALUES ('{}', '{linked_file}', '{linked_episode}', '{TS}', '{TS}')",
                Uuid::new_v4()
            )],
        )
        .await;
        assert!(lib.in_use(linked_show, user).await.unwrap(), "{backend:?}");
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RemovalCall {
    media_item_id: Uuid,
    episode_ids: Vec<Uuid>,
    torrents: Vec<ClientTorrentRef>,
    delete_files: bool,
}

#[derive(Clone, Default)]
struct FakeRemoval {
    calls: Arc<Mutex<Vec<RemovalCall>>>,
    fail: bool,
    item_visible_in_txn: Arc<Mutex<Vec<bool>>>,
    file_visible_in_txn: Arc<Mutex<Vec<bool>>>,
}

#[async_trait]
impl TorrentRemoval for FakeRemoval {
    async fn enqueue_removals_in(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
        torrents: &[ClientTorrentRef],
        delete_files: bool,
    ) -> Result<(), String> {
        let item_visible = media_items::Entity::find_by_id(DbUuid(media_item_id))
            .one(txn)
            .await
            .unwrap()
            .is_some();
        let file_visible = media_files::Entity::find()
            .filter(media_files::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .one(txn)
            .await
            .unwrap()
            .is_some();
        self.item_visible_in_txn.lock().unwrap().push(item_visible);
        self.file_visible_in_txn.lock().unwrap().push(file_visible);
        self.calls.lock().unwrap().push(RemovalCall {
            media_item_id,
            episode_ids: episode_ids.to_vec(),
            torrents: torrents.to_vec(),
            delete_files,
        });
        if self.fail {
            return Err("enqueue failed".to_owned());
        }
        Ok(())
    }

    async fn files_deleted(&self, _torrents: &[ClientTorrentRef]) -> Result<(), String> {
        unreachable!("deleting an item enqueues its torrents itself")
    }
}

async fn insert_file_row(
    db: &Db,
    lp_id: Uuid,
    item_id: Uuid,
    relative_path: &str,
    metadata: Option<Value>,
    size: i64,
) -> Uuid {
    let id = Uuid::new_v4();
    let meta = metadata.map_or_else(
        || "NULL".to_owned(),
        |v| format!("'{}'", v.to_string().replace('\'', "''")),
    );
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, size, \
             metadata, inserted_at, updated_at) \
             VALUES ('{id}', '{item_id}', '{lp_id}', '{}', {size}, {meta}, '{TS}', '{TS}')",
            relative_path.replace('\'', "''")
        )],
    )
    .await;
    id
}

fn format_clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::new(now()))
}

#[tokio::test]
async fn delete_enqueues_client_torrents_from_flattened_provenance_and_download_rows() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db().clone();
        let fx = Fixture::new(&db);
        let lp_id = fx.insert_library_path("/media/movies").await;
        let movie = fx.insert_movie(Item::new("Film").library(lp_id)).await;

        insert_file_row(
            &db,
            lp_id,
            movie,
            "Film (2020)/a.mkv",
            Some(json!({
                "download_client": "qbittorrent",
                "download_client_id": "file-hash",
            })),
            4,
        )
        .await;
        // A nested `extra` object is not where Rust writers store provenance;
        // Elixir's `FileMetadata.to_map` flattens it, so only the top level counts.
        insert_file_row(
            &db,
            lp_id,
            movie,
            "Film (2020)/b.mkv",
            Some(json!({
                "extra": {"download_client": "legacy", "download_client_id": "nested"},
            })),
            4,
        )
        .await;

        let activity = FakeActivity {
            db: Some(db.clone()),
            ..FakeActivity::default()
        };
        activity.torrents.lock().unwrap().extend([
            ClientTorrentRef {
                client: "transmission".into(),
                client_id: "download-hash".into(),
            },
            // Duplicate of the file's provenance: dedup keeps the first.
            ClientTorrentRef {
                client: "qbittorrent".into(),
                client_id: "file-hash".into(),
            },
        ]);
        let removal = FakeRemoval::default();
        let lib = Library::new(db.clone(), format_clock(), EventBus::new(16))
            .with_library_paths(Arc::new(TestPaths::new(vec![TestPaths::lp(
                lp_id,
                "/media/movies",
                "movies",
            )])))
            .with_download_activity(Arc::new(activity.clone()))
            .with_torrent_removal(Arc::new(removal.clone()));

        let result = lib
            .delete_media_item(movie, false, "user", "user-1")
            .await
            .unwrap();
        assert_eq!(result, DeleteMediaItemResult::default(), "{backend:?}");

        {
            let calls = removal.calls.lock().unwrap();
            assert_eq!(calls.len(), 1, "{backend:?}");
            assert_eq!(calls[0].media_item_id, movie, "{backend:?}");
            assert!(!calls[0].delete_files);
            assert!(calls[0].episode_ids.is_empty());
            // Downloads rows first, then file provenance; deduplicated in order.
            assert_eq!(
                calls[0].torrents,
                vec![
                    ClientTorrentRef {
                        client: "transmission".into(),
                        client_id: "download-hash".into(),
                    },
                    ClientTorrentRef {
                        client: "qbittorrent".into(),
                        client_id: "file-hash".into(),
                    },
                ],
                "{backend:?}"
            );
        }
        // The downloads-table half was read before the item's rows were deleted.
        assert!(activity.item_visible_at_read.load(Ordering::SeqCst));
        // The hook ran inside the delete transaction: the parked file rows
        // were already gone there, while the item row was still present.
        assert_eq!(
            *removal.item_visible_in_txn.lock().unwrap(),
            vec![true],
            "{backend:?}"
        );
        assert_eq!(
            *removal.file_visible_in_txn.lock().unwrap(),
            vec![false],
            "{backend:?}"
        );
        assert!(
            media_items::Entity::find_by_id(DbUuid(movie))
                .one(db.conn())
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn failed_client_torrent_enqueue_rolls_back_the_delete() {
    for backend in backends() {
        for delete_files in [false, true] {
            let tdb = TestDb::migrated(backend).await;
            let db = tdb.db().clone();
            let root = tempfile::tempdir().unwrap();
            let root_path = root.path().display().to_string();
            let fx = Fixture::new(&db);
            let lp_id = fx.insert_library_path(&root_path).await;
            let movie = fx.insert_movie(Item::new("Film").library(lp_id)).await;
            let folder = root.path().join("Film (2020)");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("film.mkv"), b"video").unwrap();
            let file_id = insert_file_row(
                &db,
                lp_id,
                movie,
                "Film (2020)/film.mkv",
                Some(json!({
                    "download_client": "qbittorrent",
                    "download_client_id": "rollback-hash",
                })),
                b"video".len().try_into().unwrap(),
            )
            .await;

            let removal = FakeRemoval {
                fail: true,
                ..FakeRemoval::default()
            };
            let lib = Library::new(db.clone(), format_clock(), EventBus::new(16))
                .with_library_paths(Arc::new(TestPaths::new(vec![TestPaths::lp(
                    lp_id, &root_path, "movies",
                )])))
                .with_torrent_removal(Arc::new(removal.clone()));

            let error = lib
                .delete_media_item(movie, delete_files, "user", "u")
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("enqueue failed"), "{backend:?}: {error}");

            assert_eq!(removal.calls.lock().unwrap().len(), 1, "{backend:?}");
            assert_eq!(
                *removal.item_visible_in_txn.lock().unwrap(),
                vec![true],
                "{backend:?}"
            );
            if !delete_files {
                assert_eq!(
                    *removal.file_visible_in_txn.lock().unwrap(),
                    vec![false],
                    "{backend:?}: parking ran inside the transaction before the hook"
                );
            }

            // Nothing was deleted: the item row, its file row, the parked
            // candidate and the file on disk all remain.
            assert!(
                media_items::Entity::find_by_id(DbUuid(movie))
                    .one(db.conn())
                    .await
                    .unwrap()
                    .is_some(),
                "{backend:?} delete_files={delete_files}"
            );
            assert!(
                media_files::Entity::find_by_id(DbUuid(file_id))
                    .one(db.conn())
                    .await
                    .unwrap()
                    .is_some(),
                "{backend:?} delete_files={delete_files}"
            );
            assert!(
                import_candidates::Entity::find()
                    .one(db.conn())
                    .await
                    .unwrap()
                    .is_none(),
                "{backend:?} delete_files={delete_files}"
            );
            assert!(folder.join("film.mkv").exists());
        }
    }
}

#[tokio::test]
async fn delete_passes_episode_ids_and_delete_files_to_torrent_removal() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db().clone();
        let fx = Fixture::new(&db);
        let lp_id = fx.insert_library_path("/media/tv").await;
        let show = fx.insert_show(Item::new("Show").library(lp_id)).await;
        let episode = fx
            .insert_episode_with(show, &common::Episode::new(1, 1))
            .await;
        let file_id = Uuid::new_v4();
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, size, \
                 metadata, inserted_at, updated_at) \
                 VALUES ('{file_id}', '{episode}', '{lp_id}', 'Show/Season 01/e.mkv', 4, \
                 '{}', '{TS}', '{TS}')",
                json!({"download_client": "qbittorrent", "download_client_id": "ep-hash"})
                    .to_string()
                    .replace('\'', "''")
            )],
        )
        .await;

        let activity = FakeActivity::default();
        let removal = FakeRemoval::default();
        let lib = Library::new(db.clone(), format_clock(), EventBus::new(16))
            .with_library_paths(Arc::new(TestPaths::new(vec![TestPaths::lp(
                lp_id,
                "/media/tv",
                "series",
            )])))
            .with_download_activity(Arc::new(activity.clone()))
            .with_torrent_removal(Arc::new(removal.clone()));

        // delete_files = true removes the episode row and the parked candidate
        // would not be created; the episode id still reaches the hook.
        lib.delete_media_item(show, true, "user", "u")
            .await
            .unwrap();
        let activity_calls = activity.calls.lock().unwrap();
        assert_eq!(activity_calls.len(), 1);
        assert_eq!(activity_calls[0].0, show);
        assert_eq!(activity_calls[0].1, vec![episode]);
        let calls = removal.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].episode_ids, vec![episode]);
        assert!(calls[0].delete_files);
        assert_eq!(
            calls[0].torrents,
            vec![ClientTorrentRef {
                client: "qbittorrent".into(),
                client_id: "ep-hash".into(),
            }],
            "{backend:?}"
        );
    }
}

async fn local_case(
    backend: mydia_db::Backend,
    foreign_media: bool,
) -> (DeleteMediaItemResult, String, bool, bool) {
    let tdb = TestDb::migrated(backend).await;
    let db = tdb.db().clone();
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().display().to_string();
    let fx = Fixture::new(&db);
    let lp_id = fx.insert_library_path(&root_path).await;
    let movie = fx.insert_movie(Item::new("Film").library(lp_id)).await;
    let folder = root.path().join("Film (2020)");
    std::fs::create_dir_all(folder.join("Sample")).unwrap();
    std::fs::write(folder.join("film.mkv"), b"video").unwrap();
    std::fs::write(folder.join("poster.jpg"), b"jpg").unwrap();
    std::fs::write(folder.join("Sample").join("film-sample.mkv"), b"s").unwrap();
    std::fs::write(folder.join("film-trailer.mkv"), b"t").unwrap();
    if foreign_media {
        std::fs::write(folder.join("Other Movie.mkv"), b"other").unwrap();
    }
    insert_file_row(
        &db,
        lp_id,
        movie,
        "Film (2020)/film.mkv",
        None,
        b"video".len().try_into().unwrap(),
    )
    .await;
    let lib = Library::new(db, format_clock(), EventBus::new(16)).with_library_paths(Arc::new(
        TestPaths::new(vec![TestPaths::lp(lp_id, &root_path, "movies")]),
    ));
    let preview = lib.preview_disk_removal(movie).await.unwrap();
    assert!(
        folder.join("film.mkv").exists(),
        "a preview removes nothing"
    );
    let result = lib
        .delete_media_item(movie, true, "user", "u")
        .await
        .unwrap();
    assert_eq!(preview.remove, result.folders_removed, "{backend:?}");
    let kept: Vec<String> = preview.keep.iter().map(|k| k.path.clone()).collect();
    assert_eq!(kept, result.folders_kept, "{backend:?}");
    assert_eq!(preview.loose_files, 0, "{backend:?}");
    if foreign_media {
        assert_eq!(preview.keep[0].holds[0].name, "Other Movie.mkv");
        assert_eq!(preview.keep[0].holds.len(), 1, "samples do not count");
    }
    let folder_exists = folder.exists();
    let foreign_remains = foreign_media && folder.join("Other Movie.mkv").exists();
    (
        result,
        mydia_core::paths::to_stored(&folder),
        folder_exists,
        foreign_remains,
    )
}

#[tokio::test]
async fn local_delete_removes_folder_with_only_samples_and_trailers() {
    for backend in backends() {
        let (result, folder, folder_exists, _) = local_case(backend, false).await;
        assert_eq!(result.files_deleted, 1, "{backend:?}");
        assert_eq!(result.folders_removed, vec![folder.clone()], "{backend:?}");
        assert!(result.folders_kept.is_empty(), "{backend:?}");
        assert!(
            !folder_exists,
            "{backend:?}: sample/trailer-only folder removed"
        );
    }
}

#[tokio::test]
async fn local_delete_keeps_folder_with_foreign_media() {
    for backend in backends() {
        let (result, folder, folder_exists, foreign_remains) = local_case(backend, true).await;
        assert_eq!(result.files_deleted, 1, "{backend:?}");
        assert!(result.folders_removed.is_empty(), "{backend:?}");
        assert_eq!(result.folders_kept, vec![folder.clone()], "{backend:?}");
        assert!(folder_exists && foreign_remains, "{backend:?}");
    }
}

#[tokio::test]
async fn a_delete_preview_names_what_keeps_a_folder_and_counts_loose_files() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db().clone();
        let root = tempfile::tempdir().unwrap();
        let root_path = mydia_core::paths::to_stored(root.path());
        let fx = Fixture::new(&db);
        let lp_id = fx.insert_library_path(&root_path).await;
        let movie = fx.insert_movie(Item::new("Film").library(lp_id)).await;
        let other = fx.insert_movie(Item::new("Other").library(lp_id)).await;
        std::fs::create_dir_all(root.path().join("Shared/Extras")).unwrap();
        for (path, item) in [
            ("Shared/film.mkv", movie),
            ("Shared/other.mkv", other),
            ("film.2160p.mkv", movie),
        ] {
            std::fs::write(root.path().join(path), b"video").unwrap();
            insert_file_row(&db, lp_id, item, path, None, 5).await;
        }
        // The same file is not named twice, once as a row and once on disk.
        std::fs::write(root.path().join("Shared/unknown.mkv"), b"video").unwrap();
        let lib = Library::new(db, format_clock(), EventBus::new(16)).with_library_paths(Arc::new(
            TestPaths::new(vec![TestPaths::lp(lp_id, &root_path, "movies")]),
        ));

        let preview = lib.preview_disk_removal(movie).await.unwrap();
        assert!(preview.remove.is_empty(), "{backend:?}");
        assert_eq!(preview.loose_files, 1, "{backend:?}");
        assert_eq!(preview.keep.len(), 1, "{backend:?}");
        assert_eq!(preview.keep[0].path, format!("{root_path}/Shared"));
        let holds: Vec<&str> = preview.keep[0]
            .holds
            .iter()
            .map(|content| content.name.as_str())
            .collect();
        assert_eq!(holds, ["other.mkv", "unknown.mkv"], "{backend:?}");
    }
}

/// `DiskRemoval.prune_after/1`: a trashed row names no folder of the item, yet
/// the directory it left empty goes with it. A directory that still holds
/// something stays.
#[tokio::test]
async fn delete_prunes_the_empty_folder_a_trashed_file_left_behind() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db().clone();
        let root = tempfile::tempdir().unwrap();
        let root_path = mydia_core::paths::to_stored(root.path());
        let fx = Fixture::new(&db);
        let lp_id = fx.insert_library_path(&root_path).await;
        let movie = fx.insert_movie(Item::new("Film").library(lp_id)).await;
        for path in ["New/film.mkv", "Old/Disc 1/film.mkv", "Mixed/film.720p.mkv"] {
            let full = root.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            insert_file_row(&db, lp_id, movie, path, None, 5).await;
        }
        std::fs::write(root.path().join("New/film.mkv"), b"video").unwrap();
        std::fs::write(root.path().join("Mixed/notes.txt"), b"notes").unwrap();
        execute_all(
            &db,
            &[
                "UPDATE media_files SET trashed_at = '2026-08-18T21:01:36Z' \
               WHERE relative_path <> 'New/film.mkv'",
            ],
        )
        .await;
        let lib = Library::new(db, format_clock(), EventBus::new(16)).with_library_paths(Arc::new(
            TestPaths::new(vec![TestPaths::lp(lp_id, &root_path, "movies")]),
        ));

        lib.delete_media_item(movie, true, "user", "u")
            .await
            .unwrap();
        assert!(!root.path().join("New").exists(), "{backend:?}");
        assert!(!root.path().join("Old").exists(), "{backend:?}");
        assert!(root.path().join("Mixed/notes.txt").exists(), "{backend:?}");
        assert!(root.path().exists(), "{backend:?}");
    }
}

#[tokio::test]
async fn s3_delete_removes_folder_prefix_and_keeps_blocked_folders() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db().clone();
        let fake = FakeS3::start("media").await;
        let fx = Fixture::new(&db);
        let removable_lp = fx.insert_library_path("s3://media/moviesA").await;
        let blocked_lp = fx.insert_library_path("s3://media/moviesB").await;
        let fx = Fixture::new(&db);
        let removable_item = fx
            .insert_movie(Item::new("Film A").library(removable_lp))
            .await;
        let blocked_item = fx
            .insert_movie(Item::new("Film B").library(blocked_lp))
            .await;

        fake.put("moviesA/Film (2020)/film.mkv", b"video".to_vec());
        fake.put("moviesA/Film (2020)/poster.jpg", b"poster".to_vec());
        fake.put(
            "moviesA/Film (2020)/Sample/film-sample.mkv",
            b"sample".to_vec(),
        );
        fake.put("moviesB/Film (2020)/film.mkv", b"video".to_vec());
        fake.put("moviesB/Film (2020)/Other Movie.mkv", b"other".to_vec());
        insert_file_row(
            &db,
            removable_lp,
            removable_item,
            "Film (2020)/film.mkv",
            None,
            5,
        )
        .await;
        insert_file_row(
            &db,
            blocked_lp,
            blocked_item,
            "Film (2020)/film.mkv",
            None,
            5,
        )
        .await;

        let lib = Library::new(db.clone(), format_clock(), EventBus::new(16))
            .with_library_paths(Arc::new(TestPaths::new(vec![
                TestPaths::lp(removable_lp, "s3://media/moviesA", "movies"),
                TestPaths::lp(blocked_lp, "s3://media/moviesB", "movies"),
            ])))
            .with_storage_backends(vec![fake.backend("media")]);

        let removed = lib
            .delete_media_item(removable_item, true, "user", "u")
            .await
            .unwrap();
        assert_eq!(removed.files_deleted, 1, "{backend:?}");
        assert_eq!(
            removed.folders_removed,
            vec!["s3://media/moviesA/Film (2020)".to_owned()],
            "{backend:?}"
        );
        assert!(removed.folders_kept.is_empty());
        assert!(
            fake.keys().iter().all(|k| !k.starts_with("moviesA/")),
            "{:?}",
            fake.keys()
        );

        let blocked = lib
            .delete_media_item(blocked_item, true, "user", "u")
            .await
            .unwrap();
        assert_eq!(blocked.files_deleted, 1, "{backend:?}");
        assert!(blocked.folders_removed.is_empty(), "{backend:?}");
        assert_eq!(
            blocked.folders_kept,
            vec!["s3://media/moviesB/Film (2020)".to_owned()],
            "{backend:?}"
        );
        assert!(fake.get("moviesB/Film (2020)/Other Movie.mkv").is_some());
    }
}

#[tokio::test]
async fn s3_delete_of_an_empty_prefix_is_absent_and_candidate_rows_block_prefix_delete() {
    let tdb = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let db = tdb.db().clone();
    let fake = FakeS3::start("media").await;
    let fx = Fixture::new(&db);
    let lp_id = fx.insert_library_path("s3://media/movies").await;
    let item = fx.insert_movie(Item::new("Film").library(lp_id)).await;
    fake.put("movies/Film (2020)/film.mkv", b"video".to_vec());
    fake.put("movies/Film (2020)/poster.jpg", b"poster".to_vec());
    insert_file_row(&db, lp_id, item, "Film (2020)/film.mkv", None, 5).await;
    // An import candidate row under the folder is a blocker in the database.
    execute_all(
        &db,
        &[&format!(
            "INSERT INTO import_candidates (id, library_path_id, relative_path, anchor_key, \
             size, parsed_info, attempts, discovered_at, inserted_at, updated_at) \
             VALUES ('{}', '{lp_id}', 'Film (2020)/leftover.mkv', 'film', 1, '{{}}', 0, \
             '{TS}', '{TS}', '{TS}')",
            Uuid::new_v4()
        )],
    )
    .await;

    let lib = Library::new(db.clone(), format_clock(), EventBus::new(16))
        .with_library_paths(Arc::new(TestPaths::new(vec![TestPaths::lp(
            lp_id,
            "s3://media/movies",
            "movies",
        )])))
        .with_storage_backends(vec![fake.backend("media")]);

    let result = lib
        .delete_media_item(item, true, "user", "u")
        .await
        .unwrap();
    assert_eq!(result.files_deleted, 1);
    assert!(result.folders_removed.is_empty());
    assert_eq!(
        result.folders_kept,
        vec!["s3://media/movies/Film (2020)".to_owned()]
    );
    // Deleting just the candidate leaves a folder whose prefix is now empty.
    execute_all(&db, &["DELETE FROM import_candidates"]).await;
    let fake2 = FakeS3::start("media2").await;
    let fx = Fixture::new(&db);
    let lp2 = fx.insert_library_path("s3://media2/movies").await;
    let item2 = fx.insert_movie(Item::new("Film 2").library(lp2)).await;
    fake2.put("movies/Film (2020)/film.mkv", b"video".to_vec());
    insert_file_row(&db, lp2, item2, "Film (2020)/film.mkv", None, 5).await;
    let lib2 = Library::new(db, format_clock(), EventBus::new(16))
        .with_library_paths(Arc::new(TestPaths::new(vec![TestPaths::lp(
            lp2,
            "s3://media2/movies",
            "movies",
        )])))
        .with_storage_backends(vec![fake2.backend("media2")]);
    let result = lib2
        .delete_media_item(item2, true, "user", "u")
        .await
        .unwrap();
    assert_eq!(result.files_deleted, 1);
    assert!(result.folders_removed.is_empty());
    assert!(result.folders_kept.is_empty());
}

#[cfg(unix)]
type Removal = (bool, Vec<String>);

#[cfg(unix)]
/// Records when the library plans and removes sidecars, relative to the
/// delete: a `.srt` beside every planned video.
#[derive(Clone)]
struct FakeSubtitles {
    db: Db,
    item: Uuid,
    /// `(item row existed, every planned sidecar still on disk)` at plan time.
    planned: Arc<Mutex<Vec<(bool, bool)>>>,
    /// `(item row existed, paths asked for)` at removal time.
    removed: Arc<Mutex<Vec<Removal>>>,
}

#[cfg(unix)]
fn sidecar_of(video: &str) -> String {
    format!("{}.en.srt", video.trim_end_matches(".mkv"))
}

#[cfg(unix)]
async fn item_exists(db: &Db, id: Uuid) -> bool {
    media_items::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()
        .is_some()
}

#[cfg(unix)]
#[async_trait]
impl SubtitleRemoval for FakeSubtitles {
    async fn plan_sidecars(&self, files: &[(Uuid, String)]) -> Result<Vec<PlannedSidecar>, String> {
        let planned: Vec<PlannedSidecar> = files
            .iter()
            .map(|(id, video)| PlannedSidecar {
                media_file_id: *id,
                subtitle_id: Uuid::new_v4(),
                path: sidecar_of(video),
            })
            .collect();
        let on_disk = planned
            .iter()
            .all(|s| std::path::Path::new(&s.path).exists());
        let existed = item_exists(&self.db, self.item).await;
        self.planned.lock().unwrap().push((existed, on_disk));
        Ok(planned)
    }

    async fn remove_sidecars(&self, planned: &[PlannedSidecar]) -> Result<(), String> {
        let existed = item_exists(&self.db, self.item).await;
        self.removed
            .lock()
            .unwrap()
            .push((existed, planned.iter().map(|s| s.path.clone()).collect()));
        for sidecar in planned {
            std::fs::remove_file(&sidecar.path).unwrap();
        }
        Ok(())
    }
}

// Locks a directory with Unix mode bits, which Windows does not have.
#[cfg(unix)]
#[tokio::test]
async fn delete_plans_sidecars_before_and_removes_them_after_only_for_removed_videos() {
    use std::os::unix::fs::PermissionsExt as _;
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db().clone();
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().display().to_string();
        let fx = Fixture::new(&db);
        let lp_id = fx.insert_library_path(&root_path).await;
        let movie = fx.insert_movie(Item::new("Film").library(lp_id)).await;
        let folder = root.path().join("Film (2020)");
        let locked = folder.join("Locked");
        std::fs::create_dir_all(&locked).unwrap();
        let removable = folder.join("film.mkv");
        let stuck = locked.join("film-b.mkv");
        for video in [&removable, &stuck] {
            std::fs::write(video, b"video").unwrap();
            std::fs::write(sidecar_of(&video.display().to_string()), b"1").unwrap();
        }
        // A video whose directory cannot be written cannot be deleted.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::write(locked.join("probe"), b"").is_ok() {
            // Running as root: permissions do not stop the delete.
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }
        for rel in ["Film (2020)/film.mkv", "Film (2020)/Locked/film-b.mkv"] {
            insert_file_row(&db, lp_id, movie, rel, None, 5).await;
        }
        let hook = FakeSubtitles {
            db: db.clone(),
            item: movie,
            planned: Arc::default(),
            removed: Arc::default(),
        };
        let lib = Library::new(db.clone(), format_clock(), EventBus::new(16))
            .with_library_paths(Arc::new(TestPaths::new(vec![TestPaths::lp(
                lp_id, &root_path, "movies",
            )])))
            .with_subtitle_removal(Arc::new(hook.clone()));

        let result = lib
            .delete_media_item(movie, true, "user", "u")
            .await
            .unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(result.files_deleted, 1, "{backend:?}");
        assert_eq!(result.files_failed, 1, "{backend:?}");
        // Planned while the rows (and sidecars) still existed, nothing removed yet.
        assert_eq!(
            *hook.planned.lock().unwrap(),
            vec![(true, true)],
            "{backend:?}"
        );
        // Removed after the rows went, for the removed video only.
        assert_eq!(
            *hook.removed.lock().unwrap(),
            vec![(false, vec![sidecar_of(&removable.display().to_string())])],
            "{backend:?}"
        );
        assert!(!std::path::Path::new(&sidecar_of(&removable.display().to_string())).exists());
        assert!(
            std::path::Path::new(&sidecar_of(&stuck.display().to_string())).exists(),
            "{backend:?}: a video that stayed keeps its subtitle"
        );
    }
}
