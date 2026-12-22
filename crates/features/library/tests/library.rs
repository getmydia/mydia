//! The `Library` service lookups other slices use: file reachability under a
//! new library root and storage backend names.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use std::sync::Arc;

use chrono::{TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_library::Library;
use sea_orm::EntityTrait as _;
use uuid::Uuid;

const LIB: &str = "a250c5e7-4dce-5055-87c6-73ea8a8a1a04";

fn library(db: &mydia_db::Db) -> Library {
    Library::new(
        db.clone(),
        Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        )),
        mydia_events::EventBus::new(16),
    )
}

fn rows() -> Vec<String> {
    let mut rows = vec![
        format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{LIB}', '/old', 'movies', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
        ),
        "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
         VALUES ('ae18a163-823d-5604-94d4-f9c8681f0712', 'movie', 'M', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
            .to_owned(),
        "INSERT INTO storage_backends (id, name, region, bucket, access_key_id, secret_access_key, path_style, inserted_at, updated_at) \
         VALUES ('b250c5e7-4dce-5055-87c6-73ea8a8a1a04', 'wasabi', 'us-east-1', 'b', 'k', 's', TRUE, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
            .to_owned(),
    ];
    // Three files with a relative path (one with a leading slash), one without.
    for (n, rel) in [
        (1, Some("A/a.mkv")),
        (2, Some("/B/b.mkv")),
        (3, Some("C/c.mkv")),
        (4, None),
    ] {
        let rel = rel.map_or("NULL".to_owned(), |r| format!("'{r}'"));
        rows.push(format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, inserted_at, updated_at) \
             VALUES ('c250c5e7-4dce-5055-87c6-73ea8a8a1a0{n}', 'ae18a163-823d-5604-94d4-f9c8681f0712', '{LIB}', {rel}, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
        ));
    }
    rows
}

#[tokio::test]
async fn files_reachable_under_samples_files_with_a_relative_path() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let rows = rows();
        execute_all(db, &rows.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let lib = library(db);
        let id = Uuid::parse_str(LIB).unwrap();
        let root = tempfile::tempdir().unwrap();

        assert_eq!(
            lib.files_reachable_under(id, root.path(), 10)
                .await
                .unwrap(),
            (3, 0),
            "{backend:?}"
        );
        for rel in ["A/a.mkv", "B/b.mkv"] {
            let file = root.path().join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"x").unwrap();
        }
        assert_eq!(
            lib.files_reachable_under(id, root.path(), 10)
                .await
                .unwrap(),
            (3, 2),
            "{backend:?}"
        );
        assert_eq!(
            lib.files_reachable_under(id, root.path(), 2)
                .await
                .unwrap()
                .0,
            2,
            "{backend:?}"
        );
        assert_eq!(
            lib.files_reachable_under(Uuid::new_v4(), root.path(), 10)
                .await
                .unwrap(),
            (0, 0),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn storage_backend_exists_by_name() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let rows = rows();
        execute_all(db, &rows.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let lib = library(db);
        assert!(
            lib.storage_backend_exists("wasabi").await.unwrap(),
            "{backend:?}"
        );
        assert!(
            !lib.storage_backend_exists("nope").await.unwrap(),
            "{backend:?}"
        );
    }
}

#[derive(Clone)]
struct FixedPaths(Vec<mydia_library::hooks::LibraryPathData>);

#[async_trait::async_trait]
impl mydia_library::hooks::LibraryPathDirectory for FixedPaths {
    async fn list(&self) -> Result<Vec<mydia_library::hooks::LibraryPathData>, String> {
        Ok(self.0.clone())
    }

    async fn get(&self, id: &str) -> Result<Option<mydia_library::hooks::LibraryPathData>, String> {
        Ok(self.0.iter().find(|p| p.id == id).cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<std::collections::HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| {
                self.0
                    .iter()
                    .find(|p| p.id == id.to_string())
                    .map(|p| (*id, p.path.clone()))
            })
            .collect())
    }
}

fn lp_data(id: Uuid, path: &str, kind: &str) -> mydia_library::hooks::LibraryPathData {
    mydia_library::hooks::LibraryPathData {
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

async fn insert_media_file(
    db: &mydia_db::Db,
    item: Uuid,
    lp: Option<Uuid>,
    path: Option<&str>,
    relative: Option<&str>,
) -> Uuid {
    let id = Uuid::new_v4();
    let lp = lp.map_or_else(|| "NULL".to_owned(), |u| format!("'{u}'"));
    let path = path.map_or_else(|| "NULL".to_owned(), |p| format!("'{p}'"));
    let rel = relative.map_or_else(|| "NULL".to_owned(), |r| format!("'{r}'"));
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, path, relative_path, \
             inserted_at, updated_at) VALUES ('{id}', '{item}', {lp}, {path}, {rel}, \
             '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
        )],
    )
    .await;
    id
}

