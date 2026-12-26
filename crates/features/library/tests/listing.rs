//! `Library::listing` and `Library::counts` on both backends: the Elixir
//! `LibraryListing` filters, search groups, sorts, availability status and
//! access restrictions.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone as _, Utc};
use common::{File, Fixture, Item};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_library::Library;
use mydia_library::entities::episodes;
use mydia_library::hooks::{ActiveDownloads, DownloadActivity, ItemKey, ProgressData, WatchState};
use mydia_library::listing::{EpisodeCount, ListingPage, ListingQuery, MediaKind, SortKey, Status};
use mydia_library::scope;
use sea_orm::{EntityTrait as _, QuerySelect as _};
use serde_json::json;
use uuid::Uuid;

/// 2026-06-15 02:00 UTC: still 2026-06-14 in New York.
fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 15, 2, 0, 0).unwrap()
}

fn lib(db: &mydia_db::Db) -> Library {
    Library::new(
        db.clone(),
        Arc::new(FixedClock::new(now())),
        mydia_events::EventBus::new(16),
    )
}

fn principal(role: Role, restrictions: Restrictions, tz: Option<&str>) -> Principal {
    Principal::new(
        Uuid::new_v4(),
        role,
        restrictions,
        tz.map(str::to_owned),
        AuthMethod::Session,
    )
}

fn admin() -> Principal {
    principal(Role::Admin, Restrictions::default(), None)
}

fn user() -> Principal {
    principal(Role::User, Restrictions::default(), None)
}

fn restricted(categories: Option<&[&str]>, age: Option<i32>) -> Principal {
    let cats = categories.map(|c| c.iter().map(|s| (*s).to_owned()).collect());
    principal(Role::User, Restrictions::new(cats, age), None)
}

fn titles(page: &ListingPage) -> Vec<&str> {
    page.rows.iter().map(|r| r.title.as_str()).collect()
}

fn movies() -> ListingQuery {
    ListingQuery::new(MediaKind::Movie)
}

fn shows() -> ListingQuery {
    ListingQuery::new(MediaKind::TvShow)
}

#[tokio::test]
async fn filters_by_type_and_monitored() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        fx.insert_movie(Item::new("Watched")).await;
        fx.insert_movie(Item::new("Ignored").monitored(false)).await;
        fx.insert_show(Item::new("Show")).await;
        let lib = lib(test_db.db());
        let p = user();

        let page = lib.listing(&p, movies()).await.unwrap();
        assert_eq!(titles(&page), ["Ignored", "Watched"], "{backend:?}");
        assert_eq!(page.total, 2);

        let mut q = movies();
        q.monitored = Some(true);
        assert_eq!(titles(&lib.listing(&p, q).await.unwrap()), ["Watched"]);
        let mut q = movies();
        q.monitored = Some(false);
        assert_eq!(titles(&lib.listing(&p, q).await.unwrap()), ["Ignored"]);

        let page = lib.listing(&p, shows()).await.unwrap();
        assert_eq!(titles(&page), ["Show"], "{backend:?}");
    }
}

