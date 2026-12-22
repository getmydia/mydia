//! The detail page's file actions: details, preferred, extra or version,
//! "not this item", renames, moves to another library and skip segments.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{TimeZone as _, Utc};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::{Clock, FixedClock};
use mydia_core::error::{Classify as _, ErrorKind};
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_jobs::{HistoryFilter, Jobs};
use mydia_library::hooks::{ActiveDownloads, DownloadActivity, DownloadRecord};
use mydia_library::imports::MEDIA_IMPORT;
use mydia_library::item_actions::{FileOrigin, MoveExample, MoveRefusal, MoveRefusals};
use mydia_library::maintenance::LIBRARY_MOVE;
use mydia_library::segments::{SEGMENT_DETECTION, SegmentDetector};
use mydia_library::{ItemUpdated, Library};
use sea_orm::EntityTrait as _;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::common::fakes::{FakeImporter, TestPaths};
use crate::common::{Episode, File, Fixture, Item};

fn principal(role: Role) -> Principal {
    Principal::new(
        Uuid::new_v4(),
        role,
        Restrictions::default(),
        None,
        AuthMethod::Session,
    )
}

fn clock() -> Arc<dyn Clock> {
    Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 6, 15, 2, 0, 0).unwrap(),
    ))
}

fn lib(db: &Db, bus: &EventBus, paths: TestPaths) -> Library {
    Library::new(db.clone(), clock(), bus.clone()).with_library_paths(Arc::new(paths))
}

async fn set_path(db: &Db, file: Uuid, rel: &str) {
    execute_all(
        db,
        &[&format!(
            "UPDATE media_files SET relative_path = '{rel}' WHERE id = '{file}'"
        )],
    )
    .await;
}

async fn file_row(db: &Db, id: Uuid) -> mydia_library::entities::media_files::Model {
    mydia_library::entities::media_files::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()
        .unwrap()
}

async fn item_library(db: &Db, id: Uuid) -> Option<Uuid> {
    mydia_library::entities::media_items::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()
        .unwrap()
        .library_path_id
        .map(|id| id.0)
}

/// Downloads attached to every item.
struct Downloads(Vec<Uuid>);

#[async_trait]
impl DownloadActivity for Downloads {
    async fn active(&self, _: &[Uuid]) -> Result<ActiveDownloads, String> {
        Ok(ActiveDownloads::default())
    }
    async fn in_flight_episodes(&self, _: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }
    async fn in_flight_items(&self, _: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }
    async fn occupying_episodes(&self, _: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }
    async fn occupying_items(&self, _: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }
    async fn item_downloads(&self, _: Uuid) -> Result<HashSet<Uuid>, String> {
        Ok(self.0.iter().copied().collect())
    }
}

#[tokio::test]
async fn file_details_names_the_path_and_the_download_it_came_from() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let films = fx.insert_library_path("/media/films").await;
        let movie = fx.insert_movie(Item::new("Film")).await;
        let download = Uuid::new_v4();
        let file = fx
            .insert_movie_file(
                movie,
                File::new()
                    .library(films)
                    .metadata(json!({"imported_from_download_id": download.to_string()})),
            )
            .await;
        set_path(db, file, "Film (2026)/film.mkv").await;
        execute_all(
            db,
            &[&format!(
                "UPDATE media_files SET hdr_format = 'hdr10', dolby_vision_profile = 8 WHERE id = '{file}'"
            )],
        )
        .await;
        let importer = FakeImporter::with_record(DownloadRecord {
            id: download,
            media_item_id: Some(movie),
            episode_id: None,
            library_path_id: None,
            title: "Film.2026.1080p".into(),
            download_client: None,
            download_client_id: None,
            completed_at: None,
            imported_at: None,
            removal_requested_at: None,
            match_status: None,
            metadata: Some(json!({"matched_from_client": true, "match_reason": "same title"})),
            path_mapping_remote_prefix: None,
            path_mapping_local_prefix: None,
            download_directory: None,
            job_folder_client: false,
        });
        let paths = TestPaths::new(vec![TestPaths::lp(films, "/media/films", "movies")]);
        let l =
            lib(db, &EventBus::new(16), paths).with_download_importer(Arc::new(importer.clone()));

        let details = l.file_details(&principal(Role::User), file).await.unwrap();
        assert_eq!(
            details.path.as_deref(),
            Some("/media/films/Film (2026)/film.mkv")
        );
        assert_eq!(details.hdr.as_deref(), Some("Dolby Vision"));
        assert_eq!(details.dolby_vision_profile, Some(8));
        assert_eq!(
            details.origin,
            Some(FileOrigin {
                title: "Film.2026.1080p".into(),
                added_outside: true,
                match_reason: Some("same title".into()),
            })
        );

        // Guests may not, and an unknown file is not found.
        let err = l.file_details(&principal(Role::Guest), file).await;
        assert_eq!(err.unwrap_err().kind(), ErrorKind::Forbidden);
        let err = l.file_details(&principal(Role::User), Uuid::new_v4()).await;
        assert_eq!(err.unwrap_err().kind(), ErrorKind::NotFound);
    }
}

