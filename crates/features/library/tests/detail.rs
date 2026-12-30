//! `Library::detail`, the monitoring edits and the legacy
//! `/api/v1/media/:id` body on both backends: season grouping and episode
//! status, restrictions (hidden items are not found), edit permissions, the
//! audit records, Elixir's monitoring presets, and the legacy shape.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone as _, Utc};
use common::{Episode, File, Fixture, Item, TS};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_core::error::{Classify as _, ErrorKind};
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_library::edits::{ItemChanges, ItemUpdated, MonitoringPreset, NewSeasons};
use mydia_library::entities::{episodes, media_items};
use mydia_library::hooks::{ActiveDownloads, DownloadActivity, ProviderEpisode};
use mydia_library::listing::Status;
use mydia_library::{Library, LibraryError};
use sea_orm::{EntityTrait as _, QueryOrder as _};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::TryRecvError;
use uuid::Uuid;

/// 2026-06-15 02:00 UTC.
fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 15, 2, 0, 0).unwrap()
}

fn lib(db: &Db) -> Library {
    lib_on(db, EventBus::new(64))
}

fn lib_on(db: &Db, bus: EventBus) -> Library {
    Library::new(db.clone(), Arc::new(FixedClock::new(now())), bus)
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

fn restricted(categories: &[&str]) -> Principal {
    let cats = categories.iter().map(|s| (*s).to_owned()).collect();
    principal(Role::User, Restrictions::new(Some(cats), None))
}

fn kind<T: std::fmt::Debug>(r: Result<T, LibraryError>) -> ErrorKind {
    r.unwrap_err().kind()
}

/// Episodes in flight, for the `downloading` status.
struct InFlight(HashSet<Uuid>);

#[async_trait]
impl DownloadActivity for InFlight {
    async fn active(&self, _ids: &[Uuid]) -> Result<ActiveDownloads, String> {
        Ok(ActiveDownloads::default())
    }

    async fn in_flight_episodes(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(ids.iter().filter(|i| self.0.contains(i)).copied().collect())
    }

    async fn in_flight_items(&self, _ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn occupying_episodes(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(ids.iter().filter(|i| self.0.contains(i)).copied().collect())
    }

    async fn occupying_items(&self, _ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }
}

#[tokio::test]
async fn detail_groups_seasons_desc_and_episode_status() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let cast: Vec<Value> = (0..10)
            .map(|i| json!({"name": format!("Actor {i}"), "character": "C", "profile_path": "/a.jpg", "order": i}))
            .collect();
        let show = fx
            .insert_show(Item::new("Show").year(2020).category("tv_show").metadata(json!({
                "overview": "A show.",
                "genres": ["Drama", {"id": 1, "name": "Crime"}, 7],
                "episode_run_time": [45],
                "runtime": 45,
                "vote_average": 8.25,
                "first_air_date": "2020-01-05",
                "content_rating": "TV-MA",
                "status": "Returning Series",
                "poster_path": "/poster.jpg",
                "backdrop_path": "/backdrop.jpg",
                "imdb_id": "tt1",
                "cast": cast,
                "crew": [
                    {"name": "D", "job": "Director"},
                    {"name": "D", "job": "Director"},
                    {"name": "G", "job": "Gaffer"},
                    {"name": "W", "job": "Writer"},
                    {"name": "P1", "job": "Producer"},
                    {"name": "P2", "job": "Executive Producer"},
                    {"name": "S", "job": "Screenplay"},
                    {"name": "P3", "job": "Producer"},
                    {"name": "P4", "job": "Producer"}
                ],
                "videos": [
                    {"key": "yt1", "name": "Trailer", "site": "YouTube", "type": "Trailer", "official": true},
                    {"key": "v1", "name": "Vimeo", "site": "Vimeo", "type": "Trailer"},
                    {"key": "", "name": "Empty", "site": "YouTube", "type": "Teaser"}
                ]
            })))
            .await;
        execute_all(
            db,
            &[&format!(
                "UPDATE media_items SET tmdb_id = 10, tvdb_id = 20, poster_override = '/override.jpg' \
                 WHERE id = '{show}'"
            )],
        )
        .await;
        let s1e1 = fx
            .insert_episode_with(
                show,
                &Episode::new(1, 1)
                    .title("Pilot")
                    .aired("2026-01-01")
                    .metadata(json!({"overview": "First.", "still_path": "/s1.jpg"})),
            )
            .await;
        let s1e2 = fx
            .insert_episode_with(show, &Episode::new(1, 2).aired("2026-01-08"))
            .await;
        let s1e3 = fx
            .insert_episode_with(
                show,
                &Episode::new(1, 3).aired("2026-07-01").monitored(false),
            )
            .await;
        let s1e4 = fx
            .insert_episode_with(show, &Episode::new(1, 4).aired("2026-01-15"))
            .await;
        let s2e1 = fx.insert_episode_with(show, &Episode::new(2, 1)).await;
        let s0e1 = fx
            .insert_episode_with(show, &Episode::new(0, 1).aired("2025-01-01"))
            .await;
        let f1 = fx
            .insert_episode_file(&[s1e1], File::new().resolution("1080p").size(100))
            .await;
        // A trashed file does not make an episode downloaded.
        fx.insert_episode_file(&[s1e4], File::new().size(50).trashed())
            .await;
        // Season 0: one file.
        let f2 = fx
            .insert_episode_file(&[s0e1], File::new().resolution("720p").size(30))
            .await;
        let own = fx
            .insert_movie_file(show, File::new().resolution("2160p").size(7))
            .await;
        fx.insert_movie_file(show, File::new().size(9).trashed())
            .await;
        let hook = Arc::new(InFlight(HashSet::from([s1e2])));

        let detail = lib(db)
            .with_download_activity(hook)
            .detail(&user(), show)
            .await
            .unwrap();

        assert_eq!(detail.id, show);
        assert_eq!(detail.title, "Show");
        assert_eq!(detail.year, Some(2020));
        assert!(detail.monitored);
        assert_eq!(detail.category.as_deref(), Some("tv_show"));
        assert!(!detail.category_override);
        assert_eq!(detail.tmdb_id, Some(10));
        assert_eq!(detail.tvdb_id, Some(20));
        assert_eq!(detail.imdb_id.as_deref(), Some("tt1"));
        assert_eq!(detail.overview.as_deref(), Some("A show."));
        assert_eq!(detail.genres, vec!["Drama", "Crime"]);
        assert_eq!(detail.runtime, Some(45));
        assert_eq!(detail.vote_average, Some(8.25));
        assert_eq!(
            detail.first_air_date.map(|d| d.to_string()).as_deref(),
            Some("2020-01-05")
        );
        assert_eq!(detail.release_date, None);
        assert_eq!(detail.content_rating.as_deref(), Some("TV-MA"));
        assert_eq!(detail.status.as_deref(), Some("Returning Series"));
        assert_eq!(detail.poster_path.as_deref(), Some("/override.jpg"));
        assert_eq!(detail.backdrop_path.as_deref(), Some("/backdrop.jpg"));
        assert_eq!(detail.cast.len(), 8);
        assert_eq!(detail.cast[0].name, "Actor 0");
        assert_eq!(detail.cast[7].name, "Actor 7");
        let crew: Vec<(&str, &str)> = detail
            .crew
            .iter()
            .map(|c| (c.name.as_str(), c.job.as_str()))
            .collect();
        assert_eq!(
            crew,
            vec![
                ("D", "Director"),
                ("W", "Writer"),
                ("P1", "Producer"),
                ("P2", "Executive Producer"),
                ("S", "Screenplay"),
                ("P3", "Producer"),
            ]
        );
        assert_eq!(detail.videos.len(), 1);
        assert_eq!(detail.videos[0].key, "yt1");

        let seasons: Vec<i32> = detail.seasons.iter().map(|s| s.season_number).collect();
        assert_eq!(seasons, vec![2, 1, 0], "{backend:?}");
        let s1 = &detail.seasons[1];
        let numbers: Vec<i32> = s1.episodes.iter().map(|e| e.episode_number).collect();
        assert_eq!(numbers, vec![4, 3, 2, 1]);
        let statuses: Vec<Status> = s1.episodes.iter().map(|e| e.status).collect();
        assert_eq!(
            statuses,
            vec![
                Status::Missing,
                Status::Upcoming,
                Status::Downloading,
                Status::Downloaded
            ]
        );
        assert_eq!((s1.available, s1.total, s1.size), (1, 4, 100));
        let pilot = &s1.episodes[3];
        assert_eq!(pilot.id, s1e1);
        assert_eq!(pilot.title.as_deref(), Some("Pilot"));
        assert_eq!(pilot.overview.as_deref(), Some("First."));
        assert_eq!(pilot.still_path.as_deref(), Some("/s1.jpg"));
        assert_eq!(
            pilot.air_date.map(|d| d.to_string()).as_deref(),
            Some("2026-01-01")
        );
        assert!(pilot.monitored);
        assert_eq!(pilot.files.len(), 1);
        assert_eq!(pilot.files[0].id, f1);
        assert_eq!(pilot.files[0].resolution.as_deref(), Some("1080p"));
        assert_eq!(pilot.files[0].size, Some(100));
        assert!(!s1.episodes[1].monitored);
        assert_eq!(s1.episodes[1].id, s1e3);
        assert_eq!(s1.episodes[2].id, s1e2);
        assert!(s1.episodes[0].files.is_empty(), "trashed file hidden");
        let s2 = &detail.seasons[0];
        assert_eq!(s2.episodes[0].id, s2e1);
        assert_eq!(s2.episodes[0].status, Status::Tba);
        assert_eq!((s2.available, s2.total, s2.size), (0, 1, 0));
        let s0 = &detail.seasons[2];
        assert_eq!(s0.episodes[0].id, s0e1);
        assert_eq!(s0.episodes[0].files[0].id, f2);
        assert_eq!((s0.available, s0.total, s0.size), (1, 1, 30));

        let files: Vec<(Uuid, Option<i64>)> = detail.files.iter().map(|f| (f.id, f.size)).collect();
        assert_eq!(files, vec![(own, Some(7))]);

        // A movie: no seasons; release date from the metadata.
        let movie = fx
            .insert_movie(
                Item::new("Film").metadata(json!({"release_date": "2027-01-01", "genres": "bad"})),
            )
            .await;
        let detail = lib(db).detail(&user(), movie).await.unwrap();
        assert!(detail.seasons.is_empty());
        assert!(detail.genres.is_empty());
        assert_eq!(
            detail.release_date.map(|d| d.to_string()).as_deref(),
            Some("2027-01-01")
        );
        assert_eq!(detail.availability.state, Status::Upcoming);
    }
}