#[tokio::test]
async fn library_filter_includes_episode_files_and_fileless_targeted_items() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        let a = fx.insert_library_path("/a").await;
        let b = fx.insert_library_path("/b").await;

        let on_disk = fx.insert_movie(Item::new("On Disk")).await;
        fx.insert_movie_file(on_disk, File::new().library(a)).await;
        fx.insert_movie(Item::new("Wanted Here").library(a)).await;
        // Targets A but its file is in B: it is where its files are.
        let elsewhere = fx.insert_movie(Item::new("Elsewhere").library(a)).await;
        fx.insert_movie_file(elsewhere, File::new().library(b))
            .await;
        // Trashed files and extras are not versions.
        let trashed = fx.insert_movie(Item::new("Trashed")).await;
        fx.insert_movie_file(trashed, File::new().library(a).trashed())
            .await;
        let extra = fx.insert_movie(Item::new("Extra Only")).await;
        fx.insert_movie_file(extra, File::new().library(a).extra("trailer"))
            .await;

        let show = fx.insert_show(Item::new("Episode Files")).await;
        let e1 = fx.insert_episode(show, 1, Some("2020-01-01"), true).await;
        fx.insert_episode_file(&[e1], File::new().library(a)).await;
        fx.insert_show(Item::new("Wanted Show").library(a)).await;
        let other = fx.insert_show(Item::new("Other Show")).await;
        let e2 = fx.insert_episode(other, 1, Some("2020-01-01"), true).await;
        fx.insert_episode_file(&[e2], File::new().library(b)).await;

        let lib = lib(test_db.db());
        let p = user();
        let mut q = movies();
        q.library_path_id = Some(a);
        assert_eq!(
            titles(&lib.listing(&p, q).await.unwrap()),
            ["On Disk", "Wanted Here"],
            "{backend:?}"
        );
        let mut q = shows();
        q.library_path_id = Some(a);
        assert_eq!(
            titles(&lib.listing(&p, q).await.unwrap()),
            ["Episode Files", "Wanted Show"],
            "{backend:?}"
        );
        let mut q = movies();
        q.library_path_id = Some(b);
        assert_eq!(titles(&lib.listing(&p, q).await.unwrap()), ["Elsewhere"]);
    }
}

#[tokio::test]
async fn search_title_group_before_overview_group() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        fx.insert_movie(Item::new("Alpha").metadata(json!({"overview": "A night at the HARBOR."})))
            .await;
        fx.insert_movie(Item::new("Zed").original_title("Harbor Lights"))
            .await;
        fx.insert_movie(Item::new("Harbor Watch")).await;
        fx.insert_movie(Item::new("Unrelated").year(2001)).await;
        let lib = lib(test_db.db());
        let p = user();

        let mut q = movies();
        q.q = "harBor".to_owned();
        let page = lib.listing(&p, q).await.unwrap();
        assert_eq!(
            titles(&page),
            ["Harbor Watch", "Zed", "Alpha"],
            "{backend:?}"
        );
        assert_eq!(page.total, 3);
        assert_eq!(page.description_match_start, Some(2));
        assert!(page.letter_offsets.is_empty());

        // Year is part of the title group.
        let mut q = movies();
        q.q = "2001".to_owned();
        let page = lib.listing(&p, q).await.unwrap();
        assert_eq!(titles(&page), ["Unrelated"]);
        assert_eq!(page.description_match_start, None);
    }
}

#[tokio::test]
async fn title_sort_ignores_leading_article_and_accents() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        for t in [
            "The Zebra",
            "Émile",
            "apple",
            "An Orange",
            "Ørsted",
            "123",
            "The",
        ] {
            fx.insert_movie(Item::new(t)).await;
        }
        let lib = lib(test_db.db());
        let p = user();
        let page = lib.listing(&p, movies()).await.unwrap();
        let asc = [
            "123",
            "apple",
            "Émile",
            "An Orange",
            "Ørsted",
            "The",
            "The Zebra",
        ];
        assert_eq!(titles(&page), asc, "{backend:?}");

        let mut q = movies();
        q.sort = SortKey::TitleDesc;
        let page = lib.listing(&p, q).await.unwrap();
        let mut desc = asc.to_vec();
        desc.reverse();
        assert_eq!(titles(&page), desc, "{backend:?}");
    }
}

