//! Every table the `collections` slice owns round-trips through its entity on
//! every backend, against the baseline schema. Rows in other slices' tables
//! that foreign keys need are inserted with raw SQL.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test; one row per table"
)]

use chrono::{DateTime, TimeZone as _, Utc};
use mydia_collections::entities::{
    collection_items, collections, smart_space_keeps, smart_space_overrides,
};
use mydia_db::assert_entity_round_trip;
use mydia_db::harness::{TestDb, assert_unique_keys_are_indexes, backends, execute_all};
use mydia_db::types::{DbUuid, UtcSeconds};

fn id(text: &str) -> DbUuid {
    DbUuid(uuid::Uuid::parse_str(text).unwrap())
}

fn at(micros: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap() + chrono::Duration::microseconds(micros)
}

/// Parent rows in other slices' tables, in dependency order.
const PARENT_ROWS: &[&str] = &[
    "INSERT INTO users (id, role, inserted_at, updated_at) VALUES ('d2432f96-d24d-5cfe-9a65-4aadc6736888', 'raw_role', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')",
    "INSERT INTO media_items (id, type, title, inserted_at, updated_at, category_override, metadata_source_pinned) VALUES ('9277c678-ba97-50ff-99d9-d7c2624217e5', 'raw_type', 'raw_title', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z', TRUE, TRUE)",
];

#[tokio::test]
async fn entities_load_from_baseline() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        execute_all(db, PARENT_ROWS).await;
        assert_entity_round_trip!(
            db,
            collections,
            id("aa17332e-ed6c-5e6e-9a5d-671253be2a76"),
            collections::Model {
                id: id("aa17332e-ed6c-5e6e-9a5d-671253be2a76"),
                name: "name".to_owned(),
                description: Some("description".to_owned()),
                r#type: "type".to_owned(),
                poster_path: Some("poster_path".to_owned()),
                sort_order: "sort_order".to_owned(),
                smart_rules: Some("smart_rules".to_owned()),
                visibility: "visibility".to_owned(),
                is_system: true,
                position: 1,
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                pinned_position: Some(1),
                sidebar_icon: Some("sidebar_icon".to_owned()),
                exclusive: true,
            }
        );
        assert_unique_keys_are_indexes(db, collections::Entity).await;
        assert_entity_round_trip!(
            db,
            collection_items,
            id("854a5b51-907f-5f7a-a111-0361d354cce3"),
            collection_items::Model {
                id: id("854a5b51-907f-5f7a-a111-0361d354cce3"),
                collection_id: id("aa17332e-ed6c-5e6e-9a5d-671253be2a76"),
                media_item_id: id("9277c678-ba97-50ff-99d9-d7c2624217e5"),
                position: 1,
                inserted_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, collection_items::Entity).await;
        assert_entity_round_trip!(
            db,
            smart_space_keeps,
            id("e2417926-cda6-5c4d-97f7-374db4057312"),
            smart_space_keeps::Model {
                id: id("e2417926-cda6-5c4d-97f7-374db4057312"),
                media_item_id: id("9277c678-ba97-50ff-99d9-d7c2624217e5"),
                season_number: Some(1),
                episode_id: None,
                created_by_id: None,
                inserted_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, smart_space_keeps::Entity).await;
        assert_entity_round_trip!(
            db,
            smart_space_overrides,
            id("8745a392-6973-5724-adc0-d27f204712ae"),
            smart_space_overrides::Model {
                id: id("8745a392-6973-5724-adc0-d27f204712ae"),
                media_item_id: id("9277c678-ba97-50ff-99d9-d7c2624217e5"),
                mode: "mode".to_owned(),
                unit: Some("unit".to_owned()),
                grace_days: Some(1),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, smart_space_overrides::Entity).await;
    }
}