#[tokio::test]
async fn a_file_is_classified_preferred_and_sent_to_review() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let shows = fx.insert_library_path_of("/media/shows", "series").await;
        let show = fx.insert_show(Item::new("Show")).await;
        let ep = fx.insert_episode_with(show, &Episode::new(1, 1)).await;
        let file = fx
            .insert_episode_file(&[ep], File::new().library(shows))
            .await;
        set_path(db, file, "Show/Season 01/a.mkv").await;
        let bus = EventBus::new(16);
        let mut updates = bus.subscribe::<ItemUpdated>();
        let paths = TestPaths::new(vec![TestPaths::lp(shows, "/media/shows", "series")]);
        let l = lib(db, &bus, paths);
        let p = principal(Role::User);

        l.set_file_extra(&p, file, true).await.unwrap();
        assert_eq!(updates.try_recv().unwrap().id, show);
        let row = file_row(db, file).await;
        assert_eq!(row.extra_kind.as_deref(), Some("other"));
        assert_eq!(row.extra_source.as_deref(), Some("operator"));
        assert!(row.extra_checked_at.is_some());

        l.set_file_extra(&p, file, false).await.unwrap();
        let row = file_row(db, file).await;
        assert_eq!(row.extra_kind, None);
        assert_eq!(row.extra_source.as_deref(), Some("operator"));

        l.mark_file_preferred(&p, file).await.unwrap();
        assert_eq!(file_row(db, file).await.quality_profile_id, None);

        l.detach_file(&p, file).await.unwrap();
        assert!(
            mydia_library::entities::media_files::Entity::find_by_id(DbUuid(file))
                .one(db.conn())
                .await
                .unwrap()
                .is_none()
        );
        let candidates = mydia_library::entities::import_candidates::Entity::find()
            .all(db.conn())
            .await
            .unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].relative_path, "Show/Season 01/a.mkv");
    }
}

#[tokio::test]
async fn renames_only_the_chosen_files_that_would_change() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_str().unwrap().to_owned();
        std::fs::create_dir_all(tmp.path().join("Show/Season 01")).unwrap();
        let shows = fx.insert_library_path_of(&root, "series").await;
        let show = fx.insert_show(Item::new("Show").year(2020)).await;
        let mut files = Vec::new();
        for n in [2, 1] {
            let ep = fx.insert_episode_with(show, &Episode::new(1, n)).await;
            let file = fx
                .insert_episode_file(&[ep], File::new().library(shows))
                .await;
            let rel = format!("Show/Season 01/raw{n}.mkv");
            std::fs::write(tmp.path().join(&rel), b"x").unwrap();
            set_path(db, file, &rel).await;
            files.push(file);
        }
        let l = lib(
            db,
            &EventBus::new(16),
            TestPaths::new(vec![TestPaths::lp(shows, &root, "series")]),
        );
        let p = principal(Role::User);

        let previews = l.rename_previews(&p, show).await.unwrap();
        let names: Vec<&str> = previews
            .iter()
            .map(|r| r.current_filename.as_str())
            .collect();
        assert_eq!(names, ["raw1.mkv", "raw2.mkv"]);
        assert!(
            previews
                .iter()
                .all(|r| r.changed && r.season_number == Some(1))
        );

        let result = l
            .rename_item_files(&p, show, &[files[1], Uuid::new_v4()])
            .await
            .unwrap();
        assert_eq!((result.renamed, result.failed), (1, 0));
        let dir = tmp.path().join("Show/Season 01");
        assert!(dir.join(&previews[0].proposed_filename).exists());
        assert!(!dir.join("raw1.mkv").exists());
        assert!(dir.join("raw2.mkv").exists());

        // A name already taken on disk fails and leaves the file in place.
        std::fs::write(dir.join(&previews[1].proposed_filename), b"y").unwrap();
        let result = l.rename_item_files(&p, show, &files).await.unwrap();
        assert_eq!((result.renamed, result.failed), (0, 1));
        assert!(dir.join("raw2.mkv").exists());
    }
}