#[tokio::test]
async fn size_sort_puts_fileless_last_both_directions() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        let small = fx.insert_movie(Item::new("Small")).await;
        fx.insert_movie_file(small, File::new().size(100).resolution("720p"))
            .await;
        let big = fx.insert_movie(Item::new("Big")).await;
        fx.insert_movie_file(big, File::new().size(200).resolution("1080p"))
            .await;
        fx.insert_movie_file(big, File::new().size(100).resolution("2160p"))
            .await;
        fx.insert_movie(Item::new("Nothing B")).await;
        fx.insert_movie(Item::new("Nothing A")).await;
        let lib = lib(test_db.db());
        let p = user();

        let mut q = movies();
        q.sort = SortKey::SizeAsc;
        let page = lib.listing(&p, q).await.unwrap();
        assert_eq!(
            titles(&page),
            ["Small", "Big", "Nothing A", "Nothing B"],
            "{backend:?}"
        );
        assert_eq!(page.total_size, 400);
        assert_eq!(page.rows[1].total_size, 300);
        let mut res = page.rows[1].resolutions.clone();
        res.sort();
        assert_eq!(res, ["1080p", "2160p"]);

        let mut q = movies();
        q.sort = SortKey::SizeDesc;
        let page = lib.listing(&p, q).await.unwrap();
        assert_eq!(
            titles(&page),
            ["Big", "Small", "Nothing A", "Nothing B"],
            "{backend:?}"
        );

        // Quality filters by height over the row's resolutions.
        let mut q = movies();
        q.quality = Some(mydia_library::listing::Quality::P2160);
        assert_eq!(titles(&lib.listing(&p, q).await.unwrap()), ["Big"]);
    }
}

#[tokio::test]
async fn series_status_counts_monitored_episodes_only_when_any() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        // One monitored episode, on disk; two unmonitored aired ones missing.
        let s1 = fx.insert_show(Item::new("S1 Monitored Scope")).await;
        let e = fx.insert_episode(s1, 1, Some("2026-01-01"), true).await;
        fx.insert_episode_file(&[e], File::new().size(5)).await;
        fx.insert_episode(s1, 2, Some("2026-01-08"), false).await;
        fx.insert_episode(s1, 3, Some("2026-01-15"), false).await;
        // No monitored episodes: classified over all of them.
        let s2 = fx.insert_show(Item::new("S2 All Scope")).await;
        let e = fx.insert_episode(s2, 1, Some("2026-01-01"), false).await;
        fx.insert_episode_file(&[e], File::new()).await;
        fx.insert_episode(s2, 2, Some("2026-01-08"), false).await;
        // Only future episodes.
        let s3 = fx.insert_show(Item::new("S3 Future")).await;
        fx.insert_episode(s3, 1, Some("2026-07-01"), true).await;
        fx.insert_episode(s3, 2, None, true).await;
        // No episodes at all.
        fx.insert_show(Item::new("S4 Empty")).await;

        let page = lib(test_db.db()).listing(&user(), shows()).await.unwrap();
        let by: BTreeMap<&str, _> = page.rows.iter().map(|r| (r.title.as_str(), r)).collect();

        let r = by["S1 Monitored Scope"];
        assert_eq!(r.status.state, Status::Downloaded, "{backend:?}");
        assert!(r.status.monitored);
        assert_eq!(
            r.episode_count,
            Some(EpisodeCount {
                downloaded: 1,
                expected: 1
            })
        );
        assert_eq!(r.total_size, 5);
        assert_eq!(r.last_air_date.unwrap().to_string(), "2026-01-15");
        assert_eq!(r.next_air_date, None);

        let r = by["S2 All Scope"];
        assert_eq!(r.status.state, Status::Partial, "{backend:?}");
        assert!(
            !r.status.monitored,
            "a monitored show with no monitored episodes is muted"
        );
        assert_eq!(
            r.episode_count,
            Some(EpisodeCount {
                downloaded: 1,
                expected: 2
            })
        );

        let r = by["S3 Future"];
        assert_eq!(r.status.state, Status::Upcoming, "{backend:?}");
        assert_eq!(r.next_air_date.unwrap().to_string(), "2026-07-01");
        assert_eq!(r.last_air_date.unwrap().to_string(), "2026-07-01");

        let r = by["S4 Empty"];
        assert_eq!(r.status.state, Status::Missing, "{backend:?}");
        assert!(r.status.monitored);

        let mut q = shows();
        q.progress = Some(Status::Partial);
        let page = lib(test_db.db()).listing(&user(), q).await.unwrap();
        assert_eq!(titles(&page), ["S2 All Scope"]);
    }
}

