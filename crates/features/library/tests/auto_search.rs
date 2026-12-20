//! `Library::partition_for_auto_search`: Elixir
//! `Media.partition_for_auto_search/1` for movies and TV shows, including the
//! file/download/monitoring/special-episode rules and restricted principals.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone as _, Utc};
use common::{Episode, File, Fixture, Item};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::auto_search::AutoSearchItem;
use mydia_library::hooks::{ActiveDownloads, DownloadActivity};
use uuid::Uuid;

/// 2026-06-15 02:00 UTC.
fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 15, 2, 0, 0).unwrap()
}

#[derive(Default)]
struct FakeDownloads {
    in_flight_items: HashSet<Uuid>,
    in_flight_episodes: HashSet<Uuid>,
    occupying_items: HashSet<Uuid>,
    occupying_episodes: HashSet<Uuid>,
}

#[async_trait]
impl DownloadActivity for FakeDownloads {
    async fn active(&self, _ids: &[Uuid]) -> Result<ActiveDownloads, String> {
        Ok(ActiveDownloads::default())
    }

    async fn in_flight_episodes(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(ids
            .iter()
            .filter(|i| self.in_flight_episodes.contains(i))
            .copied()
            .collect())
    }

    async fn in_flight_items(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(ids
            .iter()
            .filter(|i| self.in_flight_items.contains(i))
            .copied()
            .collect())
    }

    async fn occupying_episodes(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(ids
            .iter()
            .filter(|i| self.occupying_episodes.contains(i))
            .copied()
            .collect())
    }

    async fn occupying_items(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(ids
            .iter()
            .filter(|i| self.occupying_items.contains(i))
            .copied()
            .collect())
    }
}

fn lib(db: &Db, downloads: FakeDownloads) -> Library {
    Library::new(
        db.clone(),
        Arc::new(FixedClock::new(now())),
        EventBus::new(16),
    )
    .with_download_activity(Arc::new(downloads))
}

fn principal(role: Role, restrictions: Restrictions) -> Principal {
    Principal::new(
        Uuid::new_v4(),
        role,
        restrictions,
        None,
        AuthMethod::Session,
    )
}

fn user() -> Principal {
    principal(Role::User, Restrictions::default())
}

fn ids(items: &[AutoSearchItem]) -> Vec<Uuid> {
    items.iter().map(|item| item.id).collect()
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort();
    ids
}

#[tokio::test]
async fn partition_movies_by_files_monitoring_and_downloads() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);

        let movie = fx.insert_movie(Item::new("Movie")).await;
        let has_file = fx.insert_movie(Item::new("Has File")).await;
        fx.insert_movie_file(has_file, File::new()).await;
        let trashed = fx.insert_movie(Item::new("Trashed")).await;
        fx.insert_movie_file(trashed, File::new().trashed()).await;
        let extra = fx.insert_movie(Item::new("Extra")).await;
        fx.insert_movie_file(extra, File::new().extra("featurette"))
            .await;
        let occupied = fx.insert_movie(Item::new("Occupied")).await;
        let unmonitored = fx
            .insert_movie(Item::new("Unmonitored").monitored(false))
            .await;

        let lib = lib(
            db,
            FakeDownloads {
                in_flight_items: HashSet::from([occupied]),
                occupying_items: HashSet::from([occupied]),
                ..FakeDownloads::default()
            },
        );

        let partition = lib
            .partition_for_auto_search(
                &user(),
                &[movie, has_file, trashed, extra, occupied, unmonitored],
            )
            .await
            .unwrap();
        assert_eq!(
            ids(&partition.items),
            [movie, trashed, extra, unmonitored],
            "{backend:?}"
        );
        assert!(partition.items.iter().all(|item| item.kind == "movie"));
        assert_eq!(partition.skipped, 2);

        // Nonexistent and duplicate ids: absent ones count in neither list.
        let partition = lib
            .partition_for_auto_search(&user(), &[movie, movie, Uuid::new_v4()])
            .await
            .unwrap();
        assert_eq!(ids(&partition.items), [movie], "{backend:?}");
        assert_eq!(partition.skipped, 0);

        let empty = lib.partition_for_auto_search(&user(), &[]).await.unwrap();
        assert!(empty.items.is_empty());
        assert_eq!(empty.skipped, 0);
    }
}