#[tokio::test]
async fn a_move_retargets_the_item_and_queues_one_job() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let from = fx.insert_library_path("/media/films").await;
        let to = fx.insert_library_path("/disk2/films").await;
        let off = fx.insert_library_path("/disk3/films").await;
        let shows = fx.insert_library_path_of("/media/shows", "series").await;
        let movie = fx
            .insert_movie(Item::new("Film").year(2026).library(from))
            .await;
        let file = fx
            .insert_movie_file(movie, File::new().library(from).size(1000))
            .await;
        set_path(db, file, "Film (2026)/film.mkv").await;
        let mut paths = TestPaths::new(vec![
            TestPaths::lp(from, "/media/films", "movies"),
            TestPaths::lp(to, "/disk2/films", "movies"),
            TestPaths::lp(off, "/disk3/films", "movies"),
            TestPaths::lp(shows, "/media/shows", "series"),
        ]);
        paths.disabled.push(off.to_string());
        let bus = EventBus::new(16);
        let mut activity = bus.subscribe::<ActivityRecord>();
        let jobs = Arc::new(Jobs::new(db.clone(), clock()));
        let download = Uuid::new_v4();
        let l = lib(db, &bus, paths)
            .with_jobs(jobs.clone())
            .with_download_activity(Arc::new(Downloads(vec![download])));
        let p = principal(Role::User);

        let targets = l.move_targets(&p, &[movie]).await.unwrap();
        assert_eq!(targets.iter().map(|t| t.id).collect::<Vec<_>>(), [to]);

        let preview = l.move_preview(&p, &[movie], to).await.unwrap();
        assert_eq!(
            (preview.files, preview.bytes, preview.skipped),
            (1, 1000, 0)
        );
        assert_eq!(
            preview.examples,
            [MoveExample {
                from: "Film (2026)/film.mkv".into(),
                to: "Film (2026)/film.mkv".into(),
            }]
        );

        let refused = |reason| [MoveRefusals { reason, count: 1 }];
        for (target, reason) in [
            (off, MoveRefusal::DisabledLibrary),
            (shows, MoveRefusal::IncompatibleLibrary),
            (from, MoveRefusal::AlreadyThere),
        ] {
            let result = l.move_items(&p, &[movie], target).await.unwrap();
            assert_eq!(result.moving, 0);
            assert_eq!(result.refusals, refused(reason));
        }

        let import = jobs
            .insert(MEDIA_IMPORT.new_job(json!({"download_id": download.to_string()})))
            .await
            .unwrap();
        let result = l.move_items(&p, &[movie], to).await.unwrap();
        assert_eq!(result.refusals, refused(MoveRefusal::ImportInProgress));
        execute_all(
            db,
            &[&format!(
                "DELETE FROM oban_jobs WHERE id = {}",
                import.job.id
            )],
        )
        .await;
        assert_eq!(item_library(db, movie).await, Some(from));

        let result = l
            .move_items(&p, &[movie, Uuid::new_v4()], to)
            .await
            .unwrap();
        assert_eq!(
            (result.moving, result.library.as_str()),
            (1, "/disk2/films")
        );
        assert_eq!(result.refusals, refused(MoveRefusal::Restricted));
        assert_eq!(item_library(db, movie).await, Some(to));
        assert_eq!(
            activity.try_recv().unwrap().metadata["reason"],
            "Moved to another library"
        );
        let queued = jobs
            .history(&HistoryFilter {
                worker: Some(LIBRARY_MOVE.name.to_owned()),
                ..HistoryFilter::default()
            })
            .await
            .unwrap();
        assert_eq!(queued.len(), 1);
        let args = &queued[0].args;
        assert_eq!(args["from_library_path_id"], from.to_string());
        assert_eq!(args["target_library_path_id"], to.to_string());
        assert_eq!(
            args["sources"][0]["path"],
            "/media/films/Film (2026)/film.mkv"
        );

        let result = l.move_items(&p, &[movie], to).await.unwrap();
        assert_eq!(result.refusals, refused(MoveRefusal::MoveInProgress));
    }
}

#[tokio::test]
async fn segments_are_summed_per_season_and_reset_on_request() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let show = fx.insert_show(Item::new("Show")).await;
        let ep = fx.insert_episode_with(show, &Episode::new(2, 1)).await;
        let file = fx.insert_episode_file(&[ep], File::new()).await;
        fx.insert_segment(file, "intro", 10_000, 70_000, 0.9).await;
        // The fixture's segments are chapters, which detection does not own.
        execute_all(db, &["UPDATE media_segments SET source = 'chapters'"]).await;
        let jobs = Arc::new(Jobs::new(db.clone(), clock()));
        let l = lib(db, &EventBus::new(16), TestPaths::new(Vec::new())).with_jobs(jobs.clone());
        let detector = SegmentDetector::new(
            db.clone(),
            clock(),
            Arc::new(mydia_library::segments::fingerprint::Fpcalc),
        );
        let p = principal(Role::User);

        let segments = l.item_segments(&p, show, &detector).await.unwrap();
        assert!(segments.enabled);
        assert_eq!(segments.seasons.len(), 1);
        let season = &segments.seasons[0];
        assert_eq!((season.season_number, season.files), (2, 1));
        assert_eq!(season.state, "detected");
        assert_eq!(season.intro.unwrap().end_ms, 70_000);
        assert_eq!(season.credits, None);

        l.reanalyze_segments(&p, show, 2, &detector).await.unwrap();
        let segments = l.item_segments(&p, show, &detector).await.unwrap();
        assert_eq!(segments.seasons[0].state, "pending");
        assert_eq!(segments.seasons[0].intro, None);
        let queued = jobs
            .history(&HistoryFilter {
                worker: Some(SEGMENT_DETECTION.name.to_owned()),
                ..HistoryFilter::default()
            })
            .await
            .unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].args["season_number"], Value::from(2));
    }
}