#[tokio::test]
async fn restricted_user_detail_is_not_found() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let anime = fx
            .insert_movie(Item::new("Anime").category("anime_movie"))
            .await;
        let film = fx.insert_movie(Item::new("Film").category("movie")).await;
        let p = restricted(&["movie"]);
        assert_eq!(kind(lib(db).detail(&p, anime).await), ErrorKind::NotFound);
        assert_eq!(lib(db).detail(&p, film).await.unwrap().title, "Film");
        assert_eq!(
            kind(lib(db).detail(&user(), Uuid::new_v4()).await),
            ErrorKind::NotFound
        );
        assert_eq!(lib(db).detail(&user(), anime).await.unwrap().title, "Anime");
    }
}

async fn monitored_flags(db: &Db, show: Uuid) -> BTreeMap<(i32, i32), bool> {
    episodes::Entity::find()
        .order_by_asc(episodes::Column::SeasonNumber)
        .all(db.conn())
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.media_item_id.0 == show)
        .map(|e| {
            (
                (e.season_number, e.episode_number),
                e.monitored == Some(true),
            )
        })
        .collect()
}

async fn item(db: &Db, id: Uuid) -> media_items::Model {
    media_items::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn guest_cannot_edit() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let show = fx.insert_show(Item::new("Show")).await;
        let ep = fx.insert_episode(show, 1, Some("2026-01-01"), true).await;
        for role in [Role::Guest, Role::Readonly] {
            let p = principal(role, Restrictions::default());
            let l = lib(db);
            assert_eq!(
                kind(l.set_monitored(&p, show, false).await),
                ErrorKind::Forbidden
            );
            assert_eq!(
                kind(l.set_monitor_new_seasons(&p, show, NewSeasons::None).await),
                ErrorKind::Forbidden
            );
            assert_eq!(
                kind(l.set_category(&p, show, "anime_series").await),
                ErrorKind::Forbidden
            );
            assert_eq!(kind(l.reset_category(&p, show).await), ErrorKind::Forbidden);
            assert_eq!(
                kind(l.set_episode_monitored(&p, ep, false).await),
                ErrorKind::Forbidden
            );
            assert_eq!(
                kind(l.set_season_monitored(&p, show, 1, false).await),
                ErrorKind::Forbidden
            );
            assert_eq!(
                kind(
                    l.apply_episode_monitoring(&p, show, MonitoringPreset::None)
                        .await
                ),
                ErrorKind::Forbidden
            );
            assert_eq!(
                kind(l.set_items_monitored(&p, &[show], false).await),
                ErrorKind::Forbidden
            );
            // Reading is fine.
            assert!(l.detail(&p, show).await.is_ok());
        }
        assert_eq!(item(db, show).await.monitored, Some(true));
        assert!(monitored_flags(db, show).await[&(1, 1)]);
    }
}

