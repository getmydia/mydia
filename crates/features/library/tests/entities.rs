//! Every table the `library` slice owns round-trips through its entity on
//! every backend, against the baseline schema. Rows in other slices' tables
//! that foreign keys need are inserted with raw SQL.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test; one row per table"
)]

use chrono::NaiveDate;
use chrono::{DateTime, TimeZone as _, Utc};
use mydia_db::assert_entity_round_trip;
use mydia_db::harness::{TestDb, assert_unique_keys_are_indexes, backends, execute_all};
use mydia_db::types::{DbDate, DbFloat, DbUuid, UtcSeconds};
use mydia_library::entities::{
    episodes, import_candidates, import_run_files, import_runs, media_file_episodes, media_files,
    media_items, media_segments, storage_backends,
};
use mydia_library::imports::run_files;

fn id(text: &str) -> DbUuid {
    DbUuid(uuid::Uuid::parse_str(text).unwrap())
}

fn at(micros: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap() + chrono::Duration::microseconds(micros)
}

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 8, 18).unwrap()
}

/// Parent rows in other slices' tables, in dependency order.
const PARENT_ROWS: &[&str] = &[
    "INSERT INTO library_paths (id, path, type, inserted_at, updated_at, from_env, disabled, write_nfo, tv_metadata_source, default_for_movies, default_for_series) VALUES ('a250c5e7-4dce-5055-87c6-73ea8a8a1a04', 'raw_path', 'movies', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z', TRUE, TRUE, TRUE, 'raw_tv_metadata_source', TRUE, TRUE)",
];

