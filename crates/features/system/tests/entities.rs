//! Every table the `system` slice owns round-trips through its entity on
//! every backend, against the baseline schema. Rows in other slices' tables
//! that foreign keys need are inserted with raw SQL.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test; one row per table"
)]

use chrono::{DateTime, TimeZone as _, Utc};
use mydia_db::assert_entity_round_trip;
use mydia_db::harness::{TestDb, assert_unique_keys_are_indexes, backends};
use mydia_db::types::{BinaryText, DbUuid, JsonMap, TextArray, UtcMicros, UtcSeconds};
use mydia_system::entities::{
    error_tracker_errors, error_tracker_meta, error_tracker_occurrences, events,
};
use serde_json::json;

fn id(text: &str) -> DbUuid {
    DbUuid(uuid::Uuid::parse_str(text).unwrap())
}

fn at(micros: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap() + chrono::Duration::microseconds(micros)
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[tokio::test]
async fn entities_load_from_baseline() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        assert_entity_round_trip!(
            db,
            error_tracker_errors,
            1,
            error_tracker_errors::Model {
                id: 1,
                kind: "kind".to_owned(),
                reason: "reason".to_owned(),
                source_line: "source_line".to_owned(),
                source_function: "source_function".to_owned(),
                status: "status".to_owned(),
                fingerprint: BinaryText("fingerprint".to_owned()),
                last_occurrence_at: UtcMicros::new(at(123_456)),
                inserted_at: UtcMicros::new(at(123_456)),
                updated_at: UtcMicros::new(at(123_456)),
                muted: true,
            }
        );
        assert_unique_keys_are_indexes(db, error_tracker_errors::Entity).await;
        assert_entity_round_trip!(
            db,
            error_tracker_meta,
            "key".to_owned(),
            error_tracker_meta::Model {
                key: "key".to_owned(),
                value: "value".to_owned(),
            }
        );
        assert_unique_keys_are_indexes(db, error_tracker_meta::Entity).await;
        assert_entity_round_trip!(
            db,
            error_tracker_occurrences,
            1,
            error_tracker_occurrences::Model {
                id: 1,
                context: JsonMap(json!({"k": "v", "n": [1, 2.5, true, null]})),
                reason: "reason".to_owned(),
                stacktrace: JsonMap(json!({"k": "v", "n": [1, 2.5, true, null]})),
                error_id: 1,
                inserted_at: UtcMicros::new(at(123_456)),
                breadcrumbs: TextArray::new(strings(&["a", "b c"])),
            }
        );
        assert_unique_keys_are_indexes(db, error_tracker_occurrences::Entity).await;
        assert_entity_round_trip!(
            db,
            events,
            id("24c39d7a-960a-5955-900c-7e44385885eb"),
            events::Model {
                id: id("24c39d7a-960a-5955-900c-7e44385885eb"),
                category: "category".to_owned(),
                r#type: "type".to_owned(),
                actor_type: Some("actor_type".to_owned()),
                actor_id: Some("actor_id".to_owned()),
                resource_type: Some("resource_type".to_owned()),
                resource_id: Some(id("6571184f-ff28-5c2d-9290-2128be6d433f")),
                severity: "severity".to_owned(),
                metadata: Some("metadata".to_owned()),
                inserted_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, events::Entity).await;
    }
}