#[tokio::test]
async fn restricted_user_cannot_edit_hidden_episode() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let hidden = fx
            .insert_show(Item::new("Hidden").category("anime_series"))
            .await;
        let visible = fx
            .insert_show(Item::new("Visible").category("tv_show"))
            .await;
        let hidden_ep = fx.insert_episode(hidden, 1, Some("2026-01-01"), true).await;
        let visible_ep = fx
            .insert_episode(visible, 1, Some("2026-01-01"), true)
            .await;
        let p = restricted(&["tv_show"]);
        let bus = EventBus::new(64);
        let mut records = bus.subscribe::<ActivityRecord>();
        let mut updates = bus.subscribe::<ItemUpdated>();
        let l = lib_on(db, bus.clone());
        assert_eq!(
            kind(l.set_category(&p, hidden, "tv_show").await),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(l.reset_category(&p, hidden).await),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(l.set_episode_monitored(&p, hidden_ep, false).await),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(l.set_monitored(&p, hidden, false).await),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(l.set_season_monitored(&p, hidden, 1, false).await),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(
                l.apply_episode_monitoring(&p, hidden, MonitoringPreset::None)
                    .await
            ),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(l.set_episode_monitored(&p, Uuid::new_v4(), false).await),
            ErrorKind::NotFound
        );
        // The batch skips what the user cannot see.
        assert_eq!(
            l.set_items_monitored(&p, &[hidden, visible], false)
                .await
                .unwrap(),
            1
        );
        let hidden_row = item(db, hidden).await;
        assert_eq!(hidden_row.monitored, Some(true));
        assert_eq!(
            hidden_row.updated_at.get().to_rfc3339(),
            "2026-08-18T21:01:36+00:00"
        );
        assert_eq!(item(db, visible).await.monitored, Some(false));
        assert!(monitored_flags(db, hidden).await[&(1, 1)]);
        // Only the visible item was recorded and announced; nothing for the
        // refused edits.
        let r = record(&mut records);
        assert_eq!(r.kind, "media_item.monitoring_changed");
        assert_eq!(r.resource_id, Some(visible));
        assert!(matches!(records.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(updates.try_recv().unwrap(), ItemUpdated { id: visible });
        assert!(matches!(updates.try_recv(), Err(TryRecvError::Empty)));

        l.set_episode_monitored(&p, visible_ep, false)
            .await
            .unwrap();
        assert!(!monitored_flags(db, visible).await[&(1, 1)]);
    }
}

fn record(rx: &mut tokio::sync::broadcast::Receiver<ActivityRecord>) -> ActivityRecord {
    rx.try_recv().unwrap()
}

