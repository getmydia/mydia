//! `Library::calendar`, `calendar_missing` and the iCalendar encoder on both
//! backends: file coverage through `media_file_episodes`, movies by their
//! JSON release date, Elixir's sort order and status priority, the missing
//! window, restrictions, and the feed body against a hand-written golden.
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
use chrono::{DateTime, NaiveDate, TimeZone as _, Utc};
use common::{Episode, File, Fixture, Item};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::calendar::{CalendarEntry, CalendarKind, CalendarStatus, EntryType};
use mydia_library::hooks::{ActiveDownloads, DownloadActivity};
use mydia_library::ics;
use mydia_library::listing::MediaKind;
use serde_json::json;
use uuid::Uuid;

/// 2026-06-15 02:00 UTC.
fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 15, 2, 0, 0).unwrap()
}

fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

/// Downloads in flight, for the `downloading` status.
#[derive(Default)]
struct InFlight {
    items: HashSet<Uuid>,
    episodes: HashSet<Uuid>,
}

#[async_trait]
impl DownloadActivity for InFlight {
    async fn active(&self, _ids: &[Uuid]) -> Result<ActiveDownloads, String> {
        Ok(ActiveDownloads::default())
    }

    async fn in_flight_episodes(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(ids
            .iter()
            .filter(|i| self.episodes.contains(i))
            .copied()
            .collect())
    }

    async fn in_flight_items(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(ids
            .iter()
            .filter(|i| self.items.contains(i))
            .copied()
            .collect())
    }

    async fn occupying_episodes(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(ids
            .iter()
            .filter(|i| self.episodes.contains(i))
            .copied()
            .collect())
    }

    async fn occupying_items(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(ids
            .iter()
            .filter(|i| self.items.contains(i))
            .copied()
            .collect())
    }
}

fn lib(db: &Db, in_flight: InFlight) -> Library {
    Library::new(
        db.clone(),
        Arc::new(FixedClock::new(now())),
        EventBus::new(16),
    )
    .with_download_activity(Arc::new(in_flight))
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

fn find(entries: &[CalendarEntry], id: Uuid) -> &CalendarEntry {
    entries
        .iter()
        .find(|e| e.id == id)
        .unwrap_or_else(|| panic!("no entry {id} in {entries:#?}"))
}

#[tokio::test]
async fn calendar_includes_multi_episode_file_coverage() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let show = fx
            .insert_show(Item::new("Show").metadata(json!({
                "poster_path": "/show.jpg",
                "backdrop_path": "/backdrop.jpg"
            })))
            .await;
        let ep = |n: i32, date: &str| Episode::new(1, n).aired(date).title(&format!("E{n}"));
        // E1 and E2 share one file (S01E01E02): E2 is linked only through
        // media_file_episodes.
        let e1 = fx.insert_episode_with(show, &ep(1, "2026-06-10")).await;
        let e2 = fx
            .insert_episode_with(
                show,
                &ep(2, "2026-06-10").metadata(json!({"still_path": "/still.jpg"})),
            )
            .await;
        fx.insert_episode_file(&[e1, e2], File::new()).await;
        // A file naming the episode only in media_files.episode_id.
        let e3 = fx.insert_episode_with(show, &ep(3, "2026-06-11")).await;
        fx.insert_primary_episode_file(e3, File::new()).await;
        // Trashed files and extras are not versions.
        let e4 = fx.insert_episode_with(show, &ep(4, "2026-06-12")).await;
        fx.insert_episode_file(&[e4], File::new().trashed()).await;
        let e5 = fx.insert_episode_with(show, &ep(5, "2026-06-12")).await;
        fx.insert_episode_file(&[e5], File::new().extra("featurette"))
            .await;
        // Downloading: aired, no file, in flight.
        let e6 = fx.insert_episode_with(show, &ep(6, "2026-06-13")).await;
        // Upcoming wins over downloading.
        let e7 = fx.insert_episode_with(show, &ep(7, "2026-06-16")).await;
        // Aired today with nothing: missing.
        let e8 = fx.insert_episode_with(show, &ep(8, "2026-06-15")).await;
        // Outside the range, or no air date.
        fx.insert_episode_with(show, &ep(9, "2026-06-30")).await;
        fx.insert_episode_with(show, &Episode::new(1, 10)).await;

        let lib = lib(
            db,
            InFlight {
                episodes: HashSet::from([e6, e7]),
                ..InFlight::default()
            },
        );
        let entries = lib
            .calendar(
                &user(),
                d("2026-06-10"),
                d("2026-06-20"),
                CalendarKind::All,
                false,
            )
            .await
            .unwrap();
        assert_eq!(entries.len(), 8, "{backend:?} {entries:#?}");

        let e = find(&entries, e2);
        assert!(e.has_files, "{backend:?}");
        assert_eq!(e.status, CalendarStatus::Downloaded);
        assert_eq!(e.kind, EntryType::Episode);
        assert_eq!(e.air_date, d("2026-06-10"));
        assert_eq!(e.title.as_deref(), Some("E2"));
        assert_eq!((e.season_number, e.episode_number), (Some(1), Some(2)));
        assert_eq!(e.media_item_id, show);
        assert_eq!(e.media_item_title, "Show");
        assert_eq!(e.media_item_type, MediaKind::TvShow);
        assert!(e.monitored);
        assert_eq!(e.poster_path.as_deref(), Some("/show.jpg"));
        assert_eq!(e.backdrop_path.as_deref(), Some("/backdrop.jpg"));
        assert_eq!(e.still_path.as_deref(), Some("/still.jpg"));

        assert_eq!(find(&entries, e1).status, CalendarStatus::Downloaded);
        assert!(find(&entries, e3).has_files, "{backend:?}");
        assert_eq!(find(&entries, e3).status, CalendarStatus::Downloaded);
        for missing in [e4, e5, e8] {
            let e = find(&entries, missing);
            assert!(!e.has_files, "{backend:?} {e:?}");
            assert_eq!(e.status, CalendarStatus::Missing, "{e:?}");
        }
        let e = find(&entries, e6);
        assert!(e.has_downloads);
        assert_eq!(e.status, CalendarStatus::Downloading);
        let e = find(&entries, e7);
        assert!(e.has_downloads);
        assert_eq!(e.status, CalendarStatus::Upcoming);
    }
}

