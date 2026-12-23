//! The library paths service: validation (Elixir `LibraryPath.changeset/2`
//! and the admin page's directory checks), the merge with env/YAML paths,
//! defaults, path changes and deletes, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use chrono::{TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_settings::entities::library_paths;
use mydia_settings::{
    DefaultKind, LibraryPathInput, LibraryPathView, LibraryPaths, LibraryPathsChanged,
    MOVIE_LIBRARY_TYPES, SERIES_LIBRARY_TYPES, SettingsError, library_path_exists,
    library_path_exists_as_type,
};
use sea_orm::{ActiveModelTrait as _, ConnectionTrait as _, IntoActiveModel as _, Statement};
use uuid::Uuid;

struct Fixture {
    service: LibraryPaths,
    events: EventBus,
    _config_dir: tempfile::TempDir,
}

async fn fixture(db: &Db, env: &[(&str, &str)], yaml: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yml");
    std::fs::write(&file, yaml).unwrap();
    let opts = LoadOptions {
        config_file: file,
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    let config = ConfigHandle::new(load(&opts, db).await.unwrap(), opts);
    let events = EventBus::new(16);
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
    ));
    Fixture {
        service: LibraryPaths::new(db.clone(), config, events.clone(), clock),
        events,
        _config_dir: dir,
    }
}

fn input(path: &Path, kind: &str) -> LibraryPathInput {
    LibraryPathInput {
        path: Some(path.to_string_lossy().into_owned()),
        r#type: Some(kind.to_owned()),
        ..LibraryPathInput::default()
    }
}

fn invalid(result: Result<LibraryPathView, SettingsError>) -> (String, String) {
    match result {
        Err(SettingsError::Invalid { field, message }) => (field, message),
        other => panic!("expected a validation error, got {other:?}"),
    }
}

fn field(f: &str, m: &str) -> (String, String) {
    (f.to_owned(), m.to_owned())
}

/// Inserts a row directly (no directory checks), returning its id.
async fn insert_row(db: &Db, path: &str, kind: &str, monitored: bool, disabled: bool) -> Uuid {
    let now = UtcSeconds::new(Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap());
    let id = Uuid::new_v4();
    library_paths::Model {
        id: DbUuid(id),
        path: path.to_owned(),
        r#type: kind.to_owned(),
        monitored: Some(monitored),
        scan_interval: None,
        last_scan_at: None,
        last_scan_status: None,
        last_scan_error: None,
        quality_profile_id: None,
        updated_by_id: None,
        inserted_at: now,
        updated_at: now,
        from_env: false,
        disabled,
        category_paths: None,
        auto_organize: None,
        auto_import: None,
        auto_rename: None,
        write_nfo: false,
        tv_metadata_source: "tvdb".to_owned(),
        default_for_movies: false,
        default_for_series: false,
        name: None,
    }
    .into_active_model()
    .insert(db.conn())
    .await
    .unwrap();
    id
}

const ITEM: &str = "ae18a163-823d-5604-94d4-f9c8681f0712";
const FILE: &str = "c250c5e7-4dce-5055-87c6-73ea8a8a1a01";

/// A media item and one of its files, both in library `lib`.
async fn insert_item_and_file(db: &Db, lib: Uuid, relative_path: &str) {
    let rows = [
        format!(
            "INSERT INTO media_items (id, type, title, library_path_id, inserted_at, updated_at) \
             VALUES ('{ITEM}', 'movie', 'M', '{lib}', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
        ),
        format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, inserted_at, updated_at) \
             VALUES ('{FILE}', '{ITEM}', '{lib}', '{relative_path}', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
        ),
    ];
    execute_all(db, &rows.iter().map(String::as_str).collect::<Vec<_>>()).await;
}

async fn count(db: &Db, sql: &str) -> i64 {
    let row = db
        .conn()
        .query_one_raw(Statement::from_string(
            db.conn().get_database_backend(),
            sql,
        ))
        .await
        .unwrap()
        .unwrap();
    row.try_get_by_index::<i64>(0).unwrap()
}