#[tokio::test]
async fn monitor_edit_publishes_activity_record_with_changes() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let show = fx.insert_show(Item::new("Show").category("tv_show")).await;
        execute_all(
            db,
            &[&format!(
                "UPDATE media_items SET monitor_new_seasons = 'all' WHERE id = '{show}'"
            )],
        )
        .await;
        let bus = EventBus::new(32);
        let mut records = bus.subscribe::<ActivityRecord>();
        let mut updates = bus.subscribe::<ItemUpdated>();
        let l = lib_on(db, bus.clone());
        let p = user();
        let expected_as = |actor_id: &str, reason: &str, changes: Option<Value>| {
            let mut metadata = json!({"title": "Show", "media_type": "tv_show", "reason": reason});
            if let Some(c) = changes {
                metadata["changes"] = c;
            }
            ActivityRecord {
                category: "media".into(),
                kind: "media_item.updated".into(),
                actor_type: Some("user".into()),
                actor_id: Some(actor_id.to_owned()),
                resource_type: Some("media_item".into()),
                resource_id: Some(show),
                severity: Severity::Info,
                metadata,
            }
        };
        let expected = |reason: &str, changes: Option<Value>| {
            expected_as(&p.user_id.to_string(), reason, changes)
        };
        let none = |rx: &mut tokio::sync::broadcast::Receiver<ActivityRecord>| {
            matches!(rx.try_recv(), Err(TryRecvError::Empty))
        };

        l.set_monitored(&p, show, false).await.unwrap();
        assert_eq!(
            record(&mut records),
            expected(
                "Monitoring disabled",
                Some(json!({"monitored": {"old": true, "new": false}}))
            )
        );
        assert_eq!(updates.try_recv().unwrap(), ItemUpdated { id: show });
        let row = item(db, show).await;
        assert_eq!(row.monitored, Some(false));
        assert_eq!(row.updated_at.get(), now());

        // No change, no record and no write.
        l.set_monitored(&p, show, false).await.unwrap();
        assert!(none(&mut records));
        assert!(matches!(updates.try_recv(), Err(TryRecvError::Empty)));

        l.set_monitored(&p, show, true).await.unwrap();
        assert_eq!(
            record(&mut records),
            expected(
                "Monitoring enabled",
                Some(json!({"monitored": {"old": false, "new": true}}))
            )
        );

        // `set_monitor_new_seasons/2`: a reason, no changes, written even
        // when unchanged.
        l.set_monitor_new_seasons(&p, show, NewSeasons::None)
            .await
            .unwrap();
        assert_eq!(
            record(&mut records),
            expected_as("media_context", "New season monitoring set to none", None)
        );
        assert_eq!(
            item(db, show).await.monitor_new_seasons.as_deref(),
            Some("none")
        );
        l.set_monitor_new_seasons(&p, show, NewSeasons::None)
            .await
            .unwrap();
        assert_eq!(
            record(&mut records),
            expected_as("media_context", "New season monitoring set to none", None)
        );

        while updates.try_recv().is_ok() {}
        l.set_category(&p, show, "anime_series").await.unwrap();
        assert_eq!(
            record(&mut records),
            expected(
                "Category updated",
                Some(json!({
                    "category": {"old": "tv_show", "new": "anime_series"},
                    "category_override": {"old": false, "new": true},
                }))
            )
        );
        assert_eq!(updates.try_recv().unwrap(), ItemUpdated { id: show });
        assert_eq!(
            kind(l.set_category(&p, show, "music").await),
            ErrorKind::Invalid
        );

        l.reset_category(&p, show).await.unwrap();
        assert_eq!(
            record(&mut records),
            expected(
                "Category reset to auto-detected",
                Some(json!({
                    "category": {"old": "anime_series", "new": "tv_show"},
                    "category_override": {"old": true, "new": false},
                }))
            )
        );
        let row = item(db, show).await;
        assert_eq!(row.category.as_deref(), Some("tv_show"));
        assert!(!row.category_override);
        assert!(none(&mut records));

        // Several fields in one edit: one record per action, as the Elixir
        // page writes them one at a time.
        l.update_item(
            &p,
            show,
            ItemChanges {
                monitored: Some(false),
                monitor_new_seasons: Some(NewSeasons::All),
                category: Some("tv_show".into()),
                ..ItemChanges::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            record(&mut records),
            expected(
                "Monitoring disabled",
                Some(json!({"monitored": {"old": true, "new": false}}))
            )
        );
        assert_eq!(
            record(&mut records),
            expected_as("media_context", "New season monitoring set to all", None)
        );
        assert_eq!(
            record(&mut records),
            expected(
                "Category updated",
                Some(json!({
                    "category_override": {"old": false, "new": true},
                }))
            )
        );
        assert!(none(&mut records));

        // The batch: `media_item.monitoring_changed` for every item written,
        // changed or not (`BulkWrites`).
        let other = fx.insert_movie(Item::new("Other")).await;
        assert_eq!(
            l.set_items_monitored(&p, &[show, other], false)
                .await
                .unwrap(),
            2
        );
        let mut batch: Vec<ActivityRecord> = vec![record(&mut records), record(&mut records)];
        assert!(none(&mut records));
        batch.sort_by_key(|r| r.metadata["title"].as_str().unwrap().to_owned());
        assert_eq!(
            batch[0],
            ActivityRecord {
                category: "media".into(),
                kind: "media_item.monitoring_changed".into(),
                actor_type: Some("system".into()),
                actor_id: Some("media_context".into()),
                resource_type: Some("media_item".into()),
                resource_id: Some(other),
                severity: Severity::Info,
                metadata: json!({"title": "Other", "media_type": "movie", "monitored": false}),
            }
        );
        assert_eq!(batch[1].resource_id, Some(show));
        assert_eq!(
            batch[1].metadata,
            json!({"title": "Show", "media_type": "tv_show", "monitored": false})
        );
    }
}

