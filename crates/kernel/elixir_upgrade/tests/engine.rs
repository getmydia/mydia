//! Which steps run, in which transaction, and what a refusal leaves behind.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::path::PathBuf;

use mydia_core::error::{Classify, ErrorKind};
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::{Backend, Db};
use mydia_elixir_upgrade::{Dirs, Upgrade, UpgradeError, check};

use crate::support::column;

const CUSTOM_THEMES: i64 = 20_261_204_202_431;
const CALENDAR_FEED_TOKENS: i64 = 20_261_213_123_300;
/// A step without statements on either backend.
const EMPTY_STEP: i64 = 20_251_105_212_851;
/// Archive the removed music, book and adult tables: a Rust step without an
/// implementation yet.
const RUST_STEP: i64 = 20_260_815_221_245;

fn dirs() -> Dirs {
    Dirs {
        configured: None,
        fallback: PathBuf::from("unused"),
    }
}

/// A database Elixir migrated to the baseline, then stripped of the ledger
/// rows of `versions`. The Rust server has not adopted it.
async fn missing(backend: Backend, versions: &[i64]) -> TestDb {
    let db = TestDb::migrated(backend).await;
    execute_all(db.db(), &["DROP TABLE mydia_migrations"]).await;
    for version in versions {
        let sql = format!("DELETE FROM schema_migrations WHERE version = {version}");
        execute_all(db.db(), &[&sql]).await;
    }
    db
}

async fn recorded(db: &Db) -> Vec<i64> {
    column(db, "SELECT version FROM schema_migrations ORDER BY version").await
}

/// Every table, column, index and constraint, and the recorded versions.
async fn dump(db: &Db) -> Vec<String> {
    let queries: &[&str] = match db.backend() {
        Backend::Sqlite => &["SELECT type || ' ' || name || ' ' || coalesce(sql, '') \
             FROM sqlite_master WHERE tbl_name <> 'mydia_migrations'"],
        Backend::Postgres => &[
            "SELECT concat_ws(' ', table_name, column_name, data_type, is_nullable, \
             column_default, ordinal_position) FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name <> 'mydia_migrations'",
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND tablename <> 'mydia_migrations'",
            "SELECT conname || ' ' || pg_get_constraintdef(c.oid) FROM pg_constraint c \
             JOIN pg_namespace n ON n.oid = c.connamespace WHERE n.nspname = current_schema() \
             AND conrelid::regclass::text <> 'mydia_migrations'",
        ],
    };
    let mut out: Vec<String> = Vec::new();
    for sql in queries {
        out.extend(column::<String>(db, sql).await);
    }
    out.extend(recorded(db).await.iter().map(i64::to_string));
    out.sort();
    out
}

async fn has_calendar_feed_tokens(db: &Db) -> bool {
    let sql = match db.backend() {
        Backend::Sqlite => "SELECT name FROM sqlite_master WHERE name = 'calendar_feed_tokens'",
        Backend::Postgres => {
            "SELECT CAST(tablename AS TEXT) FROM pg_tables \
             WHERE schemaname = current_schema() AND tablename = 'calendar_feed_tokens'"
        }
    };
    !column::<String>(db, sql).await.is_empty()
}

async fn upgrade(db: &Db) -> Upgrade {
    check(db).await.unwrap().unwrap()
}

#[tokio::test]
async fn nothing_to_upgrade() {
    for backend in backends() {
        let empty = TestDb::empty(backend).await;
        assert!(check(empty.db()).await.unwrap().is_none(), "{backend:?}");
        let current = missing(backend, &[]).await;
        assert!(check(current.db()).await.unwrap().is_none(), "{backend:?}");
    }
}

#[tokio::test]
async fn replays_plain_steps() {
    for backend in backends() {
        let baseline = dump(TestDb::migrated(backend).await.db()).await;
        let db = missing(backend, &[CALENDAR_FEED_TOKENS]).await;
        let db = db.db();
        execute_all(db, &["DROP TABLE calendar_feed_tokens"]).await;

        let upgrade = upgrade(db).await;
        assert_eq!(upgrade.missing(), [CALENDAR_FEED_TOKENS], "{backend:?}");
        assert_eq!(
            upgrade.run(db, &dirs()).await.unwrap(),
            [CALENDAR_FEED_TOKENS],
            "{backend:?}"
        );

        assert_eq!(dump(db).await, baseline, "{backend:?}");
        assert!(check(db).await.unwrap().is_none(), "{backend:?}");
    }
}

/// Ecto writes `inserted_at` as a naive datetime; the new row must read like
/// the ones around it.
#[tokio::test]
async fn records_a_step_as_ecto_does() {
    let db = missing(Backend::Sqlite, &[EMPTY_STEP]).await;
    let db = db.db();
    upgrade(db).await.run(db, &dirs()).await.unwrap();
    let shapes: Vec<String> = column(
        db,
        "SELECT DISTINCT typeof(inserted_at) || length(inserted_at) || substr(inserted_at, 11, 1) \
         FROM schema_migrations",
    )
    .await;
    assert_eq!(shapes, ["text19T"]);
}

/// Drops the table and gives the name of the last index its step creates to
/// another one, so that the step fails after creating the table and an index.
/// One script, so one pooled connection: SQLite checks an index name against
/// the connection's cached schema, where the dropped table may linger.
const BLOCK_LAST_INDEX: &str = "DROP TABLE calendar_feed_tokens; \
     CREATE INDEX calendar_feed_tokens_token_hash_index ON users (username);";

