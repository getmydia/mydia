//! `Library::home` on both backends: the recently added rails (Elixir
//! `RecentlyAdded.list_recent`), the library stats tiles and the episode
//! widgets, all restricted.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::sync::Arc;

use chrono::{DateTime, TimeZone as _, Utc};
use common::{Episode, File, Fixture, Item};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::home::{HomeStats, LatestEpisode};
use mydia_library::listing::MediaKind;
use serde_json::json;
use uuid::Uuid;

/// 2026-06-15 02:00 UTC.
fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 15, 2, 0, 0).unwrap()
}

fn at(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

fn lib(db: &Db) -> Library {
    Library::new(
        db.clone(),
        Arc::new(FixedClock::new(now())),
        EventBus::new(16),
    )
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
    principal(Role::Readonly, Restrictions::default())
}

fn file_at(ts: &str) -> File {
    File::new().inserted_at(ts)
}

#[tokio::test]
async fn home_recently_added_groups_episodes_by_show() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let show = fx
            .insert_show(
                Item::new("Show")
                    .year(2020)
                    .metadata(json!({"poster_path": "/s.jpg", "backdrop_path": "/sb.jpg"})),
            )
            .await;
        let e1 = fx
            .insert_episode_with(show, &Episode::new(1, 1).title("First"))
            .await;
        let e2 = fx
            .insert_episode_with(show, &Episode::new(1, 2).title("Second"))
            .await;
        let e3 = fx
            .insert_episode_with(show, &Episode::new(1, 3).title("Third"))
            .await;
        // E1 arrived before the window; E2 and E3 inside it. E3's upgrade
        // is a later row in the same slot and does not move it.
        fx.insert_episode_file(&[e1], file_at("2026-05-01T00:00:00Z"))
            .await;
        fx.insert_episode_file(&[e2], file_at("2026-06-05T02:00:00Z"))
            .await;
        fx.insert_episode_file(&[e3], file_at("2026-06-10T02:00:00Z"))
            .await;
        fx.insert_episode_file(&[e3], file_at("2026-06-14T02:00:00Z"))
            .await;

        let old_show = fx.insert_show(Item::new("Old Show")).await;
        let old = fx.insert_episode(old_show, 1, None, true).await;
        fx.insert_episode_file(&[old], file_at("2026-05-01T00:00:00Z"))
            .await;

        let movie = fx
            .insert_movie(Item::new("Movie").metadata(json!({"poster_path": "/m.jpg"})))
            .await;
        fx.insert_movie_file(movie, file_at("2026-06-12T02:00:00Z"))
            .await;
        // Trashed files still date the arrival.
        let trashed = fx.insert_movie(Item::new("Trashed")).await;
        fx.insert_movie_file(trashed, file_at("2026-06-13T02:00:00Z").trashed())
            .await;
        // Exactly 30 days ago is inside the window.
        let boundary = fx.insert_movie(Item::new("Boundary")).await;
        fx.insert_movie_file(boundary, file_at("2026-05-16T02:00:00Z"))
            .await;
        let just_out = fx.insert_movie(Item::new("Just Out")).await;
        fx.insert_movie_file(just_out, file_at("2026-05-16T01:59:59Z"))
            .await;
        fx.insert_movie(Item::new("No Files")).await;

        let home = lib(db).home(&user()).await.unwrap();
        let ids: Vec<Uuid> = home.recently_added.iter().map(|e| e.id).collect();
        assert_eq!(ids, [trashed, movie, show, boundary], "{backend:?}");
        let ids: Vec<Uuid> = home.recently_added_movies.iter().map(|e| e.id).collect();
        assert_eq!(ids, [trashed, movie, boundary], "{backend:?}");
        let ids: Vec<Uuid> = home.recently_added_tv.iter().map(|e| e.id).collect();
        assert_eq!(ids, [show], "{backend:?}");

        let s = &home.recently_added_tv[0];
        assert_eq!(s.kind, MediaKind::TvShow);
        assert_eq!(s.title, "Show");
        assert_eq!(s.year, Some(2020));
        assert_eq!(s.poster_path.as_deref(), Some("/s.jpg"));
        assert_eq!(s.backdrop_path.as_deref(), Some("/sb.jpg"));
        assert_eq!(s.content_added_at, at("2026-06-10T02:00:00Z"));
        assert_eq!(s.new_episode_count, Some(2));
        assert_eq!(
            s.latest_episode,
            Some(LatestEpisode {
                id: e3,
                season_number: 1,
                episode_number: 3,
                title: Some("Third".to_owned()),
            })
        );
        let m = &home.recently_added_movies[1];
        assert_eq!(m.kind, MediaKind::Movie);
        assert_eq!(m.poster_path.as_deref(), Some("/m.jpg"));
        assert_eq!(m.content_added_at, at("2026-06-12T02:00:00Z"));
        assert_eq!(m.new_episode_count, None);
        assert_eq!(m.latest_episode, None);

        // Each rail holds at most 20.
        for n in 0..20 {
            let id = fx.insert_movie(Item::new(&format!("Bulk {n:02}"))).await;
            fx.insert_movie_file(id, file_at("2026-06-01T00:00:00Z"))
                .await;
        }
        let home = lib(db).home(&user()).await.unwrap();
        assert_eq!(home.recently_added.len(), 20, "{backend:?}");
        assert_eq!(home.recently_added_movies.len(), 20);
        assert_eq!(home.recently_added_tv.len(), 1);
        assert_eq!(home.recently_added[2].id, show);
    }
}

