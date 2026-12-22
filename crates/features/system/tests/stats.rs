//! Playback stats (`System::playback_stats`) from `playback.started`
//! `events` rows, on every backend.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::sync::Arc;

use chrono::{DateTime, NaiveDate, TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_system::System;
use mydia_system::entities::events;
use sea_orm::{ActiveModelTrait as _, Set};
use uuid::Uuid;

async fn event(db: &Db, kind: &str, actor: &str, resource: (&str, Uuid), at: DateTime<Utc>) {
    events::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        category: Set("playback".to_owned()),
        r#type: Set(kind.to_owned()),
        actor_type: Set(Some("user".to_owned())),
        actor_id: Set(Some(actor.to_owned())),
        resource_type: Set(Some(resource.0.to_owned())),
        resource_id: Set(Some(DbUuid(resource.1))),
        severity: Set("info".to_owned()),
        metadata: Set(Some("{}".to_owned())),
        inserted_at: Set(UtcSeconds::new(at)),
    }
    .insert(db.conn())
    .await
    .unwrap();
}

fn day(d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2027, 1, d).unwrap()
}

#[tokio::test]
async fn plays_per_day_counts_started_events() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let now = Utc.with_ymd_and_hms(2027, 1, 15, 12, 0, 0).unwrap();
        let system = System::new(db.clone(), Arc::new(FixedClock::new(now)));
        let (movie, episode) = (Uuid::new_v4(), Uuid::new_v4());
        let at = |d, h| Utc.with_ymd_and_hms(2027, 1, d, h, 0, 0).unwrap();

        // Two movie plays and an episode play today (UTC dates: 23:30 stays
        // on its own day), one play on the 13th, one before the window.
        event(
            &db,
            "playback.started",
            "u1",
            ("media_item", movie),
            at(15, 0),
        )
        .await;
        event(
            &db,
            "playback.started",
            "u2",
            ("media_item", movie),
            at(15, 11),
        )
        .await;
        event(
            &db,
            "playback.started",
            "u1",
            ("episode", episode),
            at(15, 23),
        )
        .await;
        event(
            &db,
            "playback.started",
            "u1",
            ("media_item", movie),
            at(13, 23),
        )
        .await;
        event(
            &db,
            "playback.started",
            "u1",
            ("media_item", movie),
            at(8, 12),
        )
        .await;
        // Other event types never count.
        event(
            &db,
            "playback.progressed",
            "u1",
            ("media_item", movie),
            at(15, 1),
        )
        .await;
        event(
            &db,
            "playback.finished",
            "u1",
            ("media_item", movie),
            at(14, 1),
        )
        .await;

        let stats = system.playback_stats(3, "Etc/UTC").await.unwrap();
        let days: Vec<_> = stats
            .plays_per_day
            .iter()
            .map(|d| (d.date, d.count, d.movies, d.episodes))
            .collect();
        assert_eq!(
            days,
            vec![(day(13), 1, 1, 0), (day(14), 0, 0, 0), (day(15), 3, 2, 1),]
        );

        // A wider window reaches the 8th; zero days are present.
        let stats = system.playback_stats(8, "Etc/UTC").await.unwrap();
        assert_eq!(stats.plays_per_day.len(), 8);
        assert_eq!(stats.plays_per_day[0].date, day(8));
        assert_eq!(stats.plays_per_day[0].count, 1);
        assert_eq!(stats.plays_per_day[1].count, 0);

        // Clamped to at least one day.
        assert_eq!(
            system
                .playback_stats(0, "Etc/UTC")
                .await
                .unwrap()
                .plays_per_day
                .len(),
            1
        );
    }
}

#[tokio::test]
async fn plays_are_counted_on_the_servers_local_day() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        // 21:00 on the 14th in Toronto.
        let now = Utc.with_ymd_and_hms(2027, 1, 15, 2, 0, 0).unwrap();
        let system = System::new(db.clone(), Arc::new(FixedClock::new(now)));
        let movie = Uuid::new_v4();
        for (d, h) in [(15, 1), (14, 4), (13, 4)] {
            let at = Utc.with_ymd_and_hms(2027, 1, d, h, 0, 0).unwrap();
            event(&db, "playback.started", "u1", ("media_item", movie), at).await;
        }

        let stats = system.playback_stats(2, "America/Toronto").await.unwrap();
        let days: Vec<_> = stats
            .plays_per_day
            .iter()
            .map(|d| (d.date, d.count))
            .collect();
        // The play of the 13th at 04:00 UTC was on the 12th, before the window.
        assert_eq!(days, vec![(day(13), 1), (day(14), 1)]);
    }
}

#[tokio::test]
async fn recent_plays_newest_first_one_per_viewer_and_title() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let now = Utc.with_ymd_and_hms(2027, 1, 15, 12, 0, 0).unwrap();
        let system = System::new(db.clone(), Arc::new(FixedClock::new(now)));
        let (movie, episode) = (Uuid::new_v4(), Uuid::new_v4());
        let at = |h| Utc.with_ymd_and_hms(2027, 1, 15, h, 0, 0).unwrap();

        event(&db, "playback.started", "u1", ("media_item", movie), at(1)).await;
        event(&db, "playback.started", "u1", ("episode", episode), at(2)).await;
        event(&db, "playback.started", "u1", ("media_item", movie), at(3)).await;
        event(&db, "playback.started", "u2", ("media_item", movie), at(4)).await;
        event(
            &db,
            "playback.progressed",
            "u2",
            ("episode", episode),
            at(5),
        )
        .await;

        let plays = system.recent_plays(15).await.unwrap();
        let got: Vec<_> = plays
            .iter()
            .map(|p| {
                (
                    p.user_id.as_deref().unwrap(),
                    p.resource_type.as_str(),
                    p.resource_id,
                    p.played_at,
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("u2", "media_item", movie, at(4)),
                ("u1", "media_item", movie, at(3)),
                ("u1", "episode", episode, at(2)),
            ]
        );
        assert_eq!(system.recent_plays(2).await.unwrap().len(), 2);
    }
}
