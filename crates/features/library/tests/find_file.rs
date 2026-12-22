//! "Find file on disk" and the poster picker's choices, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::path::Path;
use std::sync::Arc;

use chrono::{TimeZone as _, Utc};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_core::error::{Classify as _, ErrorKind};
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_jobs::Jobs;
use mydia_library::entities::{import_candidates, media_file_episodes, media_files, media_items};
use mydia_library::imports::find_file::{AttachError, FileSuggestion};
use mydia_library::imports::runs::ImportMode;
use mydia_library::posters::{PosterChoice, PosterError};
use mydia_library::{ItemUpdated, Library, LibraryError};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use crate::common::fakes::TestPaths;
use crate::common::{Episode, File, Fixture, Item, TS};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F'];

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
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 6, 15, 2, 0, 0).unwrap(),
    ));
    Library::new(db.clone(), clock, bus.clone()).with_library_paths(Arc::new(paths))
}

/// An import candidate, and its file under `root`.
struct Found<'a> {
    library: Uuid,
    path: &'a str,
    media_type: Option<&'a str>,
    provider: Option<(&'a str, &'a str)>,
    parsed: &'a str,
}

impl<'a> Found<'a> {
    fn new(library: Uuid, path: &'a str) -> Self {
        Self {
            library,
            path,
            media_type: None,
            provider: None,
            parsed: "{}",
        }
    }

    async fn insert(self, db: &Db, root: &Path) -> Uuid {
        let file = root.join(self.path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"video").unwrap();
        let id = Uuid::new_v4();
        let text = |v: Option<&str>| v.map_or("NULL".to_owned(), |v| format!("'{v}'"));
        execute_all(
            db,
            &[&format!(
                "INSERT INTO import_candidates (id, library_path_id, relative_path, anchor_key, \
                 size, media_type, provider_type, provider_id, parsed_info, attempts, \
                 discovered_at, inserted_at, updated_at) \
                 VALUES ('{id}', '{}', '{}', '{}', 5, {}, {}, {}, '{}', 0, '{TS}', '{TS}', '{TS}')",
                self.library,
                self.path,
                self.path,
                text(self.media_type),
                text(self.provider.map(|p| p.0)),
                text(self.provider.map(|p| p.1)),
                self.parsed,
            )],
        )
        .await;
        id
    }
}

fn names(files: &[FileSuggestion]) -> Vec<&str> {
    files.iter().map(|f| f.name.as_str()).collect()
}

async fn candidate_exists(db: &Db, id: Uuid) -> bool {
    import_candidates::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()
        .is_some()
}

