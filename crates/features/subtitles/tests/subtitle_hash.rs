//! The migration that lets two files have the same subtitle on databases
//! first created by 0.5.0 to 0.5.3.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup or assertion failure must fail the test"
)]

use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::{Backend, Db};
use mydia_subtitles::subtitle_hash::migrations;
use sea_orm::{ConnectionTrait as _, Statement};

/// The table those releases created, as Elixir 0.21 leaves it.
/// One script, so one pooled connection: another one may still have the table
/// that was dropped, with its indexes and columns, in its cached schema.
const OLD_TABLE: &str = r#"
DROP TABLE subtitles;
CREATE TABLE subtitles (
  id TEXT PRIMARY KEY NOT NULL,
  media_file_id TEXT NOT NULL REFERENCES media_files(id) ON DELETE CASCADE,
  language TEXT NOT NULL,
  provider TEXT NOT NULL,
  subtitle_hash TEXT NOT NULL UNIQUE,
  file_path TEXT NOT NULL,
  sync_offset INTEGER DEFAULT 0,
  format TEXT NOT NULL,
  rating REAL,
  download_count INTEGER,
  hearing_impaired INTEGER NOT NULL DEFAULT 0 CHECK(hearing_impaired IN (0, 1)),
  inserted_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX "subtitles_media_file_id_index" ON "subtitles" ("media_file_id");
CREATE INDEX "subtitles_language_index" ON "subtitles" ("language");
CREATE UNIQUE INDEX "subtitles_media_file_id_subtitle_hash_index" ON "subtitles" ("media_file_id", "subtitle_hash");
ALTER TABLE "subtitles" ADD COLUMN "origin" TEXT DEFAULT 'provider' NOT NULL;
ALTER TABLE "subtitles" ADD COLUMN "forced" INTEGER DEFAULT false NOT NULL;
ALTER TABLE "subtitles" DROP COLUMN "sync_offset";
"#;

const FILES: &[&str] = &[
    "INSERT INTO media_items (id, type, title, inserted_at, updated_at) VALUES \
     ('5eed0000-0000-4000-8000-000000000001', 'movie', 'Quillfeather Harbor', '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z')",
    "INSERT INTO media_files (id, media_item_id, inserted_at, updated_at) VALUES \
     ('5eed0000-0000-4000-8000-000000000011', '5eed0000-0000-4000-8000-000000000001', '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z'), \
     ('5eed0000-0000-4000-8000-000000000012', '5eed0000-0000-4000-8000-000000000001', '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z')",
];

/// A subtitle with the hash `shared`. The last digits of its id and its file's.
fn subtitle(id: u32, file: u32) -> String {
    format!(
        "INSERT INTO subtitles (id, media_file_id, language, provider, subtitle_hash, file_path, \
         format, rating, hearing_impaired, inserted_at, updated_at, origin, forced) VALUES \
         ('5eed0000-0000-4000-8000-0000000000{id}', '5eed0000-0000-4000-8000-0000000000{file}', \
         'en', 'subdl', 'shared', '/seed/{id}.srt', 'srt', 7.5, true, '2025-06-01T12:00:00Z', \
         '2025-06-01T12:00:00Z', 'upload', true)"
    )
}

async fn is_refused(db: &Db, sql: &str) -> bool {
    let error = db.conn().execute_unprepared(sql).await.err();
    error.is_some_and(|error| {
        matches!(
            error.sql_err(),
            Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
        )
    })
}

async fn texts(db: &Db, sql: &str) -> Vec<String> {
    let conn = db.conn();
    conn.query_all_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get_by_index(0).unwrap())
        .collect()
}

const COLUMNS: &str = "SELECT name || ' ' || type || ' ' || \"notnull\" || ' ' || \
     coalesce(dflt_value, '') || ' ' || pk FROM pragma_table_info('subtitles') ORDER BY cid";
