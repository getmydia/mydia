//! The detail page's download settings: the resolved target library and why,
//! the search start, the picker choices, and the edits that set and clear
//! them without a history record.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::sync::Arc;

use chrono::{TimeZone as _, Utc};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_core::error::{Classify as _, ErrorKind};
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_library::Library;
use mydia_library::edits::{DownloadSettings, ItemChanges};
use mydia_library::item_settings::{SearchStart, TargetLibrary, TargetReason};
use serde_json::json;
use uuid::Uuid;

use crate::common::fakes::TestPaths;
use crate::common::{Episode, File, Fixture, Item, TS};

fn principal(role: Role) -> Principal {
    Principal::new(
        Uuid::new_v4(),
        role,
        Restrictions::default(),
        None,
        AuthMethod::Session,
    )
}

fn lib(db: &Db, bus: &EventBus, paths: TestPaths) -> Library {
    let now = Utc.with_ymd_and_hms(2026, 6, 15, 2, 0, 0).unwrap();
    Library::new(db.clone(), Arc::new(FixedClock::new(now)), bus.clone())
        .with_library_paths(Arc::new(paths))
}

fn settings(settings: DownloadSettings) -> ItemChanges {
    ItemChanges {
        settings,
        ..ItemChanges::default()
    }
}

#[tokio::test]
async fn detail_names_the_target_library_and_why() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let first = fx.insert_library_path("/media/films").await;
        let second = fx.insert_library_path("/disk2/films").await;
        let shows = fx.insert_library_path_of("/media/shows", "series").await;
        let film = fx
            .insert_movie(Item::new("Film").metadata(json!({
                "original_language": "jpn",
                "release_date": "2026-06-01",
                "digital_release_date": "2026-07-20"
            })))
            .await;
        let show = fx.insert_show(Item::new("Show")).await;
        let paths = TestPaths::new(vec![
            TestPaths::lp(first, "/media/films", "movies"),
            TestPaths::lp(second, "/disk2/films", "movies"),
            TestPaths::lp(shows, "/media/shows", "series"),
        ]);
        let bus = EventBus::new(16);
        let p = principal(Role::User);
        let target = |name: &str, reason| {
            Some(TargetLibrary {
                name: name.to_owned(),
                reason,
            })
        };

        let l = lib(db, &bus, paths.clone());
        let detail = l.detail(&p, film).await.unwrap();
        assert_eq!(
            detail.target_library,
            target("/media/films", TargetReason::FirstCompatible)
        );
        assert_eq!(detail.path, None);
        assert_eq!(detail.original_language.as_deref(), Some("ja"));
        assert_eq!(detail.default_download_audio_language, "original");
        assert_eq!(
            detail.search_start,
            Some(SearchStart {
                level: "released".into(),
                eligible_on: "2026-07-20".parse().ok(),
                available: false,
            })
        );

        let mut with_default = paths.clone();
        with_default.default_movies = Some(second.to_string());
        let detail = lib(db, &bus, with_default).detail(&p, film).await.unwrap();
        assert_eq!(
            detail.target_library,
            target("/disk2/films", TargetReason::TypeDefault)
        );

        fx.insert_movie_file(
            film,
            File::new().library(second).metadata(json!({"streams": [
                {"type": "video", "codec": "hevc"},
                {"type": "audio", "codec": "ac3", "channels": 2, "title": "Director's Commentary"},
                {"type": "audio", "codec": "ac3", "channels": 6, "language": "eng"},
                {"type": "audio", "codec": "truehd", "channels": 8, "language": "jpn",
                 "is_default": true, "channel_layout": "7.1"}
            ]})),
        )
        .await;
        let ep = fx.insert_episode_with(show, &Episode::new(1, 1)).await;
        fx.insert_episode_file(&[ep], File::new().library(shows))
            .await;
        execute_all(
            db,
            &[
                &format!(
                    "UPDATE media_files SET relative_path = 'Film (2026)/film.mkv' WHERE media_item_id = '{film}'"
                ),
                &format!(
                    "UPDATE media_files SET relative_path = 'Show/Season 01/a.mkv' WHERE episode_id = '{ep}'"
                ),
            ],
        )
        .await;
        let detail = l.detail(&p, film).await.unwrap();
        assert_eq!(
            detail.target_library,
            target("/disk2/films", TargetReason::ExistingFiles)
        );
        assert_eq!(detail.path.as_deref(), Some("/disk2/films/Film (2026)"));
        let tracks: Vec<(Option<&str>, Option<&str>, bool)> = detail.files[0]
            .audio_tracks
            .iter()
            .map(|t| (t.label.as_deref(), t.language.as_deref(), t.commentary))
            .collect();
        assert_eq!(
            tracks,
            vec![
                (Some("TrueHD 7.1"), Some("jpn"), false),
                (Some("AC3 5.1"), Some("eng"), false),
                (Some("AC3 Stereo"), None, true),
            ]
        );
        assert_eq!(detail.files[0].audio_tracks[0].title, "truehd · 7.1 · jpn");

        let detail = l.detail(&p, show).await.unwrap();
        assert_eq!(detail.path.as_deref(), Some("/media/shows/Show"));
        assert_eq!(detail.search_start, None, "shows wait for air dates");
    }
}

