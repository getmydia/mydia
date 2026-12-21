//! `Library::record_generated_media` on both backends:
//! `MediaFile.changeset/2`'s validations reject the rows Elixir rejects, and
//! `EpisodeLinks.ensure_episode_link/1` keeps `media_file_episodes` in step.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone as _, Utc};
use common::{File, Fixture, Item, TS};
use mydia_core::clock::FixedClock;
use mydia_core::error::{Classify as _, ErrorKind};
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_library::entities::{media_file_episodes, media_files};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::{GeneratedMediaUpdate, Library};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

/// 2026-06-15 02:00 UTC.
fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 15, 2, 0, 0).unwrap()
}

fn fixture_time() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(TS)
        .unwrap()
        .with_timezone(&Utc)
}

struct Paths(Vec<LibraryPathData>);

#[async_trait]
impl LibraryPathDirectory for Paths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self.0.clone())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self.0.iter().find(|p| p.id == id).cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(self
            .0
            .iter()
            .filter_map(|p| {
                let id = Uuid::parse_str(&p.id).ok()?;
                ids.contains(&id).then(|| (id, p.path.clone()))
            })
            .collect())
    }
}

fn library_path(id: Uuid, path: &str, kind: &str) -> LibraryPathData {
    LibraryPathData {
        id: id.to_string(),
        path: path.to_owned(),
        r#type: kind.to_owned(),
        monitored: true,
        scan_interval: None,
        last_scan_at: None,
        auto_organize: false,
        auto_import: false,
        write_nfo: false,
        auto_rename: false,
        tv_metadata_source: None,
    }
}

fn library(db: &Db, paths: Vec<LibraryPathData>) -> Library {
    Library::new(
        db.clone(),
        Arc::new(FixedClock::new(now())),
        EventBus::new(16),
    )
    .with_library_paths(Arc::new(Paths(paths)))
}

async fn file_row(db: &Db, id: Uuid) -> media_files::Model {
    media_files::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn record_generated_media_rejects_rows_the_changeset_refuses() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let series = fx.insert_library_path_of("/tv", "series").await;
        let movies = fx.insert_library_path_of("/movies", "movies").await;
        let movie = fx.insert_movie(Item::new("Film")).await;
        let show = fx.insert_show(Item::new("Show")).await;
        let episode = fx.insert_episode(show, 1, None, true).await;
        let movie_file = fx
            .insert_movie_file(movie, File::new().library(series))
            .await;
        let episode_file = fx
            .insert_episode_file(&[episode], File::new().library(movies))
            .await;
        let lib = library(
            db,
            vec![
                library_path(series, "/tv", "series"),
                library_path(movies, "/movies", "movies"),
            ],
        );
        let update = GeneratedMediaUpdate {
            cover_blob: "a".repeat(32),
            ..GeneratedMediaUpdate::default()
        };

        let err = lib
            .record_generated_media(movie_file, &update)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Invalid, "{backend:?}");
        assert_eq!(
            err.to_string(),
            "media_item_id: cannot add movies to a library path configured for TV series only (path: /tv)",
            "{backend:?}"
        );

        let err = lib
            .record_generated_media(episode_file, &update)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Invalid, "{backend:?}");
        assert_eq!(
            err.to_string(),
            "episode_id: cannot add TV episodes to a library path configured for movies only (path: /movies)",
            "{backend:?}"
        );

        // Neither rejected row was written.
        for id in [movie_file, episode_file] {
            let row = file_row(db, id).await;
            assert!(row.cover_blob.is_none(), "{backend:?}");
            assert!(row.generated_at.is_none(), "{backend:?}");
            assert_eq!(row.updated_at.get(), fixture_time(), "{backend:?}");
        }
    }
}

#[tokio::test]
async fn record_generated_media_ensures_the_episode_link() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let series = fx.insert_library_path_of("/tv", "series").await;
        let show = fx.insert_show(Item::new("Show")).await;
        let episode = fx.insert_episode(show, 1, None, true).await;
        // `episode_id` set, no `media_file_episodes` row yet.
        let file = fx
            .insert_primary_episode_file(episode, File::new().library(series))
            .await;
        assert!(
            media_file_episodes::Entity::find()
                .filter(media_file_episodes::Column::MediaFileId.eq(DbUuid(file)))
                .all(db.conn())
                .await
                .unwrap()
                .is_empty(),
            "{backend:?}"
        );
        let lib = library(db, vec![library_path(series, "/tv", "series")]);
        let update = GeneratedMediaUpdate {
            cover_blob: "b".repeat(32),
            sprite: Some(("c".repeat(32), "d".repeat(32))),
            preview_blob: Some("e".repeat(32)),
        };

        lib.record_generated_media(file, &update).await.unwrap();

        let row = file_row(db, file).await;
        assert_eq!(row.cover_blob.as_deref(), Some(update.cover_blob.as_str()));
        assert_eq!(
            row.sprite_blob.as_deref(),
            Some(update.sprite.as_ref().unwrap().0.as_str())
        );
        assert_eq!(
            row.vtt_blob.as_deref(),
            Some(update.sprite.as_ref().unwrap().1.as_str())
        );
        assert_eq!(row.preview_blob.as_deref(), update.preview_blob.as_deref());
        assert_eq!(row.generated_at.unwrap().get(), now(), "{backend:?}");
        assert_eq!(row.updated_at.get(), now(), "{backend:?}");

        let links = media_file_episodes::Entity::find()
            .filter(media_file_episodes::Column::MediaFileId.eq(DbUuid(file)))
            .all(db.conn())
            .await
            .unwrap();
        assert_eq!(links.len(), 1, "{backend:?}");
        assert_eq!(links[0].episode_id.0, episode, "{backend:?}");

        // `ensure_episode_link/1` is purely additive and idempotent.
        lib.record_generated_media(file, &update).await.unwrap();
        let links = media_file_episodes::Entity::find()
            .filter(media_file_episodes::Column::MediaFileId.eq(DbUuid(file)))
            .all(db.conn())
            .await
            .unwrap();
        assert_eq!(links.len(), 1, "{backend:?}");
    }
}
