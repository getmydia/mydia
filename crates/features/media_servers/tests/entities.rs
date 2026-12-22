//! Every table the `media_servers` slice owns round-trips through its entity on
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
use mydia_db::types::{DbUuid, UtcMicros, UtcSeconds};
use mydia_media_servers::entities::{
    media_server_configs, media_server_user_links, remote_item_mappings, sync_runs,
    watch_sync_states,
};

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
            media_server_configs,
            id("4f612812-e191-585c-8a1c-68a13eaa5a81"),
            media_server_configs::Model {
                id: id("4f612812-e191-585c-8a1c-68a13eaa5a81"),
                name: "name".to_owned(),
                r#type: "type".to_owned(),
                enabled: Some(true),
                url: Some("url".to_owned()),
                token: Some("token".to_owned()),
                connection_settings: Some("connection_settings".to_owned()),
                updated_by_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                machine_identifier: Some("machine_identifier".to_owned()),
                connections: Some("connections".to_owned()),
                server_access_token: Some("server_access_token".to_owned()),
                last_auth_error: Some("last_auth_error".to_owned()),
                last_auth_error_at: Some(UtcSeconds::new(at(0))),
                connections_refreshed_at: Some(UtcSeconds::new(at(0))),
            }
        );
        assert_unique_keys_are_indexes(db, media_server_configs::Entity).await;
        assert_entity_round_trip!(
            db,
            media_server_user_links,
            id("5b3599ce-bf29-55a9-aaf2-07bb2b8918b7"),
            media_server_user_links::Model {
                id: id("5b3599ce-bf29-55a9-aaf2-07bb2b8918b7"),
                media_server_config_id: id("4f612812-e191-585c-8a1c-68a13eaa5a81"),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                remote_user_id: Some("remote_user_id".to_owned()),
                remote_username: Some("remote_username".to_owned()),
                access_token: Some("access_token".to_owned()),
                enabled: true,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, media_server_user_links::Entity).await;
        assert_entity_round_trip!(
            db,
            remote_item_mappings,
            id("c932e38c-c6b5-5534-9b4d-39860f593f87"),
            remote_item_mappings::Model {
                id: id("c932e38c-c6b5-5534-9b4d-39860f593f87"),
                provider: "provider".to_owned(),
                provider_instance_id: "provider_instance_id".to_owned(),
                media_item_id: None,
                episode_id: None,
                remote_id: "remote_id".to_owned(),
                last_seen_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, remote_item_mappings::Entity).await;
        assert_entity_round_trip!(
            db,
            sync_runs,
            id("1ec5b2e8-421b-5dcc-b5f3-0a762e5e8817"),
            sync_runs::Model {
                id: id("1ec5b2e8-421b-5dcc-b5f3-0a762e5e8817"),
                provider: "provider".to_owned(),
                provider_instance_id: "provider_instance_id".to_owned(),
                user_id: None,
                direction: Some("direction".to_owned()),
                status: "status".to_owned(),
                skip_reason: Some("skip_reason".to_owned()),
                started_at: Some(UtcSeconds::new(at(0))),
                finished_at: Some(UtcSeconds::new(at(0))),
                counts: Some("counts".to_owned()),
                error: Some("error".to_owned()),
                inserted_at: UtcMicros::new(at(123_456)),
                updated_at: UtcMicros::new(at(123_456)),
            }
        );
        assert_unique_keys_are_indexes(db, sync_runs::Entity).await;
        assert_entity_round_trip!(
            db,
            watch_sync_states,
            id("c62e6421-4782-5099-a6cf-c4549941c266"),
            watch_sync_states::Model {
                id: id("c62e6421-4782-5099-a6cf-c4549941c266"),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                provider: "provider".to_owned(),
                provider_instance_id: "provider_instance_id".to_owned(),
                media_item_id: None,
                episode_id: None,
                synced_watched: true,
                synced_position_seconds: Some(1),
                synced_at: Some(UtcSeconds::new(at(0))),
                remote_last_watched_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, watch_sync_states::Entity).await;
    }
}