#[tokio::test]
async fn movie_upcoming_when_release_date_after_today_in_user_tz() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        // Today is 2026-06-15 in UTC and 2026-06-14 in New York.
        fx.insert_movie(Item::new("Premiere").metadata(json!({"release_date": "2026-06-15"})))
            .await;
        fx.insert_movie(Item::new("No Date")).await;
        fx.insert_movie(Item::new("Next Year").metadata(json!({"release_date": "2027-01-01"})))
            .await;
        let lib = lib(test_db.db());

        let utc = lib.listing(&user(), movies()).await.unwrap();
        let ny = lib
            .listing(
                &principal(
                    Role::User,
                    Restrictions::default(),
                    Some("America/New_York"),
                ),
                movies(),
            )
            .await
            .unwrap();
        let state = |page: &ListingPage, t: &str| {
            page.rows
                .iter()
                .find(|r| r.title == t)
                .unwrap()
                .status
                .state
        };
        assert_eq!(state(&utc, "Premiere"), Status::Missing, "{backend:?}");
        assert_eq!(state(&ny, "Premiere"), Status::Upcoming, "{backend:?}");
        assert_eq!(state(&utc, "No Date"), Status::Missing);
        assert_eq!(state(&utc, "Next Year"), Status::Upcoming);
    }
}

struct FakeActivity(ActiveDownloads);

#[async_trait]
impl DownloadActivity for FakeActivity {
    async fn active(&self, media_item_ids: &[Uuid]) -> Result<ActiveDownloads, String> {
        Ok(ActiveDownloads {
            items: self
                .0
                .items
                .iter()
                .filter(|id| media_item_ids.contains(id))
                .copied()
                .collect(),
            episodes: self.0.episodes.clone(),
        })
    }

    async fn in_flight_episodes(&self, _episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn in_flight_items(&self, _ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn occupying_episodes(&self, _episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn occupying_items(&self, _ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }
}

#[tokio::test]
async fn downloading_status_comes_from_hook() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        let movie = fx.insert_movie(Item::new("Grabbing")).await;
        let had = fx.insert_movie(Item::new("Has File")).await;
        fx.insert_movie_file(had, File::new()).await;
        let show = fx.insert_show(Item::new("Show")).await;
        let e1 = fx.insert_episode(show, 1, Some("2026-01-01"), true).await;
        fx.insert_episode(show, 2, Some("2026-01-08"), true).await;

        let plain = lib(test_db.db());
        let page = plain.listing(&user(), movies()).await.unwrap();
        assert!(
            page.rows
                .iter()
                .all(|r| r.status.state != Status::Downloading)
        );
        let page = plain.listing(&user(), shows()).await.unwrap();
        assert_eq!(page.rows[0].status.state, Status::Missing, "{backend:?}");

        let hooked =
            lib(test_db.db()).with_download_activity(Arc::new(FakeActivity(ActiveDownloads {
                items: HashSet::from([movie, had]),
                episodes: HashSet::from([e1]),
            })));
        let page = hooked.listing(&user(), movies()).await.unwrap();
        let state = |t: &str| {
            page.rows
                .iter()
                .find(|r| r.title == t)
                .unwrap()
                .status
                .state
        };
        assert_eq!(state("Grabbing"), Status::Downloading, "{backend:?}");
        assert_eq!(
            state("Has File"),
            Status::Downloaded,
            "files win over a download"
        );
        let page = hooked.listing(&user(), shows()).await.unwrap();
        assert_eq!(
            page.rows[0].status.state,
            Status::Downloading,
            "{backend:?}"
        );
    }
}

/// Item-level progress for one movie id, as `streaming` answers.
struct FakeWatch(Uuid);

#[async_trait]
impl WatchState for FakeWatch {
    async fn progress(
        &self,
        _user: &Principal,
        keys: &[ItemKey],
    ) -> Result<HashMap<ItemKey, ProgressData>, String> {
        Ok(keys
            .iter()
            .filter(|k| **k == ItemKey::Movie(self.0))
            .map(|k| {
                (
                    *k,
                    ProgressData {
                        position_seconds: 40,
                        duration_seconds: Some(100),
                        completion_percentage: Some(40.0),
                        watched: false,
                        last_watched_at: None,
                    },
                )
            })
            .collect())
    }
}

#[tokio::test]
async fn rows_carry_progress_from_the_watch_state_hook() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        let started = fx.insert_movie(Item::new("Started")).await;
        fx.insert_movie(Item::new("Untouched")).await;

