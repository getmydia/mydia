//! Every table the `accounts` slice owns round-trips through its entity on
//! every backend, against the baseline schema. Rows in other slices' tables
//! that foreign keys need are inserted with raw SQL.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test; one row per table"
)]

use chrono::{DateTime, TimeZone as _, Utc};
use mydia_accounts::entities::{
    api_keys, calendar_feed_tokens, custom_themes, user_access_restrictions, user_passkeys,
    user_preferences, user_recovery_codes, users,
};
use mydia_db::assert_entity_round_trip;
use mydia_db::harness::{TestDb, assert_unique_keys_are_indexes, backends};
use mydia_db::types::{DbUuid, JsonMap, TextArray, UtcSeconds};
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
            users,
            id("1c91a612-fff3-55a0-8fc6-63443be76979"),
            users::Model {
                id: id("1c91a612-fff3-55a0-8fc6-63443be76979"),
                username: Some("username".to_owned()),
                email: Some("email".to_owned()),
                password_hash: Some("password_hash".to_owned()),
                oidc_sub: Some("oidc_sub".to_owned()),
                oidc_issuer: Some("oidc_issuer".to_owned()),
                role: "role".to_owned(),
                display_name: Some("display_name".to_owned()),
                avatar_url: Some("avatar_url".to_owned()),
                last_login_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                username_source: Some("username_source".to_owned()),
                totp_secret_encrypted: Some("totp_secret_encrypted".to_owned()),
                totp_enabled_at: Some(UtcSeconds::new(at(0))),
                totp_last_used_at: Some(UtcSeconds::new(at(0))),
            }
        );
        assert_unique_keys_are_indexes(db, users::Entity).await;
        assert_entity_round_trip!(
            db,
            api_keys,
            id("832b5803-5c1c-5efd-9e51-7b2fd4cf80b4"),
            api_keys::Model {
                id: id("832b5803-5c1c-5efd-9e51-7b2fd4cf80b4"),
                user_id: id("1c91a612-fff3-55a0-8fc6-63443be76979"),
                name: "name".to_owned(),
                key_hash: "key_hash".to_owned(),
                last_used_at: Some(UtcSeconds::new(at(0))),
                expires_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                key_prefix: Some("key_prefix".to_owned()),
                revoked_at: Some(UtcSeconds::new(at(0))),
                permissions: Some(TextArray::new(strings(&["a", "b c"]))),
            }
        );
        assert_unique_keys_are_indexes(db, api_keys::Entity).await;
        assert_entity_round_trip!(
            db,
            calendar_feed_tokens,
            id("d5c1cd63-e72f-5953-b8bc-6f1a94fc244c"),
            calendar_feed_tokens::Model {
                id: id("d5c1cd63-e72f-5953-b8bc-6f1a94fc244c"),
                user_id: id("1c91a612-fff3-55a0-8fc6-63443be76979"),
                token_hash: "token_hash".to_owned(),
                last_used_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, calendar_feed_tokens::Entity).await;
        assert_entity_round_trip!(
            db,
            custom_themes,
            id("64783b40-5e7a-5c67-8e19-50f3eae6a9a3"),
            custom_themes::Model {
                id: id("64783b40-5e7a-5c67-8e19-50f3eae6a9a3"),
                slug: "slug".to_owned(),
                label: "label".to_owned(),
                scheme: "scheme".to_owned(),
                variables: JsonMap(json!({"k": "v", "n": [1, 2.5, true, null]})),
                base: "base".to_owned(),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, custom_themes::Entity).await;
        assert_entity_round_trip!(
            db,
            user_access_restrictions,
            id("d7aa4075-f188-5a25-b440-e5baf72ffadf"),
            user_access_restrictions::Model {
                id: id("d7aa4075-f188-5a25-b440-e5baf72ffadf"),
                user_id: id("1c91a612-fff3-55a0-8fc6-63443be76979"),
                allowed_categories: Some(TextArray::new(strings(&["a", "b c"]))),
                max_content_age: Some(1),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, user_access_restrictions::Entity).await;
        assert_entity_round_trip!(
            db,
            user_passkeys,
            id("a75f2c3c-d187-5d18-bafd-c860bfa60940"),
            user_passkeys::Model {
                id: id("a75f2c3c-d187-5d18-bafd-c860bfa60940"),
                user_id: id("1c91a612-fff3-55a0-8fc6-63443be76979"),
                credential_id: "credential_id".to_owned(),
                public_key: vec![0, 1, 2, 255],
                rp_id: "rp_id".to_owned(),
                sign_count: 1,
                aaguid: Some("aaguid".to_owned()),
                transports: "transports".to_owned(),
                name: "name".to_owned(),
                last_used_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, user_passkeys::Entity).await;
        assert_entity_round_trip!(
            db,
            user_preferences,
            id("a82daf19-6bb2-5f9c-91ba-17774403a9c0"),
            user_preferences::Model {
                id: id("a82daf19-6bb2-5f9c-91ba-17774403a9c0"),
                user_id: id("1c91a612-fff3-55a0-8fc6-63443be76979"),
                preferences: Some(JsonMap(json!({"k": "v", "n": [1, 2.5, true, null]}))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, user_preferences::Entity).await;
        assert_entity_round_trip!(
            db,
            user_recovery_codes,
            id("6e2ad23a-a201-504f-8968-e70e6f872d70"),
            user_recovery_codes::Model {
                id: id("6e2ad23a-a201-504f-8968-e70e6f872d70"),
                user_id: id("1c91a612-fff3-55a0-8fc6-63443be76979"),
                code_hash: "code_hash".to_owned(),
                used_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, user_recovery_codes::Entity).await;
    }
}
