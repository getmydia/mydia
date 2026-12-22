//! Schema setup and entity round trips against the Elixir fixture.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]

use std::path::Path;

use mydia_db::{Db, DbConfig, connect};
use mydia_relay::config::Config;
use mydia_relay::db::entities::{
    backup_members, backup_slots, backup_vaults, error_tracker_errors, error_tracker_meta,
    error_tracker_occurrences, feedback_submissions, player_log_chunks, player_log_devices,
    player_log_reports, update_checks,
};
use mydia_relay::db::{SchemaError, SchemaOutcome, baseline_versions, ensure_schema, open};
use sea_orm::{
    ActiveModelTrait as _, ConnectionTrait as _, DbBackend, EntityTrait as _, QueryOrder as _,
    Statement,
};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/elixir.db");
const TABLES: [&str; 12] = [
    "schema_migrations",
    "error_tracker_meta",
    "error_tracker_errors",
    "error_tracker_occurrences",
    "feedback_submissions",
    "player_log_devices",
    "player_log_chunks",
    "player_log_reports",
    "update_checks",
    "backup_vaults",
    "backup_members",
    "backup_slots",
];

fn config(path: &Path) -> Config {
    let path = path.to_str().unwrap().to_owned();
    Config::from_env(|name| match name {
        "SQLITE_DB_PATH" => Some(path.clone()),
        "MYDIA_RELAY_ENV" => Some("test".into()),
        _ => None,
    })
    .unwrap()
}

async fn raw(path: &Path) -> Db {
    connect(&DbConfig {
        url: format!("sqlite://{}", path.display()),
        pool_size: 2,
    })
    .await
    .unwrap()
}

fn copy_fixture(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("relay.db");
    std::fs::copy(FIXTURE, &path).unwrap();
    path
}

async fn strings(db: &Db, sql: &str) -> Vec<String> {
    db.conn()
        .query_all_raw(Statement::from_string(DbBackend::Sqlite, sql))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get_by_index::<String>(0).unwrap())
        .collect()
}

/// Every table's rows as SQLite `quote()` literals (they tell text, integer
/// and blob apart), plus the schema text.
async fn dump(db: &Db) -> Vec<String> {
    let mut out = strings(
        db,
        "SELECT sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name",
    )
    .await;
    for table in TABLES {
        let cols = strings(
            db,
            &format!("SELECT name FROM pragma_table_info('{table}')"),
        )
        .await;
        if cols.is_empty() {
            continue;
        }
        let expr = cols
            .iter()
            .map(|c| format!("quote(\"{c}\")"))
            .collect::<Vec<_>>()
            .join(" || '|' || ");
        let order = cols
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", ");
        for row in strings(db, &format!("SELECT {expr} FROM {table} ORDER BY {order}")).await {
            out.push(format!("{table}: {row}"));
        }
    }
    out
}

#[tokio::test]
async fn empty_file_gets_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new.db");
    let db = open(&config(&path)).await.unwrap();
    let versions: Vec<i64> = strings(&db, "SELECT CAST(version AS TEXT) FROM schema_migrations")
        .await
        .iter()
        .map(|v| v.parse().unwrap())
        .collect();
    assert_eq!(
        versions
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>(),
        baseline_versions()
    );
    assert_eq!(baseline_versions().len(), 10);
    let meta = error_tracker_meta::Entity::find_by_id("migration_version")
        .one(db.conn())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(meta.value, "5");
    let journal = strings(&db, "PRAGMA journal_mode").await;
    assert_eq!(journal, ["wal"]);
    // A second start finds the installed baseline and adopts it.
    assert_eq!(ensure_schema(&db).await.unwrap(), SchemaOutcome::Adopted);
}

#[tokio::test]
async fn baseline_versions_agree_with_the_fixture_database() {
    let dir = tempfile::tempdir().unwrap();
    let db = raw(&copy_fixture(dir.path())).await;
    let versions: std::collections::BTreeSet<i64> =
        strings(&db, "SELECT CAST(version AS TEXT) FROM schema_migrations")
            .await
            .iter()
            .map(|v| v.parse().unwrap())
            .collect();
    assert_eq!(versions, baseline_versions());
}

#[tokio::test]
async fn elixir_db_is_adopted() {
    let dir = tempfile::tempdir().unwrap();
    let path = copy_fixture(dir.path());
    let db = raw(&path).await;
    let before = dump(&db).await;
    assert!(before.len() > 20);
    assert_eq!(ensure_schema(&db).await.unwrap(), SchemaOutcome::Adopted);
    assert_eq!(dump(&db).await, before);
}

#[tokio::test]
async fn older_db_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = copy_fixture(dir.path());
    let db = raw(&path).await;
    db.conn()
        .execute_unprepared("DELETE FROM schema_migrations WHERE version = 20261114213531")
        .await
        .unwrap();
    let before = dump(&db).await;
    match ensure_schema(&db).await {
        Err(SchemaError::Missing(missing)) => assert_eq!(missing, [20_261_114_213_531]),
        other => panic!("expected Missing, got {other:?}"),
    }
    assert_eq!(dump(&db).await, before);
}

