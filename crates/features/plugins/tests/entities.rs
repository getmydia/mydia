//! Every table the `plugins` slice owns round-trips through its entity on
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
use mydia_db::types::{DbUuid, JsonMap, UtcMicros, UtcSeconds};
use mydia_plugins::entities::{
    plugin_account_links, plugin_configs, plugin_instances, plugin_kv, plugin_logs,
    plugin_pending_writes, plugin_shelf_dismissals, plugin_shelf_items, plugin_shelves,
    plugin_sources, plugin_write_grants, plugin_write_journal, user_integrations,
};
use serde_json::json;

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
            plugin_sources,
            id("f19cbcdf-85d2-5b0e-9844-fdb07a305b19"),
            plugin_sources::Model {
                id: id("f19cbcdf-85d2-5b0e-9844-fdb07a305b19"),
                url: "url".to_owned(),
                name: Some("name".to_owned()),
                public_key: "public_key".to_owned(),
                key_id: "key_id".to_owned(),
                declared: true,
                enabled: true,
                last_error: Some("last_error".to_owned()),
                last_fetched_at: Some(UtcMicros::new(at(123_456))),
                plugin_count: Some(1),
                inserted_at: UtcMicros::new(at(123_456)),
                updated_at: UtcMicros::new(at(123_456)),
            }
        );
        assert_unique_keys_are_indexes(db, plugin_sources::Entity).await;
        assert_entity_round_trip!(
            db,
            plugin_configs,
            id("4951f013-5c08-5eb7-b816-97d3948d04e7"),
            plugin_configs::Model {
                id: id("4951f013-5c08-5eb7-b816-97d3948d04e7"),
                slug: "slug".to_owned(),
                name: "name".to_owned(),
                version: Some("version".to_owned()),
                enabled: Some(true),
                priority: Some(1),
                settings: Some("settings".to_owned()),
                granted_capabilities: Some("granted_capabilities".to_owned()),
                source_url: Some("source_url".to_owned()),
                integrity_hash: Some("integrity_hash".to_owned()),
                updated_by_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                wasm_module: Some(vec![0, 1, 2, 255]),
                manifest: Some("manifest".to_owned()),
                last_scheduled_at: Some(UtcMicros::new(at(123_456))),
                consecutive_schedule_failures: 1,
                role_ceilings: Some("role_ceilings".to_owned()),
                plugin_source_id: Some(id("f19cbcdf-85d2-5b0e-9844-fdb07a305b19")),
            }
        );
        assert_unique_keys_are_indexes(db, plugin_configs::Entity).await;
        assert_entity_round_trip!(
            db,
            plugin_instances,
            id("e64b243e-81ca-5ea6-8ae3-b33d6817d9fd"),
            plugin_instances::Model {
                id: id("e64b243e-81ca-5ea6-8ae3-b33d6817d9fd"),
                plugin_config_id: Some(id("4951f013-5c08-5eb7-b816-97d3948d04e7")),
                plugin_slug: "plugin_slug".to_owned(),
                name: "name".to_owned(),
                enabled: true,
                settings: Some("settings".to_owned()),
                approved_endpoints: Some("approved_endpoints".to_owned()),
                remote_accounts: Some("remote_accounts".to_owned()),
                last_scheduled_at: Some(UtcMicros::new(at(123_456))),
                schedule_failures: 1,
                runtime_key: Some("runtime_key".to_owned()),
                inserted_at: UtcMicros::new(at(123_456)),
                updated_at: UtcMicros::new(at(123_456)),
            }
        );
        assert_unique_keys_are_indexes(db, plugin_instances::Entity).await;
        assert_entity_round_trip!(
            db,
            plugin_account_links,
            id("43534b70-2de5-5c17-a80c-aebc34ad9e36"),
            plugin_account_links::Model {
                id: id("43534b70-2de5-5c17-a80c-aebc34ad9e36"),
                instance_id: id("e64b243e-81ca-5ea6-8ae3-b33d6817d9fd"),
                plugin_slug: "plugin_slug".to_owned(),
                user_id: None,
                role: "role".to_owned(),
                source: "source".to_owned(),
                status: "status".to_owned(),
                access_token: Some("access_token".to_owned()),
                external_user_id: Some("external_user_id".to_owned()),
                external_username: Some("external_username".to_owned()),
                last_error: Some("last_error".to_owned()),
                meta: Some("meta".to_owned()),
                inserted_at: UtcMicros::new(at(123_456)),
                updated_at: UtcMicros::new(at(123_456)),
            }
        );
        assert_unique_keys_are_indexes(db, plugin_account_links::Entity).await;
        assert_entity_round_trip!(
            db,
            plugin_kv,
            id("55c92397-01c6-5e72-a460-6a3a77b12ebc"),
            plugin_kv::Model {
                id: id("55c92397-01c6-5e72-a460-6a3a77b12ebc"),
                plugin_config_id: id("4951f013-5c08-5eb7-b816-97d3948d04e7"),
                plugin_slug: "plugin_slug".to_owned(),
                key: "key".to_owned(),
                value: Some("value".to_owned()),
                inserted_at: UtcMicros::new(at(123_456)),
                updated_at: UtcMicros::new(at(123_456)),
                instance_id: Some(id("e64b243e-81ca-5ea6-8ae3-b33d6817d9fd")),
                size_bytes: 1,
            }
        );
        assert_unique_keys_are_indexes(db, plugin_kv::Entity).await;
        assert_entity_round_trip!(
            db,
            plugin_logs,
            id("65b8938d-4c0d-59b3-84f6-6eb840c7efa6"),
            plugin_logs::Model {
                id: id("65b8938d-4c0d-59b3-84f6-6eb840c7efa6"),
                plugin_config_id: Some(id("4951f013-5c08-5eb7-b816-97d3948d04e7")),
                slug: "slug".to_owned(),
                invocation_id: "invocation_id".to_owned(),
                source: "source".to_owned(),
                level: "level".to_owned(),
                message: Some("message".to_owned()),
                metadata: Some("metadata".to_owned()),
                test_run: true,
                inserted_at: UtcMicros::new(at(123_456)),
                instance_id: Some(id("e64b243e-81ca-5ea6-8ae3-b33d6817d9fd")),
            }
        );
        assert_unique_keys_are_indexes(db, plugin_logs::Entity).await;
        assert_entity_round_trip!(
            db,
            plugin_pending_writes,
            id("30d1d4e3-cba6-5683-b6fa-f2727e5a659f"),
            plugin_pending_writes::Model {
                id: id("30d1d4e3-cba6-5683-b6fa-f2727e5a659f"),
                plugin_slug: "plugin_slug".to_owned(),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                session_id: "session_id".to_owned(),
                op: "op".to_owned(),
                surface: "surface".to_owned(),
                args: "args".to_owned(),
                description: "description".to_owned(),
                expires_at: UtcSeconds::new(at(0)),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, plugin_pending_writes::Entity).await;
        assert_entity_round_trip!(
            db,
            plugin_shelf_dismissals,
            id("e7c5e1f9-ebe0-5ed3-876e-19483a92e02b"),
            plugin_shelf_dismissals::Model {
                id: id("e7c5e1f9-ebe0-5ed3-876e-19483a92e02b"),
                plugin_slug: "plugin_slug".to_owned(),
                shelf_key: "shelf_key".to_owned(),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                media_type: "media_type".to_owned(),
                provider: "provider".to_owned(),
                provider_id: 1,
                inserted_at: UtcMicros::new(at(123_456)),
                rating: "rating".to_owned(),
                via: Some("via".to_owned()),
                title: Some("title".to_owned()),
                year: Some(1),
            }
        );
        assert_unique_keys_are_indexes(db, plugin_shelf_dismissals::Entity).await;
        assert_entity_round_trip!(
            db,
            plugin_shelves,
            id("21ba51e7-f101-53f8-b3df-f9eedf401627"),
            plugin_shelves::Model {
                id: id("21ba51e7-f101-53f8-b3df-f9eedf401627"),
                plugin_slug: "plugin_slug".to_owned(),
                shelf_key: "shelf_key".to_owned(),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                status: "status".to_owned(),
                filled_at: Some(UtcMicros::new(at(123_456))),
                stale_at: Some(UtcMicros::new(at(123_456))),
                failure_count: 1,
                last_error: Some("last_error".to_owned()),
                inserted_at: UtcMicros::new(at(123_456)),
                updated_at: UtcMicros::new(at(123_456)),
            }
        );
        assert_unique_keys_are_indexes(db, plugin_shelves::Entity).await;
        assert_entity_round_trip!(
            db,
            plugin_shelf_items,
            id("ce90ea14-4a1f-542f-8183-3c17f2eebc9c"),
            plugin_shelf_items::Model {
                id: id("ce90ea14-4a1f-542f-8183-3c17f2eebc9c"),
                shelf_id: id("21ba51e7-f101-53f8-b3df-f9eedf401627"),
                position: 1,
                media_type: "media_type".to_owned(),
                provider: "provider".to_owned(),
                provider_id: 1,
                reason: Some("reason".to_owned()),
                title: "title".to_owned(),
                year: Some(1),
                poster_path: Some("poster_path".to_owned()),
                inserted_at: UtcMicros::new(at(123_456)),
                updated_at: UtcMicros::new(at(123_456)),
            }
        );
        assert_unique_keys_are_indexes(db, plugin_shelf_items::Entity).await;
        assert_entity_round_trip!(
            db,
            plugin_write_grants,
            id("44030075-5889-575c-bd96-dbf7376767df"),
            plugin_write_grants::Model {
                id: id("44030075-5889-575c-bd96-dbf7376767df"),
                plugin_slug: "plugin_slug".to_owned(),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                surface: "surface".to_owned(),
                scope: "scope".to_owned(),
                session_id: "session_id".to_owned(),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, plugin_write_grants::Entity).await;
        assert_entity_round_trip!(
            db,
            plugin_write_journal,
            id("5340b5d2-9363-5069-90ae-808259d702a1"),
            plugin_write_journal::Model {
                id: id("5340b5d2-9363-5069-90ae-808259d702a1"),
                plugin_slug: "plugin_slug".to_owned(),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                op: "op".to_owned(),
                surface: "surface".to_owned(),
                args: "args".to_owned(),
                result: "result".to_owned(),
                inverse: Some("inverse".to_owned()),
                description: "description".to_owned(),
                batch_id: "batch_id".to_owned(),
                status: "status".to_owned(),
                inserted_at: UtcMicros::new(at(123_456)),
                updated_at: UtcMicros::new(at(123_456)),
            }
        );
        assert_unique_keys_are_indexes(db, plugin_write_journal::Entity).await;
        assert_entity_round_trip!(
            db,
            user_integrations,
            id("d7c5c0cf-de53-5f2a-9d40-18a3148a4cef"),
            user_integrations::Model {
                id: id("d7c5c0cf-de53-5f2a-9d40-18a3148a4cef"),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                provider: "provider".to_owned(),
                access_token: "access_token".to_owned(),
                refresh_token: Some("refresh_token".to_owned()),
                token_expires_at: Some(UtcSeconds::new(at(0))),
                external_user_id: Some("external_user_id".to_owned()),
                external_username: Some("external_username".to_owned()),
                scopes: Some("scopes".to_owned()),
                enabled: true,
                last_synced_at: Some(UtcSeconds::new(at(0))),
                settings: Some(JsonMap(json!({"k": "v", "n": [1, 2.5, true, null]}))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, user_integrations::Entity).await;
    }
}