#[tokio::test]
async fn calendar_movies_by_release_date_json() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let movie = |title: &str, date: &str| {
            Item::new(title).metadata(json!({
                "release_date": date,
                "poster_path": "/m.jpg",
                "backdrop_path": "/mb.jpg"
            }))
        };
        let first = fx.insert_movie(movie("First Day", "2026-06-01")).await;
        let last = fx.insert_movie(movie("Last Day", "2026-06-30")).await;
        fx.insert_movie(movie("Before", "2026-05-31")).await;
        fx.insert_movie(movie("After", "2026-07-01")).await;
        fx.insert_movie(Item::new("No Metadata")).await;
        fx.insert_movie(Item::new("No Date").metadata(json!({"title": "x"})))
            .await;
        let unmonitored = fx
            .insert_movie(movie("Unmonitored", "2026-06-05").monitored(false))
            .await;
        let grabbing = fx.insert_movie(movie("Grabbing", "2026-06-02")).await;
        let had = fx.insert_movie(movie("Has File", "2026-06-03")).await;
        fx.insert_movie_file(had, File::new()).await;
        let show = fx.insert_show(Item::new("Show")).await;
        fx.insert_episode(show, 1, Some("2026-06-10"), true).await;

        let lib = lib(
            db,
            InFlight {
                items: HashSet::from([grabbing, last]),
                ..InFlight::default()
            },
        );
        let p = user();
        let range = (d("2026-06-01"), d("2026-06-30"));
        let entries = lib
            .calendar(&p, range.0, range.1, CalendarKind::Movie, false)
            .await
            .unwrap();
        let titles: Vec<&str> = entries
            .iter()
            .map(|e| e.media_item_title.as_str())
            .collect();
        assert_eq!(
            titles,
            [
                "First Day",
                "Grabbing",
                "Has File",
                "Unmonitored",
                "Last Day"
            ],
            "{backend:?}"
        );

        let e = find(&entries, first);
        assert_eq!(e.kind, EntryType::Movie);
        assert_eq!(e.air_date, d("2026-06-01"));
        assert_eq!(e.title.as_deref(), Some("First Day"));
        assert_eq!(e.media_item_id, first);
        assert_eq!(e.media_item_type, MediaKind::Movie);
        assert_eq!((e.season_number, e.episode_number), (None, None));
        assert_eq!(e.status, CalendarStatus::Missing);
        assert_eq!(e.poster_path.as_deref(), Some("/m.jpg"));
        assert_eq!(e.backdrop_path.as_deref(), Some("/mb.jpg"));
        assert_eq!(e.still_path, None);
        assert_eq!(find(&entries, grabbing).status, CalendarStatus::Downloading);
        assert_eq!(find(&entries, had).status, CalendarStatus::Downloaded);
        // Released after today: upcoming, even while downloading.
        assert_eq!(find(&entries, last).status, CalendarStatus::Upcoming);
        assert!(find(&entries, last).has_downloads);
        assert!(!find(&entries, unmonitored).monitored);

        let monitored = lib
            .calendar(&p, range.0, range.1, CalendarKind::Movie, true)
            .await
            .unwrap();
        assert_eq!(monitored.len(), 4, "{backend:?}");
        assert!(monitored.iter().all(|e| e.id != unmonitored));

        let shows = lib
            .calendar(&p, range.0, range.1, CalendarKind::TvShow, false)
            .await
            .unwrap();
        assert_eq!(shows.len(), 1, "{backend:?}");
        assert_eq!(shows[0].kind, EntryType::Episode);
        let all = lib
            .calendar(&p, range.0, range.1, CalendarKind::All, false)
            .await
            .unwrap();
        assert_eq!(all.len(), 6, "{backend:?}");
    }
}