#[tokio::test]
async fn apply_episode_monitoring_presets() {
    // (season, episode): S0E1 aired with file; S1E1 aired with file; S1E2
    // aired, only a trashed file; S1E3 future; S1E4 future with a file;
    // S1E5 no air date.
    let cases: [(MonitoringPreset, &[(i32, i32)]); 6] = [
        (
            MonitoringPreset::All,
            &[(1, 1), (1, 2), (1, 3), (1, 4), (1, 5)],
        ),
        (MonitoringPreset::Missing, &[(1, 2), (1, 3), (1, 4), (1, 5)]),
        (MonitoringPreset::Existing, &[(1, 1), (1, 4)]),
        (MonitoringPreset::Future, &[(1, 3), (1, 4), (1, 5)]),
        (MonitoringPreset::FirstEpisode, &[(1, 1)]),
        (MonitoringPreset::None, &[]),
    ];
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let show = fx.insert_show(Item::new("Show")).await;
        let s0e1 = fx
            .insert_episode_with(show, &Episode::new(0, 1).aired("2025-01-01"))
            .await;
        let s1e1 = fx
            .insert_episode_with(
                show,
                &Episode::new(1, 1).aired("2026-01-01").monitored(false),
            )
            .await;
        let s1e2 = fx
            .insert_episode_with(show, &Episode::new(1, 2).aired("2026-01-08"))
            .await;
        fx.insert_episode_with(
            show,
            &Episode::new(1, 3).aired("2026-07-01").monitored(false),
        )
        .await;
        let s1e4 = fx
            .insert_episode_with(show, &Episode::new(1, 4).aired("2026-08-01"))
            .await;
        fx.insert_episode_with(show, &Episode::new(1, 5)).await;
        fx.insert_episode_file(&[s0e1], File::new()).await;
        fx.insert_episode_file(&[s1e1], File::new().extra("featurette"))
            .await;
        fx.insert_episode_file(&[s1e2], File::new().trashed()).await;
        fx.insert_episode_file(&[s1e4], File::new()).await;

        let bus = EventBus::new(32);
        let mut records = bus.subscribe::<ActivityRecord>();
        let l = lib_on(db, bus.clone());
        let p = user();
        for (preset, expected) in cases {
            let written = l.apply_episode_monitoring(&p, show, preset).await.unwrap();
            assert_eq!(written, 6, "{preset:?}");
            let flags = monitored_flags(db, show).await;
            let on: Vec<(i32, i32)> = flags.iter().filter(|(_, m)| **m).map(|(k, _)| *k).collect();
            assert_eq!(on, expected, "{backend:?} {preset:?}");
            let r = record(&mut records);
            assert_eq!(r.kind, "media_item.updated");
            assert_eq!(
                r.metadata,
                json!({
                    "title": "Show",
                    "media_type": "tv_show",
                    "reason": format!("Applied '{}' monitoring to episodes", preset.as_str()),
                })
            );
        }

        l.set_season_monitored(&p, show, 1, true).await.unwrap();
        let flags = monitored_flags(db, show).await;
        assert!(flags.iter().all(|((s, _), m)| *m == (*s == 1)));

        let movie = fx.insert_movie(Item::new("Film")).await;
        assert_eq!(
            kind(
                l.apply_episode_monitoring(&p, movie, MonitoringPreset::All)
                    .await
            ),
            ErrorKind::Invalid
        );
    }
}

async fn new_seasons_mode(db: &Db, show: Uuid) -> Option<String> {
    media_items::Entity::find_by_id(DbUuid(show))
        .one(db.conn())
        .await
        .unwrap()
        .unwrap()
        .monitor_new_seasons
}

fn listed(season: i32, episode: i32, aired: Option<&str>) -> ProviderEpisode {
    ProviderEpisode {
        season_number: season,
        episode_number: episode,
        title: None,
        air_date: aired.map(|d| d.parse().unwrap()),
        metadata_json: None,
        absolute_number: None,
        provider_episode_id: None,
    }
}

/// `future` works on a show with nothing announced, and covers every episode
/// listed afterwards, in a season already listed too.
#[tokio::test]
async fn future_monitoring_covers_episodes_listed_later() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let l = lib_on(db, EventBus::new(32));
        let p = user();
        let show = fx.insert_show(Item::new("Show")).await;
        for (episode, aired) in [(1, Some("2026-01-01")), (2, None), (3, Some("2026-01-15"))] {
            let mut e = Episode::new(1, episode);
            if let Some(aired) = aired {
                e = e.aired(aired);
            }
            fx.insert_episode_with(show, &e).await;
        }
        l.apply_episode_monitoring(&p, show, MonitoringPreset::Future)
            .await
            .unwrap();
        // The undated episode sits among aired ones, so it is not upcoming.
        assert!(monitored_flags(db, show).await.values().all(|m| !m));
        assert_eq!(new_seasons_mode(db, show).await.as_deref(), Some("future"));

        l.upsert_episodes(
            show,
            &[
                listed(0, 1, Some("2030-01-01")), // a special
                listed(1, 4, Some("2026-01-22")), // aired since, listed late
                listed(1, 5, Some("2030-01-01")),
                listed(1, 8, None),
                listed(1, 7, Some("2025-01-01")), // back catalogue
                listed(2, 1, Some("2030-06-01")),
            ],
        )
        .await
        .unwrap();
        let on: Vec<(i32, i32)> = monitored_flags(db, show)
            .await
            .into_iter()
            .filter_map(|(k, m)| m.then_some(k))
            .collect();
        assert_eq!(on, [(1, 4), (1, 5), (1, 8), (2, 1)], "{backend:?}");

        // Turning an old season off changes nothing; turning the newest off
        // stops its later episodes, but not later seasons.
        l.set_season_monitored(&p, show, 1, false).await.unwrap();
        assert_eq!(new_seasons_mode(db, show).await.as_deref(), Some("future"));
        l.set_season_monitored(&p, show, 2, false).await.unwrap();
        assert_eq!(new_seasons_mode(db, show).await.as_deref(), Some("all"));
        l.upsert_episodes(
            show,
            &[
                listed(2, 2, Some("2030-06-08")),
                listed(3, 1, Some("2031-01-01")),
            ],
        )
        .await
        .unwrap();
        let flags = monitored_flags(db, show).await;
        assert!(!flags[&(2, 2)] && flags[&(3, 1)], "{backend:?}");
    }
}

/// An episode listed late that aired together with a monitored one is new too;
/// with an unmonitored one it is back catalogue.
#[tokio::test]
async fn future_monitoring_covers_co_aired_episodes_listed_late() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let l = lib_on(db, EventBus::new(32));
        for followed in [true, false] {
            let show = fx.insert_show(Item::new("Show")).await;
            fx.insert_episode_with(show, &Episode::new(1, 1).aired("2026-01-01"))
                .await;
            l.apply_episode_monitoring(&user(), show, MonitoringPreset::Future)
                .await
                .unwrap();
            if followed {
                l.upsert_episodes(show, &[listed(1, 2, Some("2026-01-02"))])
                    .await
                    .unwrap();
            }
            let date = if followed { "2026-01-02" } else { "2026-01-01" };
            l.upsert_episodes(show, &[listed(1, 3, Some(date))])
                .await
                .unwrap();
            assert_eq!(
                monitored_flags(db, show).await[&(1, 3)],
                followed,
                "{backend:?}"
            );
        }
    }
}