#[tokio::test]
async fn a_failed_step_rolls_back_and_names_itself() {
    for backend in backends() {
        let db = missing(backend, &[CALENDAR_FEED_TOKENS]).await;
        let db = db.db();
        execute_all(db, &[BLOCK_LAST_INDEX]).await;
        let before = dump(db).await;

        let err = upgrade(db).await.run(db, &dirs()).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "{backend:?}");
        let message = err.to_string();
        for part in [
            "20261213123300",
            "create_calendar_feed_tokens",
            "calendar_feed_tokens_token_hash_index",
            "already exists",
        ] {
            assert!(message.contains(part), "{backend:?}: {message}");
        }
        assert!(!has_calendar_feed_tokens(db).await, "{backend:?}");
        assert_eq!(dump(db).await, before, "{backend:?}");
    }
}

#[tokio::test]
async fn a_step_that_cannot_be_recorded_rolls_back() {
    for backend in backends() {
        let db = missing(backend, &[CALENDAR_FEED_TOKENS]).await;
        let db = db.db();
        let refuse_ledger_rows: &[&str] = match backend {
            Backend::Sqlite => &["CREATE TRIGGER refuse BEFORE INSERT ON schema_migrations \
                 BEGIN SELECT RAISE(ABORT, 'ledger refused'); END"],
            Backend::Postgres => &[
                "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN RAISE EXCEPTION 'ledger refused'; END $$",
                "CREATE TRIGGER refuse BEFORE INSERT ON schema_migrations \
                 FOR EACH ROW EXECUTE FUNCTION refuse()",
            ],
        };
        execute_all(db, &["DROP TABLE calendar_feed_tokens"]).await;
        execute_all(db, refuse_ledger_rows).await;
        let before = dump(db).await;

        let err = upgrade(db).await.run(db, &dirs()).await.unwrap_err();

        assert!(err.to_string().contains("ledger refused"), "{err}");
        assert!(!has_calendar_feed_tokens(db).await, "{backend:?}");
        assert_eq!(dump(db).await, before, "{backend:?}");
    }
}

#[tokio::test]
async fn a_failure_keeps_the_earlier_steps_and_the_next_run_resumes() {
    for backend in backends() {
        let db = missing(backend, &[CUSTOM_THEMES, CALENDAR_FEED_TOKENS]).await;
        let db = db.db();
        execute_all(db, &["DROP TABLE custom_themes", BLOCK_LAST_INDEX]).await;

        upgrade(db).await.run(db, &dirs()).await.unwrap_err();
        let resumed = upgrade(db).await;
        assert_eq!(resumed.missing(), [CALENDAR_FEED_TOKENS], "{backend:?}");

        execute_all(db, &["DROP INDEX calendar_feed_tokens_token_hash_index"]).await;
        assert_eq!(
            resumed.run(db, &dirs()).await.unwrap(),
            [CALENDAR_FEED_TOKENS],
            "{backend:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_upgrades_at_once_run_each_step_once() {
    for backend in backends() {
        let versions = [CUSTOM_THEMES, CALENDAR_FEED_TOKENS];
        let db = missing(backend, &versions).await;
        let db = db.db();
        execute_all(
            db,
            &[
                "DROP TABLE custom_themes",
                "DROP TABLE calendar_feed_tokens",
            ],
        )
        .await;

        let (first, second) = (upgrade(db).await, upgrade(db).await);
        let (first_dirs, second_dirs) = (dirs(), dirs());
        let (first, second) =
            tokio::join!(first.run(db, &first_dirs), second.run(db, &second_dirs));

        let mut ran = first.unwrap();
        ran.extend(second.unwrap());
        ran.sort_unstable();
        assert_eq!(ran, versions, "{backend:?}");
        assert!(check(db).await.unwrap().is_none(), "{backend:?}");
    }
}

#[tokio::test]
async fn unsupported_steps_are_refused_untouched() {
    for backend in backends() {
        let db = missing(backend, &[EMPTY_STEP, RUST_STEP]).await;
        let db = db.db();
        let before = dump(db).await;

        let err = check(db).await.unwrap_err();

        assert!(
            matches!(&err, UpgradeError::Unsupported { versions } if versions == &[RUST_STEP]),
            "{backend:?}: {err:?}"
        );
        assert_eq!(err.kind(), ErrorKind::Conflict, "{backend:?}");
        assert!(err.to_string().contains("20260815221245"), "{err}");
        assert_eq!(dump(db).await, before, "{backend:?}");
    }
}

#[tokio::test]
async fn run_before_stops_at_the_version() {
    for backend in backends() {
        let db = missing(backend, &[EMPTY_STEP, RUST_STEP]).await;
        let db = db.db();
        let before = dump(db).await;
        let pending = || async { Upgrade::unchecked(db).await.unwrap().unwrap() };

        // The unsupported step is in range: nothing runs, not even the first.
        let err = pending()
            .await
            .run_before(db, &dirs(), RUST_STEP + 1)
            .await
            .unwrap_err();
        assert!(matches!(err, UpgradeError::Unsupported { .. }), "{err:?}");
        assert_eq!(dump(db).await, before, "{backend:?}");

        let ran = pending()
            .await
            .run_before(db, &dirs(), RUST_STEP)
            .await
            .unwrap();
        assert_eq!(ran, [EMPTY_STEP], "{backend:?}");
        assert_eq!(pending().await.missing(), [RUST_STEP], "{backend:?}");
    }
}
