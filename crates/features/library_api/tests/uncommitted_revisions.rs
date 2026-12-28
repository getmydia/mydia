//! `20261228020000_track_uncommitted_library_revisions`: a page of changes
//! stops before a revision whose transaction is still open, so a client's
//! cursor never passes a change it has not been sent. Postgres only: SQLite
//! allocates revisions in commit order.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use mydia_db::harness::{TestDb, backends};
use mydia_db::{Backend, Db, Migration};
use mydia_library_api::revisions::list;
use mydia_library_api::{late_revisions, uncommitted_revisions};
use sea_orm::{ConnectionTrait, Statement, TransactionTrait as _};
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

fn migrations() -> Vec<Migration> {
    let mut migrations = late_revisions::migrations();
    migrations.extend(uncommitted_revisions::migrations());
    migrations
}

/// A migrated Postgres database, unless none is configured.
async fn postgres() -> Option<TestDb> {
    if !backends().contains(&Backend::Postgres) {
        return None;
    }
    let test_db = TestDb::migrated(Backend::Postgres).await;
    mydia_db::migrate(test_db.db(), migrations()).await.unwrap();
    Some(test_db)
}

async fn add_movie<C: ConnectionTrait>(conn: &C) -> Uuid {
    let id = Uuid::new_v4();
    conn.execute_unprepared(&format!(
        "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
         VALUES ('{id}', 'movie', 't', '{TS}', '{TS}')"
    ))
    .await
    .unwrap();
    id
}

/// What a client holding `cursor` is sent: each item and whether it is deleted.
async fn poll(db: &Db, cursor: &mut Option<i64>) -> Vec<(Uuid, bool)> {
    let page = list(db, *cursor, 100).await.unwrap();
    if let Some(last) = page.last() {
        *cursor = Some(last.revision);
    }
    page.iter().map(|m| (m.media_item_id, m.deleted)).collect()
}

#[tokio::test]
async fn an_open_transaction_holds_back_newer_changes() {
    let Some(test_db) = postgres().await else {
        return;
    };
    let db = test_db.db();
    let mut cursor = None;
    let removed = add_movie(db.conn()).await;
    assert_eq!(poll(db, &mut cursor).await, [(removed, false)]);

    let earlier = add_movie(db.conn()).await;
    let open = db.conn().begin().await.unwrap();
    open.execute_unprepared(&format!("DELETE FROM media_items WHERE id = '{removed}'"))
        .await
        .unwrap();
    let added = add_movie(&open).await;
    let later = add_movie(db.conn()).await;

    // Everything before the open transaction's changes, and nothing after.
    assert_eq!(poll(db, &mut cursor).await, [(earlier, false)]);
    assert_eq!(poll(db, &mut cursor).await, []);

    open.commit().await.unwrap();
    assert_eq!(
        poll(db, &mut cursor).await,
        [(removed, true), (added, false), (later, false)]
    );
}

#[tokio::test]
async fn a_rollback_releases_the_changes_it_held_back() {
    let Some(test_db) = postgres().await else {
        return;
    };
    let db = test_db.db();
    let mut cursor = None;
    let open = db.conn().begin().await.unwrap();
    add_movie(&open).await;
    let later = add_movie(db.conn()).await;
    assert_eq!(poll(db, &mut cursor).await, []);

    open.rollback().await.unwrap();
    assert_eq!(poll(db, &mut cursor).await, [(later, false)]);
}

#[tokio::test]
async fn a_change_after_a_savepoint_rollback_still_holds_back() {
    let Some(test_db) = postgres().await else {
        return;
    };
    let db = test_db.db();
    let mut cursor = None;
    let open = db.conn().begin().await.unwrap();
    let savepoint = open.begin().await.unwrap();
    add_movie(&savepoint).await;
    savepoint.rollback().await.unwrap();
    let added = add_movie(&open).await;
    let later = add_movie(db.conn()).await;
    assert_eq!(poll(db, &mut cursor).await, []);

    open.commit().await.unwrap();
    assert_eq!(
        poll(db, &mut cursor).await,
        [(added, false), (later, false)]
    );
}

/// One lock for each changed item would fill Postgres's lock table.
#[tokio::test]
async fn a_transaction_holds_one_lock_however_many_items_it_changes() {
    let Some(test_db) = postgres().await else {
        return;
    };
    let open = test_db.db().conn().begin().await.unwrap();
    for _ in 0..3 {
        add_movie(&open).await;
    }
    let locks: i64 = open
        .query_one_raw(Statement::from_string(
            open.get_database_backend(),
            "SELECT count(*) FROM pg_locks \
             WHERE locktype = 'advisory' AND pid = pg_backend_pid()",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get_by_index(0)
        .unwrap();
    assert_eq!(locks, 1);
    open.rollback().await.unwrap();
}