const SCHEMA: &str = "SELECT sql FROM sqlite_master \
     WHERE tbl_name = 'subtitles' AND type <> 'table' AND sql IS NOT NULL ORDER BY name";
const ROWS: &str = "SELECT id || media_file_id || language || provider || subtitle_hash || \
     file_path || format || typeof(rating) || rating || coalesce(download_count, 'null') || \
     hearing_impaired || inserted_at || updated_at || origin || forced FROM subtitles ORDER BY id";
const KEYS: &str = "SELECT \"table\" || ' ' || \"from\" || ' ' || on_delete \
     FROM pragma_foreign_key_list('subtitles')";

#[tokio::test]
async fn two_files_can_have_the_same_subtitle() {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let db = db.db();
    execute_all(db, &[OLD_TABLE]).await;
    execute_all(db, FILES).await;
    let trigger = "CREATE TRIGGER subtitles_kept AFTER DELETE ON subtitles \
         BEGIN SELECT RAISE(ABORT, 'a subtitle was deleted'); END";
    // Left by a time without foreign keys.
    let orphan = subtitle(23, 99).replace("shared", "orphaned");
    let orphan = format!("PRAGMA foreign_keys = OFF; {orphan}; PRAGMA foreign_keys = ON");
    execute_all(db, &[&subtitle(21, 11), &orphan, trigger]).await;
    let second = subtitle(22, 12);
    assert!(is_refused(db, &second).await);
    let mut before = Vec::new();
    for sql in [COLUMNS, SCHEMA, ROWS, KEYS] {
        before.push(texts(db, sql).await);
    }
    assert_eq!(
        before.iter().map(Vec::len).collect::<Vec<_>>(),
        [14, 4, 2, 1]
    );

    mydia_db::migrate(db, migrations()).await.unwrap();

    for (sql, before) in [COLUMNS, SCHEMA, ROWS, KEYS].into_iter().zip(before) {
        assert_eq!(texts(db, sql).await, before, "{sql}");
    }
    execute_all(db, &[&second]).await;
    assert!(is_refused(db, &subtitle(24, 12)).await);
    // The other constraints of the table are still there.
    let deaf = subtitle(25, 11).replace("true, '2025", "2, '2025");
    let error = db.conn().execute_unprepared(&deaf).await.unwrap_err();
    assert!(error.to_string().contains("CHECK"), "{error}");
    let tables = "SELECT name FROM sqlite_master WHERE name LIKE 'subtitles_new%'";
    assert!(texts(db, tables).await.is_empty());
}

/// Dropping the table deletes or changes the rows of a table that does.
#[tokio::test]
async fn no_table_references_subtitles() {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let children = "SELECT t.name FROM sqlite_master AS t \
         JOIN pragma_foreign_key_list(t.name) AS fk \
         WHERE t.type = 'table' AND fk.\"table\" = 'subtitles'";
    assert_eq!(texts(db.db(), children).await, Vec::<String>::new());
}

#[tokio::test]
async fn another_table_is_untouched() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let db = db.db();
        // The tables' numbers change when one is created anew.
        let table = match backend {
            Backend::Sqlite => {
                "SELECT rootpage || ' ' || coalesce(sql, name) FROM sqlite_master \
                 WHERE tbl_name = 'subtitles' ORDER BY name"
            }
            Backend::Postgres => {
                "SELECT CAST(oid AS text) FROM pg_class WHERE relname LIKE 'subtitles%' \
                 ORDER BY relname"
            }
        };
        let before = texts(db, table).await;
        assert!(before.len() > 1, "{backend:?}");
        execute_all(db, FILES).await;
        execute_all(db, &[&subtitle(21, 11)]).await;

        mydia_db::migrate(db, migrations()).await.unwrap();

        assert_eq!(texts(db, table).await, before, "{backend:?}");
        execute_all(db, &[&subtitle(22, 12)]).await;
        assert!(is_refused(db, &subtitle(24, 12)).await, "{backend:?}");
    }
}