#[tokio::test]
async fn home_stats_and_episode_widgets() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        // Added within the last 7 days (since 2026-06-08T02:00:00Z) or not.
        fx.insert_movie(Item::new("New Movie").inserted_at("2026-06-08T02:00:00Z"))
            .await;
        fx.insert_movie(Item::new("Old Movie").inserted_at("2026-06-08T01:59:59Z"))
            .await;
        let show = fx
            .insert_show(Item::new("Show").inserted_at("2026-06-14T00:00:00Z"))
            .await;
        let quiet = fx
            .insert_show(
                Item::new("Quiet")
                    .monitored(false)
                    .inserted_at("2026-01-01T00:00:00Z"),
            )
            .await;

        // Downloaded episodes: both of a two-episode file; not trashed files,
        // extras, or a file without a media_file_episodes link.
        let ep = |n: i32, date: &str| Episode::new(1, n).aired(date);
        let ep_a = fx.insert_episode_with(show, &ep(1, "2026-06-08")).await;
        let ep_b = fx.insert_episode_with(show, &ep(2, "2026-06-15")).await;
        fx.insert_episode_file(&[ep_a, ep_b], File::new()).await;
        fx.insert_episode_file(&[ep_a], File::new()).await;
        let ep_c = fx.insert_episode_with(show, &ep(3, "2026-06-22")).await;
        fx.insert_episode_file(&[ep_c], File::new().trashed()).await;
        let ep_e = fx.insert_episode_with(show, &ep(4, "2026-06-23")).await;
        fx.insert_episode_file(&[ep_e], File::new().extra("trailer"))
            .await;
        let ep_f = fx.insert_episode_with(show, &ep(5, "2026-06-07")).await;
        fx.insert_primary_episode_file(ep_f, File::new()).await;
        // The widgets filter on the show only: an unmonitored episode of a
        // monitored show is listed, a monitored episode of an unmonitored
        // show is not.
        let unmonitored = fx
            .insert_episode_with(show, &ep(6, "2026-06-10").monitored(false))
            .await;
        fx.insert_episode_with(quiet, &ep(1, "2026-06-10")).await;

        let home = lib(db).home(&user()).await.unwrap();
        assert_eq!(
            home.stats,
            HomeStats {
                movies: 2,
                tv_shows: 2,
                movies_added_7d: 1,
                tv_shows_added_7d: 1,
                downloaded_episodes: 2,
            },
            "{backend:?}"
        );
        let ids: Vec<Uuid> = home.episodes_recent.iter().map(|entry| entry.id).collect();
        assert_eq!(ids, [ep_a, unmonitored, ep_b], "{backend:?}");
        let ids: Vec<Uuid> = home
            .episodes_upcoming
            .iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, [ep_b, ep_c], "{backend:?}");
        assert!(home.episodes_recent[0].has_files);

        // At most 10 each, earliest first.
        for n in 10..22 {
            fx.insert_episode_with(show, &ep(n, "2026-06-09")).await;
        }
        let home = lib(db).home(&user()).await.unwrap();
        assert_eq!(home.episodes_recent.len(), 10, "{backend:?}");
        assert_eq!(home.episodes_recent[0].id, ep_a);
        assert_eq!(home.episodes_recent[1].episode_number, Some(10));
    }
}

