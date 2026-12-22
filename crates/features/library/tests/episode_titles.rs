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
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::hooks::ProviderEpisode;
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
