//! The revision clock (`Mydia.Jobs.LibraryRevisionClock`,
//! `Mydia.LibraryApi.RevisionClock.catch_up/2`): when the date crosses a
//! show's episode air date or a movie's release date, the item's revision
//! marker moves so `mediaItemChanges` delivers its new status.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::sync::Arc;

use chrono::{NaiveDate, TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_library::Library;
use mydia_library_api::revisions::{self, catch_up};
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn library(db: &mydia_db::Db) -> Library {
    Library::new(
        db.clone(),
        Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 9, 1, 0, 0, 0).unwrap(),
        )),
        mydia_events::EventBus::new(16),
    )
}

async fn revision(db: &mydia_db::Db, id: Uuid) -> i64 {
    revisions::markers(db, &[id]).await.unwrap()[&id].revision
}

#[tokio::test]
async fn catch_up_marks_items_whose_dates_were_crossed() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let lib = library(db);
        let (aired, later_show, released, later_movie) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let item = |id: Uuid, kind: &str, metadata: &str| {
            format!(
                "INSERT INTO media_items (id, type, title, metadata, inserted_at, updated_at) \
                 VALUES ('{id}', '{kind}', 't', '{metadata}', '{TS}', '{TS}')"
            )
        };
        let episode = |show: Uuid, air: &str| {
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, air_date, monitored, inserted_at, updated_at) \
                 VALUES ('{}', '{show}', 1, 1, '{air}', TRUE, '{TS}', '{TS}')",
                Uuid::new_v4()
            )
        };
        execute_all(
            db,
            &[
                &item(aired, "tv_show", "{}"),
                &item(later_show, "tv_show", "{}"),
                &item(released, "movie", r#"{"release_date":"2026-09-02"}"#),
                &item(later_movie, "movie", r#"{"release_date":"2026-12-01"}"#),
                &episode(aired, "2026-09-03"),
                &episode(later_show, "2026-12-01"),
            ],
        )
        .await;

        // No clock row yet (the Rust baseline does not seed one): the first
        // sweep plants the watermark at today and marks nothing.
        assert_eq!(
            catch_up(db, &lib, day(2026, 9, 1)).await.unwrap(),
            0,
            "{backend:?}"
        );
        let before = [
            revision(db, aired).await,
            revision(db, later_show).await,
            revision(db, released).await,
            revision(db, later_movie).await,
        ];
        assert_eq!(catch_up(db, &lib, day(2026, 9, 1)).await.unwrap(), 0);

        // Crossing 09-02 and 09-03 moves the movie released on 09-02 and the
        // show whose episode aired 09-03, and nothing else.
        assert_eq!(catch_up(db, &lib, day(2026, 9, 3)).await.unwrap(), 2);
        let after = [
            revision(db, aired).await,
            revision(db, later_show).await,
            revision(db, released).await,
            revision(db, later_movie).await,
        ];
        let top = *before.iter().max().unwrap();
        assert!(after[0] > top && after[2] > top, "{before:?} {after:?}");
        assert_eq!((after[1], after[3]), (before[1], before[3]));

        // The watermark moved: the same day again, or an earlier one, is a
        // no-op.
        assert_eq!(catch_up(db, &lib, day(2026, 9, 3)).await.unwrap(), 0);
        assert_eq!(catch_up(db, &lib, day(2026, 9, 2)).await.unwrap(), 0);
        assert_eq!(revision(db, aired).await, after[0]);
    }
}
