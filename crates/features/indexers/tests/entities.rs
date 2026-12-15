//! Every table the `indexers` slice owns round-trips through its entity on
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
use mydia_db::types::{DbFloat, DbUuid, TextArray, UtcMicros, UtcSeconds};
use mydia_indexers::entities::{
    cardigann_definitions, cardigann_search_sessions, indexer_configs, indexer_search_events,
    search_backoffs, tracker_rule_configs, tracker_sightings,
};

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
            cardigann_definitions,
            id("d0fc00e1-a111-5539-afdb-e24b34399c5b"),
            cardigann_definitions::Model {
                id: id("d0fc00e1-a111-5539-afdb-e24b34399c5b"),
                indexer_id: "indexer_id".to_owned(),
                name: "name".to_owned(),
                description: Some("description".to_owned()),
                language: Some("language".to_owned()),
                r#type: "type".to_owned(),
                encoding: Some("encoding".to_owned()),
                links: "links".to_owned(),
                capabilities: "capabilities".to_owned(),
                definition: "definition".to_owned(),
                schema_version: "schema_version".to_owned(),
                enabled: true,
                config: Some("config".to_owned()),
                last_synced_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                health_status: Some("health_status".to_owned()),
                last_health_check_at: Some(UtcSeconds::new(at(0))),
                last_successful_query_at: Some(UtcSeconds::new(at(0))),
                consecutive_failures: Some(1),
                flaresolverr_required: Some(true),
                flaresolverr_enabled: Some(true),
                active_link: Some("active_link".to_owned()),
                link_status: Some("link_status".to_owned()),
                in_library: true,
            }
        );
        assert_unique_keys_are_indexes(db, cardigann_definitions::Entity).await;
        assert_entity_round_trip!(
            db,
            cardigann_search_sessions,
            id("9e55117c-689d-5445-8ca0-b261905fab88"),
            cardigann_search_sessions::Model {
                id: id("9e55117c-689d-5445-8ca0-b261905fab88"),
                cardigann_definition_id: id("d0fc00e1-a111-5539-afdb-e24b34399c5b"),
                cookies: "cookies".to_owned(),
                expires_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, cardigann_search_sessions::Entity).await;
        assert_entity_round_trip!(
            db,
            indexer_configs,
            id("4a745c5b-e97f-5f89-9e14-0ecfe2de09b3"),
            indexer_configs::Model {
                id: id("4a745c5b-e97f-5f89-9e14-0ecfe2de09b3"),
                name: "name".to_owned(),
                r#type: "type".to_owned(),
                enabled: Some(true),
                priority: Some(1),
                base_url: Some("base_url".to_owned()),
                api_key: Some("api_key".to_owned()),
                rate_limit: Some(1),
                connection_settings: Some("connection_settings".to_owned()),
                updated_by_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                env_name: Some("env_name".to_owned()),
                indexer_ids: Some(TextArray::new(strings(&["a", "b c"]))),
                categories: Some(TextArray::new(strings(&["a", "b c"]))),
                min_post_age_minutes: Some(1),
            }
        );
        assert_unique_keys_are_indexes(db, indexer_configs::Entity).await;
        assert_entity_round_trip!(
            db,
            indexer_search_events,
            id("747ebfd4-167c-5707-9c72-0e82e3a5da73"),
            indexer_search_events::Model {
                id: id("747ebfd4-167c-5707-9c72-0e82e3a5da73"),
                indexer_id: "indexer_id".to_owned(),
                indexer_name: "indexer_name".to_owned(),
                indexer_type: "indexer_type".to_owned(),
                engine: Some("engine".to_owned()),
                kind: "kind".to_owned(),
                outcome: "outcome".to_owned(),
                error_message: Some("error_message".to_owned()),
                duration_ms: 1,
                network_ms: Some(1),
                result_count: 1,
                inserted_at: UtcMicros::new(at(123_456)),
                http_requests: Some(1),
            }
        );
        assert_unique_keys_are_indexes(db, indexer_search_events::Entity).await;
        assert_entity_round_trip!(
            db,
            search_backoffs,
            id("c1461fae-8de5-50a3-87b2-48374e74aebe"),
            search_backoffs::Model {
                id: id("c1461fae-8de5-50a3-87b2-48374e74aebe"),
                resource_type: "resource_type".to_owned(),
                resource_id: id("da5a41a8-8723-519a-8a69-258537f3f105"),
                season_number: Some(1),
                failure_count: 1,
                last_failure_reason: Some("last_failure_reason".to_owned()),
                next_eligible_at: Some(UtcSeconds::new(at(0))),
                first_failed_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, search_backoffs::Entity).await;
        assert_entity_round_trip!(
            db,
            tracker_rule_configs,
            id("3ddafa55-79d0-53fc-8a0a-13ba6d100408"),
            tracker_rule_configs::Model {
                id: id("3ddafa55-79d0-53fc-8a0a-13ba6d100408"),
                tracker: "tracker".to_owned(),
                tracker_key: "tracker_key".to_owned(),
                seed_ratio: Some(DbFloat(1.0)),
                seed_time: Some(1),
                private: Some(true),
                updated_by_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                grab_limit: Some(1),
                query_limit: Some(1),
            }
        );
        assert_unique_keys_are_indexes(db, tracker_rule_configs::Entity).await;
        assert_entity_round_trip!(
            db,
            tracker_sightings,
            id("9a51fcd6-b814-576e-9409-644e18c431eb"),
            tracker_sightings::Model {
                id: id("9a51fcd6-b814-576e-9409-644e18c431eb"),
                tracker: "tracker".to_owned(),
                tracker_key: "tracker_key".to_owned(),
                private: Some(true),
                minimum_ratio: Some(DbFloat(1.0)),
                minimum_seed_time: Some(1),
                last_seen_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, tracker_sightings::Entity).await;
    }
}
