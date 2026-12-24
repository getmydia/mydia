//! The migration that puts back `media_items.content_rating_age`.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup or assertion failure must fail the test"
)]

use std::sync::Mutex;

use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::{Backend, DbError};
use mydia_library::age_column::migrations;
use mydia_library::entities::media_items;
use sea_orm::{ConnectionTrait as _, EntityTrait as _, QueryOrder as _, Statement};

const ITEMS: usize = 1100;

fn id(n: usize) -> String {
    format!("7e570000-0000-4000-8000-{n:012}")
}

/// Movies whose stored metadata is an SQL literal.
async fn add_items(db: &TestDb, metadata: impl IntoIterator<Item = (usize, String)>) {
    let rows: Vec<String> = metadata
        .into_iter()
        .map(|(n, metadata)| {
            format!(
                "('{}', 'movie', 'Harbor Bells {n}', {metadata}, '2025-06-01T12:00:00Z', \
                 '2025-06-01T12:00:00Z')",
                id(n)
            )
        })
        .collect();
    let sql = format!(
        "INSERT INTO media_items (id, type, title, metadata, inserted_at, updated_at) VALUES {}",
        rows.join(", ")
    );
    execute_all(db.db(), &[&sql]).await;
}

/// `id age updated_at` of every item, as text.
async fn items(db: &TestDb) -> Vec<String> {
    let conn = db.db().conn();
    let sql = "SELECT CAST(id AS TEXT) || ' ' || coalesce(CAST(content_rating_age AS TEXT), '-') \
         || ' ' || CAST(updated_at AS TEXT) FROM media_items ORDER BY id";
    conn.query_all_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get_by_index(0).unwrap())
        .collect()
}

/// The table and its indexes as the database describes them, columns by name.
async fn schema(db: &TestDb) -> Vec<String> {
    let conn = db.db().conn();
    let sql = match db.db().backend() {
        Backend::Sqlite => {
            "SELECT name || ' ' || type || ' ' || \"notnull\" FROM pragma_table_info('media_items') \
             UNION ALL SELECT sql FROM sqlite_master WHERE type = 'index' \
             AND tbl_name = 'media_items' AND sql IS NOT NULL ORDER BY 1"
        }
        Backend::Postgres => {
            "SELECT column_name || ' ' || data_type || ' ' || is_nullable \
             FROM information_schema.columns WHERE table_name = 'media_items' \
             UNION ALL SELECT indexdef FROM pg_indexes WHERE tablename = 'media_items' ORDER BY 1"
        }
    };
    conn.query_all_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get_by_index(0).unwrap())
        .collect()
}

/// What `migration` logs, which must succeed. The subscriber is thread-local.
async fn logged<T: std::fmt::Debug>(migration: impl Future<Output = Result<T, DbError>>) -> String {
    let file = tempfile::NamedTempFile::new().unwrap();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(Mutex::new(file.reopen().unwrap()))
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    migration.await.unwrap();
    drop(guard);
    std::fs::read_to_string(file.path()).unwrap()
}

#[tokio::test]
async fn a_missing_column_is_added_and_filled() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let complete = schema(&db).await;
        execute_all(
            db.db(),
            &[
                "DROP INDEX media_items_content_rating_age_index",
                "ALTER TABLE media_items DROP COLUMN content_rating_age",
            ],
        )
        .await;
        // More than one page, the last item too.
        add_items(
            &db,
            (0..ITEMS).map(|n| {
                let metadata = match n {
                    1 => "NULL",
                    2 => "'{\"content_rating\":'",
                    3 => "'[\"PG\"]'",
                    4 => "'{\"content_rating\":\"Unheard of\"}'",
                    5 => "'{\"content_rating\":7}'",
                    6 => "'{\"title\":\"Harbor Bells\"}'",
                    _ if n % 2 == 0 => "'{\"content_rating\":\"PG-13\"}'",
                    _ => "'{\"content_rating\":\" tv-ma \"}'",
                };
                (n, metadata.to_owned())
            }),
        )
        .await;
        let query = || media_items::Entity::find().order_by_asc(media_items::Column::Id);
        assert!(query().all(db.db().conn()).await.is_err(), "{backend:?}");

        let log = logged(mydia_db::migrate(db.db(), migrations())).await;

        let skipped: Vec<&str> = log.lines().filter(|l| l.contains("Skipped")).collect();
        let [skipped] = skipped.as_slice() else {
            panic!("{backend:?}: {log}");
        };
        assert!(
            skipped.contains("WARN") && skipped.contains("media_items") && skipped.contains(&id(2)),
            "{backend:?}: {skipped}"
        );
        assert_eq!(schema(&db).await, complete, "{backend:?}");
        let found = query().all(db.db().conn()).await.unwrap();
        assert_eq!(found.len(), ITEMS, "{backend:?}");
        for (n, item) in found.iter().enumerate() {
            let expected = match n {
                1..=6 => None,
                _ if n % 2 == 0 => Some(13),
                _ => Some(17),
            };
            assert_eq!(item.content_rating_age, expected, "{backend:?}: {n}");
        }
        let stamps = items(&db).await;
        assert!(stamps.iter().all(|item| item.contains(" 2025-06-01")));
    }
}

#[tokio::test]
async fn a_database_with_the_column_is_untouched() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        add_items(
            &db,
            [
                (0, "'{\"content_rating\":\"PG-13\"}'".to_owned()),
                (1, "'{\"content_rating\":\"PG-13\"}'".to_owned()),
            ],
        )
        .await;
        let set = format!(
            "UPDATE media_items SET content_rating_age = 5 WHERE id = '{}'",
            id(0)
        );
        execute_all(db.db(), &[&set]).await;
        let before = (schema(&db).await, items(&db).await);
        assert!(before.1[0].contains(" 5 ") && before.1[1].contains(" - "));

        mydia_db::migrate(db.db(), migrations()).await.unwrap();

        assert_eq!((schema(&db).await, items(&db).await), before, "{backend:?}");
    }
}
