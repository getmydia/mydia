//! `EpisodeSync.upsert_season_episodes/3`: the episode upsert reports the
//! episode title changes it wrote so refreshes can emit
//! `media_item.episode_titles_updated` and rewrite NFO sidecars.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup or assertion failure must fail the test"
)]

use std::sync::Arc;

use chrono::{NaiveDate, TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_library::Library;
use mydia_library::add::RefreshedMetadata;
use mydia_library::entities::{episodes, media_items};
use mydia_library::hooks::ProviderEpisode;
use sea_orm::EntityTrait as _;
use serde_json::json;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

fn episode(title: Option<&str>, season: i32, number: i32) -> ProviderEpisode {
    ProviderEpisode {
        season_number: season,
        episode_number: number,
        title: title.map(str::to_owned),
        air_date: NaiveDate::from_ymd_opt(2026, 1, 1),
        absolute_number: None,
        provider_episode_id: None,
        metadata_json: None,
    }
}

#[tokio::test]
async fn upsert_reports_only_real_title_changes() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let show_id = Uuid::from_u128(0x500);
        let existing_id = Uuid::from_u128(0x501);
        let rows = [
            format!(
                "INSERT INTO media_items (id, type, title, monitor_new_seasons, inserted_at, updated_at) \
                 VALUES ('{show_id}', 'tv_show', 'Show', 'all', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, \
                 title, air_date, inserted_at, updated_at) VALUES ('{existing_id}', \
                 '{show_id}', 1, 1, 'TBA ', '2026-01-01', '{TS}', '{TS}')"
            ),
        ];
        execute_all(db, &rows.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let library = Library::new(
            db.clone(),
            Arc::new(FixedClock::new(
                Utc.with_ymd_and_hms(2026, 2, 1, 0, 0, 0).unwrap(),
            )),
            EventBus::new(8),
        );

        let (count, changes) = library
            .upsert_episodes_with_title_changes(show_id, &[episode(Some("Pilot"), 1, 1)])
            .await
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].season, 1);
        assert_eq!(changes[0].episode, 1);
        assert_eq!(changes[0].old.as_deref(), Some("TBA "));
        assert_eq!(changes[0].new.as_deref(), Some("Pilot"));

        // Re-reading an identical title is not a change.
        let (_, changes) = library
            .upsert_episodes_with_title_changes(show_id, &[episode(Some("Pilot"), 1, 1)])
            .await
            .unwrap();
        assert!(changes.is_empty());

        // Whitespace-only differences are not changes.
        let (_, changes) = library
            .upsert_episodes_with_title_changes(show_id, &[episode(Some("Pilot "), 1, 1)])
            .await
            .unwrap();
        assert!(changes.is_empty());

        // A provider placeholder replacing a real title is not a change.
        let (_, changes) = library
            .upsert_episodes_with_title_changes(show_id, &[episode(Some("TBA"), 1, 1)])
            .await
            .unwrap();
        assert!(changes.is_empty());

        // A newly inserted episode does not count as a title change, while a
        // second episode with a real title does.
        let (count, changes) = library
            .upsert_episodes_with_title_changes(
                show_id,
                &[
                    episode(Some("Ep 2"), 1, 2),
                    episode(Some("Numbered"), 1, 3),
                    episode(Some("Real Later"), 1, 1),
                ],
            )
            .await
            .unwrap();
        assert_eq!(count, 3);
        assert_eq!(changes.len(), 1, "only the updated row changed");
        assert_eq!(changes[0].episode, 1);
        assert_eq!(changes[0].old.as_deref(), Some("TBA"));
        assert_eq!(changes[0].new.as_deref(), Some("Real Later"));
    }
}

/// A changeset without changes writes nothing in Elixir, and an update of no
/// audited field records no activity: a weekly refresh of an unchanged
/// library leaves its rows and its activity feed alone.
#[tokio::test]
async fn refreshing_unchanged_metadata_writes_and_records_nothing() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let show_id = Uuid::from_u128(0x600);
        let stored = r#"{"overview":"Old","vote_average":7.81,"genres":[]}"#;
        let rows = [
            format!(
                "INSERT INTO media_items (id, type, title, tvdb_id, category, metadata, inserted_at, updated_at) \
                 VALUES ('{show_id}', 'tv_show', 'Show', 5, 'tv_show', '{stored}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, \
                 air_date, absolute_number, provider_episode_id, metadata, inserted_at, updated_at) \
                 VALUES ('{}', '{show_id}', 1, 1, 'Pilot', '2026-01-01', 1, '9', \
                 '{{\"name\":\"Pilot\",\"runtime\":43}}', '{TS}', '{TS}')",
                Uuid::from_u128(0x601)
            ),
        ];
        execute_all(db, &rows.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let bus = EventBus::new(8);
        let mut records = bus.subscribe::<ActivityRecord>();
        let now = Utc.with_ymd_and_hms(2026, 9, 1, 0, 0, 0).unwrap();
        let library = Library::new(db.clone(), Arc::new(FixedClock::new(now)), bus);
        let refresh = async |metadata: &str| {
            library
                .apply_refreshed_metadata(
                    show_id,
                    RefreshedMetadata {
                        title: "Show".into(),
                        original_title: None,
                        year: None,
                        imdb_id: None,
                        metadata_json: Some(metadata.to_owned()),
                        tmdb_id: None,
                        tvdb_id: Some(5),
                        metadata_source: None,
                        content_rating_age: None,
                        reason: "Metadata refreshed".into(),
                        actor_type: "system".into(),
                        actor_id: "media_context".into(),
                    },
                )
                .await
                .unwrap();
            media_items::Entity::find_by_id(DbUuid(show_id))
                .one(db.conn())
                .await
                .unwrap()
                .unwrap()
        };

        // The same document in another key order: no write.
        let row = refresh(r#"{"genres":[],"vote_average":7.81,"overview":"Old"}"#).await;
        assert_eq!(
            row.updated_at.get().to_rfc3339(),
            "2026-08-18T21:01:36+00:00"
        );
        assert!(records.try_recv().is_err());
        // Vote drift is stored without an activity record.
        let row = refresh(r#"{"genres":[],"vote_average":7.84,"overview":"Old"}"#).await;
        assert_eq!(row.updated_at.get(), now);
        assert!(records.try_recv().is_err());
        // A visible field is recorded with what changed.
        refresh(r#"{"genres":["Drama"],"vote_average":7.84,"overview":"Old"}"#).await;
        assert_eq!(
            records.try_recv().unwrap().metadata,
            json!({
                "title": "Show",
                "media_type": "tv_show",
                "reason": "Metadata refreshed",
                "changes": {"metadata_fields": [{"field": "genres", "old": null, "new": 1}]},
            })
        );

        // The ids kept in their own columns are not a reason to write.
        let mut pilot = episode(Some("Pilot"), 1, 1);
        pilot.absolute_number = Some(1);
        pilot.provider_episode_id = Some("9".into());
        for (runtime, updated) in [
            (43, "2026-08-18T21:01:36+00:00"),
            (44, "2026-09-01T00:00:00+00:00"),
        ] {
            pilot.metadata_json = Some(format!(
                r#"{{"runtime":{runtime},"provider_episode_id":"9","absolute_number":1,"name":"Pilot"}}"#
            ));
            let (count, _) = library
                .upsert_episodes_with_title_changes(show_id, std::slice::from_ref(&pilot))
                .await
                .unwrap();
            assert_eq!(count, 1);
            let row = episodes::Entity::find()
                .one(db.conn())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.updated_at.get().to_rfc3339(), updated);
        }
    }
}
