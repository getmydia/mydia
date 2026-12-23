//! Baseline install, Elixir adoption and refusal, feature migrations.
//!
//! The refusal tests pin the safety contract: a database migrated by an
//! older or newer Elixir mydia is refused with the versions named, and is
//! left exactly as it was (no `mydia_migrations` table appears).
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use mydia_db::harness::{TestDb, backends};
use mydia_db::migrate::{
    BASELINE_ELIXIR_VERSION, BASELINE_MIGRATION_NAME, ElixirState, MigrateOutcome, Migration,
    RETIRED_ELIXIR_VERSIONS, baseline_sql, baseline_versions, elixir_state, migrate,
};
use mydia_db::{Backend, DbError};
use sea_orm::{ConnectionTrait, DbErr, Statement, TryGetable};
use sea_orm_migration::{MigrationName, MigrationTrait, SchemaManager};

const NEWER_VERSION: i64 = 29_991_231_000_000;

async fn exec(db: &TestDb, sql: &str) {
    db.db()
        .conn()
        .execute_unprepared(sql)
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"));
}

/// The first column of every row `sql` returns.
async fn column<T: TryGetable>(db: &TestDb, sql: &str) -> Vec<T> {
    let conn = db.db().conn();
    conn.query_all_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"))
        .iter()
        .map(|row| row.try_get_by_index(0).unwrap())
        .collect()
}

async fn scalar<T: TryGetable>(db: &TestDb, sql: &str) -> T {
    column(db, sql).await.into_iter().next().unwrap()
}

async fn max_version(db: &TestDb) -> i64 {
    scalar(db, "SELECT max(version) FROM schema_migrations").await
}

/// Names of the user tables (no SQLite internals, no Postgres catalogs).
async fn tables(db: &TestDb) -> Vec<String> {
    let sql = match db.db().backend() {
        Backend::Sqlite => {
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND name NOT LIKE 'sqlite_%' ORDER BY name"
        }
        Backend::Postgres => {
            "SELECT CAST(table_name AS TEXT) FROM information_schema.tables \
             WHERE table_schema = current_schema() ORDER BY 1"
        }
    };
    column(db, sql).await
}

async fn has_table(db: &TestDb, name: &str) -> bool {
    tables(db).await.iter().any(|t| t == name)
}

/// Everything that describes the schema, except mydia-rs's own ledger.
async fn schema_dump(db: &TestDb) -> Vec<String> {
    let queries: &[&str] = match db.db().backend() {
        Backend::Sqlite => &["SELECT type || ' ' || name || ' ' || coalesce(sql, '') \
             FROM sqlite_master WHERE tbl_name <> 'mydia_migrations'"],
        Backend::Postgres => &[
            "SELECT concat_ws(' ', table_name, column_name, data_type, is_nullable, \
             column_default, ordinal_position) FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name <> 'mydia_migrations'",
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND tablename <> 'mydia_migrations'",
            "SELECT conname || ' ' || pg_get_constraintdef(c.oid) FROM pg_constraint c \
             JOIN pg_namespace n ON n.oid = c.connamespace \
             WHERE n.nspname = current_schema() AND conrelid::regclass::text <> 'mydia_migrations'",
            "SELECT pg_get_triggerdef(t.oid) FROM pg_trigger t \
             JOIN pg_class c ON c.oid = t.tgrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND NOT t.tgisinternal",
            "SELECT p.proname || ' ' || md5(p.prosrc) FROM pg_proc p \
             JOIN pg_namespace n ON n.oid = p.pronamespace WHERE n.nspname = current_schema()",
            "SELECT t.typname FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace \
             WHERE n.nspname = current_schema() AND t.typname NOT LIKE '%mydia_migrations'",
        ],
    };
    let mut out = Vec::new();
    for sql in queries {
        out.extend(column::<String>(db, sql).await);
    }
    out.push(format!(
        "schema_migrations rows: {}",
        scalar::<i64>(db, "SELECT CAST(count(*) AS BIGINT) FROM schema_migrations").await
    ));
    out.sort();
    out
}

async fn assert_untouched(db: &TestDb, before: &[String]) {
    assert!(
        !has_table(db, "mydia_migrations").await,
        "refusal must not create mydia_migrations"
    );
    assert_eq!(
        schema_dump(db).await,
        before,
        "refusal must not alter the schema"
    );
}