#[tokio::test]
async fn create_validates_like_elixir() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let f = fixture(db, &[], "").await;
        let mut changed = f.events.subscribe::<LibraryPathsChanged>();
        let root = tempfile::tempdir().unwrap();
        let dir = |name: &str| {
            let p = root.path().join(name);
            std::fs::create_dir_all(&p).unwrap();
            p
        };
        let svc = &f.service;

        // Required fields (Ecto casts "" to nil).
        let mut i = input(&dir("a"), "movies");
        i.path = Some(String::new());
        assert_eq!(
            invalid(svc.create(i).await),
            field("path", "can't be blank")
        );
        let mut i = input(&dir("a"), "movies");
        i.r#type = None;
        assert_eq!(
            invalid(svc.create(i).await),
            field("type", "can't be blank")
        );
        // Ecto.Enum casts.
        assert_eq!(
            invalid(svc.create(input(&dir("a"), "music")).await),
            field("type", "is invalid")
        );
        let mut i = input(&dir("a"), "series");
        i.tv_metadata_source = Some("imdb".to_owned());
        assert_eq!(
            invalid(svc.create(i).await),
            field("tv_metadata_source", "is invalid")
        );
        // Name: at most 60 characters after trimming.
        let mut i = input(&dir("a"), "movies");
        i.name = Some(Some("x".repeat(61)));
        assert_eq!(
            invalid(svc.create(i).await),
            field("name", "should be at most 60 character(s)")
        );
        // Scan interval floor.
        let mut i = input(&dir("a"), "movies");
        i.scan_interval = Some(Some(899));
        assert_eq!(
            invalid(svc.create(i).await),
            field("scan_interval", "must be greater than or equal to 900")
        );
        // Category keys.
        let mut i = input(&dir("a"), "movies");
        i.category_paths = Some(BTreeMap::from([
            ("zzz".to_owned(), "Z".to_owned()),
            ("movie".to_owned(), "Movies".to_owned()),
            ("bogus".to_owned(), "B".to_owned()),
        ]));
        assert_eq!(
            invalid(svc.create(i).await),
            field(
                "category_paths",
                "contains invalid category keys: bogus, zzz"
            )
        );
        // The filesystem.
        assert_eq!(
            invalid(
                svc.create(input(&root.path().join("missing"), "movies"))
                    .await
            ),
            field("path", "directory does not exist")
        );
        let file = root.path().join("file.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            invalid(svc.create(input(&file, "movies")).await),
            field("path", "path is not a directory")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let locked = dir("locked");
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            // Root reads it anyway; the check only means something otherwise.
            if std::fs::read_dir(&locked).is_err() {
                assert_eq!(
                    invalid(svc.create(input(&locked, "movies")).await),
                    field("path", "directory is not accessible (permission denied)")
                );
            }
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // S3 paths name a storage backend.
        let s3 = |p: &str| LibraryPathInput {
            path: Some(p.to_owned()),
            r#type: Some("movies".to_owned()),
            ..LibraryPathInput::default()
        };
        assert_eq!(
            invalid(svc.create(s3("s3://nope/media")).await),
            field("path", "unknown storage backend nope")
        );
        assert_eq!(
            invalid(svc.create(s3("s3://")).await),
            field("path", "must look like s3://<backend>/<prefix>")
        );
        assert!(changed.try_recv().is_err(), "no event for a refused create");
        execute_all(
            db,
            &["INSERT INTO storage_backends (id, name, region, bucket, access_key_id, secret_access_key, path_style, inserted_at, updated_at) \
               VALUES ('b250c5e7-4dce-5055-87c6-73ea8a8a1a04', 'wasabi', 'us-east-1', 'b', 'k', 's', TRUE, '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"],
        )
        .await;
        let created = svc.create(s3("s3://wasabi/media")).await.unwrap();
        assert_eq!(created.path, "s3://wasabi/media");
        changed.try_recv().unwrap();

        // A valid create: name trimmed, Elixir's defaults.
        let mut i = input(&dir("films"), "movies");
        i.name = Some(Some("  Films  ".to_owned()));
        i.scan_interval = Some(Some(900));
        i.category_paths = Some(BTreeMap::from([(
            "anime_movie".to_owned(),
            "Anime".to_owned(),
        )]));
        let created = svc.create(i).await.unwrap();
        assert_eq!(created.name.as_deref(), Some("Films"), "{backend:?}");
        assert_eq!(created.display_name, "Films");
        assert_eq!(created.r#type, "movies");
        assert!(created.monitored);
        assert_eq!(created.scan_interval, Some(900));
        assert!(created.auto_rename && !created.auto_organize && !created.auto_import);
        assert!(!created.write_nfo);
        assert_eq!(created.tv_metadata_source, "tvdb");
        assert_eq!(
            created
                .category_paths
                .get("anime_movie")
                .map(String::as_str),
            Some("Anime")
        );
        assert!(!created.read_only && !created.from_env);
        changed.try_recv().unwrap();
        let id = Uuid::parse_str(&created.id).unwrap();
        assert!(svc.exists(id).await.unwrap());
        assert!(library_path_exists(db, id).await.unwrap());

        // A blank name is stored as NULL.
        let mut i = input(&dir("blank"), "series");
        i.name = Some(Some("   ".to_owned()));
        let blank = svc.create(i).await.unwrap();
        assert_eq!(blank.name, None);
        assert_eq!(blank.display_name, "blank");

        // Duplicate path.
        assert_eq!(
            invalid(svc.create(input(&dir("films"), "movies")).await),
            field("path", "has already been taken")
        );
        // As in Elixir, the directory check comes before the unique check.
        insert_row(db, "/gone/library", "movies", true, false).await;
        assert_eq!(
            invalid(
                svc.create(input(Path::new("/gone/library"), "movies"))
                    .await
            ),
            field("path", "directory does not exist")
        );
        // A requested default the type cannot serve is the page's flash.
        let mut i = input(&dir("tv"), "series");
        i.default_for_movies = Some(true);
        assert_eq!(
            invalid(svc.create(i).await),
            field("", "Library type cannot serve as default for that kind")
        );
        // A requested default the type can serve is set.
        let mut i = input(&dir("tv"), "series");
        i.default_for_series = Some(true);
        assert!(svc.create(i).await.unwrap().default_for_series);
    }
}