#[tokio::test]
async fn calendar_sort_order() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let b_show = fx.insert_show(Item::new("B Show")).await;
        let a_show = fx.insert_show(Item::new("A Show")).await;
        let same_show = fx.insert_show(Item::new("Same")).await;
        let on = |season: i32, n: i32, date: &str| Episode::new(season, n).aired(date);
        fx.insert_episode_with(b_show, &on(1, 2, "2026-06-12"))
            .await;
        fx.insert_episode_with(b_show, &on(1, 1, "2026-06-12"))
            .await;
        fx.insert_episode_with(b_show, &on(2, 1, "2026-06-11"))
            .await;
        fx.insert_episode_with(a_show, &on(3, 1, "2026-06-12"))
            .await;
        fx.insert_episode_with(same_show, &on(1, 1, "2026-06-12"))
            .await;
        fx.insert_movie(Item::new("Same").metadata(json!({"release_date": "2026-06-12"})))
            .await;
        fx.insert_movie(Item::new("C Movie").metadata(json!({"release_date": "2026-06-12"})))
            .await;
        fx.insert_movie(Item::new("Z Movie").metadata(json!({"release_date": "2026-06-10"})))
            .await;

        let entries = lib(db, InFlight::default())
            .calendar(
                &user(),
                d("2026-06-01"),
                d("2026-06-30"),
                CalendarKind::All,
                false,
            )
            .await
            .unwrap();
        let got: Vec<String> = entries
            .iter()
            .map(|e| match (e.season_number, e.episode_number) {
                (Some(s), Some(n)) => format!("{} {} S{s}E{n}", e.air_date, e.media_item_title),
                _ => format!("{} {}", e.air_date, e.media_item_title),
            })
            .collect();
        assert_eq!(
            got,
            [
                "2026-06-10 Z Movie",
                "2026-06-11 B Show S2E1",
                "2026-06-12 A Show S3E1",
                "2026-06-12 B Show S1E1",
                "2026-06-12 B Show S1E2",
                "2026-06-12 C Movie",
                // A nil season sorts after any number (Elixir term order).
                "2026-06-12 Same S1E1",
                "2026-06-12 Same",
            ],
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn calendar_monitored_only_needs_episode_and_show() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let watched = fx.insert_show(Item::new("Watched")).await;
        let ignored = fx.insert_show(Item::new("Ignored").monitored(false)).await;
        let on = fx
            .insert_episode(watched, 1, Some("2026-06-10"), true)
            .await;
        let off = fx
            .insert_episode(watched, 2, Some("2026-06-10"), false)
            .await;
        let show_off = fx
            .insert_episode(ignored, 1, Some("2026-06-10"), true)
            .await;

        let lib = lib(db, InFlight::default());
        let range = (d("2026-06-01"), d("2026-06-30"));
        let all = lib
            .calendar(&user(), range.0, range.1, CalendarKind::TvShow, false)
            .await
            .unwrap();
        assert_eq!(all.len(), 3, "{backend:?}");
        assert!(find(&all, on).monitored);
        assert!(!find(&all, off).monitored);
        assert!(!find(&all, show_off).monitored);
        let monitored = lib
            .calendar(&user(), range.0, range.1, CalendarKind::TvShow, true)
            .await
            .unwrap();
        let ids: Vec<Uuid> = monitored.iter().map(|e| e.id).collect();
        assert_eq!(ids, [on], "{backend:?}");
    }
}