#[tokio::test]
async fn newer_db_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = copy_fixture(dir.path());
    let db = raw(&path).await;
    db.conn()
        .execute_unprepared(
            "INSERT INTO schema_migrations (version, inserted_at) \
             VALUES (20991231000000, '2099-12-31T00:00:00')",
        )
        .await
        .unwrap();
    let before = dump(&db).await;
    match ensure_schema(&db).await {
        Err(SchemaError::Unknown(unknown)) => assert_eq!(unknown, [20_991_231_000_000]),
        other => panic!("expected Unknown, got {other:?}"),
    }
    assert_eq!(dump(&db).await, before);
}

#[tokio::test]
async fn foreign_database_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let db = raw(&dir.path().join("other.db")).await;
    db.conn()
        .execute_unprepared("CREATE TABLE something (x INTEGER)")
        .await
        .unwrap();
    assert!(matches!(
        ensure_schema(&db).await,
        Err(SchemaError::UnknownState(_))
    ));
    assert_eq!(
        strings(&db, "SELECT name FROM sqlite_master WHERE type = 'table'").await,
        ["something"]
    );
}

#[tokio::test]
async fn elixir_rows_decode() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&config(&copy_fixture(dir.path()))).await.unwrap();
    let c = db.conn();

    let feedback = feedback_submissions::Entity::find().all(c).await.unwrap();
    assert_eq!(feedback.len(), 1);
    assert_eq!(feedback[0].r#type, "bug");
    assert_eq!(feedback[0].state, "read");
    assert!(feedback[0].message.contains("Ünïcödé"));
    assert!(feedback[0].contact.is_some());

    let devices = player_log_devices::Entity::find().all(c).await.unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].platform.as_deref(), Some("android"));
    assert!(devices[0].bytes_today > 0);
    assert!(devices[0].bytes_day.is_some());

    let chunks = player_log_chunks::Entity::find().all(c).await.unwrap();
    assert_eq!(chunks.len(), 1);
    assert!(chunks[0].path.starts_with("reports/LOG-"));
    assert!(chunks[0].first_t <= chunks[0].last_t);
    assert!(chunks[0].sessions.starts_with('['));

    let reports = player_log_reports::Entity::find().all(c).await.unwrap();
    assert_eq!(reports[0].note.as_deref(), Some("Black screen on start"));

    let checks = update_checks::Entity::find().all(c).await.unwrap();
    assert_eq!(checks[0].arch, "x86_64");

    let vaults = backup_vaults::Entity::find().all(c).await.unwrap();
    assert_eq!(vaults[0].epoch, 1);
    assert!(vaults[0].last_write_at.is_some());
    assert_eq!(
        backup_members::Entity::find().all(c).await.unwrap().len(),
        2
    );
    let slots = backup_slots::Entity::find().all(c).await.unwrap();
    assert_eq!(slots[0].size, 15);

    let errors = error_tracker_errors::Entity::find().all(c).await.unwrap();
    assert_eq!(errors[0].status, "unresolved");
    assert!(!errors[0].muted);
    assert_eq!(errors[0].fingerprint.len(), 64);
    let occurrences = error_tracker_occurrences::Entity::find()
        .all(c)
        .await
        .unwrap();
    assert_eq!(occurrences[0].error_id, errors[0].id);
    assert_eq!(occurrences[0].breadcrumbs, r#"["crash report received"]"#);

    assert_eq!(
        error_tracker_meta::Entity::find()
            .all(c)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn rust_rows_match_elixir_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let source = open(&config(&copy_fixture(dir.path()))).await.unwrap();
    let target_path = dir.path().join("rust.db");
    let target = open(&config(&target_path)).await.unwrap();
    let (s, t) = (source.conn(), target.conn());

    macro_rules! copy {
        ($entity:ident, $key:ident) => {
            for model in $entity::Entity::find()
                .order_by_asc($entity::Column::$key)
                .all(s)
                .await
                .unwrap()
            {
                $entity::ActiveModel::from(model)
                    .reset_all()
                    .insert(t)
                    .await
                    .unwrap();
            }
        };
    }
    copy!(feedback_submissions, Id);
    copy!(player_log_devices, DeviceId);
    copy!(player_log_chunks, Id);
    copy!(player_log_reports, Code);
    copy!(update_checks, InstallId);
    copy!(backup_vaults, Id);
    copy!(backup_members, VaultId);
    copy!(backup_slots, VaultId);
    copy!(error_tracker_errors, Id);
    copy!(error_tracker_occurrences, Id);

    let (a, b) = (dump(&source).await, dump(&target).await);
    // The baseline's own ledger and meta rows carry generation-time stamps
    // that differ per file; every row an entity wrote must be identical.
    let rows = |dump: &[String]| {
        dump.iter()
            .filter(|l| {
                !l.starts_with("schema_migrations:") && !l.starts_with("error_tracker_meta:")
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    let rows_a = rows(&a);
    assert!(rows_a.iter().any(|l| l.starts_with("backup_slots:")));
    assert_eq!(rows_a, rows(&b));
}