#[tokio::test]
async fn a_movies_likely_files_are_ranked_and_one_is_attached() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let films = fx
            .insert_library_path_of(&format!("{root}/films"), "movies")
            .await;
        let shows = fx
            .insert_library_path_of(&format!("{root}/shows"), "series")
            .await;
        let film_dir = dir.path().join("films");
        let movie = fx
            .insert_movie(Item::new("The Paper Lantern").year(2019))
            .await;
        execute_all(
            db,
            &[&format!(
                "UPDATE media_items SET tmdb_id = 77 WHERE id = '{movie}'"
            )],
        )
        .await;

        let parked = Found {
            provider: Some(("tmdb", "77")),
            media_type: Some("movie"),
            ..Found::new(films, "Old/renamed-by-hand.mkv")
        }
        .insert(db, &film_dir)
        .await;
        let named = Found::new(films, "Paper.Lantern.2019.1080p.WEB-DL.mkv")
            .insert(db, &film_dir)
            .await;
        // Shares one word of the title only.
        Found::new(films, "Lantern Bearers of the Deep (2003).mkv")
            .insert(db, &film_dir)
            .await;
        // Another kind, another kind of library, a queued one, an owned path.
        Found {
            media_type: Some("tv_show"),
            ..Found::new(films, "The Paper Lantern S01E01.mkv")
        }
        .insert(db, &film_dir)
        .await;
        Found::new(shows, "The Paper Lantern (2019).mkv")
            .insert(db, &dir.path().join("shows"))
            .await;
        let queued = Found::new(films, "The Paper Lantern (2019) queued.mkv")
            .insert(db, &film_dir)
            .await;
        execute_all(
            db,
            &[&format!(
                "UPDATE import_candidates SET queued_op = 'accept' WHERE id = '{queued}'"
            )],
        )
        .await;
        Found::new(films, "The Paper Lantern (2019).mkv")
            .insert(db, &film_dir)
            .await;
        let other = fx.insert_movie(Item::new("Another Film")).await;
        fx.insert_movie_file(
            other,
            File::new()
                .library(films)
                .path("The Paper Lantern (2019).mkv"),
        )
        .await;
        execute_all(
            db,
            &["UPDATE media_files SET relative_path = 'The Paper Lantern (2019).mkv'"],
        )
        .await;

        let bus = EventBus::new(16);
        let library = lib(
            db,
            &bus,
            TestPaths::new(vec![
                TestPaths::lp(films, &format!("{root}/films"), "movies"),
                TestPaths::lp(shows, &format!("{root}/shows"), "series"),
            ]),
        );
        let editor = principal(Role::User);
        assert!(matches!(
            library
                .file_target(&principal(Role::Guest), movie, None)
                .await,
            Err(LibraryError::Forbidden)
        ));
        let target = library.file_target(&editor, movie, None).await.unwrap();
        let found = library.suggest_files(&target, None).await.unwrap();
        assert_eq!(
            names(&found),
            ["renamed-by-hand.mkv", "Paper.Lantern.2019.1080p.WEB-DL.mkv"],
            "{backend:?}"
        );
        assert!(found[0].reasons.same_title);
        assert_eq!(found[0].folder, format!("{root}/films/Old"));
        assert_eq!(found[1].reasons.year, Some(2019));
        assert_eq!(found[1].folder, format!("{root}/films"));

        // A search shows what it finds, likely or not.
        let found = library
            .suggest_files(&target, Some(" bearers "))
            .await
            .unwrap();
        assert_eq!(names(&found), ["Lantern Bearers of the Deep (2003).mkv"]);
        let found = library.suggest_files(&target, Some("100%")).await.unwrap();
        assert!(found.is_empty());

        // A queued candidate's fate is decided; an unknown one was taken.
        for (id, expected) in [(queued, "queued"), (Uuid::new_v4(), "taken")] {
            let error = library.attach_file(&editor, &target, id).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Conflict);
            assert!(
                matches!(
                    (&error, expected),
                    (AttachError::Queued, "queued") | (AttachError::Taken, "taken")
                ),
                "{error:?}"
            );
        }

        // A file that is gone takes its candidate with it.
        std::fs::remove_file(film_dir.join("Old/renamed-by-hand.mkv")).unwrap();
        assert!(matches!(
            library.attach_file(&editor, &target, parked).await,
            Err(AttachError::FileMissing)
        ));
        assert!(!candidate_exists(db, parked).await);

        let mut updated = bus.subscribe::<ItemUpdated>();
        let file = library.attach_file(&editor, &target, named).await.unwrap();
        assert_eq!(file.media_item_id, Some(DbUuid(movie)));
        assert_eq!(file.library_path_id, Some(DbUuid(films)));
        assert_eq!(
            file.relative_path.as_deref(),
            Some("Paper.Lantern.2019.1080p.WEB-DL.mkv")
        );
        assert!(!candidate_exists(db, named).await);
        assert_eq!(updated.try_recv().unwrap().id, movie);
    }
}