#[tokio::test]
async fn list_merges_env_paths_and_db_wins_on_path() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        insert_row(db, "/db/zeta", "movies", true, false).await;
        insert_row(db, "/db/alpha", "series", false, false).await;
        insert_row(db, "/db/beta", "movies", true, false).await;
        insert_row(db, "/db/hidden", "movies", true, true).await;
        insert_row(db, "/shared", "mixed", true, false).await;
        let yaml = "library_paths:\n  - path: /yaml/one\n    type: mixed\n    name: Yaml One\n    scan_interval: 60\n  - path: /yaml/old\n    type: music\n";
        let f = fixture(
            db,
            &[
                ("LIBRARY_PATH_1_PATH", "/env/one"),
                ("LIBRARY_PATH_1_TYPE", "series"),
                ("LIBRARY_PATH_1_NAME", "Env One"),
                ("LIBRARY_PATH_1_MONITORED", "false"),
                ("LIBRARY_PATH_1_SCAN_INTERVAL", "3600"),
                ("LIBRARY_PATH_2_PATH", "/shared"),
                ("LIBRARY_PATH_2_TYPE", "movies"),
                ("MOVIES_PATH", "/env/movies"),
                ("TV_PATH", "/env/one"),
            ],
            yaml,
        )
        .await;
        let list = f.service.list().await.unwrap();
        let paths: Vec<&str> = list.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/db/beta",
                "/db/zeta",
                "/shared",
                "/db/alpha",
                "/env/movies",
                "/yaml/one",
                "/yaml/old",
                "/env/one",
            ],
            "{backend:?}"
        );
        let shared = &list[2];
        assert_eq!(shared.r#type, "mixed", "the stored row wins");
        assert!(!shared.read_only);

        let movies = &list[4];
        assert_eq!(movies.id, "runtime::library_path::/env/movies");
        assert_eq!(movies.r#type, "movies");
        assert!(movies.read_only && movies.monitored);
        assert_eq!(movies.display_name, "movies");

        let yaml_one = &list[5];
        assert_eq!(yaml_one.name.as_deref(), Some("Yaml One"));
        assert_eq!(yaml_one.scan_interval, Some(900), "clamped like Elixir");
        // Removed library types become unmonitored mixed libraries.
        let old = &list[6];
        assert_eq!((old.r#type.as_str(), old.monitored), ("mixed", false));

        let env_one = &list[7];
        assert_eq!(env_one.id, "runtime::library_path::/env/one");
        assert_eq!(env_one.r#type, "series", "LIBRARY_PATH_1 beats TV_PATH");
        assert_eq!(env_one.name.as_deref(), Some("Env One"));
        assert!(!env_one.monitored);
        assert_eq!(env_one.scan_interval, Some(3600));
        assert!(env_one.read_only);
    }
}

#[tokio::test]
async fn env_paths_are_read_only() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let root = tempfile::tempdir().unwrap();
        let env_path = root.path().to_string_lossy().into_owned();
        let f = fixture(db, &[("MOVIES_PATH", &env_path)], "").await;
        // The id carries the stored path, as `list` returns it.
        let id = format!(
            "runtime::library_path::{}",
            mydia_core::paths::to_stored(root.path())
        );
        let svc = &f.service;
        assert_eq!(
            invalid(svc.update(&id, input(root.path(), "movies")).await),
            field("", "Cannot edit environment-configured libraries"),
            "{backend:?}"
        );
        match svc.delete(&id).await {
            Err(SettingsError::Invalid { field, message }) => {
                assert_eq!(field, "");
                assert_eq!(message, "Cannot delete environment-configured libraries");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            invalid(svc.set_default(&id, DefaultKind::Movies).await),
            field("", "Cannot edit environment-configured libraries")
        );
        // A row Elixir synced from the environment is read-only too.
        let synced = insert_row(db, "/synced", "movies", true, false).await;
        db.conn()
            .execute_unprepared(&format!(
                "UPDATE library_paths SET from_env = TRUE WHERE id = '{synced}'"
            ))
            .await
            .unwrap();
        let list = svc.list().await.unwrap();
        let row = list.iter().find(|p| p.path == "/synced").unwrap();
        assert!(row.read_only && row.from_env);
        assert_eq!(
            invalid(
                svc.update(&synced.to_string(), input(root.path(), "movies"))
                    .await
            ),
            field("", "Cannot edit environment-configured libraries")
        );
        assert!(matches!(
            svc.delete(&Uuid::new_v4().to_string()).await,
            Err(SettingsError::LibraryPathNotFound)
        ));
        assert!(matches!(
            svc.delete("runtime::library_path::/nope").await,
            Err(SettingsError::LibraryPathNotFound)
        ));
    }
}

#[tokio::test]
async fn set_default_moves_flag_atomically() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let a = insert_row(db, "/a", "movies", true, false)
            .await
            .to_string();
        let b = insert_row(db, "/b", "mixed", true, false).await.to_string();
        let tv = insert_row(db, "/tv", "series", true, false)
            .await
            .to_string();
        let f = fixture(db, &[], "").await;
        let mut changed = f.events.subscribe::<LibraryPathsChanged>();
        let svc = &f.service;

        assert!(
            svc.set_default(&a, DefaultKind::Movies)
                .await
                .unwrap()
                .default_for_movies
        );
        changed.try_recv().unwrap();
        let moved = svc.set_default(&b, DefaultKind::Movies).await.unwrap();
        assert!(moved.default_for_movies, "{backend:?}");
        let flags = |list: &[LibraryPathView], path: &str| {
            let p = list.iter().find(|p| p.path == path).unwrap();
            (p.default_for_movies, p.default_for_series)
        };
        let list = svc.list().await.unwrap();
        assert_eq!(flags(&list, "/a"), (false, false));
        assert_eq!(flags(&list, "/b"), (true, false));

        // A mixed library serves both kinds; a series library not movies.
        svc.set_default(&b, DefaultKind::Series).await.unwrap();
        svc.set_default(&tv, DefaultKind::Series).await.unwrap();
        let list = svc.list().await.unwrap();
        assert_eq!(flags(&list, "/b"), (true, false));
        assert_eq!(flags(&list, "/tv"), (false, true));
        assert_eq!(
            invalid(svc.set_default(&tv, DefaultKind::Movies).await),
            field("", "Library type cannot serve as default for that kind")
        );
        assert_eq!(
            flags(&svc.list().await.unwrap(), "/b"),
            (true, false),
            "a refused default changes nothing"
        );

        // Changing a default library's type to one that cannot serve it is
        // the changeset's field error.
        let i = LibraryPathInput {
            r#type: Some("series".to_owned()),
            ..LibraryPathInput::default()
        };
        let err = svc.update(&b, i).await;
        // `/b` does not exist on disk, so whichever check runs first fails;
        // the type check is a changeset error and comes first.
        assert_eq!(
            invalid(err),
            field(
                "default_for_movies",
                "cannot be the default movies library for a series library"
            )
        );
    }
}