/// An Elixir-migrated database at the baseline version.
async fn elixir_db(backend: Backend) -> TestDb {
    let db = TestDb::empty(backend).await;
    exec(&db, baseline_sql(backend)).await;
    db
}

#[tokio::test]
async fn installs_baseline_on_empty_database() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let (outcome, applied) = migrate(db.db(), vec![]).await.unwrap();
        assert_eq!(outcome, MigrateOutcome::Installed, "{backend:?}");
        assert!(applied.is_empty());

        let sql = baseline_sql(backend);
        // Postgres also has `CREATE UNLOGGED TABLE public.oban_peers`.
        let create_tables =
            sql.matches("CREATE TABLE").count() + sql.matches("CREATE UNLOGGED TABLE").count();
        assert!(create_tables >= 80, "{backend:?}: {create_tables}");
        // The baseline's tables plus the ledger.
        assert_eq!(tables(&db).await.len(), create_tables + 1, "{backend:?}");
        assert_eq!(max_version(&db).await, BASELINE_ELIXIR_VERSION);
        let ledger: Vec<String> = column(&db, "SELECT name FROM mydia_migrations").await;
        assert_eq!(ledger, [BASELINE_MIGRATION_NAME]);
    }
}

#[tokio::test]
async fn adopts_current_elixir_database() {
    for backend in backends() {
        let db = elixir_db(backend).await;
        let before = schema_dump(&db).await;

        let (outcome, applied) = migrate(db.db(), vec![]).await.unwrap();
        assert_eq!(
            outcome,
            MigrateOutcome::Adopted {
                elixir_version: BASELINE_ELIXIR_VERSION
            },
            "{backend:?}"
        );
        assert!(applied.is_empty());
        assert_eq!(
            schema_dump(&db).await,
            before,
            "{backend:?}: adoption altered the schema"
        );
        let ledger: Vec<String> = column(&db, "SELECT name FROM mydia_migrations").await;
        assert_eq!(ledger, [BASELINE_MIGRATION_NAME]);

        // Started again: nothing to do.
        let (outcome, _) = migrate(db.db(), vec![]).await.unwrap();
        assert_eq!(outcome, MigrateOutcome::AlreadyCurrent);
    }
}

#[tokio::test]
async fn ledger_applied_at_uses_elixir_utc_datetime_encoding() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let sql = match backend {
            Backend::Sqlite => "SELECT applied_at FROM mydia_migrations",
            Backend::Postgres => {
                "SELECT format_type(atttypid, atttypmod) FROM pg_attribute \
                 WHERE attrelid = 'mydia_migrations'::regclass AND attname = 'applied_at'"
            }
        };
        let value: String = scalar(&db, sql).await;
        match backend {
            Backend::Sqlite => {
                assert_eq!(value.len(), "2026-12-14T10:00:00Z".len(), "{value}");
                assert!(
                    value.ends_with('Z') && value.as_bytes()[10] == b'T',
                    "{value}"
                );
            }
            Backend::Postgres => assert_eq!(value, "timestamp(0) without time zone"),
        }
    }
}

#[tokio::test]
async fn refuses_older_elixir_database() {
    for backend in backends() {
        let db = elixir_db(backend).await;
        exec(
            &db,
            &format!("DELETE FROM schema_migrations WHERE version = {BASELINE_ELIXIR_VERSION}"),
        )
        .await;
        let found = max_version(&db).await;
        assert!(found < BASELINE_ELIXIR_VERSION);
        let before = schema_dump(&db).await;

        let err = migrate(db.db(), vec![]).await.unwrap_err();
        assert!(
            matches!(err, DbError::ElixirSchemaTooOld { found: f, required: r, ref missing }
                if f == found && r == BASELINE_ELIXIR_VERSION
                    && *missing == [BASELINE_ELIXIR_VERSION]),
            "{backend:?}: {err:?}"
        );
        let message = err.to_string();
        assert!(message.contains(&found.to_string()), "{message}");
        assert!(
            message.contains(&BASELINE_ELIXIR_VERSION.to_string()),
            "{message}"
        );
        assert_untouched(&db, &before).await;
    }
}

#[tokio::test]
async fn refuses_newer_elixir_database() {
    for backend in backends() {
        let db = elixir_db(backend).await;
        exec(
            &db,
            &format!(
                "INSERT INTO schema_migrations VALUES ({NEWER_VERSION}, '2999-12-31 00:00:00')"
            ),
        )
        .await;
        let before = schema_dump(&db).await;

        let err = migrate(db.db(), vec![]).await.unwrap_err();
        assert!(
            matches!(&err, DbError::ElixirSchemaTooNew { unknown } if unknown == &[NEWER_VERSION]),
            "{backend:?}: {err:?}"
        );
        assert!(
            err.to_string().contains(&NEWER_VERSION.to_string()),
            "{err}"
        );
        assert_untouched(&db, &before).await;
    }
}

