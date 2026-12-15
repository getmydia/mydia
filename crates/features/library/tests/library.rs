//! The `Library` service lookups other slices use: file reachability under a
//! new library root and storage backend names.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::sync::Arc;

use chrono::{TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_library::Library;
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