#[tokio::test]
async fn calendar_missing_window_permissions_and_cap() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let show = fx.insert_show(Item::new("Show")).await;
        // The window is today-30 (2026-05-16) through yesterday (2026-06-14).
        let oldest = fx.insert_episode(show, 1, Some("2026-05-16"), true).await;
        let newest = fx.insert_episode(show, 2, Some("2026-06-14"), true).await;
        fx.insert_episode(show, 3, Some("2026-05-15"), true).await;
        fx.insert_episode(show, 4, Some("2026-06-15"), true).await;
        fx.insert_episode(show, 5, Some("2026-06-01"), false).await;
        let had = fx.insert_episode(show, 6, Some("2026-06-01"), true).await;
        fx.insert_episode_file(&[had], File::new()).await;
        let grabbing = fx.insert_episode(show, 7, Some("2026-06-01"), true).await;
        // Movies: released in the window, but under the default `released`
        // level not yet eligible (theatrical + 90 days), unless a digital
        // release already happened.
        let theatrical = fx
            .insert_movie(Item::new("Theatrical").metadata(json!({"release_date": "2026-06-01"})))
            .await;
        let digital = fx
            .insert_movie(Item::new("Digital").metadata(json!({
                "release_date": "2026-06-01",
                "digital_release_date": "2026-06-10"
            })))
            .await;

        let lib = lib(
            db,
            InFlight {
                episodes: HashSet::from([grabbing]),
                ..InFlight::default()
            },
        );
        let missing = lib.calendar_missing(&user(), "released").await.unwrap();
        let ids: Vec<Uuid> = missing.entries.iter().map(|e| e.id).collect();
        assert_eq!(ids, [oldest, digital, newest], "{backend:?}");
        assert_eq!(missing.total, 3);
        assert!(
            missing
                .entries
                .iter()
                .all(|e| e.status == CalendarStatus::Missing)
        );

        let announced = lib.calendar_missing(&user(), "announced").await.unwrap();
        let ids: Vec<Uuid> = announced.entries.iter().map(|e| e.id).collect();
        assert_eq!(ids, [oldest, digital, theatrical, newest], "{backend:?}");

        // Only users who can edit media get the list.
        for role in [Role::Guest, Role::Readonly] {
            let none = lib
                .calendar_missing(&principal(role, Restrictions::default()), "released")
                .await
                .unwrap();
            assert!(none.entries.is_empty(), "{role:?}");
            assert_eq!(none.total, 0);
        }

        // Capped at 200, with the full count.
        let many = fx.insert_show(Item::new("Many")).await;
        for n in 1..=205 {
            fx.insert_episode(many, n, Some("2026-06-02"), true).await;
        }
        let capped = lib.calendar_missing(&user(), "released").await.unwrap();
        assert_eq!(capped.entries.len(), 200, "{backend:?}");
        assert_eq!(capped.total, 208);
    }
}

#[tokio::test]
async fn restricted_user_calendar_hides_items() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let visible = fx
            .insert_show(Item::new("Visible").category("tv_show").age(12))
            .await;
        let unclassified = fx.insert_show(Item::new("Unclassified").age(12)).await;
        let unrated = fx
            .insert_show(Item::new("Unrated").category("tv_show"))
            .await;
        let mature = fx
            .insert_show(Item::new("Mature").category("tv_show").age(18))
            .await;
        let anime = fx
            .insert_show(Item::new("Anime").category("anime_series").age(12))
            .await;
        for show in [visible, unclassified, unrated, mature, anime] {
            fx.insert_episode(show, 1, Some("2026-06-10"), true).await;
        }
        fx.insert_movie(
            Item::new("Movie")
                .category("movie")
                .age(12)
                .metadata(json!({"release_date": "2026-06-10"})),
        )
        .await;
        fx.insert_movie(
            Item::new("Allowed Movie")
                .category("tv_show")
                .age(12)
                .metadata(json!({"release_date": "2026-06-10"})),
        )
        .await;

        let restricted = principal(
            Role::User,
            Restrictions::new(Some(vec!["tv_show".to_owned()]), Some(13)),
        );
        let lib = lib(db, InFlight::default());
        let range = (d("2026-06-01"), d("2026-06-30"));
        let entries = lib
            .calendar(&restricted, range.0, range.1, CalendarKind::All, false)
            .await
            .unwrap();
        let titles: Vec<&str> = entries
            .iter()
            .map(|e| e.media_item_title.as_str())
            .collect();
        assert_eq!(titles, ["Allowed Movie", "Visible"], "{backend:?}");

        let missing = lib
            .calendar_missing(&restricted, "announced")
            .await
            .unwrap();
        let titles: Vec<&str> = missing
            .entries
            .iter()
            .map(|e| e.media_item_title.as_str())
            .collect();
        assert_eq!(titles, ["Allowed Movie", "Visible"], "{backend:?}");

        let feed = lib.calendar_feed(&restricted).await.unwrap();
        assert_eq!(feed.len(), 2, "{backend:?}");

        // Admins are never restricted.
        let admin = principal(
            Role::Admin,
            Restrictions::new(Some(vec!["tv_show".to_owned()]), Some(13)),
        );
        let all = lib
            .calendar(&admin, range.0, range.1, CalendarKind::All, false)
            .await
            .unwrap();
        assert_eq!(all.len(), 7, "{backend:?}");
    }
}