#[tokio::test]
async fn an_episodes_file_is_linked_to_every_episode_it_holds() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let shows = fx.insert_library_path_of(root, "series").await;
        let show = fx.insert_show(Item::new("Harbor Lights")).await;
        let first = fx.insert_episode_with(show, &Episode::new(2, 3)).await;
        let second = fx.insert_episode_with(show, &Episode::new(2, 4)).await;
        let double = Found {
            media_type: Some("tv_show"),
            parsed: r#"{"season":2,"episodes":[3,4,5]}"#,
            ..Found::new(shows, "Harbor Lights/Season 02/part one.mkv")
        }
        .insert(db, dir.path())
        .await;
        Found::new(shows, "Harbor Lights/Season 01/Harbor Lights S01E03.mkv")
            .insert(db, dir.path())
            .await;
        let feature = Found {
            media_type: Some("movie"),
            ..Found::new(shows, "Harbor Lights (2011).mkv")
        }
        .insert(db, dir.path())
        .await;

        let bus = EventBus::new(16);
        let library = lib(
            db,
            &bus,
            TestPaths::new(vec![TestPaths::lp(shows, root, "series")]),
        );
        let editor = principal(Role::User);
        assert!(
            library.file_target(&editor, show, None).await.is_err(),
            "a show needs an episode"
        );
        let other = fx.insert_show(Item::new("Elsewhere")).await;
        assert!(matches!(
            library.file_target(&editor, other, Some(first)).await,
            Err(LibraryError::NotFound)
        ));
        let target = library
            .file_target(&editor, show, Some(first))
            .await
            .unwrap();
        let found = library.suggest_files(&target, None).await.unwrap();
        // The episode counts most; another episode of the show is likely only
        // by its title.
        assert_eq!(
            names(&found),
            ["part one.mkv", "Harbor Lights S01E03.mkv"],
            "{backend:?}"
        );
        assert_eq!(found[0].reasons.episode.unwrap().episode_number, 3);
        assert_eq!(found[1].reasons.episode, None);

        assert!(matches!(
            library.attach_file(&editor, &target, feature).await,
            Err(AttachError::WrongKind)
        ));
        assert!(candidate_exists(db, feature).await);

        let file = library.attach_file(&editor, &target, double).await.unwrap();
        assert_eq!(file.episode_id, Some(DbUuid(first)));
        let mut linked: Vec<Uuid> = media_file_episodes::Entity::find()
            .filter(media_file_episodes::Column::MediaFileId.eq(file.id))
            .all(db.conn())
            .await
            .unwrap()
            .into_iter()
            .map(|link| link.episode_id.0)
            .collect();
        linked.sort();
        let mut expected = vec![first, second];
        expected.sort();
        assert_eq!(linked, expected);
    }
}

#[tokio::test]
async fn scanning_for_files_reviews_each_fitting_library_once() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let films = fx.insert_library_path_of("/media/films", "movies").await;
        let more = fx.insert_library_path_of("/media/more", "mixed").await;
        let shows = fx.insert_library_path_of("/media/shows", "series").await;
        let off = fx.insert_library_path_of("/media/off", "movies").await;
        let movie = fx.insert_movie(Item::new("Film")).await;
        let mut paths = TestPaths::new(vec![
            TestPaths::lp(films, "/media/films", "movies"),
            TestPaths::lp(more, "/media/more", "mixed"),
            TestPaths::lp(shows, "/media/shows", "series"),
            TestPaths::lp(off, "/media/off", "movies"),
        ]);
        paths.disabled = vec![off.to_string()];
        let library = lib(db, &EventBus::new(16), paths);
        let clock = Arc::new(FixedClock::new(Utc::now()));
        let jobs = Jobs::new(db.clone(), clock);
        let admin = Principal::new(
            Uuid::nil(),
            Role::Admin,
            Restrictions::default(),
            None,
            AuthMethod::Session,
        );
        let running = library
            .start_import_run(&admin, more, ImportMode::Unattended, Some(&jobs))
            .await
            .unwrap();
        let target = library.file_target(&admin, movie, None).await.unwrap();
        let scans = library
            .scan_for_files(&admin, &target, &jobs)
            .await
            .unwrap();
        let mut libraries: Vec<&str> = scans.iter().map(|s| s.library.as_str()).collect();
        libraries.sort_unstable();
        assert_eq!(libraries, ["/media/films", "/media/more"]);
        assert!(scans.iter().any(|s| s.run_id == running.id));
        let run = library.active_import_run(films).await.unwrap().unwrap();
        assert_eq!(run.mode, "review");
    }
}