#[tokio::test]
async fn path_change_refused_when_files_missing() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        let f = fixture(db, &[], "").await;
        let svc = &f.service;
        let created = svc.create(input(old.path(), "movies")).await.unwrap();
        let id = Uuid::parse_str(&created.id).unwrap();
        insert_item_and_file(db, id, "Movie (2020)/movie.mkv").await;

        let change = || LibraryPathInput {
            path: Some(new.path().to_string_lossy().into_owned()),
            ..LibraryPathInput::default()
        };
        assert_eq!(
            invalid(svc.update(&created.id, change()).await),
            field(
                "path",
                "Files not accessible at new location. Checked 1 files, 0 found. Ensure files have been moved to the new location before updating the path."
            ),
            "{backend:?}"
        );
        let moved = new.path().join("Movie (2020)/movie.mkv");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::write(&moved, b"x").unwrap();
        let updated = svc.update(&created.id, change()).await.unwrap();
        assert_eq!(updated.path, mydia_core::paths::to_stored(new.path()));

        // Other fields change without a path check; a blank name clears it.
        let i = LibraryPathInput {
            name: Some(Some("Renamed".to_owned())),
            scan_interval: Some(Some(3600)),
            ..LibraryPathInput::default()
        };
        let renamed = svc.update(&created.id, i).await.unwrap();
        assert_eq!(renamed.name.as_deref(), Some("Renamed"));
        let i = LibraryPathInput {
            name: Some(None),
            scan_interval: Some(None),
            ..LibraryPathInput::default()
        };
        let cleared = svc.update(&created.id, i).await.unwrap();
        assert_eq!((cleared.name, cleared.scan_interval), (None, None));
    }
}