/// With nothing listed before, what aired since the show was added is new.
#[tokio::test]
async fn future_monitoring_of_an_empty_show_starts_when_it_was_added() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let l = lib_on(db, EventBus::new(32));
        let show = fx.insert_show(Item::new("Show")).await;
        l.apply_episode_monitoring(&user(), show, MonitoringPreset::Future)
            .await
            .unwrap();
        execute_all(
            db,
            &["UPDATE media_items SET inserted_at = '2026-06-10 08:00:00'"],
        )
        .await;
        l.upsert_episodes(
            show,
            &[
                listed(1, 1, Some("2026-06-01")),
                listed(1, 2, Some("2026-06-12")),
            ],
        )
        .await
        .unwrap();
        assert_eq!(
            monitored_flags(db, show).await,
            BTreeMap::from([((1, 1), false), ((1, 2), true)]),
            "{backend:?}"
        );
    }
}

/// S01E01 is monitored once listed; the episode monitored until then stays, as
/// it may be the user's own choice.
#[tokio::test]
async fn first_episode_monitoring_adds_the_premiere_when_listed() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let l = lib_on(db, EventBus::new(32));
        let show = fx.insert_show(Item::new("Show")).await;
        l.apply_episode_monitoring(&user(), show, MonitoringPreset::FirstEpisode)
            .await
            .unwrap();
        l.upsert_episodes(show, &[listed(1, 3, None), listed(1, 2, None)])
            .await
            .unwrap();
        let flags = monitored_flags(db, show).await;
        assert!(flags[&(1, 2)] && !flags[&(1, 3)], "{backend:?}");
        l.upsert_episodes(show, &[listed(1, 1, None), listed(1, 4, None)])
            .await
            .unwrap();
        assert_eq!(
            monitored_flags(db, show).await,
            BTreeMap::from([
                ((1, 1), true),
                ((1, 2), true),
                ((1, 3), false),
                ((1, 4), false)
            ]),
            "{backend:?}"
        );
    }
}

/// `first_episode` takes nothing more, even when its season grows; turning the
/// season on by hand undoes that.
#[tokio::test]
async fn first_episode_monitoring_takes_no_later_episode() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let l = lib_on(db, EventBus::new(32));
        let p = user();
        let show = fx.insert_show(Item::new("Show")).await;
        fx.insert_episode_with(show, &Episode::new(1, 1).aired("2026-01-01"))
            .await;
        l.apply_episode_monitoring(&p, show, MonitoringPreset::FirstEpisode)
            .await
            .unwrap();
        l.upsert_episodes(
            show,
            &[
                listed(1, 2, Some("2030-01-01")),
                listed(2, 1, Some("2031-01-01")),
            ],
        )
        .await
        .unwrap();
        assert_eq!(
            monitored_flags(db, show).await,
            BTreeMap::from([((1, 1), true), ((1, 2), false), ((2, 1), false)]),
            "{backend:?}"
        );

        l.set_season_monitored(&p, show, 1, true).await.unwrap();
        assert_eq!(new_seasons_mode(db, show).await.as_deref(), Some("none"));
        l.upsert_episodes(show, &[listed(1, 3, None)])
            .await
            .unwrap();
        assert!(monitored_flags(db, show).await[&(1, 3)], "{backend:?}");

        // On add: the same episode, whichever were listed first.
        l.apply_initial_season_monitoring(show, "first_episode")
            .await
            .unwrap();
        let flags = monitored_flags(db, show).await;
        assert_eq!(flags.values().filter(|m| **m).count(), 1);
        assert!(flags[&(1, 1)], "{backend:?}");

        // Leaving a mode through another preset.
        for (preset, expected) in [
            (MonitoringPreset::Future, "future"),
            (MonitoringPreset::All, "all"),
            (MonitoringPreset::None, "all"),
            (MonitoringPreset::Future, "future"),
            (MonitoringPreset::None, "none"),
            (MonitoringPreset::All, "none"),
        ] {
            l.apply_episode_monitoring(&p, show, preset).await.unwrap();
            assert_eq!(
                new_seasons_mode(db, show).await.as_deref(),
                Some(expected),
                "{backend:?} {preset:?}"
            );
        }
    }
}

/// The order a provider lists episodes in does not matter.
#[tokio::test]
async fn later_listed_episodes_do_not_depend_on_their_order() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let l = lib_on(db, EventBus::new(32));
        let p = user();

        // Nothing listed yet: the first episode is the one that counts.
        let show = fx.insert_show(Item::new("Show")).await;
        l.apply_episode_monitoring(&p, show, MonitoringPreset::FirstEpisode)
            .await
            .unwrap();
        l.upsert_episodes(show, &[listed(1, 2, None), listed(1, 1, None)])
            .await
            .unwrap();
        assert_eq!(
            monitored_flags(db, show).await,
            BTreeMap::from([((1, 1), true), ((1, 2), false)]),
            "{backend:?}"
        );

        // An undated episode before an aired one is a gap, not an announcement.
        let show = fx.insert_show(Item::new("Gap")).await;
        fx.insert_episode_with(show, &Episode::new(1, 1).aired("2026-01-01"))
            .await;
        l.apply_episode_monitoring(&p, show, MonitoringPreset::Future)
            .await
            .unwrap();
        l.upsert_episodes(
            show,
            &[listed(1, 2, None), listed(1, 3, Some("2026-01-15"))],
        )
        .await
        .unwrap();
        assert_eq!(
            monitored_flags(db, show).await,
            BTreeMap::from([((1, 1), false), ((1, 2), false), ((1, 3), true)]),
            "{backend:?}"
        );
    }
}

