//! Every table the `streaming` slice owns round-trips through its entity on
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
use mydia_streaming::entities::{
    audio_language_preferences, continue_watching_dismissals, playback_progress,
    subtitle_language_preferences, transcode_jobs,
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
            audio_language_preferences,
            id("82b07795-738d-5c8f-b6a0-8f11867448d2"),
            audio_language_preferences::Model {
                id: id("82b07795-738d-5c8f-b6a0-8f11867448d2"),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                media_item_id: id("9277c678-ba97-50ff-99d9-d7c2624217e5"),
                language: "language".to_owned(),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, audio_language_preferences::Entity).await;
        assert_entity_round_trip!(
            db,
            continue_watching_dismissals,
            id("beca8f97-57e5-5d07-b59c-2ce05d5e9ecd"),
            continue_watching_dismissals::Model {
                id: id("beca8f97-57e5-5d07-b59c-2ce05d5e9ecd"),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                media_item_id: id("9277c678-ba97-50ff-99d9-d7c2624217e5"),
                dismissed_at: UtcSeconds::new(at(0)),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, continue_watching_dismissals::Entity).await;
        assert_entity_round_trip!(
            db,
            playback_progress,
            id("00488975-edd9-568a-be87-3a0f00b2de97"),
            playback_progress::Model {
                id: id("00488975-edd9-568a-be87-3a0f00b2de97"),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                media_item_id: None,
                episode_id: None,
                position_seconds: 1,
                duration_seconds: 1,
                completion_percentage: DbFloat(1.0),
                watched: Some(true),
                last_watched_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                last_write_origin: Some("last_write_origin".to_owned()),
            }
        );
        assert_unique_keys_are_indexes(db, playback_progress::Entity).await;
        assert_entity_round_trip!(
            db,
            subtitle_language_preferences,
            id("689074db-b609-5d79-9451-a9622b390962"),
            subtitle_language_preferences::Model {
                id: id("689074db-b609-5d79-9451-a9622b390962"),
                user_id: id("d2432f96-d24d-5cfe-9a65-4aadc6736888"),
                media_item_id: id("9277c678-ba97-50ff-99d9-d7c2624217e5"),
                mode: "mode".to_owned(),
                language: Some("language".to_owned()),
                forced: true,
                hearing_impaired: true,
                track_title: Some("track_title".to_owned()),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, subtitle_language_preferences::Entity).await;
        assert_entity_round_trip!(
            db,
            transcode_jobs,
            id("d58c04df-0dc8-5e81-9bee-d3b3a8d6465e"),
            transcode_jobs::Model {
                id: id("d58c04df-0dc8-5e81-9bee-d3b3a8d6465e"),
                media_file_id: id("30d50327-2f09-5263-8970-543457f9e71d"),
                resolution: "resolution".to_owned(),
                status: "status".to_owned(),
                progress: Some(DbFloat(1.0)),
                output_path: Some("output_path".to_owned()),
                file_size: Some(1),
                error: Some("error".to_owned()),
                started_at: Some(UtcSeconds::new(at(0))),
                completed_at: Some(UtcSeconds::new(at(0))),
                last_accessed_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                r#type: "type".to_owned(),
                user_id: None,
            }
        );
        assert_unique_keys_are_indexes(db, transcode_jobs::Entity).await;
    }
}
