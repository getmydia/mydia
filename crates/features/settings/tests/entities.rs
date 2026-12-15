//! Every table the `settings` slice owns round-trips through its entity on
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
use mydia_settings::entities::{config_settings, library_paths};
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
            config_settings,
            id("c25f1cda-4af8-5ff8-b11f-d9f1046eaba1"),
            config_settings::Model {
                id: id("c25f1cda-4af8-5ff8-b11f-d9f1046eaba1"),
                key: "key".to_owned(),
                value: Some("value".to_owned()),
                category: "category".to_owned(),
                description: Some("description".to_owned()),
                updated_by_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, config_settings::Entity).await;
        assert_entity_round_trip!(
            db,
            library_paths,
            id("c1a3ee84-aa41-55e5-8856-eb0906d69e99"),
            library_paths::Model {
                id: id("c1a3ee84-aa41-55e5-8856-eb0906d69e99"),
                path: "path".to_owned(),
                r#type: "movies".to_owned(),
                monitored: Some(true),
                scan_interval: Some(1),
                last_scan_at: Some(UtcSeconds::new(at(0))),
                last_scan_status: Some("success".to_owned()),
                last_scan_error: Some("last_scan_error".to_owned()),
                quality_profile_id: None,
                updated_by_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                from_env: true,
                disabled: true,
                category_paths: Some(JsonMap(json!({"k": "v", "n": [1, 2.5, true, null]}))),
                auto_organize: Some(true),
                auto_import: Some(true),
                auto_rename: Some(true),
                write_nfo: true,
                tv_metadata_source: "tv_metadata_source".to_owned(),
                default_for_movies: true,
                default_for_series: true,
                name: Some("name".to_owned()),
            }
        );
        assert_unique_keys_are_indexes(db, library_paths::Entity).await;
    }
}
