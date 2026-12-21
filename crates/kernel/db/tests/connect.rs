//! Connection, pinned SQLite settings and write-transaction behaviour.

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use mydia_core::error::{Classify as _, ErrorKind};
use mydia_db::harness::{TestDb, backends};
use mydia_db::{Backend, DbError};
use sea_orm::sqlx::ConnectOptions as _;
use sea_orm::sqlx::sqlite::SqliteConnectOptions;
use sea_orm::{ConnectionTrait, DbErr, RuntimeErr, Statement, TryGetable};
use tokio::sync::Notify;

/// Runs `sql` and returns the first column of its single row.
async fn scalar<T: TryGetable>(db: &TestDb, sql: &str) -> Result<T, DbErr> {
    let conn = db.db().conn();
    conn.query_one_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await?
        .ok_or_else(|| DbErr::RecordNotFound(sql.to_owned()))?
        .try_get_by_index(0)
}

async fn count_rows(db: &TestDb, table: &str) -> Result<i64, DbErr> {
    scalar(db, &format!("SELECT CAST(COUNT(*) AS BIGINT) FROM {table}")).await
}

#[tokio::test]
async fn sqlite_pragmas_are_pinned() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let text = |sql| scalar::<String>(&db, sql);
    let int = |sql| scalar::<i64>(&db, sql);
    assert_eq!(text("PRAGMA journal_mode").await.unwrap(), "wal");
    assert_eq!(int("PRAGMA synchronous").await.unwrap(), 1);
    assert_eq!(int("PRAGMA foreign_keys").await.unwrap(), 1);
    assert_eq!(int("PRAGMA busy_timeout").await.unwrap(), 30000);
    assert_eq!(int("PRAGMA cache_size").await.unwrap(), -64000);
    assert_eq!(int("PRAGMA temp_store").await.unwrap(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn write_txn_takes_the_write_lock_at_begin_on_sqlite() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let writer = tokio::spawn({
        let db = db.db().clone();
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        async move {
            db.write_txn(move |txn| {
                Box::pin(async move {
                    txn.execute_unprepared("SELECT 1").await?;
                    started.notify_one();
                    release.notified().await;
                    Ok(())
                })
            })
            .await
        }
    });

    started.notified().await;

    let mut raw = SqliteConnectOptions::from_str(db.url())
        .expect("parse sqlite url")
        .busy_timeout(Duration::ZERO)
        .connect()
        .await
        .expect("raw sqlite connection");
    let err = sea_orm::sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut raw)
        .await
        .expect_err("second writer must not get the write lock");
    assert!(
        err.to_string().contains("database is locked"),
        "unexpected error: {err}"
    );
    // Wrapped as SeaORM wraps it, a locked database is transient.
    let wrapped = DbError::Query(DbErr::Exec(RuntimeErr::SqlxError(Arc::new(err))));
    assert_eq!(wrapped.kind(), ErrorKind::Unavailable);

    release.notify_one();
    writer.await.expect("writer task").expect("writer txn");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_write_txns_serialize_on_sqlite() {
    let db = TestDb::empty(Backend::Sqlite).await;
    db.db()
        .conn()
        .execute_unprepared(
            "CREATE TABLE counter (id INTEGER PRIMARY KEY, n INTEGER NOT NULL);
             INSERT INTO counter (id, n) VALUES (1, 0);",
        )
        .await
        .expect("create counter");

    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let db = db.db().clone();
            tokio::spawn(async move {
                db.write_txn(|txn| {
                    Box::pin(async move {
                        let row = txn
                            .query_one_raw(Statement::from_string(
                                txn.get_database_backend(),
                                "SELECT n FROM counter WHERE id = 1",
                            ))
                            .await?
                            .ok_or_else(|| DbErr::RecordNotFound("counter".into()))?;
                        let n: i64 = row.try_get_by_index(0)?;
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        txn.execute_raw(Statement::from_sql_and_values(
                            txn.get_database_backend(),
                            "UPDATE counter SET n = ? WHERE id = 1",
                            [(n + 1).into()],
                        ))
                        .await?;
                        Ok(())
                    })
                })
                .await
            })
        })
        .collect();

    for task in tasks {
        task.await.expect("task join").expect("write txn");
    }

    let n: i64 = scalar(&db, "SELECT n FROM counter WHERE id = 1")
        .await
        .unwrap();
    assert_eq!(n, 8);
}

