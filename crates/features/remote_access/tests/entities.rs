//! Every table the `remote_access` slice owns round-trips through its entity on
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
use mydia_db::types::{DbUuid, TextArray, UtcSeconds};
use mydia_remote_access::entities::{pairing_claims, remote_access_config, remote_devices};

fn id(text: &str) -> DbUuid {
    DbUuid(uuid::Uuid::parse_str(text).unwrap())
}

fn at(micros: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap() + chrono::Duration::microseconds(micros)
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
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
            remote_devices,
            id("7890b32e-f45a-5faf-8ec7-cc0596b6af30"),
            remote_devices::Model {
                id: id("7890b32e-f45a-5faf-8ec7-cc0596b6af30"),
                device_name: "device_name".to_owned(),
                platform: "platform".to_owned(),
                token_hash: "token_hash".to_owned(),
                last_seen_at: Some(UtcSeconds::new(at(0))),
                revoked_at: Some(UtcSeconds::new(at(0))),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                node_id: Some("node_id".to_owned()),
                client_device_id: Some("client_device_id".to_owned()),
            }
        );
        assert_unique_keys_are_indexes(db, remote_devices::Entity).await;
        assert_entity_round_trip!(
            db,
            pairing_claims,
            id("e7f587b9-836c-54f2-a50f-2bcd64d520e0"),
            pairing_claims::Model {
                id: id("e7f587b9-836c-54f2-a50f-2bcd64d520e0"),
                code: "code".to_owned(),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                expires_at: UtcSeconds::new(at(0)),
                used_at: Some(UtcSeconds::new(at(0))),
                device_id: Some(id("7890b32e-f45a-5faf-8ec7-cc0596b6af30")),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                lookup_key: Some("lookup_key".to_owned()),
            }
        );
        assert_unique_keys_are_indexes(db, pairing_claims::Entity).await;
        assert_entity_round_trip!(
            db,
            remote_access_config,
            id("62d1d9d5-7a24-57b3-9153-0131698c5e0f"),
            remote_access_config::Model {
                id: id("62d1d9d5-7a24-57b3-9153-0131698c5e0f"),
                instance_id: "instance_id".to_owned(),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                cert_fingerprint: Some("cert_fingerprint".to_owned()),
                direct_urls: Some(TextArray::new(strings(&["a", "b c"]))),
            }
        );
        assert_unique_keys_are_indexes(db, remote_access_config::Entity).await;
    }
}
