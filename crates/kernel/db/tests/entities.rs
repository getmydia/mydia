//! Kernel-owned entities read the rows the baseline installs, on every backend.
//! `schema_migrations` is Elixir's ledger: mydia-rs only reads it.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use mydia_db::BASELINE_ELIXIR_VERSION;
use mydia_db::entities::schema_migrations;
use mydia_db::harness::{TestDb, backends};
use sea_orm::{EntityTrait, QueryOrder};

fn migration_count() -> usize {
    include_str!("../baseline/BASELINE.toml")
        .lines()
        .find_map(|l| l.strip_prefix("migration_count = "))
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn schema_migrations_load_from_baseline() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let rows = schema_migrations::Entity::find()
            .order_by_asc(schema_migrations::Column::Version)
            .all(db.db().conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: read schema_migrations: {e}"));
        assert_eq!(rows.len(), migration_count(), "{backend:?}");
        assert_eq!(
            rows.last().map(|r| r.version),
            Some(BASELINE_ELIXIR_VERSION),
            "{backend:?}"
        );
        assert!(
            rows.iter().all(|r| r.inserted_at.is_some()),
            "{backend:?}: every baseline row has inserted_at"
        );
    }
}