#[tokio::test]
async fn connects_to_each_backend() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        assert_eq!(db.db().backend(), backend);
        let conn = db.db().conn();
        let row = conn
            .query_one_raw(Statement::from_string(
                conn.get_database_backend(),
                "SELECT 1 AS one",
            ))
            .await
            .expect("select 1")
            .expect("row");
        assert_eq!(
            row.try_get::<i32>("", "one").expect("one"),
            1,
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn write_txn_commits_on_ok_and_rolls_back_on_err() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        db.db()
            .conn()
            .execute_unprepared("CREATE TABLE items (n INTEGER NOT NULL)")
            .await
            .expect("create items");

        db.db()
            .write_txn(|txn| {
                Box::pin(async move {
                    txn.execute_unprepared("INSERT INTO items (n) VALUES (1)")
                        .await?;
                    Ok(())
                })
            })
            .await
            .expect("committed txn");

        let err = db
            .db()
            .write_txn(|txn| {
                Box::pin(async move {
                    txn.execute_unprepared("INSERT INTO items (n) VALUES (2)")
                        .await?;
                    Err::<(), _>(DbError::Query(DbErr::Custom("boom".into())))
                })
            })
            .await
            .expect_err("closure error is returned");
        assert!(matches!(err, DbError::Query(DbErr::Custom(ref m)) if m == "boom"));

        assert_eq!(count_rows(&db, "items").await.unwrap(), 1, "{backend:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn panicking_write_txn_releases_the_write_lock() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        db.db()
            .conn()
            .execute_unprepared("CREATE TABLE items (n INTEGER NOT NULL)")
            .await
            .expect("create items");

        let panicked = tokio::spawn({
            let db = db.db().clone();
            async move {
                db.write_txn::<(), _>(|txn| {
                    Box::pin(async move {
                        txn.execute_unprepared("INSERT INTO items (n) VALUES (1)")
                            .await?;
                        panic!("closure panics mid-transaction");
                    })
                })
                .await
            }
        })
        .await;
        assert!(panicked.expect_err("task panicked").is_panic());

        tokio::time::timeout(
            Duration::from_secs(10),
            db.db().write_txn(|txn| {
                Box::pin(async move {
                    txn.execute_unprepared("INSERT INTO items (n) VALUES (2)")
                        .await?;
                    Ok(())
                })
            }),
        )
        .await
        .expect("write lock was released")
        .expect("follow-up txn");

        assert_eq!(count_rows(&db, "items").await.unwrap(), 1, "{backend:?}");
    }
}

/// A SQLite file under directories that do not exist yet (a custom
/// `DATABASE_PATH`) connects and migrates: `connect` creates the parent
/// directories, as exqlite does.
#[tokio::test]
async fn sqlite_connect_creates_missing_parent_directories() {
    let dir = tempfile::tempdir().expect("temp dir");
    let parent = dir.path().join("missing").join("nested");
    let file = parent.join("mydia.db");
    assert!(!parent.exists());
    let cfg = mydia_db::DbConfig {
        url: format!("sqlite://{}", mydia_core::paths::to_stored(&file)),
        pool_size: 1,
    };

    let db = mydia_db::connect(&cfg)
        .await
        .expect("connect under missing dirs");
    let (outcome, _) = mydia_db::migrate(&db, vec![]).await.expect("migrate");

    assert!(parent.is_dir(), "parent directory created");
    assert!(file.is_file(), "database file created");
    assert!(
        matches!(outcome, mydia_db::MigrateOutcome::Installed),
        "{outcome:?}"
    );
}