#[tokio::test]
async fn elixir_state_of_an_empty_database_is_not_pending() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let state = elixir_state(db.db()).await.unwrap();
        assert_eq!(state, ElixirState::NotPending, "{backend:?}");
        assert!(tables(&db).await.is_empty(), "{backend:?}");
    }
}

#[tokio::test]
async fn elixir_state_of_current_and_adopted_databases() {
    for backend in backends() {
        let db = elixir_db(backend).await;
        let before = schema_dump(&db).await;
        let state = elixir_state(db.db()).await.unwrap();
        assert_eq!(state, ElixirState::Current, "{backend:?}");
        assert_untouched(&db, &before).await;

        migrate(db.db(), vec![]).await.unwrap();
        let state = elixir_state(db.db()).await.unwrap();
        assert_eq!(state, ElixirState::NotPending, "{backend:?}");
    }
}

#[tokio::test]
async fn elixir_state_lists_missing_versions_ascending() {
    for backend in backends() {
        let db = elixir_db(backend).await;
        let versions = baseline_versions();
        let (a, b) = (*versions.first().unwrap(), *versions.last().unwrap());
        exec(
            &db,
            &format!("DELETE FROM schema_migrations WHERE version IN ({b}, {a})"),
        )
        .await;
        let before = schema_dump(&db).await;

        let state = elixir_state(db.db()).await.unwrap();
        assert_eq!(
            state,
            ElixirState::Behind {
                missing: vec![a, b]
            },
            "{backend:?}"
        );
        assert_untouched(&db, &before).await;
    }
}

#[tokio::test]
async fn elixir_state_refuses_newer_and_unknown_databases() {
    for backend in backends() {
        let db = elixir_db(backend).await;
        exec(
            &db,
            &format!(
                "INSERT INTO schema_migrations VALUES ({NEWER_VERSION}, '2999-12-31 00:00:00')"
            ),
        )
        .await;
        let before = schema_dump(&db).await;
        let err = elixir_state(db.db()).await.unwrap_err();
        assert!(
            matches!(&err, DbError::ElixirSchemaTooNew { unknown } if unknown == &[NEWER_VERSION]),
            "{backend:?}: {err:?}"
        );
        assert_untouched(&db, &before).await;

        let empty_ledger = elixir_db(backend).await;
        exec(&empty_ledger, "DELETE FROM schema_migrations").await;
        let foreign = TestDb::empty(backend).await;
        exec(&foreign, "CREATE TABLE foo (x INTEGER)").await;
        for db in [&empty_ledger, &foreign] {
            let before = tables(db).await;
            let err = elixir_state(db.db()).await.unwrap_err();
            assert!(
                matches!(err, DbError::UnknownState(_)),
                "{backend:?}: {err:?}"
            );
            assert_eq!(tables(db).await, before, "{backend:?}");
        }
    }
}

#[tokio::test]
async fn an_adopted_database_missing_a_version_is_refused() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        exec(
            &db,
            &format!("DELETE FROM schema_migrations WHERE version = {BASELINE_ELIXIR_VERSION}"),
        )
        .await;
        let ledger_before = ledger(&db).await;

        let err = elixir_state(db.db()).await.unwrap_err();
        assert!(
            matches!(&err, DbError::ElixirSchemaTooOld { missing, .. }
                if *missing == [BASELINE_ELIXIR_VERSION]),
            "{backend:?}: {err:?}"
        );
        assert_eq!(ledger(&db).await, ledger_before, "{backend:?}");
    }
}

/// Elixir may run against the database again after mydia-rs adopted it; a
/// newer Elixir must still be detected then.
#[tokio::test]
async fn refuses_newer_elixir_database_after_adoption() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        exec(
            &db,
            &format!(
                "INSERT INTO schema_migrations VALUES ({NEWER_VERSION}, '2999-12-31 00:00:00')"
            ),
        )
        .await;
        let before = schema_dump(&db).await;
        let ledger_before = ledger(&db).await;
        let err = migrate(db.db(), vec![create_a()]).await.unwrap_err();
        assert!(
            matches!(&err, DbError::ElixirSchemaTooNew { unknown } if unknown == &[NEWER_VERSION]),
            "{backend:?}: {err:?}"
        );
        assert!(
            !has_table(&db, "a").await,
            "{backend:?}: feature migration ran"
        );
        assert_eq!(schema_dump(&db).await, before, "{backend:?}");
        assert_eq!(ledger(&db).await, ledger_before, "{backend:?}");
    }
}

