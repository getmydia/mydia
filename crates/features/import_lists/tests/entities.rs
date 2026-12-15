//! Every table the `import_lists` slice owns round-trips through its entity on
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
use mydia_db::types::{DbUuid, JsonMap, UtcSeconds};
use mydia_import_lists::entities::{import_list_items, import_lists};
use serde_json::json;

fn id(text: &str) -> DbUuid {
    DbUuid(uuid::Uuid::parse_str(text).unwrap())
}

fn at(micros: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap() + chrono::Duration::microseconds(micros)
}

#[tokio::test]
async fn entities_load_from_baseline() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        assert_entity_round_trip!(
            db,
            import_lists,
            id("a37d0b6b-cec5-5bc2-a645-2b4fa3c201c4"),
            import_lists::Model {
                id: id("a37d0b6b-cec5-5bc2-a645-2b4fa3c201c4"),
                name: "name".to_owned(),
                r#type: "type".to_owned(),
                media_type: "media_type".to_owned(),
                enabled: true,
                sync_interval: 1,
                auto_add: true,
                monitored: true,
                config: Some(JsonMap(json!({"k": "v", "n": [1, 2.5, true, null]}))),
                last_synced_at: Some(UtcSeconds::new(at(0))),
                sync_error: Some("sync_error".to_owned()),
                quality_profile_id: None,
                library_path_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                target_collection_id: None,
            }
        );
        assert_unique_keys_are_indexes(db, import_lists::Entity).await;
        assert_entity_round_trip!(
            db,
            import_list_items,
            id("7eac0f18-4a76-5abc-b2c9-9f7becb688eb"),
            import_list_items::Model {
                id: id("7eac0f18-4a76-5abc-b2c9-9f7becb688eb"),
                import_list_id: id("a37d0b6b-cec5-5bc2-a645-2b4fa3c201c4"),
                tmdb_id: 1,
                title: "title".to_owned(),
                year: Some(1),
                poster_path: Some("poster_path".to_owned()),
                status: "status".to_owned(),
                skip_reason: Some("skip_reason".to_owned()),
                discovered_at: UtcSeconds::new(at(0)),
                media_item_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, import_list_items::Entity).await;
    }
}