#[tokio::test]
async fn populate_relative_paths_fills_legacy_files_and_counts_orphans() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("media");
        let movies = base.join("movies");
        std::fs::create_dir_all(&movies).unwrap();
        let movies_str = movies.to_string_lossy().into_owned();
        let base_str = base.to_string_lossy().into_owned();
        let item = "ae18a163-823d-5604-94d4-f9c8681f0712";
        execute_all(
            db,
            &[&format!(
                "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
                 VALUES ('{item}', 'movie', 'M', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
            )],
        )
        .await;

        // A legacy row with the absolute `path` column set.
        let legacy = insert_media_file(
            db,
            Uuid::parse_str(item).unwrap(),
            None,
            Some(&format!("{movies_str}/The Matrix (1999)/movie.mkv")),
            None,
        )
        .await;
        // A legacy row with only relative_path; the file exists under the base library.
        let exists_rel = insert_media_file(
            db,
            Uuid::parse_str(item).unwrap(),
            None,
            None,
            Some("Exists/a.mkv"),
        )
        .await;
        std::fs::create_dir_all(base.join("Exists")).unwrap();
        std::fs::write(base.join("Exists/a.mkv"), b"x").unwrap();
        // Nested libraries: the longer path wins.
        let nested = insert_media_file(
            db,
            Uuid::parse_str(item).unwrap(),
            None,
            Some(&format!("{movies_str}/Inception (2010)/movie.mkv")),
            None,
        )
        .await;
        // Orphans: outside every library, and with no location at all.
        let orphan1 = insert_media_file(
            db,
            Uuid::parse_str(item).unwrap(),
            None,
            Some("/some/other/location/movie.mkv"),
            None,
        )
        .await;
        let orphan2 = insert_media_file(db, Uuid::parse_str(item).unwrap(), None, None, None).await;
        // Already fully populated rows are skipped.
        let base_id = Uuid::new_v4();
        let movies_id = Uuid::new_v4();
        execute_all(
            db,
            &[
                &format!(
                    "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                     VALUES ('{base_id}', '{base_str}', 'mixed', '2026-08-18T21:01:36Z', \
                     '2026-08-18T21:01:36Z')"
                ),
                &format!(
                    "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                     VALUES ('{movies_id}', '{movies_str}', 'movies', '2026-08-18T21:01:36Z', \
                     '2026-08-18T21:01:36Z')"
                ),
            ],
        )
        .await;
        let populated = insert_media_file(
            db,
            Uuid::parse_str(item).unwrap(),
            Some(movies_id),
            None,
            Some("x.mkv"),
        )
        .await;

        let lib = library(db).with_library_paths(Arc::new(FixedPaths(vec![
            lp_data(base_id, &base_str, "mixed"),
            lp_data(movies_id, &movies_str, "movies"),
        ])));
        assert_eq!(lib.count_files_needing_fix().await.unwrap(), 5);
        let stats = lib.populate_relative_paths().await.unwrap();
        assert_eq!(
            (stats.updated, stats.orphaned, stats.failed, stats.skipped),
            (3, 2, 0, 1),
            "{backend:?}"
        );
        assert_eq!(lib.count_files_needing_fix().await.unwrap(), 2);

        let row = |id: Uuid| {
            let db = db.clone();
            async move {
                mydia_library::entities::media_files::Entity::find_by_id(mydia_db::types::DbUuid(
                    id,
                ))
                .one(db.conn())
                .await
                .unwrap()
                .unwrap()
            }
        };
        let legacy_row = row(legacy).await;
        assert_eq!(
            (
                legacy_row.library_path_id.map(|u| u.0),
                legacy_row.relative_path.as_deref()
            ),
            (Some(movies_id), Some("The Matrix (1999)/movie.mkv"))
        );
        let exists_row = row(exists_rel).await;
        assert_eq!(
            (
                exists_row.library_path_id.map(|u| u.0),
                exists_row.relative_path.as_deref()
            ),
            (Some(base_id), Some("Exists/a.mkv"))
        );
        let nested_row = row(nested).await;
        assert_eq!(
            (
                nested_row.library_path_id.map(|u| u.0),
                nested_row.relative_path.as_deref()
            ),
            (Some(movies_id), Some("Inception (2010)/movie.mkv"))
        );
        for orphan in [orphan1, orphan2] {
            let orphan_row = row(orphan).await;
            assert!(orphan_row.library_path_id.is_none());
            assert!(orphan_row.relative_path.is_none());
        }
        let populated_row = row(populated).await;
        assert_eq!(
            (
                populated_row.library_path_id.map(|u| u.0),
                populated_row.relative_path.as_deref()
            ),
            (Some(movies_id), Some("x.mkv"))
        );
    }
}
