//! Rebuilding a table under `foreign_keys=ON` without losing its children.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::{Backend, Db};
use mydia_elixir_upgrade::{StepError, rebuild};

use crate::support::column;

const REBUILD_SHELVES: &str = "CREATE TABLE shelves_new (id TEXT PRIMARY KEY, name TEXT); \
     INSERT INTO shelves_new (id, name) SELECT id, name FROM shelves; \
     DROP TABLE shelves; \
     ALTER TABLE shelves_new RENAME TO shelves;";

/// `shelves` with a child per foreign key action. `stickers` references both
/// `boxes` and `shelves`, so it must be emptied before either.
const SCHEMA: &[&str] = &[
    "CREATE TABLE shelves (id TEXT PRIMARY KEY, name TEXT NOT NULL)",
    "CREATE TABLE stickers (id TEXT PRIMARY KEY, \
     shelf_id TEXT REFERENCES shelves(id), \
     box_id TEXT NOT NULL REFERENCES boxes(id) ON DELETE CASCADE)",
    "CREATE TABLE boxes (id TEXT PRIMARY KEY, \
     shelf_id TEXT NOT NULL REFERENCES shelves(id) ON DELETE CASCADE)",
    "CREATE TABLE lamps (id TEXT PRIMARY KEY, \
     shelf_id TEXT REFERENCES shelves(id) ON DELETE SET NULL)",
    "CREATE TABLE plants (id TEXT PRIMARY KEY, shelf_id TEXT REFERENCES shelves(id))",
    "INSERT INTO shelves VALUES ('s1', 'Upper'), ('s2', 'Lower')",
    "INSERT INTO boxes VALUES ('b1', 's1'), ('b2', 's2')",
    "INSERT INTO lamps VALUES ('l1', 's1'), ('l2', NULL)",
    "INSERT INTO plants VALUES ('p1', 's2')",
    "INSERT INTO stickers VALUES ('t1', 's1', 'b1'), ('t2', NULL, 'b2')",
];

async fn sqlite(extra: &[&str]) -> TestDb {
    let db = TestDb::empty(Backend::Sqlite).await;
    execute_all(db.db(), SCHEMA).await;
    execute_all(db.db(), extra).await;
    db
}

async fn run(db: &Db, table: &'static str, ddl: &'static str) -> Result<(), StepError> {
    db.write_txn_with(move |txn| Box::pin(rebuild(txn, table, ddl)))
        .await
}

async fn rows(db: &Db) -> Vec<String> {
    column(
        db,
        "SELECT 'shelf ' || id || name FROM shelves \
         UNION ALL SELECT 'box ' || id || shelf_id FROM boxes \
         UNION ALL SELECT 'lamp ' || id || coalesce(shelf_id, '-') FROM lamps \
         UNION ALL SELECT 'plant ' || id || shelf_id FROM plants \
         UNION ALL SELECT 'sticker ' || id || coalesce(shelf_id, '-') || box_id FROM stickers \
         ORDER BY 1",
    )
    .await
}

async fn tables(db: &Db) -> Vec<String> {
    column(
        db,
        "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
    )
    .await
}

#[tokio::test]
async fn rebuild_keeps_children() {
    let db = sqlite(&[]).await;
    let db = db.db();
    let (before, tables_before) = (rows(db).await, tables(db).await);

    run(db, "shelves", REBUILD_SHELVES).await.unwrap();

    assert_eq!(rows(db).await, before);
    assert_eq!(tables(db).await, tables_before);
    let violations: Vec<String> = column(db, "PRAGMA foreign_key_check").await;
    assert_eq!(violations, Vec::<String>::new());
    let shelves: Vec<String> =
        column(db, "SELECT sql FROM sqlite_master WHERE name = 'shelves'").await;
    assert!(!shelves[0].contains("NOT NULL"), "not rebuilt: {shelves:?}");
}

