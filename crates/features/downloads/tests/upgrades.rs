//! `DownloadsUpgradeHooks` (`mydia_library::hooks::UpgradeDownloads`):
//! occupying downloads, active season-pack filtering, download info and the
//! upgrade rejection / redundant blacklist paths.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: setup and assertion failures must fail the test"
)]

use crate::common;

use chrono::Duration;
use common::ctx;
use mydia_core::clock::Clock as _;
use mydia_db::harness::{backends, execute_all};
use mydia_db::types::UtcSeconds;
use mydia_downloads::DownloadsUpgradeHooks;
use mydia_downloads::history::NewDownload;
use mydia_library::hooks::{EpisodeSeasonKey, UpgradeDownloads};
use serde_json::json;
use uuid::Uuid;

const TS: &str = "2026-01-01T00:00:00Z";

async fn insert_item(db: &mydia_db::Db, id: Uuid, kind: &str, title: &str) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', 1999, true, '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_episode(db: &mydia_db::Db, id: Uuid, show: Uuid, season: i32, ep: i32) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, air_date, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', {season}, {ep}, true, '2025-01-01', '{TS}', '{TS}')"
        )],
    )
    .await;
}

#[tokio::test]
async fn occupying_downloads_and_active_season_packs() {
    for backend in backends() {
        let env = ctx(backend).await;
        let hooks = DownloadsUpgradeHooks::new(env.service.clone());
        let db = env.db.db();
        let item_a = Uuid::new_v4();
        let item_b = Uuid::new_v4();
        let show = Uuid::new_v4();
        insert_item(db, item_a, "movie", "A").await;
        insert_item(db, item_b, "movie", "B").await;
        insert_item(db, show, "tv_show", "Show").await;
        let ep1 = Uuid::new_v4();
        let ep2 = Uuid::new_v4();
        insert_episode(db, ep1, show, 2, 1).await;
        insert_episode(db, ep2, show, 1, 1).await;

        let active = env
            .service
            .create_download(NewDownload {
                media_item_id: Some(item_a),
                title: "Active".into(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let completed = env
            .service
            .create_download(NewDownload {
                media_item_id: Some(item_b),
                title: "Completed".into(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        env.service
            .update_download(completed.clone(), |active| {
                active.completed_at = sea_orm::Set(Some(UtcSeconds::new(env.clock.now())));
            })
            .await
            .unwrap();
        let imported = env
            .service
            .create_download(NewDownload {
                media_item_id: Some(item_b),
                title: "Imported".into(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        env.service
            .update_download(imported, |active| {
                active.imported_at = sea_orm::Set(Some(UtcSeconds::new(env.clock.now())));
            })
            .await
            .unwrap();
        let terminal = env
            .service
            .create_download(NewDownload {
                media_item_id: Some(item_b),
                title: "Terminal".into(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        env.service
            .update_download(terminal, |active| {
                active.import_failed_at = sea_orm::Set(Some(UtcSeconds::new(env.clock.now())));
            })
            .await
            .unwrap();
        let retrying = env
            .service
            .create_download(NewDownload {
                media_item_id: Some(item_b),
                title: "Retrying".into(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        env.service
            .update_download(retrying, |active| {
                active.import_failed_at = sea_orm::Set(Some(UtcSeconds::new(env.clock.now())));
                active.import_next_retry_at =
                    sea_orm::Set(Some(UtcSeconds::new(env.clock.now() + Duration::hours(1))));
            })
            .await
            .unwrap();
        let errored = env
            .service
            .create_download(NewDownload {
                media_item_id: Some(item_b),
                title: "Errored".into(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        env.service
            .update_download(errored, |active| {
                active.error_message = sea_orm::Set(Some("client failed".to_owned()));
            })
            .await
            .unwrap();

        let item_ids = hooks.occupying_media_item_ids().await.unwrap();
        assert!(item_ids.contains(&item_a), "{backend:?}");
        assert!(item_ids.contains(&item_b), "{backend:?}");
        assert_eq!(item_ids.len(), 2);

        // An active season-2 pack hides season 2's episode, not season 1's.
        let pack = env
            .service
            .create_download(NewDownload {
                media_item_id: Some(show),
                title: "Show.S02.Pack".into(),
                metadata: Some(json!({"season_pack": true, "season_number": 2})),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let covered = hooks
            .episodes_in_active_season_packs(&[
                EpisodeSeasonKey {
                    episode_id: ep1,
                    media_item_id: show,
                    season_number: 2,
                },
                EpisodeSeasonKey {
                    episode_id: ep2,
                    media_item_id: show,
                    season_number: 1,
                },
            ])
            .await
            .unwrap();
        assert!(covered.contains(&ep1));
        assert!(!covered.contains(&ep2));

        // The download info reports title and season-pack flag; imported
        // packs no longer occupy.
        let info = hooks.upgrade_download(pack.id.0).await.unwrap().unwrap();
        assert_eq!(info.title.as_deref(), Some("Show.S02.Pack"));
        assert!(info.season_pack);
        env.service
            .update_download(pack, |active| {
                active.imported_at = sea_orm::Set(Some(UtcSeconds::new(env.clock.now())));
            })
            .await
            .unwrap();
        assert!(
            hooks
                .episodes_in_active_season_packs(&[EpisodeSeasonKey {
                    episode_id: ep1,
                    media_item_id: show,
                    season_number: 2,
                }])
                .await
                .unwrap()
                .is_empty()
        );
        assert!(hooks.upgrade_download(active.id.0).await.unwrap().is_some());
        assert!(
            hooks
                .upgrade_download(Uuid::new_v4())
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn upgrade_release_blacklist_paths() {
    for backend in backends() {
        let env = ctx(backend).await;
        let hooks = DownloadsUpgradeHooks::new(env.service.clone());

        let single = env
            .service
            .create_download(NewDownload {
                indexer: Some("Test-Indexer".into()),
                title: "Lying.Release.2024".into(),
                metadata: Some(json!({"guid": "guid-single", "size": 1000})),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        assert!(
            hooks
                .blacklist_upgrade_release(single.id.0, None)
                .await
                .unwrap()
        );
        assert!(
            env.service
                .is_blacklisted("Test-Indexer", "guid-single")
                .await
                .unwrap()
        );
        let rows = env
            .service
            .list_blacklist(Some("upgrade_rejected"), 10, 0)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Lying.Release.2024");
        assert_eq!(rows[0].failure_reason, "upgrade_rejected");

        // Season packs are never blacklisted.
        let pack = env
            .service
            .create_download(NewDownload {
                indexer: Some("Test-Indexer".into()),
                title: "Honest.Pack.S01".into(),
                metadata: Some(json!({
                    "guid": "guid-pack",
                    "season_pack": true,
                    "season_number": 1
                })),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        assert!(
            !hooks
                .blacklist_upgrade_release(pack.id.0, None)
                .await
                .unwrap()
        );
        assert!(
            !env.service
                .is_blacklisted("Test-Indexer", "guid-pack")
                .await
                .unwrap()
        );

        // No traceable key: false, no row.
        let no_key = env
            .service
            .create_download(NewDownload {
                indexer: Some("Test-Indexer".into()),
                title: "No.Key".into(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        assert!(
            !hooks
                .blacklist_upgrade_release(no_key.id.0, None)
                .await
                .unwrap()
        );
        assert!(
            !hooks
                .blacklist_upgrade_release(Uuid::new_v4(), None)
                .await
                .unwrap()
        );

        // Redundant upgrade: same blacklist path, with the target file id.
        let redundant = env
            .service
            .create_download(NewDownload {
                indexer: Some("Test-Indexer".into()),
                title: "Redundant.Release".into(),
                metadata: Some(json!({"guid": "guid-redundant"})),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let target_file_id = Uuid::new_v4();
        assert!(
            hooks
                .blacklist_redundant_upgrade(redundant.id.0, target_file_id)
                .await
                .unwrap()
        );
        assert!(
            env.service
                .is_blacklisted("Test-Indexer", "guid-redundant")
                .await
                .unwrap()
        );
        let pack_redundant = env
            .service
            .create_download(NewDownload {
                indexer: Some("Test-Indexer".into()),
                title: "Redundant.Pack".into(),
                metadata: Some(json!({"guid": "guid-rpack", "season_pack": true})),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        assert!(
            !hooks
                .blacklist_redundant_upgrade(pack_redundant.id.0, target_file_id)
                .await
                .unwrap()
        );
        assert!(
            !env.service
                .is_blacklisted("Test-Indexer", "guid-rpack")
                .await
                .unwrap()
        );
    }
}
