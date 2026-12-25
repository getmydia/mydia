//! `DownloadsActivity`, the `DownloadActivity` hook the library listing and
//! calendar use, on both backends.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashSet;

use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_downloads::DownloadsActivity;
use mydia_library::hooks::DownloadActivity as _;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

pub(crate) async fn item(db: &mydia_db::Db, kind: &str) -> Uuid {
    let id = Uuid::new_v4();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', 'T', '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

async fn episode(db: &mydia_db::Db, show: Uuid, n: i32) -> Uuid {
    let id = Uuid::new_v4();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', 1, {n}, '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

/// A download row; `set` lists extra `column = TS` timestamps and
/// `error_message` (any value given is written as text).
pub(crate) async fn download(
    db: &mydia_db::Db,
    item: Option<Uuid>,
    episode: Option<Uuid>,
    set: &[&str],
) {
    let mut cols = vec![
        "id",
        "media_item_id",
        "episode_id",
        "title",
        "inserted_at",
        "updated_at",
    ];
    let id = Uuid::new_v4();
    let opt = |u: Option<Uuid>| u.map_or_else(|| "NULL".to_owned(), |u| format!("'{u}'"));
    let mut vals = vec![
        format!("'{id}'"),
        opt(item),
        opt(episode),
        "'Release'".to_owned(),
        format!("'{TS}'"),
        format!("'{TS}'"),
    ];
    for col in set {
        cols.push(col);
        vals.push(if *col == "error_message" {
            "'boom'".to_owned()
        } else {
            format!("'{TS}'")
        });
    }
    execute_all(
        db,
        &[&format!(
            "INSERT INTO downloads ({}) VALUES ({})",
            cols.join(", "),
            vals.join(", ")
        )],
    )
    .await;
}

#[tokio::test]
async fn active_downloads_exclude_completed_and_failed() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let active = item(db, "movie").await;
        let completed = item(db, "movie").await;
        let failed = item(db, "movie").await;
        let unasked = item(db, "movie").await;
        let show = item(db, "tv_show").await;
        let e_active = episode(db, show, 1).await;
        let e_done = episode(db, show, 2).await;
        download(db, Some(active), None, &[]).await;
        download(db, Some(completed), None, &["completed_at"]).await;
        download(db, Some(failed), None, &["error_message"]).await;
        download(db, Some(unasked), None, &[]).await;
        download(db, None, Some(e_active), &[]).await;
        download(db, None, Some(e_done), &["completed_at"]).await;

        let hook = DownloadsActivity::new(db.clone());
        let got = hook
            .active(&[active, completed, failed, show])
            .await
            .unwrap();
        assert_eq!(got.items, HashSet::from([active]), "{backend:?}");
        assert_eq!(got.episodes, HashSet::from([e_active]), "{backend:?}");
        assert!(hook.active(&[]).await.unwrap().items.is_empty());
    }
}

#[tokio::test]
async fn in_flight_excludes_imported_removed_and_failed_without_retry() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let show = item(db, "tv_show").await;
        let mut eps = Vec::new();
        for n in 1..=8 {
            eps.push(episode(db, show, n).await);
        }
        // Completed but not imported yet: still in flight.
        download(db, None, Some(eps[0]), &["completed_at"]).await;
        download(db, None, Some(eps[1]), &["imported_at"]).await;
        download(db, None, Some(eps[2]), &["error_message"]).await;
        download(db, None, Some(eps[3]), &["removal_requested_at"]).await;
        download(db, None, Some(eps[4]), &["client_removed_at"]).await;
        // Import failed terminally vs. with a retry scheduled.
        download(db, None, Some(eps[5]), &["import_failed_at"]).await;
        download(
            db,
            None,
            Some(eps[6]),
            &["import_failed_at", "import_next_retry_at"],
        )
        .await;
        // Downloading, but not asked about.
        download(db, None, Some(eps[7]), &[]).await;

        let hook = DownloadsActivity::new(db.clone());
        let got = hook.in_flight_episodes(&eps[..7]).await.unwrap();
        assert_eq!(got, HashSet::from([eps[0], eps[6]]), "{backend:?}");
        assert!(hook.in_flight_episodes(&[]).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn in_flight_items_matches_media_item_id() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let grabbing = item(db, "movie").await;
        let imported = item(db, "movie").await;
        let retrying = item(db, "movie").await;
        let unasked = item(db, "movie").await;
        download(db, Some(grabbing), None, &["completed_at"]).await;
        download(db, Some(imported), None, &["imported_at"]).await;
        download(
            db,
            Some(retrying),
            None,
            &["import_failed_at", "import_next_retry_at"],
        )
        .await;
        download(db, Some(unasked), None, &[]).await;

        let hook = DownloadsActivity::new(db.clone());
        let got = hook
            .in_flight_items(&[grabbing, imported, retrying])
            .await
            .unwrap();
        assert_eq!(got, HashSet::from([grabbing, retrying]), "{backend:?}");
        assert!(hook.in_flight_items(&[]).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn occupying_episodes_ignore_removal_columns() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let show = item(db, "tv_show").await;
        let mut eps = Vec::new();
        for n in 1..=8 {
            eps.push(episode(db, show, n).await);
        }
        download(db, None, Some(eps[0]), &[]).await;
        download(db, None, Some(eps[1]), &["completed_at"]).await;
        download(db, None, Some(eps[2]), &["removal_requested_at"]).await;
        download(db, None, Some(eps[3]), &["client_removed_at"]).await;
        download(db, None, Some(eps[4]), &["imported_at"]).await;
        download(db, None, Some(eps[5]), &["error_message"]).await;
        download(db, None, Some(eps[6]), &["import_failed_at"]).await;
        download(
            db,
            None,
            Some(eps[7]),
            &["import_failed_at", "import_next_retry_at"],
        )
        .await;

        let hook = DownloadsActivity::new(db.clone());
        let got = hook.occupying_episodes(&eps).await.unwrap();
        assert_eq!(
            got,
            HashSet::from([eps[0], eps[1], eps[2], eps[3], eps[7]]),
            "{backend:?}"
        );
        assert!(hook.occupying_episodes(&[]).await.unwrap().is_empty());
        let in_flight = hook.in_flight_episodes(&eps).await.unwrap();
        assert_eq!(
            in_flight,
            HashSet::from([eps[0], eps[1], eps[7]]),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn occupying_items_include_rows_queued_for_removal() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let active = item(db, "movie").await;
        let removal = item(db, "movie").await;
        let client_removed = item(db, "movie").await;
        let imported = item(db, "movie").await;
        let unasked = item(db, "movie").await;
        download(db, Some(active), None, &[]).await;
        download(db, Some(removal), None, &["removal_requested_at"]).await;
        download(db, Some(client_removed), None, &["client_removed_at"]).await;
        download(db, Some(imported), None, &["imported_at"]).await;
        download(db, Some(unasked), None, &[]).await;

        let hook = DownloadsActivity::new(db.clone());
        let got = hook
            .occupying_items(&[active, removal, client_removed, imported])
            .await
            .unwrap();
        assert_eq!(
            got,
            HashSet::from([active, removal, client_removed]),
            "{backend:?}"
        );
        assert!(hook.occupying_items(&[]).await.unwrap().is_empty());
    }
}