/// `name|applied_at` rows of the mydia-rs ledger.
async fn ledger(db: &TestDb) -> Vec<String> {
    column(
        db,
        "SELECT name || '|' || CAST(applied_at AS TEXT) FROM mydia_migrations ORDER BY name",
    )
    .await
}

/// mydia has committed migrations with a timestamp below an already
/// released one, so a newer Elixir can add a version below the baseline's.
#[tokio::test]
async fn refuses_elixir_database_with_unknown_version_below_baseline() {
    for backend in backends() {
        let db = elixir_db(backend).await;
        let lower = BASELINE_ELIXIR_VERSION - 1;
        exec(
            &db,
            &format!("INSERT INTO schema_migrations VALUES ({lower}, '2026-12-13 15:43:57')"),
        )
        .await;
        let before = schema_dump(&db).await;

        let err = migrate(db.db(), vec![]).await.unwrap_err();
        assert!(
            matches!(&err, DbError::ElixirSchemaTooNew { unknown } if unknown == &[lower]),
            "{backend:?}: {err:?}"
        );
        assert!(err.to_string().contains(&lower.to_string()), "{err}");
        assert_untouched(&db, &before).await;
    }
}

#[tokio::test]
async fn refuses_unknown_version_below_baseline_after_adoption() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let lower = BASELINE_ELIXIR_VERSION - 1;
        exec(
            &db,
            &format!("INSERT INTO schema_migrations VALUES ({lower}, '2026-12-13 15:43:57')"),
        )
        .await;
        let ledger_before = ledger(&db).await;
        let err = migrate(db.db(), vec![create_a()]).await.unwrap_err();
        assert!(
            matches!(&err, DbError::ElixirSchemaTooNew { unknown } if unknown == &[lower]),
            "{backend:?}: {err:?}"
        );
        assert!(!has_table(&db, "a").await, "{backend:?}");
        assert_eq!(ledger(&db).await, ledger_before, "{backend:?}");
    }
}

#[tokio::test]
async fn refuses_elixir_database_missing_a_non_max_version() {
    for backend in backends() {
        let db = elixir_db(backend).await;
        let second: i64 = scalar(
            &db,
            &format!(
                "SELECT max(version) FROM schema_migrations \
                 WHERE version < {BASELINE_ELIXIR_VERSION}"
            ),
        )
        .await;
        exec(
            &db,
            &format!("DELETE FROM schema_migrations WHERE version = {second}"),
        )
        .await;
        let before = schema_dump(&db).await;

        let err = migrate(db.db(), vec![]).await.unwrap_err();
        assert!(
            matches!(err, DbError::ElixirSchemaTooOld { found, required, ref missing }
                if found == BASELINE_ELIXIR_VERSION && required == BASELINE_ELIXIR_VERSION
                    && *missing == [second]),
            "{backend:?}: {err:?}"
        );
        let message = err.to_string();
        assert!(
            message.contains(&format!("missing migration(s) {second} ")),
            "{backend:?}: {message}"
        );
        assert!(!message.contains("last migrated"), "{backend:?}: {message}");
        assert_untouched(&db, &before).await;
    }
}

#[tokio::test]
async fn adopts_elixir_database_recording_a_retired_version() {
    for backend in backends() {
        let db = elixir_db(backend).await;
        let retired = RETIRED_ELIXIR_VERSIONS[0];
        exec(
            &db,
            &format!("INSERT INTO schema_migrations VALUES ({retired}, '2025-11-04 02:30:02')"),
        )
        .await;
        let (outcome, _) = migrate(db.db(), vec![]).await.unwrap();
        assert_eq!(
            outcome,
            MigrateOutcome::Adopted {
                elixir_version: BASELINE_ELIXIR_VERSION
            },
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn refuses_unknown_database() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        exec(&db, "CREATE TABLE foo (x INTEGER)").await;

        let err = migrate(db.db(), vec![]).await.unwrap_err();
        assert!(
            matches!(err, DbError::UnknownState(_)),
            "{backend:?}: {err:?}"
        );
        assert_eq!(tables(&db).await, ["foo"], "{backend:?}");
    }
}

#[tokio::test]
async fn refuses_ledger_naming_unknown_migrations() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        migrate(db.db(), vec![create_a()]).await.unwrap();

        // A mydia-rs that does not know `create_a` (older binary).
        let err = migrate(db.db(), vec![]).await.unwrap_err();
        assert!(
            matches!(&err, DbError::UnknownMigrations { unknown } if unknown == &[A]),
            "{backend:?}: {err:?}"
        );
    }
}