        let page = lib(test_db.db()).listing(&user(), movies()).await.unwrap();
        assert!(page.rows.iter().all(|r| r.progress.is_none()));

        let hooked = lib(test_db.db()).with_watch_state(Arc::new(FakeWatch(started)));
        let page = hooked.listing(&user(), movies()).await.unwrap();
        let progress = |t: &str| {
            let row = page.rows.iter().find(|r| r.title == t).unwrap();
            serde_json::to_value(&row.progress).unwrap()
        };
        assert_eq!(
            progress("Started"),
            json!({"position_seconds": 40, "duration_seconds": 100,
                   "completion_percentage": 40.0, "watched": false})
        );
        assert_eq!(progress("Untouched"), json!(null));
    }
}

async fn restriction_fixture(fx: &Fixture<'_>) {
    for (t, cat, age) in [
        ("Family", Some("movie"), Some(12)),
        ("Grown Up", Some("movie"), Some(18)),
        ("Anime", Some("anime_movie"), Some(7)),
        ("Unclassified", None, Some(7)),
        ("Unrated", Some("movie"), None),
    ] {
        let mut item = Item::new(t);
        if let Some(c) = cat {
            item = item.category(c);
        }
        if let Some(a) = age {
            item = item.age(a);
        }
        fx.insert_movie(item).await;
    }
    fx.insert_show(Item::new("Kids Show").category("tv_show").age(7))
        .await;
    fx.insert_show(Item::new("Adult Show").category("tv_show").age(18))
        .await;
}

#[tokio::test]
async fn restricted_user_listing_hides_disallowed_category_null_category_and_unrated() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        restriction_fixture(&fx).await;
        let lib = lib(test_db.db());

        let both = restricted(Some(&["movie", "tv_show"]), Some(13));
        assert_eq!(
            titles(&lib.listing(&both, movies()).await.unwrap()),
            ["Family"],
            "{backend:?}"
        );
        assert_eq!(
            titles(&lib.listing(&both, shows()).await.unwrap()),
            ["Kids Show"]
        );
        let cats = restricted(Some(&["movie"]), None);
        assert_eq!(
            titles(&lib.listing(&cats, movies()).await.unwrap()),
            ["Family", "Grown Up", "Unrated"]
        );
        let age = restricted(None, Some(13));
        assert_eq!(
            titles(&lib.listing(&age, movies()).await.unwrap()),
            ["Anime", "Family", "Unclassified"]
        );
        // Admins are never restricted, whatever their stored limits.
        let restricted_admin = principal(
            Role::Admin,
            Restrictions::new(Some(vec!["movie".to_owned()]), Some(1)),
            None,
        );
        assert_eq!(
            lib.listing(&restricted_admin, movies())
                .await
                .unwrap()
                .total,
            5
        );
        assert_eq!(lib.listing(&admin(), movies()).await.unwrap().total, 5);
    }
}

#[tokio::test]
async fn restricted_user_counts_match_listing() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        restriction_fixture(&fx).await;
        let lib = lib(test_db.db());
        for p in [
            admin(),
            user(),
            restricted(Some(&["movie", "tv_show"]), Some(13)),
            restricted(Some(&["movie"]), None),
            restricted(None, Some(13)),
        ] {
            let counts = lib.counts(&p).await.unwrap();
            assert_eq!(
                counts.movies,
                lib.listing(&p, movies()).await.unwrap().total,
                "{backend:?} {p:?}"
            );
            assert_eq!(
                counts.tv_shows,
                lib.listing(&p, shows()).await.unwrap().total,
                "{backend:?} {p:?}"
            );
        }
        let counts = lib.counts(&user()).await.unwrap();
        assert_eq!((counts.movies, counts.tv_shows), (5, 2));
    }
}

