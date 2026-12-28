//! `20261228010000_retry_late_library_revisions`: a change whose revision is
//! older than the item's committed marker is delivered at a newer one instead
//! of being dropped. Postgres only: SQLite allocates revisions in commit order.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::{Backend, Db};
use mydia_library_api::late_revisions::migrations;
use mydia_library_api::revisions::{Marker, list};
use sea_orm::{ConnectionTrait as _, Statement, TransactionTrait as _};
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

/// A migrated Postgres database holding one movie, unless none is configured.
async fn with_movie() -> Option<(TestDb, Uuid)> {
    if !backends().contains(&Backend::Postgres) {
        return None;
    }
    let test_db = TestDb::migrated(Backend::Postgres).await;
    mydia_db::migrate(test_db.db(), migrations()).await.unwrap();
    let id = Uuid::new_v4();
    execute_all(
        test_db.db(),
        &[&format!(
            "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
             VALUES ('{id}', 'movie', 't', '{TS}', '{TS}')"
        )],
    )
    .await;
    Some((test_db, id))
}

/// Applies a change to `id` with a revision allocated before `newer` commits,
/// and returns the marker `newer` left.
async fn apply_late(db: &Db, id: Uuid, deleted: bool, newer: &str) -> Marker {
    let late = db.conn().begin().await.unwrap();
    let revision: i64 = late
        .query_one_raw(Statement::from_string(
            late.get_database_backend(),
            "SELECT nextval(pg_get_serial_sequence('media_item_revisions', 'revision')::regclass)",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get_by_index(0)
        .unwrap();
    execute_all(db, &[newer]).await;
    let committed = only_marker(db).await;
    assert!(committed.revision > revision);

    late.execute_unprepared(&format!(
        "SELECT mydia_library_revision_apply('{id}', {revision}, {deleted})"
    ))
    .await
    .unwrap();
    late.commit().await.unwrap();
    committed
}

async fn only_marker(db: &Db) -> Marker {
    let mut markers = list(db, None, 10).await.unwrap();
    assert_eq!(markers.len(), 1, "{markers:?}");
    markers.remove(0)
}

#[tokio::test]
async fn a_late_change_is_delivered_after_the_newer_one() {
    for deleted in [true, false] {
        let Some((test_db, id)) = with_movie().await else {
            return;
        };
        let db = test_db.db();
        let rename = format!("UPDATE media_items SET title = 'newer' WHERE id = '{id}'");
        let newer = apply_late(db, id, deleted, &rename).await;

        let delivered = list(db, Some(newer.revision), 10).await.unwrap();
        assert_eq!(delivered.len(), 1, "deleted={deleted}: the change was lost");
        assert_eq!(delivered[0].media_item_id, id);
        assert_eq!(delivered[0].deleted, deleted);
        only_marker(db).await;
    }
}

#[tokio::test]
async fn a_late_change_never_replaces_a_tombstone() {
    let Some((test_db, id)) = with_movie().await else {
        return;
    };
    let db = test_db.db();
    let delete = format!("DELETE FROM media_items WHERE id = '{id}'");
    let tombstone = apply_late(db, id, false, &delete).await;

    assert!(tombstone.deleted);
    assert_eq!(only_marker(db).await, tombstone);
}