#[tokio::test]
async fn rebuild_keeps_children_with_an_unrelated_orphan() {
    let db = sqlite(&[
        "CREATE TABLE rooms (id TEXT PRIMARY KEY)",
        "CREATE TABLE doors (id TEXT PRIMARY KEY, room_id TEXT REFERENCES rooms(id))",
        // One script, so all of it runs on one pooled connection.
        "PRAGMA foreign_keys = OFF; INSERT INTO doors VALUES ('d1', 'gone'); \
         PRAGMA foreign_keys = ON;",
    ])
    .await;
    let db = db.db();
    let before = rows(db).await;

    run(db, "shelves", REBUILD_SHELVES).await.unwrap();

    assert_eq!(rows(db).await, before);
    let violations: Vec<String> = column(db, "PRAGMA foreign_key_check").await;
    assert_eq!(violations, ["doors"]);
}

/// A row the rebuild drops leaves its children without a parent. Restoring
/// them fails, and the transaction brings everything back.
#[tokio::test]
async fn rebuild_that_loses_a_parent_changes_nothing() {
    let db = sqlite(&[]).await;
    let db = db.db();
    let (before, tables_before) = (rows(db).await, tables(db).await);

    run(
        db,
        "shelves",
        "CREATE TABLE shelves_new (id TEXT PRIMARY KEY, name TEXT); \
         INSERT INTO shelves_new SELECT id, name FROM shelves WHERE id = 's1'; \
         DROP TABLE shelves; \
         ALTER TABLE shelves_new RENAME TO shelves;",
    )
    .await
    .unwrap_err();

    assert_eq!(rows(db).await, before);
    assert_eq!(tables(db).await, tables_before);
}

/// Children are restored before the check, so only the rebuilt table's own
/// references can still be broken by then.
#[tokio::test]
async fn rebuild_reports_a_violation_in_the_rebuilt_table() {
    let db = sqlite(&[]).await;
    let db = db.db();
    let before = rows(db).await;

    // The new reference is deferred, so the insert itself passes.
    let err = run(
        db,
        "plants",
        "CREATE TABLE plants_new (id TEXT PRIMARY KEY, \
         shelf_id TEXT REFERENCES shelves(id) DEFERRABLE INITIALLY DEFERRED); \
         INSERT INTO plants_new SELECT id, 'gone' FROM plants; \
         DROP TABLE plants; \
         ALTER TABLE plants_new RENAME TO plants;",
    )
    .await
    .unwrap_err();

    assert!(
        matches!(&err, StepError::ForeignKeyViolations { tables } if tables == &["plants"]),
        "{err:?}"
    );
    assert_eq!(rows(db).await, before);
}

#[tokio::test]
async fn rebuild_refuses_a_foreign_key_cycle() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let db = db.db();
    execute_all(
        db,
        &[
            "CREATE TABLE a (id TEXT PRIMARY KEY, b_id TEXT REFERENCES b(id))",
            "CREATE TABLE b (id TEXT PRIMARY KEY, a_id TEXT REFERENCES a(id))",
        ],
    )
    .await;
    let err = run(db, "a", "DROP TABLE a").await.unwrap_err();
    assert!(err.to_string().contains("a -> b -> a"), "{err}");
}

#[tokio::test]
async fn rebuild_only_runs_the_statements_on_postgres() {
    if !backends().contains(&Backend::Postgres) {
        return;
    }
    let db = TestDb::empty(Backend::Postgres).await;
    let db = db.db();
    execute_all(
        db,
        &[
            "CREATE TABLE shelves (id text PRIMARY KEY, name text NOT NULL)",
            "CREATE TABLE plants (id text PRIMARY KEY, shelf_id text REFERENCES shelves(id))",
            "INSERT INTO shelves VALUES ('s1', 'Upper')",
            "INSERT INTO plants VALUES ('p1', 's1')",
        ],
    )
    .await;
    run(
        db,
        "shelves",
        "ALTER TABLE shelves ALTER COLUMN name DROP NOT NULL; UPDATE shelves SET name = NULL;",
    )
    .await
    .unwrap();
    let kept: Vec<String> = column(
        db,
        "SELECT p.id || s.id FROM plants p JOIN shelves s ON s.id = p.shelf_id \
         WHERE s.name IS NULL",
    )
    .await;
    assert_eq!(kept, ["p1s1"]);
}
