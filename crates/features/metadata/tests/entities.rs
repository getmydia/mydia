//! Every table the `metadata` slice owns round-trips through its entity on
//! every backend, against the baseline schema. Rows in other slices' tables
//! that foreign keys need are inserted with raw SQL.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test; one row per table"
)]

use chrono::{DateTime, TimeZone as _, Utc};
use mydia_db::assert_entity_round_trip;
use mydia_db::harness::{TestDb, assert_unique_keys_are_indexes, backends, execute_all};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_metadata::entities::discover_ignored_titles;

fn id(text: &str) -> DbUuid {
    DbUuid(uuid::Uuid::parse_str(text).unwrap())
}

fn at(micros: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap() + chrono::Duration::microseconds(micros)
}

/// Parent rows in other slices' tables, in dependency order.
const PARENT_ROWS: &[&str] = &[
    "INSERT INTO users (id, role, inserted_at, updated_at) VALUES ('d2432f96-d24d-5cfe-9a65-4aadc6736888', 'raw_role', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')",
];

#[tokio::test]
async fn entities_load_from_baseline() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        execute_all(db, PARENT_ROWS).await;
        assert_entity_round_trip!(
            db,
            discover_ignored_titles,
            id("5d3321dc-d8b4-59be-8bb6-b7930ee0cd29"),
            discover_ignored_titles::Model {
                id: id("5d3321dc-d8b4-59be-8bb6-b7930ee0cd29"),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                media_type: "media_type".to_owned(),
                provider: "provider".to_owned(),
                provider_id: 1,
                inserted_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, discover_ignored_titles::Entity).await;
    }
}