#[tokio::test]
async fn episode_restriction_follows_the_show() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        let kids = fx
            .insert_show(Item::new("Kids").category("tv_show").age(7))
            .await;
        let adult = fx
            .insert_show(Item::new("Adult").category("tv_show").age(18))
            .await;
        let ok = fx.insert_episode(kids, 1, None, true).await;
        fx.insert_episode(adult, 1, None, true).await;
        let visible = |p: Principal| {
            let db = test_db.db().clone();
            async move {
                scope::restrict_episodes(
                    episodes::Entity::find()
                        .select_only()
                        .column(episodes::Column::Id),
                    &p,
                )
                .into_tuple::<mydia_db::types::DbUuid>()
                .all(db.conn())
                .await
                .unwrap()
                .into_iter()
                .map(|u| u.0)
                .collect::<HashSet<_>>()
            }
        };
        assert_eq!(
            visible(restricted(None, Some(13))).await,
            HashSet::from([ok])
        );
        assert_eq!(visible(user()).await.len(), 2, "{backend:?}");
    }
}

#[tokio::test]
async fn letter_offsets_point_at_first_row_of_each_letter() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        for t in ["cherry", "123 Go", "Avocado", "The Banana", "Apple"] {
            fx.insert_movie(Item::new(t)).await;
        }
        let lib = lib(test_db.db());
        let p = user();
        let page = lib.listing(&p, movies()).await.unwrap();
        let expect: BTreeMap<String, usize> = [("#", 0), ("a", 1), ("b", 3), ("c", 4)]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        assert_eq!(page.letter_offsets, expect, "{backend:?}");

        let mut q = movies();
        q.sort = SortKey::TitleDesc;
        let page = lib.listing(&p, q).await.unwrap();
        let expect: BTreeMap<String, usize> = [("c", 0), ("b", 1), ("a", 2), ("#", 4)]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        assert_eq!(page.letter_offsets, expect);

        // Offsets cover the whole listing, not the page.
        let mut q = movies();
        q.offset = 3;
        q.limit = 1;
        let page = lib.listing(&p, q).await.unwrap();
        assert_eq!(titles(&page), ["The Banana"]);
        assert_eq!(page.total, 5);
        assert_eq!(page.letter_offsets["c"], 4);

        let mut q = movies();
        q.sort = SortKey::YearAsc;
        assert!(lib.listing(&p, q).await.unwrap().letter_offsets.is_empty());
        let mut q = movies();
        q.q = "a".to_owned();
        assert!(lib.listing(&p, q).await.unwrap().letter_offsets.is_empty());
    }
}

#[tokio::test]
async fn added_sort_uses_content_arrival_then_inserted_at() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        // Tracked long ago, content arrived recently.
        let old = fx
            .insert_movie(Item::new("Old Record").inserted_at("2020-01-01T00:00:00Z"))
            .await;
        fx.insert_movie_file(old, File::new().inserted_at("2026-05-01T00:00:00Z"))
            .await;
        // No files: its own inserted_at.
        fx.insert_movie(Item::new("Wanted").inserted_at("2026-03-01T00:00:00Z"))
            .await;
        let mid = fx
            .insert_movie(Item::new("Mid").inserted_at("2026-01-01T00:00:00Z"))
            .await;
        fx.insert_movie_file(mid, File::new().inserted_at("2026-04-01T00:00:00Z"))
            .await;
        let lib = lib(test_db.db());
        let mut q = movies();
        q.sort = SortKey::AddedDesc;
        let page = lib.listing(&user(), q).await.unwrap();
        assert_eq!(
            titles(&page),
            ["Old Record", "Mid", "Wanted"],
            "{backend:?}"
        );
        assert_eq!(
            page.rows[0].added_at.to_rfc3339(),
            "2026-05-01T00:00:00+00:00"
        );
        let mut q = movies();
        q.sort = SortKey::AddedAsc;
        let page = lib.listing(&user(), q).await.unwrap();
        assert_eq!(titles(&page), ["Wanted", "Mid", "Old Record"]);
    }
}