#[tokio::test]
async fn delete_cascades_files_and_nulls_items() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let root = tempfile::tempdir().unwrap();
        let f = fixture(db, &[], "").await;
        let mut changed = f.events.subscribe::<LibraryPathsChanged>();
        let created = f
            .service
            .create(input(root.path(), "movies"))
            .await
            .unwrap();
        changed.try_recv().unwrap();
        let id = Uuid::parse_str(&created.id).unwrap();
        insert_item_and_file(db, id, "a.mkv").await;

        f.service.delete(&created.id).await.unwrap();
        changed.try_recv().unwrap();
        assert!(!f.service.exists(id).await.unwrap(), "{backend:?}");
        assert_eq!(count(db, "SELECT COUNT(*) FROM media_files").await, 0);
        assert_eq!(
            count(
                db,
                &format!("SELECT COUNT(*) FROM media_items WHERE id = '{ITEM}' AND library_path_id IS NULL")
            )
            .await,
            1,
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn library_path_exists_finds_only_stored_ids() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let id = insert_row(db, "/media/movies", "movies", true, false).await;
        assert!(library_path_exists(db, id).await.unwrap());
        assert!(!library_path_exists(db, Uuid::new_v4()).await.unwrap());
    }
}

#[tokio::test]
async fn library_path_exists_as_type_checks_type_and_disabled() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let movies = insert_row(db, "/media/movies", "movies", true, false).await;
        let series = insert_row(db, "/media/series", "series", true, false).await;
        let mixed = insert_row(db, "/media/mixed", "mixed", true, false).await;
        let disabled = insert_row(db, "/media/disabled", "movies", true, true).await;
        let missing = Uuid::new_v4();

        assert!(
            library_path_exists_as_type(db, movies, MOVIE_LIBRARY_TYPES)
                .await
                .unwrap()
        );
        assert!(
            !library_path_exists_as_type(db, movies, SERIES_LIBRARY_TYPES)
                .await
                .unwrap()
        );
        assert!(
            !library_path_exists_as_type(db, series, MOVIE_LIBRARY_TYPES)
                .await
                .unwrap()
        );
        assert!(
            library_path_exists_as_type(db, series, SERIES_LIBRARY_TYPES)
                .await
                .unwrap()
        );
        assert!(
            library_path_exists_as_type(db, mixed, MOVIE_LIBRARY_TYPES)
                .await
                .unwrap()
        );
        assert!(
            library_path_exists_as_type(db, mixed, SERIES_LIBRARY_TYPES)
                .await
                .unwrap()
        );
        assert!(
            !library_path_exists_as_type(db, disabled, MOVIE_LIBRARY_TYPES)
                .await
                .unwrap()
        );
        assert!(
            !library_path_exists_as_type(db, missing, MOVIE_LIBRARY_TYPES)
                .await
                .unwrap()
        );
        assert!(
            !library_path_exists_as_type(db, missing, SERIES_LIBRARY_TYPES)
                .await
                .unwrap()
        );
    }
}