#[tokio::test]
async fn restricted_user_home_hides_items() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let visible_show = fx
            .insert_show(Item::new("Visible").category("tv_show"))
            .await;
        let hidden_show = fx.insert_show(Item::new("Hidden")).await;
        let visible_movie = fx
            .insert_movie(Item::new("Visible Movie").category("movie"))
            .await;
        let hidden_movie = fx
            .insert_movie(Item::new("Hidden Movie").category("anime_movie"))
            .await;
        for show in [visible_show, hidden_show] {
            let ep = fx.insert_episode(show, 1, Some("2026-06-14"), true).await;
            fx.insert_episode_file(&[ep], file_at("2026-06-14T00:00:00Z"))
                .await;
        }
        for movie in [visible_movie, hidden_movie] {
            fx.insert_movie_file(movie, file_at("2026-06-14T00:00:00Z"))
                .await;
        }

        let restricted = principal(
            Role::User,
            Restrictions::new(Some(vec!["tv_show".to_owned(), "movie".to_owned()]), None),
        );
        let home = lib(db).home(&restricted).await.unwrap();
        let mut ids: Vec<Uuid> = home.recently_added.iter().map(|e| e.id).collect();
        ids.sort();
        let mut want = vec![visible_show, visible_movie];
        want.sort();
        assert_eq!(ids, want, "{backend:?}");
        assert_eq!(home.recently_added_movies.len(), 1);
        assert_eq!(home.recently_added_tv.len(), 1);
        assert_eq!(
            home.stats,
            HomeStats {
                movies: 1,
                tv_shows: 1,
                // The fixtures' default `inserted_at` is after `now`.
                movies_added_7d: 1,
                tv_shows_added_7d: 1,
                downloaded_episodes: 1,
            },
            "{backend:?}"
        );
        assert_eq!(home.episodes_recent.len(), 1);
        assert_eq!(home.episodes_recent[0].media_item_id, visible_show);
        assert!(home.episodes_upcoming.is_empty());

        let all = lib(db).home(&user()).await.unwrap();
        assert_eq!(all.recently_added.len(), 4, "{backend:?}");
        assert_eq!(all.stats.downloaded_episodes, 2);
        assert_eq!(all.episodes_recent.len(), 2);
    }
}

#[tokio::test]
async fn latest_episode_prefers_a_matched_slot_on_a_tie() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let show = fx.insert_show(Item::new("Show")).await;
        let ep = fx.insert_episode(show, 1, None, true).await;
        // An unmatched file of the show and an episode file, same second.
        fx.insert_movie_file(show, file_at("2026-06-10T00:00:00Z"))
            .await;
        fx.insert_episode_file(&[ep], file_at("2026-06-10T00:00:00Z"))
            .await;
        let home = lib(db).home(&user()).await.unwrap();
        let latest = home.recently_added_tv[0].latest_episode.as_ref();
        assert_eq!(latest.map(|e| e.id), Some(ep), "{backend:?}");
    }
}

#[tokio::test]
async fn storage_breakdown_sums_files_by_library_type() {
    use common::fakes::TestPaths;
    use mydia_library::hooks::LibraryPathDirectory;
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let movies_lp = fx.insert_library_path_of("/m", "movies").await;
        let series_lp = fx.insert_library_path_of("/s", "series").await;
        let mixed_lp = fx.insert_library_path_of("/x", "mixed").await;
        let disabled_lp = fx.insert_library_path_of("/d", "movies").await;
        let movie = fx.insert_movie(Item::new("Movie")).await;
        fx.insert_movie_file(movie, File::new().library(movies_lp).size(100))
            .await;
        fx.insert_movie_file(movie, File::new().library(movies_lp).size(50).trashed())
            .await;
        fx.insert_movie_file(movie, File::new().library(series_lp).size(30))
            .await;
        fx.insert_movie_file(movie, File::new().library(mixed_lp).size(7))
            .await;
        fx.insert_movie_file(movie, File::new().library(disabled_lp).size(1000))
            .await;
        fx.insert_movie_file(movie, File::new().size(2000)).await;
        let mut paths = TestPaths::new(vec![
            TestPaths::lp(movies_lp, "/m", "movies"),
            TestPaths::lp(series_lp, "/s", "series"),
            TestPaths::lp(mixed_lp, "/x", "mixed"),
            TestPaths::lp(disabled_lp, "/d", "movies"),
        ]);
        paths.disabled.push(disabled_lp.to_string());
        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(paths);
        let breakdown = lib(db)
            .with_library_paths(paths)
            .storage_breakdown()
            .await
            .unwrap();
        assert_eq!(
            (
                breakdown.movies,
                breakdown.tv,
                breakdown.other,
                breakdown.total
            ),
            (100, 30, 7, 137),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn storage_capacity_is_unknown_without_libraries_or_with_s3() {
    use common::fakes::TestPaths;
    use mydia_library::hooks::LibraryPathDirectory;
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        assert!(lib(db).storage_capacity().await.unwrap().is_none());
        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths::new(vec![
            TestPaths::lp(Uuid::new_v4(), "/tmp", "movies"),
            TestPaths::lp(Uuid::new_v4(), "s3://bucket/media", "series"),
        ]));
        let capacity = lib(db).with_library_paths(paths).storage_capacity().await;
        assert!(capacity.unwrap().is_none(), "{backend:?}");
    }
}