async fn poster_of(db: &Db, item: Uuid) -> Option<String> {
    media_items::Entity::find_by_id(DbUuid(item))
        .one(db.conn())
        .await
        .unwrap()
        .unwrap()
        .poster_override
}

fn hosted(base: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(base.join("posters"))
        .map(|dir| {
            dir.map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[tokio::test]
async fn a_poster_is_chosen_uploaded_copied_and_reset() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let fx = Fixture::new(db);
        let dir = tempfile::tempdir().unwrap();
        let base = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let films = fx.insert_library_path_of(root, "movies").await;
        let movie = fx.insert_movie(Item::new("Film").library(films)).await;
        let file = fx
            .insert_movie_file(movie, File::new().library(films))
            .await;
        execute_all(
            db,
            &[&format!(
                "UPDATE media_files SET relative_path = 'Film (2020)/film.mkv' WHERE id = '{file}'"
            )],
        )
        .await;
        std::fs::create_dir(dir.path().join("Film (2020)")).unwrap();
        std::fs::write(dir.path().join("Film (2020)/cover.jpg"), JPEG).unwrap();

        let bus = EventBus::new(16);
        let library = lib(
            db,
            &bus,
            TestPaths::new(vec![TestPaths::lp(films, root, "movies")]),
        )
        .with_generated_media_base(base.path().to_path_buf());
        let editor = principal(Role::User);
        let set = |choice| library.set_poster(&editor, movie, choice);

        assert!(matches!(
            library
                .set_poster(&principal(Role::Guest), movie, PosterChoice::Default)
                .await,
            Err(PosterError::Library(LibraryError::Forbidden))
        ));

        let mut audits = bus.subscribe::<ActivityRecord>();
        set(PosterChoice::Provider("/abc.jpg".to_owned()))
            .await
            .unwrap();
        assert_eq!(poster_of(db, movie).await.as_deref(), Some("/abc.jpg"));
        let audit = audits.try_recv().unwrap();
        assert_eq!(audit.kind, "media_item.updated");
        assert_eq!(audit.metadata["reason"], "Poster changed");

        // Another item's hosted file must never be named, and later deleted.
        for path in ["/generated/posters/other.jpg", "abc.jpg", ""] {
            assert!(matches!(
                set(PosterChoice::Provider(path.to_owned())).await,
                Err(PosterError::InvalidPoster)
            ));
        }

        set(PosterChoice::Upload(PNG.to_vec())).await.unwrap();
        let uploaded = poster_of(db, movie).await.unwrap();
        let name = uploaded.strip_prefix("/generated/posters/").unwrap();
        assert_eq!(hosted(base.path()), [name]);
        assert!(
            Path::new(name)
                .extension()
                .is_some_and(|extension| extension == "png")
        );
        assert!(matches!(
            set(PosterChoice::Upload(b"GIF89a".to_vec())).await,
            Err(PosterError::UnsupportedFormat)
        ));
        assert_eq!(poster_of(db, movie).await.as_deref(), Some(&*uploaded));

        // The copied image replaces the uploaded one, on disk too.
        set(PosterChoice::LibraryFile {
            library_path_id: films,
            relative_path: "Film (2020)/cover.jpg".to_owned(),
        })
        .await
        .unwrap();
        let copied = poster_of(db, movie).await.unwrap();
        assert_ne!(copied, uploaded);
        assert_eq!(
            hosted(base.path()),
            [copied.strip_prefix("/generated/posters/").unwrap()]
        );
        assert!(matches!(
            set(PosterChoice::LibraryFile {
                library_path_id: films,
                relative_path: "Film (2020)/film.mkv".to_owned(),
            })
            .await,
            Err(PosterError::FileNotFound)
        ));

        set(PosterChoice::Default).await.unwrap();
        assert_eq!(poster_of(db, movie).await, None);
        assert!(hosted(base.path()).is_empty());
        assert!(
            media_files::Entity::find_by_id(DbUuid(file))
                .one(db.conn())
                .await
                .unwrap()
                .is_some()
        );
    }
}