#[tokio::test]
async fn options_are_slim_and_disambiguated() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let a = insert_row(db, "/disk1/Movies", "movies", true, false).await;
        let b = insert_row(db, "/disk2/Movies", "movies", true, false).await;
        let tv = insert_row(db, "/disk1/TV", "series", true, false).await;
        let f = fixture(db, &[("TV_PATH", "/env/tv")], "").await;
        let options = f.service.options().await.unwrap();
        let got: Vec<(Uuid, &str, &str)> = options
            .iter()
            .map(|o| (o.id, o.label.as_str(), o.r#type.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (a, "Movies (/disk1/Movies)", "movies"),
                (tv, "TV", "series"),
                (b, "Movies (/disk2/Movies)", "movies"),
            ],
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn get_and_roots_include_disabled_and_declared_paths() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let shown = insert_row(db, "/db/shown", "movies", true, false).await;
        let hidden = insert_row(db, "/db/hidden", "series", true, true).await;
        let f = fixture(
            db,
            &[
                ("LIBRARY_PATH_1_PATH", "/env/one"),
                ("LIBRARY_PATH_1_TYPE", "series"),
            ],
            "",
        )
        .await;

        let got = f.service.get(&hidden.to_string()).await.unwrap().unwrap();
        assert_eq!(
            (got.path.as_str(), got.r#type.as_str()),
            ("/db/hidden", "series")
        );
        let got = f
            .service
            .get("runtime::library_path::/env/one")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.id, "runtime::library_path::/env/one");
        for missing in [
            Uuid::new_v4().to_string(),
            "runtime::library_path::/nope".to_owned(),
            "not-a-uuid".to_owned(),
        ] {
            assert!(
                f.service.get(&missing).await.unwrap().is_none(),
                "{missing}"
            );
        }

        let mut roots = f
            .service
            .roots(&[shown, hidden, Uuid::new_v4()])
            .await
            .unwrap();
        roots.sort();
        let mut want = vec![
            (shown, "/db/shown".to_owned()),
            (hidden, "/db/hidden".to_owned()),
        ];
        want.sort();
        assert_eq!(roots, want, "{backend:?}");
        assert!(f.service.roots(&[]).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn record_scan_writes_the_scan_columns() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let f = fixture(db, &[], "").await;
        let id = insert_row(db, "/media/movies", "movies", true, false).await;
        f.service
            .record_scan(id, "in_progress", None, None)
            .await
            .unwrap();
        let at = Utc.with_ymd_and_hms(2026, 3, 1, 10, 0, 0).unwrap();
        f.service
            .record_scan(
                id,
                "failed",
                Some("Library path does not exist: /x".into()),
                Some(at),
            )
            .await
            .unwrap();
        let view = f.service.get(&id.to_string()).await.unwrap().unwrap();
        assert_eq!(
            view.last_scan_status.as_deref(),
            Some("failed"),
            "{backend:?}"
        );
        assert_eq!(view.last_scan_at, Some(at));
        let errors = count(
            db,
            &format!(
                "SELECT COUNT(*) FROM library_paths WHERE id = '{id}' \
                 AND last_scan_error = 'Library path does not exist: /x'"
            ),
        )
        .await;
        assert_eq!(errors, 1);
        // An unknown id is a no-op.
        f.service
            .record_scan(Uuid::new_v4(), "success", None, None)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn runtime_paths_auto_organize_flags_from_media_settings() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let f = fixture(
            db,
            &[
                ("MOVIES_PATH", "/media/movies"),
                ("MOVIES_AUTO_ORGANIZE", "true"),
                ("TV_PATH", "/media/tv"),
                ("TV_AUTO_ORGANIZE", "true"),
                ("LIBRARY_PATH_1_PATH", "/media/custom"),
                ("LIBRARY_PATH_1_TYPE", "mixed"),
                ("LIBRARY_PATH_1_AUTO_ORGANIZE", "true"),
            ],
            "",
        )
        .await;
        let list = f.service.list().await.unwrap();
        let by_path = |path: &str| list.iter().find(|p| p.path == path).unwrap();
        assert!(by_path("/media/movies").auto_organize, "{backend:?}");
        assert!(by_path("/media/tv").auto_organize);
        // Elixir's `LIBRARY_PATH_<N>_AUTO_ORGANIZE` is dropped by the schema
        // and `map_to_library_path/1`; only `MOVIES_AUTO_ORGANIZE` /
        // `TV_AUTO_ORGANIZE` reach a runtime path.
        assert!(!by_path("/media/custom").auto_organize);
        assert!(!by_path("/media/movies").auto_import);

        // An explicit false (or unset) is false.
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let f = fixture(
            db,
            &[
                ("MOVIES_PATH", "/media/movies"),
                ("MOVIES_AUTO_ORGANIZE", "false"),
                ("TV_PATH", "/media/tv"),
            ],
            "",
        )
        .await;
        let list = f.service.list().await.unwrap();
        assert!(list.iter().all(|p| !p.auto_organize));
    }
}

