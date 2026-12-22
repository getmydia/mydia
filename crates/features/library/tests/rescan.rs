//! Re-scanning one item's folder, and renumbering a show to another ordering.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::entities::{episodes, import_candidates, media_files, media_items};
use mydia_library::rescan::{Added, RescanError};
use mydia_library::season_order::RemapRefusal;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _};
use uuid::Uuid;

use crate::common::fakes::TestPaths;
use crate::common::{Episode, File, Fixture, Item};

struct Env {
    _db: TestDb,
    db: Db,
    root: tempfile::TempDir,
    library_id: Uuid,
    library: Library,
}

impl Env {
    async fn new(backend: mydia_db::Backend, kind: &str) -> Env {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().display().to_string();
        let library_id = Fixture::new(&db).insert_library_path_of(&path, kind).await;
        let clock = Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 6, 15, 2, 0, 0).unwrap(),
        ));
        let library = Library::new(db.clone(), clock, EventBus::new(16)).with_library_paths(
            Arc::new(TestPaths::new(vec![TestPaths::lp(library_id, &path, kind)])),
        );
        Env {
            _db: test_db,
            db,
            root,
            library_id,
            library,
        }
    }

    fn put(&self, rel: &str, bytes: usize) {
        let path = self.root.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![0u8; bytes]).unwrap();
    }

    async fn file_at(&self, id: Uuid, rel: &str) {
        execute_all(
            &self.db,
            &[&format!(
                "UPDATE media_files SET relative_path = '{rel}' WHERE id = '{id}'"
            )],
        )
        .await;
    }

    async fn item(&self, id: Uuid) -> media_items::Model {
        media_items::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await
            .unwrap()
            .unwrap()
    }

    async fn paths(&self) -> Vec<String> {
        media_files::Entity::find()
            .filter(media_files::Column::TrashedAt.is_null())
            .order_by_asc(media_files::Column::RelativePath)
            .all(self.db.conn())
            .await
            .unwrap()
            .into_iter()
            .filter_map(|f| f.relative_path)
            .collect()
    }
}

fn file(library: Uuid) -> File {
    File::new().library(library).size(10)
}

#[tokio::test]
async fn a_movie_rescan_adds_new_files_and_trashes_only_missing_ones() {
    for backend in backends() {
        let env = Env::new(backend, "movies").await;
        let fx = Fixture::new(&env.db);
        let movie = fx
            .insert_movie(Item::new("Paper Lanterns").year(2011))
            .await;
        let kept = fx.insert_movie_file(movie, file(env.library_id)).await;
        let gone = fx.insert_movie_file(movie, file(env.library_id)).await;
        env.file_at(kept, "Paper Lanterns (2011)/Paper Lanterns 1080p.mkv")
            .await;
        env.file_at(gone, "Paper Lanterns (2011)/Paper Lanterns 720p.mkv")
            .await;
        env.put("Paper Lanterns (2011)/Paper Lanterns 1080p.mkv", 10);
        env.put("Paper Lanterns (2011)/Paper Lanterns 2160p.mkv", 25);
        env.put("Paper Lanterns (2011)/Extras/Interview.mkv", 5);
        env.put("Other (2012)/Other.mkv", 5);

        let item = env.item(movie).await;
        let scan = env.library.rescan_folder(&item, None).await.unwrap();
        assert_eq!(scan.trashed, 1);
        let added = env.library.rescan_add(&item, &scan).await;
        assert_eq!(
            added,
            Added {
                created: 1,
                staged: 0,
                errors: 0
            }
        );
        assert_eq!(
            env.paths().await,
            [
                "Paper Lanterns (2011)/Paper Lanterns 1080p.mkv",
                "Paper Lanterns (2011)/Paper Lanterns 2160p.mkv"
            ]
        );

        let scan = env.library.rescan_folder(&item, None).await.unwrap();
        let again = env.library.rescan_add(&item, &scan).await;
        assert_eq!((scan.trashed, again), (0, Added::default()), "nothing new");
    }
}

#[tokio::test]
async fn a_rescan_follows_a_file_renamed_in_place() {
    for backend in backends() {
        let env = Env::new(backend, "movies").await;
        let fx = Fixture::new(&env.db);
        let movie = fx.insert_movie(Item::new("Paper Lanterns")).await;
        let id = fx
            .insert_movie_file(movie, File::new().library(env.library_id).size(4321))
            .await;
        env.file_at(id, "Paper Lanterns/old name.mkv").await;
        env.put("Paper Lanterns/new name.mkv", 4321);

        let item = env.item(movie).await;
        let scan = env.library.rescan_folder(&item, None).await.unwrap();
        let added = env.library.rescan_add(&item, &scan).await;
        assert_eq!((scan.trashed, added.created), (0, 0));
        assert_eq!(env.paths().await, ["Paper Lanterns/new name.mkv"]);
    }
}