#[tokio::test]
async fn entities_load_from_baseline() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        mydia_db::migrate(db, run_files::migrations())
            .await
            .unwrap();
        execute_all(db, PARENT_ROWS).await;
        assert_entity_round_trip!(
            db,
            media_items,
            id("ae18a163-823d-5604-94d4-f9c8681f0712"),
            media_items::Model {
                id: id("ae18a163-823d-5604-94d4-f9c8681f0712"),
                r#type: "type".to_owned(),
                title: "title".to_owned(),
                original_title: Some("original_title".to_owned()),
                year: Some(1),
                tmdb_id: Some(1),
                imdb_id: Some("imdb_id".to_owned()),
                metadata: Some("metadata".to_owned()),
                monitored: Some(true),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                quality_profile_id: None,
                category: Some("category".to_owned()),
                category_override: true,
                seasons_refreshed_at: Some(UtcSeconds::new(at(0))),
                tvdb_id: Some(1),
                metadata_source: Some("metadata_source".to_owned()),
                last_upgrade_check_at: Some(UtcSeconds::new(at(0))),
                library_path_id: None,
                monitor_new_seasons: Some("monitor_new_seasons".to_owned()),
                season_order: Some("season_order".to_owned()),
                content_rating_age: Some(1),
                last_language_check_at: Some(UtcSeconds::new(at(0))),
                download_audio_language: Some("download_audio_language".to_owned()),
                metadata_source_pinned: true,
                poster_override: Some("poster_override".to_owned()),
                minimum_availability: Some("minimum_availability".to_owned()),
            }
        );
        assert_unique_keys_are_indexes(db, media_items::Entity).await;
        assert_entity_round_trip!(
            db,
            episodes,
            id("09131a22-3668-5b2e-b88c-d7210c578720"),
            episodes::Model {
                id: id("09131a22-3668-5b2e-b88c-d7210c578720"),
                media_item_id: id("ae18a163-823d-5604-94d4-f9c8681f0712"),
                season_number: 1,
                episode_number: 1,
                title: Some("title".to_owned()),
                air_date: Some(DbDate(day())),
                metadata: Some("metadata".to_owned()),
                monitored: Some(true),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                last_upgrade_check_at: Some(UtcSeconds::new(at(0))),
                absolute_number: Some(1),
                provider_episode_id: Some("provider_episode_id".to_owned()),
                last_language_check_at: Some(UtcSeconds::new(at(0))),
            }
        );
        assert_unique_keys_are_indexes(db, episodes::Entity).await;
        assert_entity_round_trip!(
            db,
            import_candidates,
            id("18496323-e4e8-5ceb-8c08-4f3ac019774e"),
            import_candidates::Model {
                id: id("18496323-e4e8-5ceb-8c08-4f3ac019774e"),
                library_path_id: id("a250c5e7-4dce-5055-87c6-73ea8a8a1a04"),
                relative_path: "relative_path".to_owned(),
                anchor_key: "anchor_key".to_owned(),
                size: Some(1),
                mtime: Some(UtcSeconds::new(at(0))),
                parsed_info: Some("parsed_info".to_owned()),
                provider_type: Some("provider_type".to_owned()),
                provider_id: Some("provider_id".to_owned()),
                title: Some("title".to_owned()),
                year: Some(1),
                media_type: Some("media_type".to_owned()),
                confidence: Some(DbFloat(1.0)),
                attempts: 1,
                last_error: Some("last_error".to_owned()),
                next_retry_at: Some(UtcSeconds::new(at(0))),
                dismissed_at: Some(UtcSeconds::new(at(0))),
                discovered_at: UtcSeconds::new(at(0)),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                queued_op: Some("queued_op".to_owned()),
                queued_at: Some(UtcSeconds::new(at(0))),
                queue_error: Some("queue_error".to_owned()),
                returned_at: Some(UtcSeconds::new(at(0))),
            }
        );
        assert_unique_keys_are_indexes(db, import_candidates::Entity).await;
        assert_entity_round_trip!(
            db,
            import_runs,
            id("829eafdf-0268-504e-8b8f-f820fbcd430c"),
            import_runs::Model {
                id: id("829eafdf-0268-504e-8b8f-f820fbcd430c"),
                library_path_id: id("a250c5e7-4dce-5055-87c6-73ea8a8a1a04"),
                user_id: None,
                mode: "mode".to_owned(),
                status: "status".to_owned(),
                phase: "phase".to_owned(),
                files_discovered: 1,
                files_matched: 1,
                files_linked: 1,
                current_file: Some("current_file".to_owned()),
                error: Some("error".to_owned()),
                started_at: Some(UtcSeconds::new(at(0))),
                finished_at: Some(UtcSeconds::new(at(0))),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, import_runs::Entity).await;
        assert_entity_round_trip!(
            db,
            media_files,
            id("2a2271a7-4891-5917-a109-2444b305b226"),
            media_files::Model {
                id: id("2a2271a7-4891-5917-a109-2444b305b226"),
                media_item_id: Some(id("ae18a163-823d-5604-94d4-f9c8681f0712")),
                episode_id: Some(id("09131a22-3668-5b2e-b88c-d7210c578720")),
                path: Some("path".to_owned()),
                size: Some(1),
                quality_profile_id: None,
                resolution: Some("resolution".to_owned()),
                codec: Some("codec".to_owned()),
                hdr_format: Some("hdr_format".to_owned()),
                audio_codec: Some("audio_codec".to_owned()),
                bitrate: Some(1),
                verified_at: Some(UtcSeconds::new(at(0))),
                metadata: Some("metadata".to_owned()),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
                library_path_id: None,
                relative_path: Some("relative_path".to_owned()),
                cover_blob: Some("cover_blob".to_owned()),
                sprite_blob: Some("sprite_blob".to_owned()),
                vtt_blob: Some("vtt_blob".to_owned()),
                preview_blob: Some("preview_blob".to_owned()),
                phash: Some("phash".to_owned()),
                generated_at: Some(UtcSeconds::new(at(0))),
                trashed_at: Some(UtcSeconds::new(at(0))),
                analyzed_at: Some(UtcSeconds::new(at(0))),
                analysis_attempts: 1,
                last_analysis_error: Some("last_analysis_error".to_owned()),
                supersedes_media_file_id: None,
                segment_analysis_state: "segment_analysis_state".to_owned(),
                segments_analyzed_at: Some(UtcSeconds::new(at(0))),
                segment_analysis_attempts: 1,
                last_segment_analysis_error: Some("last_segment_analysis_error".to_owned()),
                fingerprint_blob: Some("fingerprint_blob".to_owned()),
                dolby_vision_profile: Some(1),
                dolby_vision_bl_compat_id: Some(1),
                hdr_backfilled_at: Some(UtcSeconds::new(at(0))),
                extra_kind: Some("extra_kind".to_owned()),
                extra_source: Some("extra_source".to_owned()),
                extra_checked_at: Some(UtcSeconds::new(at(0))),
                trashed_reason: Some("trashed_reason".to_owned()),
            }
        );
        assert_unique_keys_are_indexes(db, media_files::Entity).await;
        assert_entity_round_trip!(
            db,
            import_run_files,
            id("2a2271a7-4891-5917-a109-2444b305b226"),
            import_run_files::Model {
                media_file_id: id("2a2271a7-4891-5917-a109-2444b305b226"),
                import_run_id: id("829eafdf-0268-504e-8b8f-f820fbcd430c"),
            }
        );
        assert_unique_keys_are_indexes(db, import_run_files::Entity).await;
        assert_entity_round_trip!(
            db,
            media_file_episodes,
            id("5d4f4d1f-9f29-5a38-b8b0-6f1c102d30a7"),
            media_file_episodes::Model {
                id: id("5d4f4d1f-9f29-5a38-b8b0-6f1c102d30a7"),
                media_file_id: id("2a2271a7-4891-5917-a109-2444b305b226"),
                episode_id: id("09131a22-3668-5b2e-b88c-d7210c578720"),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, media_file_episodes::Entity).await;
        assert_entity_round_trip!(
            db,
            media_segments,
            id("54a5e114-6cbc-5ecd-985d-cc677bf50baf"),
            media_segments::Model {
                id: id("54a5e114-6cbc-5ecd-985d-cc677bf50baf"),
                media_file_id: id("2a2271a7-4891-5917-a109-2444b305b226"),
                r#type: "type".to_owned(),
                start_ms: 1,
                end_ms: 1,
                source: "source".to_owned(),
                confidence: DbFloat(1.0),
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, media_segments::Entity).await;
        assert_entity_round_trip!(
            db,
            storage_backends,
            id("22e8b988-3f3f-537f-a992-4a6bc945e775"),
            storage_backends::Model {
                id: id("22e8b988-3f3f-537f-a992-4a6bc945e775"),
                name: "name".to_owned(),
                endpoint: Some("endpoint".to_owned()),
                region: "region".to_owned(),
                bucket: "bucket".to_owned(),
                access_key_id: "access_key_id".to_owned(),
                secret_access_key: "secret_access_key".to_owned(),
                path_style: true,
                updated_by_id: None,
                inserted_at: UtcSeconds::new(at(0)),
                updated_at: UtcSeconds::new(at(0)),
            }
        );
        assert_unique_keys_are_indexes(db, storage_backends::Entity).await;
    }
}