#[tokio::test]
async fn sync_from_runtime_config_upserts_rows_and_is_idempotent() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let yaml = "library_paths:\n  - path: /yaml/one\n    type: mixed\n    name: Yaml One\n";
        let f = fixture(
            db,
            &[
                ("LIBRARY_PATH_1_PATH", "/env/one"),
                ("LIBRARY_PATH_1_TYPE", "series"),
                ("LIBRARY_PATH_1_NAME", "Env One"),
                ("LIBRARY_PATH_1_MONITORED", "false"),
                ("LIBRARY_PATH_1_SCAN_INTERVAL", "3600"),
                ("MOVIES_PATH", "/env/movies"),
                ("MOVIES_AUTO_ORGANIZE", "true"),
                ("TV_PATH", "/env/tv"),
            ],
            yaml,
        )
        .await;
        let svc = &f.service;

        let first = svc.sync_from_runtime_config().await.unwrap();
        assert_eq!((first.synced, first.disabled), (4, 0), "{backend:?}");
        assert_eq!(count(db, "SELECT COUNT(*) FROM library_paths").await, 4);
        let list = svc.list().await.unwrap();
        assert!(
            list.iter().all(|p| Uuid::parse_str(&p.id).is_ok()),
            "runtime entries are now rows: {list:?}"
        );
        let by_path = |path: &str| list.iter().find(|p| p.path == path).unwrap();
        assert!(by_path("/env/movies").from_env && by_path("/env/movies").read_only);
        assert_eq!(by_path("/env/movies").r#type, "movies");
        // `LibraryPathSync` never writes `auto_organize`: the synced row takes
        // the schema default even with `MOVIES_AUTO_ORGANIZE=true`, and the
        // stored row now wins over the runtime flag in the listing.
        assert!(!by_path("/env/movies").auto_organize, "{backend:?}");
        assert_eq!(by_path("/env/tv").r#type, "series");
        let env_one = by_path("/env/one");
        assert_eq!(
            (
                env_one.r#type.as_str(),
                env_one.name.as_deref(),
                env_one.monitored,
                env_one.scan_interval
            ),
            ("series", Some("Env One"), false, Some(3600))
        );
        let yaml_one = by_path("/yaml/one");
        assert_eq!(
            (yaml_one.name.as_deref(), yaml_one.r#type.as_str()),
            (Some("Yaml One"), "mixed")
        );
        assert!(yaml_one.from_env);

        // A second boot is idempotent: same count, same rows.
        let ids: Vec<(String, String)> = list
            .iter()
            .map(|p| (p.id.clone(), p.path.clone()))
            .collect();
        let second = svc.sync_from_runtime_config().await.unwrap();
        assert_eq!((second.synced, second.disabled), (4, 0));
        assert_eq!(count(db, "SELECT COUNT(*) FROM library_paths").await, 4);
        let again: Vec<(String, String)> = svc
            .list()
            .await
            .unwrap()
            .iter()
            .map(|p| (p.id.clone(), p.path.clone()))
            .collect();
        assert_eq!(ids, again);
    }
}

#[tokio::test]
async fn sync_from_runtime_config_accepts_a_backend_the_environment_declares() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let f = fixture(
            db,
            &[
                ("STORAGE_BACKEND_1_NAME", "bucket"),
                ("STORAGE_BACKEND_1_ENDPOINT", "http://127.0.0.1:9000"),
                ("STORAGE_BACKEND_1_BUCKET", "media"),
                ("STORAGE_BACKEND_1_ACCESS_KEY_ID", "a"),
                ("STORAGE_BACKEND_1_SECRET_ACCESS_KEY", "s"),
                ("LIBRARY_PATH_1_PATH", "s3://bucket/movies"),
                ("LIBRARY_PATH_1_TYPE", "movies"),
                ("LIBRARY_PATH_2_PATH", "s3://unknown/movies"),
                ("LIBRARY_PATH_2_TYPE", "movies"),
            ],
            "",
        )
        .await;
        let stats = f.service.sync_from_runtime_config().await.unwrap();
        assert_eq!((stats.synced, stats.disabled), (1, 0), "{backend:?}");
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM library_paths WHERE path = 's3://bucket/movies'"
            )
            .await,
            1,
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn sync_from_runtime_config_leaves_a_stored_auto_organize_alone() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let env = [
            ("MOVIES_PATH", "/env/movies"),
            ("MOVIES_AUTO_ORGANIZE", "true"),
            ("TV_PATH", "/env/tv"),
            ("TV_AUTO_ORGANIZE", "false"),
        ];
        let f = fixture(db, &env, "").await;
        f.service.sync_from_runtime_config().await.unwrap();
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM library_paths WHERE auto_organize = TRUE"
            )
            .await,
            0,
            "{backend:?}: a synced row takes the schema default, not the env flag"
        );

        // The admin turns it on for the TV row (off by env) and off for movies
        // (on by env); a restart's sync leaves both stored values alone.
        db.conn()
            .execute_unprepared(
                "UPDATE library_paths SET auto_organize = TRUE WHERE path = '/env/tv'",
            )
            .await
            .unwrap();
        let f = fixture(db, &env, "").await;
        f.service.sync_from_runtime_config().await.unwrap();
        let list = f.service.list().await.unwrap();
        let by_path = |path: &str| list.iter().find(|p| p.path == path).unwrap();
        assert!(by_path("/env/tv").auto_organize, "{backend:?}");
        assert!(!by_path("/env/movies").auto_organize, "{backend:?}");
    }
}