#[tokio::test]
async fn a_season_rescan_links_episodes_and_sends_the_rest_to_review() {
    for backend in backends() {
        let env = Env::new(backend, "series").await;
        let fx = Fixture::new(&env.db);
        let show = fx.insert_show(Item::new("Harbor Lights")).await;
        let first = fx.insert_episode_with(show, &Episode::new(1, 1)).await;
        let second = fx.insert_episode_with(show, &Episode::new(1, 2)).await;
        let other = fx.insert_episode_with(show, &Episode::new(2, 1)).await;
        let kept = fx
            .insert_primary_episode_file(first, file(env.library_id))
            .await;
        let other_file = fx
            .insert_primary_episode_file(other, file(env.library_id))
            .await;
        env.file_at(kept, "Harbor Lights/Season 01/Harbor Lights S01E01.mkv")
            .await;
        // Missing on disk, but in another season than the one re-scanned.
        env.file_at(
            other_file,
            "Harbor Lights/Season 02/Harbor Lights S02E01.mkv",
        )
        .await;
        for rel in [
            "Harbor Lights/Season 01/Harbor Lights S01E01.mkv",
            "Harbor Lights/Season 01/Harbor Lights S01E02.mkv",
            "Harbor Lights/Season 01/Harbor Lights S01E09.mkv",
            "Harbor Lights/Season 02/Harbor Lights S02E05.mkv",
        ] {
            env.put(rel, 10);
        }

        let item = env.item(show).await;
        let scan = env.library.rescan_folder(&item, Some(1)).await.unwrap();
        let added = env.library.rescan_add(&item, &scan).await;
        assert_eq!(scan.trashed, 0);
        assert_eq!(
            added,
            Added {
                created: 1,
                staged: 1,
                errors: 0
            }
        );
        let new = media_files::Entity::find()
            .filter(media_files::Column::EpisodeId.eq(DbUuid(second)))
            .one(env.db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            new.relative_path.as_deref(),
            Some("Harbor Lights/Season 01/Harbor Lights S01E02.mkv")
        );
        let staged = import_candidates::Entity::find()
            .all(env.db.conn())
            .await
            .unwrap();
        assert_eq!(staged.len(), 1);
        assert_eq!(
            staged[0].relative_path,
            "Harbor Lights/Season 01/Harbor Lights S01E09.mkv"
        );
    }
}

#[tokio::test]
async fn a_rescan_refuses_an_item_without_a_folder_of_its_own() {
    for backend in backends() {
        let env = Env::new(backend, "movies").await;
        let fx = Fixture::new(&env.db);
        let movie = fx.insert_movie(Item::new("Paper Lanterns")).await;
        let item = env.item(movie).await;
        let result = env.library.rescan_folder(&item, None).await;
        assert!(matches!(result, Err(RescanError::NoMediaFiles)));

        let id = fx.insert_movie_file(movie, file(env.library_id)).await;
        env.file_at(id, "Paper Lanterns/a.mkv").await;
        let result = env.library.rescan_folder(&item, None).await;
        assert!(matches!(result, Err(RescanError::NoFilesOnDisk)));

        env.file_at(id, "a.mkv").await;
        env.put("a.mkv", 10);
        let result = env.library.rescan_folder(&item, None).await;
        assert!(matches!(result, Err(RescanError::LibraryRoot)));
        assert_eq!(env.paths().await, ["a.mkv"], "nothing was trashed");

        // The same library, written with a redundant part.
        let root = env.root.path().display().to_string();
        let library = env
            .library
            .clone()
            .with_library_paths(Arc::new(TestPaths::new(vec![TestPaths::lp(
                env.library_id,
                &format!("{root}/./"),
                "movies",
            )])));
        let result = library.rescan_folder(&item, None).await;
        assert!(matches!(result, Err(RescanError::LibraryRoot)));
    }
}

#[tokio::test]
async fn renumbering_keeps_the_rows_and_refuses_before_writing() {
    for backend in backends() {
        let env = Env::new(backend, "series").await;
        let fx = Fixture::new(&env.db);
        let show = fx.insert_show(Item::new("Harbor Lights")).await;
        let mut ids = Vec::new();
        for (season, number) in [(0, 1), (1, 1), (1, 2), (1, 3)] {
            ids.push(
                fx.insert_episode_with(show, &Episode::new(season, number))
                    .await,
            );
        }
        let numbers = async || {
            let mut out = Vec::new();
            for id in &ids {
                let e = episodes::Entity::find_by_id(DbUuid(*id))
                    .one(env.db.conn())
                    .await
                    .unwrap()
                    .unwrap();
                out.push((e.season_number, e.episode_number));
            }
            out
        };
        let known = |ids: &[&str]| ids.iter().map(|s| (*s).to_owned()).collect::<HashSet<_>>();
        let mapping = |rows: &[(&str, (i32, i32))]| {
            rows.iter()
                .map(|(id, to)| ((*id).to_owned(), *to))
                .collect::<HashMap<_, _>>()
        };
        let target = mapping(&[("a", (1, 1)), ("b", (2, 1)), ("c", (1, 2))]);
        let remap = async |mapping, known| {
            env.library
                .remap_episodes(show, "dvd", mapping, known)
                .await
                .unwrap()
        };

        assert!(env.library.has_untagged_episodes(show).await.unwrap());
        assert_eq!(
            remap(target.clone(), known(&["a", "b", "c"])).await,
            Err(RemapRefusal::MissingProviderIds)
        );
        let tags = HashMap::from([
            ((1, 1), "a".to_owned()),
            ((1, 2), "b".to_owned()),
            ((1, 3), "c".to_owned()),
        ]);
        env.library.tag_episodes(show, tags).await.unwrap();
        assert_eq!(
            remap(target.clone(), known(&["a"])).await,
            Err(RemapRefusal::Incomplete(2))
        );
        let clash = mapping(&[("a", (1, 1)), ("b", (1, 1)), ("c", (1, 2))]);
        assert_eq!(
            remap(clash, known(&["a", "b", "c"])).await,
            Err(RemapRefusal::Conflicting)
        );
        assert_eq!(numbers().await, [(0, 1), (1, 1), (1, 2), (1, 3)]);

        assert_eq!(remap(target, known(&["a", "b", "c"])).await, Ok(3));
        assert_eq!(numbers().await, [(0, 1), (1, 1), (2, 1), (1, 2)]);
        assert_eq!(env.item(show).await.season_order.as_deref(), Some("dvd"));
    }
}