#[tokio::test]
async fn download_settings_are_set_cleared_and_checked() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let first = fx.insert_library_path("/media/films").await;
        let second = fx.insert_library_path("/disk2/films").await;
        let shows = fx.insert_library_path_of("/media/shows", "series").await;
        let film = fx.insert_movie(Item::new("Film")).await;
        let profile = Uuid::new_v4();
        execute_all(
            db,
            &[&format!(
                "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
                 VALUES ('{profile}', 'Sharp', '{TS}', '{TS}')"
            )],
        )
        .await;
        let mut hidden = TestPaths::lp(Uuid::new_v4(), "/old", "movies");
        hidden.monitored = false;
        let mut declared = TestPaths::lp(Uuid::new_v4(), "/env", "movies");
        declared.id = "runtime::library_path::/env".into();
        let bus = EventBus::new(16);
        let l = lib(
            db,
            &bus,
            TestPaths::new(vec![
                TestPaths::lp(first, "/media/films", "movies"),
                TestPaths::lp(second, "/disk2/films", "mixed"),
                TestPaths::lp(shows, "/media/shows", "series"),
                hidden,
                declared,
            ]),
        );
        let p = principal(Role::User);
        let mut records = bus.subscribe::<ActivityRecord>();

        let options = l.item_options(&p, film).await.unwrap();
        assert_eq!(options.quality_profiles.len(), 1);
        assert_eq!(options.quality_profiles[0].name, "Sharp");
        assert_eq!(options.default_minimum_availability, "released");
        let ids: Vec<Uuid> = options.libraries.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![first, second]);
        let refused = l.item_options(&principal(Role::Readonly), film).await;
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::Forbidden);

        l.update_item_live(
            &p,
            film,
            settings(DownloadSettings {
                quality_profile_id: Some(Some(profile)),
                library_path_id: Some(Some(second)),
                minimum_availability: Some(Some("announced".into())),
                download_audio_language: Some(Some(" JPN ".into())),
            }),
        )
        .await
        .unwrap();
        let detail = l.detail(&p, film).await.unwrap();
        assert_eq!(detail.quality_profile_name.as_deref(), Some("Sharp"));
        assert_eq!(
            detail.target_library.map(|t| t.reason),
            Some(TargetReason::Explicit)
        );
        assert_eq!(detail.minimum_availability.as_deref(), Some("announced"));
        assert!(detail.search_start.unwrap().available);
        assert_eq!(detail.download_audio_language.as_deref(), Some("ja"));

        // One field at a time: the others stay.
        l.update_item_live(
            &p,
            film,
            settings(DownloadSettings {
                quality_profile_id: Some(None),
                ..DownloadSettings::default()
            }),
        )
        .await
        .unwrap();
        let detail = l.detail(&p, film).await.unwrap();
        assert_eq!(detail.quality_profile_id, None);
        assert_eq!(detail.library_path_id, Some(second));
        assert_eq!(detail.download_audio_language.as_deref(), Some("ja"));

        let missing = Some(Some(Uuid::new_v4()));
        for bad in [
            DownloadSettings {
                quality_profile_id: missing,
                ..DownloadSettings::default()
            },
            DownloadSettings {
                library_path_id: missing,
                ..DownloadSettings::default()
            },
            DownloadSettings {
                minimum_availability: Some(Some("someday".into())),
                ..DownloadSettings::default()
            },
            DownloadSettings {
                download_audio_language: Some(Some("klingon".into())),
                ..DownloadSettings::default()
            },
        ] {
            let refused = l.update_item_live(&p, film, settings(bad)).await;
            assert_eq!(refused.unwrap_err().kind(), ErrorKind::Invalid);
        }
        assert!(records.try_recv().is_err(), "not audited, as in Elixir");
    }
}