#[tokio::test]
async fn sync_from_runtime_config_layers_name_and_interval_and_disables_removed() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let f = fixture(
            db,
            &[
                ("LIBRARY_PATH_1_PATH", "/env/tv"),
                ("LIBRARY_PATH_1_TYPE", "series"),
            ],
            "",
        )
        .await;
        let first = f.service.sync_from_runtime_config().await.unwrap();
        assert_eq!((first.synced, first.disabled), (1, 0), "{backend:?}");
        let row = f
            .service
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|p| p.path == "/env/tv")
            .unwrap();
        assert_eq!((row.name, row.scan_interval), (None, None));

        // The admin sets a name and interval on the synced row.
        let id = Uuid::parse_str(&row.id).unwrap();
        db.conn()
            .execute_unprepared(&format!(
                "UPDATE library_paths SET scan_interval = 3600, name = 'Set Elsewhere' \
                 WHERE id = '{id}'"
            ))
            .await
            .unwrap();

        // A restart whose config sets neither keeps both.
        let f = fixture(
            db,
            &[
                ("LIBRARY_PATH_1_PATH", "/env/tv"),
                ("LIBRARY_PATH_1_TYPE", "series"),
            ],
            "",
        )
        .await;
        f.service.sync_from_runtime_config().await.unwrap();
        let kept = f.service.get(&id.to_string()).await.unwrap().unwrap();
        assert_eq!(
            (kept.name.as_deref(), kept.scan_interval),
            (Some("Set Elsewhere"), Some(3600))
        );

        // Supplying them overrides what the database had.
        let f = fixture(
            db,
            &[
                ("LIBRARY_PATH_1_PATH", "/env/tv"),
                ("LIBRARY_PATH_1_TYPE", "series"),
                ("LIBRARY_PATH_1_NAME", "From Env"),
                ("LIBRARY_PATH_1_SCAN_INTERVAL", "21600"),
            ],
            "",
        )
        .await;
        f.service.sync_from_runtime_config().await.unwrap();
        let updated = f.service.get(&id.to_string()).await.unwrap().unwrap();
        assert_eq!(
            (updated.name.as_deref(), updated.scan_interval),
            (Some("From Env"), Some(21600))
        );

        // A path removed from the config is disabled, not deleted.
        let f = fixture(db, &[("MOVIES_PATH", "/env/movies")], "").await;
        let stats = f.service.sync_from_runtime_config().await.unwrap();
        assert_eq!((stats.synced, stats.disabled), (1, 1), "{backend:?}");
        let old = f.service.get(&id.to_string()).await.unwrap().unwrap();
        assert!(old.read_only && old.from_env);
        assert!(
            !f.service
                .list()
                .await
                .unwrap()
                .iter()
                .any(|p| p.path == "/env/tv"),
            "a disabled row is hidden from the listing"
        );
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM library_paths WHERE path = '/env/tv' AND disabled = TRUE"
            )
            .await,
            1
        );
    }
}

#[tokio::test]
async fn category_paths_and_display_name_for_the_directory_hook() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let root = tempfile::tempdir().unwrap();
        let f = fixture(db, &[("TV_PATH", "/env/tv")], "").await;
        let svc = &f.service;
        let mut i = input(root.path(), "movies");
        i.name = Some(Some("Films".to_owned()));
        i.category_paths = Some(BTreeMap::from([(
            "anime_movie".to_owned(),
            "Anime".to_owned(),
        )]));
        let created = svc.create(i).await.unwrap();
        assert_eq!(
            svc.category_paths(&created.id).await.unwrap(),
            BTreeMap::from([("anime_movie".to_owned(), "Anime".to_owned())])
        );
        assert_eq!(
            svc.display_name(&created.id).await.unwrap().as_deref(),
            Some("Films")
        );

        // A row without a name falls back to the folder name, a row with no
        // category paths to an empty map, and unknown ids to none/empty.
        let unnamed_dir = root.path().join("movies");
        std::fs::create_dir_all(&unnamed_dir).unwrap();
        let unnamed = svc.create(input(&unnamed_dir, "movies")).await.unwrap();
        assert_eq!(unnamed.display_name, "movies");
        assert_eq!(
            svc.display_name(&unnamed.id).await.unwrap().as_deref(),
            Some("movies")
        );
        assert!(svc.category_paths(&unnamed.id).await.unwrap().is_empty());
        assert_eq!(
            svc.category_paths("runtime::library_path::/env/tv")
                .await
                .unwrap(),
            BTreeMap::new()
        );
        assert_eq!(
            svc.display_name("runtime::library_path::/env/tv")
                .await
                .unwrap()
                .as_deref(),
            Some("tv")
        );
        assert_eq!(svc.display_name("not-a-uuid").await.unwrap(), None);
        assert!(
            svc.category_paths(&Uuid::new_v4().to_string())
                .await
                .unwrap()
                .is_empty()
        );
    }
}

/// A Windows path typed with backslashes is stored with forward slashes, as
/// every stored path is (`mydia_core::paths`).
#[cfg(windows)]
#[tokio::test]
async fn library_path_saved_with_forward_slashes() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let svc = fixture(test_db.db(), &[], "").await.service;
        let root = tempfile::tempdir().unwrap();
        let movies = root.path().join("Movies");
        std::fs::create_dir_all(&movies).unwrap();
        let typed = movies.to_string_lossy().replace('/', "\\");
        let created = svc
            .create(LibraryPathInput {
                path: Some(typed),
                r#type: Some("movies".to_owned()),
                ..LibraryPathInput::default()
            })
            .await
            .unwrap();
        assert!(!created.path.contains('\\'), "{}", created.path);
        assert_eq!(created.path, mydia_core::paths::to_stored(&movies));
        assert_eq!(created.display_name, "Movies");
    }
}
