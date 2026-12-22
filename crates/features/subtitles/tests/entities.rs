//! Every table the `subtitles` slice owns round-trips through its entity on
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
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use mydia_subtitles::entities::{
    media_hashes, subtitle_provider_configs, subtitle_track_settings, subtitles,
};

fn id(text: &str) -> DbUuid {
    DbUuid(uuid::Uuid::parse_str(text).unwrap())
}

fn at(micros: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap() + chrono::Duration::microseconds(micros)
}

/// Parent rows in other slices' tables, in dependency order.
const PARENT_ROWS: &[&str] = &[
    "INSERT INTO media_items (id, type, title, inserted_at, updated_at, category_override, metadata_source_pinned) VALUES ('9277c678-ba97-50ff-99d9-d7c2624217e5', 'raw_type', 'raw_title', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z', TRUE, TRUE)",
    "INSERT INTO media_files (id, media_item_id, inserted_at, updated_at, analysis_attempts, segment_analysis_state, segment_analysis_attempts) VALUES ('30d50327-2f09-5263-8970-543457f9e71d', '9277c678-ba97-50ff-99d9-d7c2624217e5', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z', 2, 'raw_segment_analysis_state', 2)",
];

#[tokio::test]
async fn entities_load_from_baseline() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        execute_all(db, PARENT_ROWS).await;
        assert_entity_round_trip!(
            db,
            media_hashes,
            id("30d50327-2f09-5263-8970-543457f9e71d"),
            media_hashes::Model {
                media_file_id: id("30d50327-2f09-5263-8970-543457f9e71d"),
                opensubtitles_hash: "opensubtitles_hash".to_owned(),
                file_size: 1,
                calculated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, media_hashes::Entity).await;
        assert_entity_round_trip!(
            db,
            subtitle_provider_configs,
            id("9aacaf7a-d715-5d36-b4ee-2e12377f8a7d"),
            subtitle_provider_configs::Model {
                id: id("9aacaf7a-d715-5d36-b4ee-2e12377f8a7d"),
                name: "name".to_owned(),
                r#type: "type".to_owned(),
                enabled: true,
                priority: 1,
                username: Some("username".to_owned()),
                password: Some("password".to_owned()),
                api_key: Some("api_key".to_owned()),
                env_name: Some("env_name".to_owned()),
                connection_settings: Some("connection_settings".to_owned()),
                quota_remaining: Some(1),
                quota_total: Some(1),
                quota_reset_at: Some(UtcSeconds::new(at(0))),
                vip_status: true,
                updated_by_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, subtitle_provider_configs::Entity).await;
        assert_entity_round_trip!(
            db,
            subtitle_track_settings,
            id("8db5c203-b73f-5d18-b4d7-a9ee585d70cd"),
            subtitle_track_settings::Model {
                id: id("8db5c203-b73f-5d18-b4d7-a9ee585d70cd"),
                media_file_id: id("30d50327-2f09-5263-8970-543457f9e71d"),
                track_ref: "track_ref".to_owned(),
                offset_ms: 1,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                resync_state: Some("resync_state".to_owned()),
                resync_score: Some(DbFloat(1.0)),
                resync_at: Some(UtcSeconds::new(at(0))),
            }
        );
        assert_unique_keys_are_indexes(db, subtitle_track_settings::Entity).await;
        assert_entity_round_trip!(
            db,
            subtitles,
            id("f3ae906e-4907-53e4-9ed5-577015c37431"),
            subtitles::Model {
                id: id("f3ae906e-4907-53e4-9ed5-577015c37431"),
                media_file_id: id("30d50327-2f09-5263-8970-543457f9e71d"),
                language: "language".to_owned(),
                provider: "provider".to_owned(),
                subtitle_hash: "subtitle_hash".to_owned(),
                file_path: "file_path".to_owned(),
                format: "format".to_owned(),
                rating: Some(DbFloat(1.0)),
                download_count: Some(1),
                hearing_impaired: true,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                origin: "origin".to_owned(),
                forced: true,
            }
        );
        assert_unique_keys_are_indexes(db, subtitles::Entity).await;
    }
}