#[tokio::test]
async fn partition_shows_by_monitoring_air_date_files_specials_and_downloads() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);

        // An aired, monitored, file-less episode qualifies the show.
        let qualifying = fx.insert_show(Item::new("Qualifying")).await;
        fx.insert_episode(qualifying, 1, Some("2026-06-14"), true)
            .await;

        let has_file = fx.insert_show(Item::new("Has File")).await;
        let ep = fx
            .insert_episode(has_file, 1, Some("2026-06-14"), true)
            .await;
        fx.insert_episode_file(&[ep], File::new()).await;

        let trashed = fx.insert_show(Item::new("Trashed File")).await;
        let ep = fx
            .insert_episode(trashed, 1, Some("2026-06-14"), true)
            .await;
        fx.insert_episode_file(&[ep], File::new().trashed()).await;

        let future = fx.insert_show(Item::new("Future")).await;
        fx.insert_episode(future, 1, Some("2026-06-16"), true).await;

        let no_air_date = fx.insert_show(Item::new("No Air Date")).await;
        fx.insert_episode(no_air_date, 1, None, true).await;

        let unmonitored_episode = fx.insert_show(Item::new("Unmonitored Episode")).await;
        fx.insert_episode(unmonitored_episode, 1, Some("2026-06-14"), false)
            .await;

        let unmonitored_show = fx
            .insert_show(Item::new("Unmonitored Show").monitored(false))
            .await;
        fx.insert_episode(unmonitored_show, 1, Some("2026-06-14"), true)
            .await;

        let occupied = fx.insert_show(Item::new("Occupied")).await;
        let occupied_ep = fx
            .insert_episode(occupied, 1, Some("2026-06-14"), true)
            .await;

        let special = fx.insert_show(Item::new("Special")).await;
        fx.insert_episode_with(special, &Episode::new(0, 1).aired("2026-06-14"))
            .await;

        let several = fx.insert_show(Item::new("Several")).await;
        let filed = fx
            .insert_episode(several, 1, Some("2026-06-14"), true)
            .await;
        fx.insert_episode_file(&[filed], File::new()).await;
        fx.insert_episode(several, 2, Some("2026-06-14"), true)
            .await;
        fx.insert_episode(several, 3, Some("2026-06-15"), true)
            .await;

        let lib = lib(
            db,
            FakeDownloads {
                in_flight_episodes: HashSet::from([occupied_ep]),
                occupying_episodes: HashSet::from([occupied_ep]),
                ..FakeDownloads::default()
            },
        );

        let partition = lib
            .partition_for_auto_search(
                &user(),
                &[
                    qualifying,
                    has_file,
                    trashed,
                    future,
                    no_air_date,
                    unmonitored_episode,
                    unmonitored_show,
                    occupied,
                    special,
                    several,
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            sorted(ids(&partition.items)),
            sorted(vec![qualifying, trashed, several]),
            "{backend:?}"
        );
        assert!(partition.items.iter().all(|item| item.kind == "tv_show"));
        assert_eq!(partition.skipped, 7);
    }
}

#[tokio::test]
async fn partition_counts_movies_and_shows_together_and_respects_restrictions() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);

        let movie = fx.insert_movie(Item::new("Movie")).await;
        let complete_movie = fx.insert_movie(Item::new("Complete Movie")).await;
        fx.insert_movie_file(complete_movie, File::new()).await;
        let show = fx
            .insert_show(Item::new("Visible Show").category("tv_show"))
            .await;
        fx.insert_episode(show, 1, Some("2026-06-14"), true).await;
        let complete_show = fx
            .insert_show(Item::new("Complete Show").category("tv_show"))
            .await;
        let complete_ep = fx
            .insert_episode(complete_show, 1, Some("2026-06-14"), true)
            .await;
        fx.insert_episode_file(&[complete_ep], File::new()).await;
        let hidden = fx.insert_show(Item::new("Hidden")).await;
        fx.insert_episode(hidden, 1, Some("2026-06-14"), true).await;

        let lib = lib(db, FakeDownloads::default());
        let all = lib
            .partition_for_auto_search(
                &user(),
                &[movie, complete_movie, show, complete_show, hidden],
            )
            .await
            .unwrap();
        assert_eq!(
            sorted(ids(&all.items)),
            sorted(vec![movie, show, hidden]),
            "{backend:?}"
        );
        assert_eq!(all.skipped, 2);

        // A restricted editor does not see the hidden show; it is counted in
        // neither the items nor the skipped count.
        let restricted = principal(
            Role::User,
            Restrictions::new(Some(vec!["tv_show".to_owned()]), None),
        );
        let visible = lib
            .partition_for_auto_search(
                &restricted,
                &[movie, complete_movie, show, complete_show, hidden],
            )
            .await
            .unwrap();
        assert_eq!(ids(&visible.items), [show], "{backend:?}");
        assert_eq!(visible.skipped, 1);
    }
}

/// A download queued for removal is no longer in flight but still occupies
/// (`Download.occupying/1` ignores `removal_requested_at` and
/// `client_removed_at`), so the batch search skips its item.
#[tokio::test]
async fn partition_skips_items_with_a_download_queued_for_removal() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);

        let movie = fx.insert_movie(Item::new("Removal Queued")).await;
        let show = fx.insert_show(Item::new("Removal Queued Show")).await;
        let episode = fx.insert_episode(show, 1, Some("2026-06-14"), true).await;

        let lib = lib(
            db,
            FakeDownloads {
                occupying_items: HashSet::from([movie]),
                occupying_episodes: HashSet::from([episode]),
                ..FakeDownloads::default()
            },
        );

        let partition = lib
            .partition_for_auto_search(&user(), &[movie, show])
            .await
            .unwrap();
        assert!(partition.items.is_empty(), "{backend:?}");
        assert_eq!(partition.skipped, 2);
    }
}