const A: &str = "20270105120000_create_a";
const B: &str = "20270106120000_create_b";

/// Runs `sql` through the migration's schema manager.
struct Sql(&'static str, &'static str);

impl MigrationName for Sql {
    fn name(&self) -> &str {
        self.0
    }
}

#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for Sql {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(self.1).await?;
        Ok(())
    }
}

fn sql_migration(name: &'static str, sql: &'static str) -> Migration {
    Migration {
        name: name.to_owned(),
        migration: Box::new(Sql(name, sql)),
    }
}

fn create_a() -> Migration {
    sql_migration(A, "CREATE TABLE a (x INTEGER)")
}

/// Fails unless `a` exists.
fn create_b() -> Migration {
    sql_migration(
        B,
        "CREATE TABLE b (x INTEGER); INSERT INTO b SELECT x FROM a",
    )
}

#[tokio::test]
async fn applies_feature_migrations_in_name_order_once() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let (outcome, applied) = migrate(db.db(), vec![create_b(), create_a()])
            .await
            .unwrap();
        assert_eq!(outcome, MigrateOutcome::Installed, "{backend:?}");
        assert_eq!(applied, [A, B], "{backend:?}");
        assert!(has_table(&db, "a").await && has_table(&db, "b").await);
        let ledger: Vec<String> =
            column(&db, "SELECT name FROM mydia_migrations ORDER BY name").await;
        assert_eq!(ledger, [BASELINE_MIGRATION_NAME, A, B]);

        let (outcome, applied) = migrate(db.db(), vec![create_a(), create_b()])
            .await
            .unwrap();
        assert_eq!(outcome, MigrateOutcome::AlreadyCurrent, "{backend:?}");
        assert!(applied.is_empty(), "{backend:?}: {applied:?}");
    }
}

#[tokio::test]
async fn failed_feature_migration_leaves_no_trace() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let failing = sql_migration(
            "20270107120000_half",
            "CREATE TABLE half (x INTEGER); SELECT * FROM missing_table",
        );
        let err = migrate(db.db(), vec![create_a(), failing])
            .await
            .unwrap_err();
        assert!(matches!(err, DbError::Query(_)), "{backend:?}: {err:?}");
        // `a` committed on its own; `half` rolled back with its ledger row.
        assert!(has_table(&db, "a").await, "{backend:?}");
        assert!(!has_table(&db, "half").await, "{backend:?}");
        let ledger: Vec<String> =
            column(&db, "SELECT name FROM mydia_migrations ORDER BY name").await;
        assert_eq!(ledger, [BASELINE_MIGRATION_NAME, A], "{backend:?}");
    }
}

#[tokio::test]
async fn rejects_duplicate_migration_names() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let err = migrate(db.db(), vec![create_a(), create_a()])
            .await
            .unwrap_err();
        assert!(
            matches!(&err, DbError::DuplicateMigration { name } if name == A),
            "{backend:?}: {err:?}"
        );
        // Checked before the database is touched.
        assert!(tables(&db).await.is_empty(), "{backend:?}");

        let baseline_clash = sql_migration(BASELINE_MIGRATION_NAME, "SELECT 1");
        let err = migrate(db.db(), vec![baseline_clash]).await.unwrap_err();
        assert!(matches!(err, DbError::DuplicateMigration { .. }), "{err:?}");
    }
}

#[tokio::test]
async fn rejects_migration_names_without_timestamp_prefix() {
    let db = TestDb::empty(Backend::Sqlite).await;
    for name in [
        "add_x",
        "2027010512000_short",
        "20270105120000-dash",
        "20270105120000_",
    ] {
        let err = migrate(db.db(), vec![sql_migration(name, "SELECT 1")])
            .await
            .unwrap_err();
        assert!(
            matches!(&err, DbError::InvalidMigrationName { name: n } if n == name),
            "{name}: {err:?}"
        );
    }
    assert!(tables(&db).await.is_empty());
}