#[tokio::test]
async fn rows_carry_rating_runtime_and_genres() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        fx.insert_movie(Item::new("Alpha").metadata(json!({
            "vote_average": 7.8,
            "runtime": 135,
            "genres": ["Drama", {"id": 1, "name": "Mystery"}, 7],
        })))
        .await;
        fx.insert_movie(Item::new("Bare")).await;
        let page = lib(test_db.db()).listing(&user(), movies()).await.unwrap();
        let [alpha, bare] = &page.rows[..] else {
            panic!("two rows expected on {backend:?}");
        };
        assert_eq!(alpha.vote_average, Some(7.8), "{backend:?}");
        assert_eq!(alpha.runtime, Some(135));
        assert_eq!(alpha.genres, ["Drama", "Mystery"]);
        assert_eq!((bare.vote_average, bare.runtime), (None, None));
        assert!(bare.genres.is_empty());
    }
}

#[tokio::test]
async fn api_items_expose_original_and_alternative_titles() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        let movie = fx
            .insert_movie(
                Item::new("The Lantern and Ash")
                    .year(2031)
                    .original_title("La Lanterna")
                    .metadata(json!({
                        "alternative_titles": ["Starfall: The Lantern and Ash", 7],
                        "release_date": "2031-01-01",
                    })),
            )
            .await;
        let show = fx
            .insert_show(
                Item::new("Show").metadata(json!({"alternative_titles": ["Alias", "Alias"]})),
            )
            .await;
        let items = lib(test_db.db()).api_items(&[movie, show]).await.unwrap();
        assert_eq!(items.len(), 2, "{backend:?}");
        let movie_item = items.iter().find(|item| item.id == movie).unwrap();
        assert_eq!(movie_item.original_title.as_deref(), Some("La Lanterna"));
        assert_eq!(
            movie_item.alternative_titles,
            vec!["Starfall: The Lantern and Ash".to_owned()]
        );
        let show_item = items.iter().find(|item| item.id == show).unwrap();
        assert_eq!(show_item.original_title, None);
        assert_eq!(
            show_item.alternative_titles,
            vec!["Alias".to_owned(), "Alias".to_owned()]
        );
    }
}

/// The Library API's `episodes` come as Elixir preloads them, unordered.
#[tokio::test]
async fn api_items_as_stored_keep_the_episode_order() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        let show = fx.insert_show(Item::new("Harbour Nine")).await;
        let mut stored = Vec::new();
        for (n, number) in [3, 1, 2].into_iter().enumerate() {
            let id = fx.insert_episode(show, number, None, true).await;
            let sql = format!(
                "UPDATE episodes SET inserted_at = '2026-01-01T00:00:0{n}Z' WHERE id = '{id}'"
            );
            execute_all(test_db.db(), &[&sql]).await;
            stored.push(number);
        }
        let numbers = |items: Vec<mydia_library::api_items::ApiItem>| -> Vec<i32> {
            items[0].episodes.iter().map(|e| e.episode_number).collect()
        };
        let lib = lib(test_db.db());
        let as_stored = lib.api_items_as_stored(&[show]).await.unwrap();
        assert_eq!(numbers(as_stored), stored, "{backend:?}");
        let sorted = lib.api_items(&[show]).await.unwrap();
        assert_eq!(numbers(sorted), [1, 2, 3], "{backend:?}");
    }
}

#[tokio::test]
async fn search_finds_a_show_by_an_alternative_title() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let fx = Fixture::new(test_db.db());
        fx.insert_show(
            Item::new("Glass Harbor Kai")
                .metadata(json!({"alternative_titles": ["Glass Harbor Z Kai", 7]})),
        )
        .await;
        fx.insert_show(Item::new("Glass Harbor")).await;
        let mut q = shows();
        q.q = "harbor z kai".to_owned();
        let page = lib(test_db.db()).listing(&user(), q).await.unwrap();
        assert_eq!(titles(&page), ["Glass Harbor Kai"], "{backend:?}");
        assert_eq!(page.description_match_start, None);
    }
}