#[tokio::test]
async fn calendar_feed_range_is_the_users_today() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let show = fx.insert_show(Item::new("Show")).await;
        // UTC today is 2026-06-15; in New York it is still 2026-06-14.
        let first = fx.insert_episode(show, 1, Some("2026-05-15"), true).await;
        let last = fx.insert_episode(show, 2, Some("2026-12-11"), true).await;
        let too_old = fx.insert_episode(show, 3, Some("2026-05-14"), true).await;
        let too_new = fx.insert_episode(show, 4, Some("2026-12-12"), true).await;
        fx.insert_episode(show, 5, Some("2026-06-01"), false).await;

        let lib = lib(db, InFlight::default());
        let ny = Principal::new(
            Uuid::new_v4(),
            Role::Readonly,
            Restrictions::default(),
            Some("America/New_York".to_owned()),
            AuthMethod::CalendarFeed,
        );
        let ids: Vec<Uuid> = lib
            .calendar_feed(&ny)
            .await
            .unwrap()
            .iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(ids, [first, last], "{backend:?}");
        let ids: Vec<Uuid> = lib
            .calendar_feed(&user())
            .await
            .unwrap()
            .iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(ids, [last, too_new], "{backend:?}");
        let _ = too_old;
    }
}

fn entry(
    kind: EntryType,
    id: &str,
    date: &str,
    title: Option<&str>,
    numbers: (Option<i32>, Option<i32>),
    item: (&str, &str),
    status: CalendarStatus,
) -> CalendarEntry {
    CalendarEntry {
        id: Uuid::parse_str(id).unwrap(),
        kind,
        air_date: d(date),
        title: title.map(str::to_owned),
        season_number: numbers.0,
        episode_number: numbers.1,
        media_item_id: Uuid::parse_str(item.0).unwrap(),
        media_item_title: item.1.to_owned(),
        media_item_type: match kind {
            EntryType::Episode => MediaKind::TvShow,
            EntryType::Movie => MediaKind::Movie,
        },
        has_files: false,
        has_downloads: false,
        monitored: true,
        status,
        poster_path: None,
        backdrop_path: None,
        still_path: None,
    }
}

#[test]
fn ics_matches_golden_file() {
    let entries = [
        entry(
            EntryType::Episode,
            "00000000-0000-0000-0000-000000000001",
            "2026-06-14",
            Some("Pilot"),
            (Some(1), Some(2)),
            ("00000000-0000-0000-0000-00000000000a", "Show"),
            CalendarStatus::Downloaded,
        ),
        entry(
            EntryType::Episode,
            "00000000-0000-0000-0000-000000000002",
            "2026-06-14",
            None,
            (Some(10), Some(123)),
            (
                "00000000-0000-0000-0000-00000000000b",
                r"Comma, Semi; Back\slash",
            ),
            CalendarStatus::Missing,
        ),
        entry(
            EntryType::Movie,
            "00000000-0000-0000-0000-00000000000c",
            "2026-12-31",
            Some("A Movie\nTwo Lines"),
            (None, None),
            ("00000000-0000-0000-0000-00000000000c", "A Movie\nTwo Lines"),
            CalendarStatus::Upcoming,
        ),
        entry(
            EntryType::Episode,
            "00000000-0000-0000-0000-000000000003",
            "2026-07-01",
            Some(
                "Ah! Une très longue histoire d’été, racontée à voix basse — épisode spécial \
                 🎬🎬🎬 final, assez longue pour trois lignes",
            ),
            (Some(2), Some(7)),
            ("00000000-0000-0000-0000-00000000000d", "Les Misérables"),
            CalendarStatus::Downloading,
        ),
    ];
    let body = ics::encode(&entries, "mydia.example", "https://mydia.example", now());
    // The fixture is stored with LF line endings; the feed uses CRLF.
    let golden = include_str!("fixtures/feed.ics").replace('\n', "\r\n");
    assert_eq!(body, golden);
    assert!(
        body.split("\r\n")
            .all(|line| line.len() <= 75 && !line.contains('\n')),
        "{body}"
    );
}