/// The batch applies to shows the caller may see and skips movies.
#[tokio::test]
async fn episode_monitoring_batch_skips_movies() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let l = lib_on(db, EventBus::new(32));
        let a = fx.insert_show(Item::new("A")).await;
        let b = fx.insert_show(Item::new("B")).await;
        let movie = fx.insert_movie(Item::new("Film")).await;
        for show in [a, b] {
            fx.insert_episode_with(show, &Episode::new(1, 1).aired("2026-01-01"))
                .await;
        }
        // One id repeated across two query chunks still counts once.
        let mut ids = vec![a; 501];
        ids.extend([b, movie, Uuid::new_v4()]);
        assert_eq!(
            l.apply_episode_monitoring_batch(&user(), &ids, MonitoringPreset::Future)
                .await
                .unwrap(),
            2
        );
        for show in [a, b] {
            assert!(!monitored_flags(db, show).await[&(1, 1)], "{backend:?}");
        }
    }
}

/// `Media.create_media_item/3`'s `apply_initial_season_monitoring/2`: "future"
/// and "none" go through `Monitoring.apply_episode_monitoring/2`, which writes
/// its `media_item.updated` audit record (as `user`/`media_context`) even when
/// the show has no episodes yet; "all", "first" and "latest" write none, and an
/// unmonitored show is left alone.
#[tokio::test]
async fn initial_season_monitoring_records_activity_for_future_and_none_only() {
    let audit = |show: Uuid, mode: &str| ActivityRecord {
        category: "media".into(),
        kind: "media_item.updated".into(),
        actor_type: Some("user".into()),
        actor_id: Some("media_context".into()),
        resource_type: Some("media_item".into()),
        resource_id: Some(show),
        severity: Severity::Info,
        metadata: json!({
            "title": "Show",
            "media_type": "tv_show",
            "reason": format!("Applied '{mode}' monitoring to episodes"),
        }),
    };
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let bus = EventBus::new(32);
        let mut records = bus.subscribe::<ActivityRecord>();
        let l = lib_on(db, bus.clone());

        let show = fx.insert_show(Item::new("Show")).await;
        for (season, episode, aired) in [(1, 1, "2026-01-01"), (2, 1, "2026-07-01")] {
            fx.insert_episode_with(show, &Episode::new(season, episode).aired(aired))
                .await;
        }

        // "all" never touches episodes; "first" and "latest" rewrite them
        // without an audit record.
        for mode in ["all", "first", "latest"] {
            l.apply_initial_season_monitoring(show, mode).await.unwrap();
            assert!(
                matches!(records.try_recv(), Err(TryRecvError::Empty)),
                "{backend:?} {mode}: no audit record"
            );
        }

        // "future": only the episode that has not aired is monitored.
        assert_eq!(
            l.apply_initial_season_monitoring(show, "future")
                .await
                .unwrap(),
            2,
            "{backend:?}"
        );
        assert_eq!(
            monitored_flags(db, show).await,
            BTreeMap::from([((1, 1), false), ((2, 1), true)]),
            "{backend:?}"
        );
        assert_eq!(record(&mut records), audit(show, "future"), "{backend:?}");

        // "none": nothing is monitored.
        l.apply_initial_season_monitoring(show, "none")
            .await
            .unwrap();
        assert!(
            monitored_flags(db, show).await.values().all(|m| !m),
            "{backend:?}"
        );
        assert_eq!(record(&mut records), audit(show, "none"), "{backend:?}");

        // A show with no episodes yet still gets the record, and writes nothing.
        let empty = fx.insert_show(Item::new("Show")).await;
        for mode in ["future", "none"] {
            assert_eq!(
                l.apply_initial_season_monitoring(empty, mode)
                    .await
                    .unwrap(),
                0
            );
            assert_eq!(record(&mut records), audit(empty, mode), "{backend:?}");
        }

        // An unmonitored show is left alone.
        let off = fx.insert_show(Item::new("Show").monitored(false)).await;
        fx.insert_episode_with(off, &Episode::new(1, 1).aired("2026-07-01"))
            .await;
        l.apply_initial_season_monitoring(off, "future")
            .await
            .unwrap();
        assert!(
            matches!(records.try_recv(), Err(TryRecvError::Empty)),
            "{backend:?}"
        );
    }
}

/// Sorts object keys recursively, so two values compare regardless of key
/// order.
fn sorted(v: Value) -> Value {
    match v {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, sorted(v)))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(sorted).collect()),
        other => other,
    }
}

