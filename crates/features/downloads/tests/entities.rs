//! Every table the `downloads` slice owns round-trips through its entity on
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
use mydia_db::types::{DbUuid, JsonMap, UtcMicros, UtcSeconds};
use mydia_downloads::entities::{
    download_client_configs, downloads, path_mapping_configs, release_blacklist,
};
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
            download_client_configs,
            id("615b463c-cd48-5ffa-9ebb-8cfba6aa3b48"),
            download_client_configs::Model {
                id: id("615b463c-cd48-5ffa-9ebb-8cfba6aa3b48"),
                name: "name".to_owned(),
                r#type: "type".to_owned(),
                enabled: Some(true),
                priority: Some(1),
                host: Some("host".to_owned()),
                port: Some(1),
                use_ssl: Some(true),
                url_base: Some("url_base".to_owned()),
                username: Some("username".to_owned()),
                password: Some("password".to_owned()),
                api_key: Some("api_key".to_owned()),
                category: Some("category".to_owned()),
                download_directory: Some("download_directory".to_owned()),
                connection_settings: Some("connection_settings".to_owned()),
                updated_by_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                remove_completed: Some(true),
                categories: Some(JsonMap(json!({"k": "v", "n": [1, 2.5, true, null]}))),
                priority_profile: Some(JsonMap(json!({"k": "v", "n": [1, 2.5, true, null]}))),
                incomplete_grace_minutes: Some(1),
                external_torrents: "external_torrents".to_owned(),
                web_ui_url: Some("web_ui_url".to_owned()),
            }
        );
        assert_unique_keys_are_indexes(db, download_client_configs::Entity).await;
        assert_entity_round_trip!(
            db,
            downloads,
            id("cf24edce-bd6c-57ce-85b7-d120a33d61eb"),
            downloads::Model {
                id: id("cf24edce-bd6c-57ce-85b7-d120a33d61eb"),
                media_item_id: None,
                episode_id: None,
                indexer: Some("indexer".to_owned()),
                title: "title".to_owned(),
                download_url: Some("download_url".to_owned()),
                download_client: Some("download_client".to_owned()),
                download_client_id: Some("download_client_id".to_owned()),
                completed_at: Some(UtcSeconds::new(at(0))),
                error_message: Some("error_message".to_owned()),
                metadata: Some("metadata".to_owned()),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                import_retry_count: Some(1),
                import_last_error: Some("import_last_error".to_owned()),
                import_next_retry_at: Some(UtcSeconds::new(at(0))),
                import_failed_at: Some(UtcSeconds::new(at(0))),
                library_path_id: None,
                imported_at: Some(UtcSeconds::new(at(0))),
                match_status: Some("match_status".to_owned()),
                last_progress_at: Some(UtcMicros::new(at(123_456))),
                last_known_bytes: Some(1),
                bytes_pulled: Some(1),
                import_failure_reason: Some("import_failure_reason".to_owned()),
                import_reported_path: Some("import_reported_path".to_owned()),
                last_observed_at: Some(UtcMicros::new(at(123_456))),
                stalled_since: Some(UtcMicros::new(at(123_456))),
                content_checked_at: Some(UtcSeconds::new(at(0))),
                client_removed_at: Some(UtcSeconds::new(at(0))),
                removal_requested_at: Some(UtcSeconds::new(at(0))),
                removal_kind: Some("removal_kind".to_owned()),
                removal_delete_files: true,
                removal_error: Some("removal_error".to_owned()),
                path_mapping_remote_prefix: Some("path_mapping_remote_prefix".to_owned()),
                path_mapping_local_prefix: Some("path_mapping_local_prefix".to_owned()),
                path_mapping_searched_at: Some(UtcSeconds::new(at(0))),
            }
        );
        assert_unique_keys_are_indexes(db, downloads::Entity).await;
        assert_entity_round_trip!(
            db,
            path_mapping_configs,
            id("421e84c2-c479-52ff-8262-dca61b6c9479"),
            path_mapping_configs::Model {
                id: id("421e84c2-c479-52ff-8262-dca61b6c9479"),
                remote_prefix: "remote_prefix".to_owned(),
                local_prefix: "local_prefix".to_owned(),
                updated_by_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, path_mapping_configs::Entity).await;
        assert_entity_round_trip!(
            db,
            release_blacklist,
            id("bfa4eb0c-f027-525f-92af-f414a45f5823"),
            release_blacklist::Model {
                id: id("bfa4eb0c-f027-525f-92af-f414a45f5823"),
                indexer: "indexer".to_owned(),
                guid: "guid".to_owned(),
                title: "title".to_owned(),
                failure_reason: "failure_reason".to_owned(),
                expires_at: Some(UtcMicros::new(at(123_456))),
                inserted_at: UtcMicros::new(at(123_456)),
                info_hash: Some("info_hash".to_owned()),
                fallback_guid: Some("fallback_guid".to_owned()),
            }
        );
        assert_unique_keys_are_indexes(db, release_blacklist::Entity).await;
    }
}
