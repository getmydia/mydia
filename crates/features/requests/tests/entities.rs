//! Every table the `requests` slice owns round-trips through its entity on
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
use mydia_requests::entities::media_requests;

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
            media_requests,
            id("c232e660-69b1-5af4-9f7c-376cd380c22e"),
            media_requests::Model {
                id: id("c232e660-69b1-5af4-9f7c-376cd380c22e"),
                media_type: "media_type".to_owned(),
                title: "title".to_owned(),
                original_title: Some("original_title".to_owned()),
                year: Some(1),
                tmdb_id: Some(1),
                imdb_id: Some("imdb_id".to_owned()),
                status: "status".to_owned(),
                requester_notes: Some("requester_notes".to_owned()),
                admin_notes: Some("admin_notes".to_owned()),
                rejection_reason: Some("rejection_reason".to_owned()),
                approved_at: Some(UtcSeconds::new(at(0))),
                rejected_at: Some(UtcSeconds::new(at(0))),
                requester_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                approved_by_id: None,
                media_item_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                tvdb_id: Some(1),
                poster_path: Some("poster_path".to_owned()),
            }
        );
        assert_unique_keys_are_indexes(db, media_requests::Entity).await;
    }
}