#[tokio::test]
async fn legacy_media_show_shape_matches_elixir() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let lib_path = fx.insert_library_path("/media/tv").await;
        let show = fx
            .insert_show(
                Item::new("Show")
                    .year(2020)
                    .library(lib_path)
                    .metadata(json!({
                        "overview": "A show.",
                        "genres": ["Drama", {"id": 80, "name": "Crime"}],
                        "runtime": 45,
                        "status": "Ended",
                        "poster_path": "poster.jpg",
                        "backdrop_path": "/backdrop.jpg"
                    })),
            )
            .await;
        execute_all(
            db,
            &[&format!(
                "UPDATE media_items SET tmdb_id = 1399, tvdb_id = 121_361 WHERE id = '{show}'"
            )],
        )
        .await;
        let e2 = fx
            .insert_episode_with(
                show,
                &Episode::new(1, 2)
                    .title("Two")
                    .aired("2020-01-12")
                    .metadata(json!({"overview": "Second.", "still_path": "https://tvdb/x.jpg"})),
            )
            .await;
        let e1 = fx
            .insert_episode_with(
                show,
                &Episode::new(1, 1)
                    .title("One")
                    .aired("2020-01-05")
                    .metadata(json!({"overview": "First.", "still_path": "/s1.jpg"})),
            )
            .await;
        let e3 = fx.insert_episode_with(show, &Episode::new(2, 1)).await;
        // Elixir preloads the episodes without an order, so they come out as
        // they were stored; Postgres reads that from `inserted_at`.
        let stored = [(e2, "01"), (e1, "02"), (e3, "03")].map(|(id, second)| {
            format!(
                "UPDATE episodes SET inserted_at = '2020-01-01T00:00:{second}Z' WHERE id = '{id}'"
            )
        });
        execute_all(db, &stored.each_ref().map(String::as_str)).await;

        // `MediaController.serialize_media_item/1`, by hand.
        let golden = json!({"data": {
            "id": show,
            "title": "Show",
            "type": "tv_show",
            "year": 2020,
            "tmdb_id": 1399,
            "tvdb_id": 121_361,
            "overview": "A show.",
            "poster_url": "https://image.tmdb.org/t/p/w500/poster.jpg",
            "backdrop_url": "https://image.tmdb.org/t/p/w1280/backdrop.jpg",
            "genres": ["Drama", {"id": 80, "name": "Crime"}],
            "runtime": 45,
            "status": "Ended",
            "monitored": true,
            "library_path_id": lib_path,
            "quality_profile_id": null,
            "inserted_at": TS,
            "updated_at": TS,
            "episodes": [
                {"id": e2, "season_number": 1, "episode_number": 2, "title": "Two",
                 "overview": "Second.", "air_date": "2020-01-12",
                 "still_url": "https://tvdb/x.jpg"},
                {"id": e1, "season_number": 1, "episode_number": 1, "title": "One",
                 "overview": "First.", "air_date": "2020-01-05",
                 "still_url": "https://image.tmdb.org/t/p/w300/s1.jpg"},
                {"id": e3, "season_number": 2, "episode_number": 1, "title": null,
                 "overview": null, "air_date": null, "still_url": null}
            ]
        }});
        let body = lib(db)
            .legacy_media(&user(), &show.to_string())
            .await
            .unwrap();
        assert_eq!(sorted(body), sorted(golden), "{backend:?}");

        // A movie with no metadata: nil fields and no episodes.
        let movie = fx.insert_movie(Item::new("Bare").monitored(false)).await;
        let golden = json!({"data": {
            "id": movie, "title": "Bare", "type": "movie", "year": null,
            "tmdb_id": null, "tvdb_id": null, "overview": null, "poster_url": null,
            "backdrop_url": null, "genres": null, "runtime": null, "status": null,
            "monitored": false, "library_path_id": null, "quality_profile_id": null,
            "inserted_at": TS, "updated_at": TS, "episodes": []
        }});
        let body = lib(db)
            .legacy_media(&user(), &movie.to_string())
            .await
            .unwrap();
        assert_eq!(sorted(body), sorted(golden));

        // Hidden and malformed ids are not found.
        let p = restricted(&["movie"]);
        assert_eq!(
            kind(lib(db).legacy_media(&p, &show.to_string()).await),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(lib(db).legacy_media(&user(), "nope").await),
            ErrorKind::NotFound
        );
    }
}

#[tokio::test]
async fn category_set_without_lock_leaves_override_false() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let show = fx.insert_show(Item::new("Show")).await;
        let p = principal(Role::User, Restrictions::default());
        let l = lib(db);
        l.update_item(
            &p,
            show,
            ItemChanges {
                category: Some("anime_series".into()),
                category_override: Some(false),
                ..ItemChanges::default()
            },
        )
        .await
        .unwrap();
        let row = item(db, show).await;
        assert_eq!(row.category.as_deref(), Some("anime_series"));
        assert!(!row.category_override);
        l.update_item(
            &p,
            show,
            ItemChanges {
                category: Some("cartoon_series".into()),
                ..ItemChanges::default()
            },
        )
        .await
        .unwrap();
        assert!(item(db, show).await.category_override);
    }
}

#[tokio::test]
async fn batch_reclassify_and_edit_respect_visibility_override_and_profiles() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let l = lib(db);
        let p = user();
        let restricted_p = restricted(&["movie"]);

        let plain = fx.insert_movie(Item::new("Plain").category("movie")).await;
        let show = fx.insert_show(Item::new("Show").category("tv_show")).await;

        // Batch edit skips items the principal cannot see and validates the profile.
        let written = l
            .update_items_batch(&restricted_p, &[plain, show], Some(false), None)
            .await
            .unwrap();
        assert_eq!(written, 1);
        assert_eq!(item(db, plain).await.monitored, Some(false));
        assert_eq!(item(db, show).await.monitored, Some(true));
        assert_eq!(
            l.update_items_batch(&p, &[plain], None, None)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            kind(
                l.update_items_batch(&p, &[plain], None, Some(Uuid::new_v4()))
                    .await
            ),
            ErrorKind::Invalid
        );

        // Reclassify skips hidden items too.
        let summary = l.reclassify_items(&restricted_p, &[show]).await.unwrap();
        assert_eq!(summary.total, 0);

        let anime = fx
            .insert_movie(Item::new("Anime").category("movie").metadata(json!({
                "genres": ["Animation", "Anime"],
                "origin_country": ["JP"]
            })))
            .await;
        let locked = fx
            .insert_movie(Item::new("Locked").category("movie").metadata(json!({
                "genres": ["Animation", "Anime"],
                "origin_country": ["JP"]
            })))
            .await;
        l.set_category(&p, locked, "movie").await.unwrap();

        let summary = l.reclassify_items(&p, &[anime]).await.unwrap();
        assert_eq!(
            (
                summary.total,
                summary.updated,
                summary.skipped,
                summary.unchanged
            ),
            (1, 1, 0, 0)
        );
        assert_eq!(
            item(db, anime).await.category.as_deref(),
            Some("anime_movie")
        );

        let summary = l.reclassify_items(&p, &[locked, anime]).await.unwrap();
        assert_eq!(
            (
                summary.total,
                summary.updated,
                summary.skipped,
                summary.unchanged
            ),
            (2, 0, 1, 1)
        );
        assert_eq!(item(db, locked).await.category.as_deref(), Some("movie"));
    }
}
