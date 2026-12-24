//! The steps from 12 August to 2 September 2026, branch by branch.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mydia_db::Backend;
use mydia_db::harness::backends;
use mydia_elixir_upgrade::Dirs;
use serde_json::{Value, json};

use crate::compare::differences;
use crate::fixtures::columns;
use crate::step::{
    Before, TIME, add_episode, add_item, add_library, assert_warned, id, literal, quoted, shapes,
    text, warnings,
};

const PLEX_SEED: i64 = 20_260_812_170_000;
const WIDEN: i64 = 20_260_813_215_500;
const ARCHIVE: i64 = 20_260_815_221_245;
const GROUPS: i64 = 20_260_817_143_638;
const CANDIDATES: i64 = 20_260_830_143_721;
const DUPLICATES: i64 = 20_260_901_234_336;
const EPISODES: i64 = 20_260_902_200_320;

/// The last release that lacks these steps.
const NEWEST: &str = "0.13.2";

/// Adds a file, of an item or episode if `parent` names the column and the row.
async fn add_file(
    db: &Before,
    n: usize,
    parent: Option<(&str, usize)>,
    library: Option<usize>,
    relative: Option<&str>,
) {
    let (column, parent) = parent.unzip();
    db.execute(&format!(
        "INSERT INTO media_files (id, {}, library_path_id, relative_path, inserted_at, \
         updated_at) VALUES ('{}', {}, {}, {}, {TIME}, {TIME})",
        column.unwrap_or("media_item_id"),
        id(n),
        literal(parent.map(id).as_deref()),
        literal(library.map(id).as_deref()),
        literal(relative),
    ))
    .await;
}

async fn set_file(db: &Before, n: usize, set: &str) {
    let sql = format!("UPDATE media_files SET {set} WHERE id = '{}'", id(n));
    db.execute(&sql).await;
}

/// The rows of `table` that a test inserted, as numbers.
async fn numbers(db: &Before, table: &str, column: &str) -> BTreeSet<usize> {
    let sql = format!(
        "SELECT CAST({column} AS TEXT) FROM {table} WHERE CAST({column} AS TEXT) LIKE '7e57%'"
    );
    let ids: Vec<String> = db.column(&sql).await;
    ids.iter().map(|id| id[24..].parse().unwrap()).collect()
}

#[tokio::test]
async fn linked_plex_servers_are_stamped_as_seeded() {
    let huge = format!(r#"{{"kept": 1, "huge": 1{}}}"#, "0".repeat(400));
    // Kind, whether a user is linked, settings before, and after without the
    // stamp, or `None` for one that is not touched.
    let cases: [(&str, bool, Option<&str>, Option<Value>); 9] = [
        ("plex", true, Some(r#"{"a": 1}"#), Some(json!({"a": 1}))),
        ("plex", true, None, Some(json!({}))),
        ("plex", true, Some(""), Some(json!({}))),
        ("plex", true, Some("[1]"), Some(json!({}))),
        ("plex", true, Some(r#"{"cut": "#), Some(json!({}))),
        ("plex", true, Some(&huge), Some(json!({"kept": 1}))),
        (
            "plex",
            true,
            Some(r#"{"plex_links_seeded_at": null}"#),
            None,
        ),
        ("plex", false, Some(r#"{"a": 1}"#), None),
        ("jellyfin", true, Some(r#"{"a": 1}"#), None),
    ];
    for (release, backend) in shapes("0.13.1") {
        let db = Before::step(PLEX_SEED, release, backend).await;
        db.execute(&format!(
            "INSERT INTO users (id, username, role, inserted_at, updated_at) \
             VALUES ('{}', 'invented', 'user', {TIME}, {TIME})",
            id(100)
        ))
        .await;
        for (n, (kind, linked, settings, _)) in cases.iter().enumerate() {
            db.execute(&format!(
                "INSERT INTO media_server_configs (id, name, type, url, token, \
                 connection_settings, inserted_at, updated_at) VALUES \
                 ('{}', 'Lantern {n}', '{kind}', 'http://lantern', 'x', {}, {TIME}, {TIME})",
                id(n),
                literal(*settings),
            ))
            .await;
            if *linked {
                db.execute(&format!(
                    "INSERT INTO media_server_user_links (id, media_server_config_id, user_id, \
                     inserted_at, updated_at) VALUES ('{}', '{}', '{}', {TIME}, {TIME})",
                    id(200 + n),
                    id(n),
                    id(100)
                ))
                .await;
            }
        }

        assert_warned(&warnings(&db).await, &[3, 4, 5], backend);

        for (n, (_, _, before, after)) in cases.iter().enumerate() {
            let settings = text(&db, "media_server_configs", "connection_settings", n).await;
            let Some(after) = after else {
                assert_eq!(settings.as_deref(), *before, "{backend:?}: {n}");
                continue;
            };
            let mut settings: Value = serde_json::from_str(&settings.unwrap()).unwrap();
            let stamp = settings
                .as_object_mut()
                .unwrap()
                .remove("plex_links_seeded_at");
            let stamp = stamp.unwrap().as_str().unwrap().to_owned();
            assert!(stamp.ends_with('Z') && stamp.len() == 20, "{stamp}");
            assert_eq!(settings, *after, "{backend:?}: {n}");
        }
    }
}

#[tokio::test]
async fn short_text_columns_become_text() {
    for backend in backends() {
        let db = Before::step(WIDEN, NEWEST, backend).await;
        for table in ["oban_shelves", "error_tracker_shelves", "obanish"] {
            let list = if backend == Backend::Sqlite { "" } else { "[]" };
            db.execute(&format!(
                "CREATE TABLE {table} (label varchar(255), labels varchar(255){list}, n integer)"
            ))
            .await;
        }
        let types = "SELECT table_name || '.' || column_name || ' ' || udt_name \
                     FROM information_schema.columns WHERE table_schema = current_schema() \
                     AND udt_name IN ('varchar', '_varchar') ORDER BY 1";
        let rows = db.rows().await;
        if backend == Backend::Sqlite {
            let schema = "SELECT coalesce(sql, name) FROM sqlite_master ORDER BY name";
            let before: Vec<String> = db.column(schema).await;
            db.run().await;
            assert_eq!(db.column::<String>(schema).await, before);
        } else {
            let before: Vec<String> = db.column(types).await;
            assert!(before.iter().any(|c| c == "albums.genres _varchar"));
            db.run().await;
            let left = db.column::<String>(types).await;
            let owned = |c: &&String| c.starts_with("oban_") || c.starts_with("error_tracker_");
            let expected: Vec<_> = before.iter().filter(owned).cloned().collect();
            assert_eq!(left, expected);
            assert!(expected.contains(&"oban_shelves.labels _varchar".to_owned()));
            let long = "x".repeat(300);
            db.execute(&format!(
                "INSERT INTO obanish VALUES ('{long}', ARRAY['{long}'], 1)"
            ))
            .await;
            db.execute("DELETE FROM obanish").await;
        }
        assert!(db.rows().await == rows, "{backend:?}: the rows changed");
    }
}

const REMOVED_TABLES: [&str; 12] = [
    "playlist_tracks",
    "music_files",
    "playlists",
    "tracks",
    "albums",
    "artists",
    "book_files",
    "books",
    "authors",
    "adult_files",
    "scenes",
    "studios",
];

/// The archives below `root`, oldest first.
fn archives(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root.join("archives")) else {
        return Vec::new();
    };
    let mut folders: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
    folders.sort();
    folders
}

/// Every file of an archive: the rows by table, as `Before::rows` has them.
fn read_archive(folder: &Path) -> BTreeMap<String, Vec<Value>> {
    let files = std::fs::read_dir(folder).unwrap();
    files
        .map(|file| {
            let path = file.unwrap().path();
            assert_eq!(path.extension().unwrap(), "ndjson", "{}", path.display());
            let contents = std::fs::read_to_string(&path).unwrap();
            assert!(contents.ends_with('\n'), "{}", path.display());
            let mut rows: Vec<Value> = contents
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            for value in rows
                .iter_mut()
                .flat_map(|row| row.as_object_mut().unwrap().values_mut())
            {
                if let Some(text) = value.as_str()
                    && text.starts_with(['[', '{'])
                    && let Ok(parsed) = serde_json::from_str::<Value>(text)
                {
                    *value = json!({ "json": parsed });
                }
            }
            rows.sort_by_key(|row| row["id"].to_string());
            let table = path.file_stem().unwrap().to_str().unwrap().to_owned();
            let added = rows.iter_mut().map(|row| &mut row["id"]);
            let added = added.filter(|id| id.as_str().unwrap().starts_with("7e57"));
            for (n, id) in added.enumerate() {
                *id = json!(format!("<new {table} {}>", n + 1));
            }
            rows.sort_by_key(|row| row["id"].to_string());
            (table, rows)
        })
        .collect()
}

/// The rows of the removed tables that have any.
async fn removed_rows(db: &Before) -> BTreeMap<String, Vec<Value>> {
    let rows = db.rows().await;
    let tables = REMOVED_TABLES.map(|table| {
        let mut rows: Vec<Value> = rows[table].as_object().unwrap().values().cloned().collect();
        rows.sort_by_key(|row| row["id"].to_string());
        (table.to_owned(), rows)
    });
    tables
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .collect()
}

#[tokio::test]
async fn removed_tables_are_archived_then_dropped() {
    for (release, backend) in shapes(NEWEST) {
        let db = Before::step(ARCHIVE, release, backend).await;
        for (n, kind) in ["music", "books", "adult", "series"].iter().enumerate() {
            add_library(&db, n, &format!("/tide/{kind}"), kind).await;
        }
        add_item(&db, 10, "movie").await;
        add_file(&db, 11, Some(("media_item_id", 10)), Some(2), Some("a.mkv")).await;
        add_file(&db, 12, None, Some(0), Some("b.flac")).await;
        for (n, name) in [(20, "Boards of Quayside"), (21, "Exactly 16 bytes")] {
            db.execute(&format!(
                "INSERT INTO artists (id, name, inserted_at, updated_at) \
                 VALUES ('{}', '{name}', {TIME}, {TIME})",
                id(n)
            ))
            .await;
        }
        let genres = match backend {
            Backend::Sqlite => r#"'["Tidal","Low, \"slow\""]'"#,
            Backend::Postgres => r#"ARRAY['Tidal', 'Low, "slow"']"#,
        };
        db.execute(&format!(
            "UPDATE artists SET genres = {genres} WHERE id = '{}'",
            id(20)
        ))
        .await;
        let before = removed_rows(&db).await;
        if release == NEWEST {
            assert_eq!(before.len(), REMOVED_TABLES.len(), "an empty table");
        }
        let mut rows = db.rows().await;

        let log = warnings(&db).await.join("\n");

        let [folder] = archives(db.folder.path()).try_into().unwrap();
        assert!(log.contains(folder.to_str().unwrap()), "{log}");
        let name = folder.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("mba-20") && name.ends_with('Z'), "{name}");
        assert_eq!(read_archive(&folder), before, "{release} on {backend:?}");

        let tables = columns(db.db()).await;
        for table in REMOVED_TABLES {
            let prefix = format!("{table}.");
            assert!(!tables.iter().any(|c| c.starts_with(&prefix)), "{table}");
            rows.as_object_mut().unwrap().remove(table);
        }
        for library in rows["library_paths"].as_object_mut().unwrap().values_mut() {
            if ["music", "books", "adult"].contains(&library["type"].as_str().unwrap()) {
                assert!(log.contains(library["path"].as_str().unwrap()), "{log}");
                library["type"] = json!("mixed");
                library["monitored"] = match backend {
                    Backend::Sqlite => json!(0),
                    Backend::Postgres => json!(false),
                };
            }
        }
        let changed = differences(&rows, &db.rows().await);
        assert_eq!(changed, [], "{release} on {backend:?}");
    }
}

#[tokio::test]
async fn nothing_to_archive_leaves_no_files() {
    for backend in backends() {
        let db = Before::step(ARCHIVE, NEWEST, backend).await;
        for table in REMOVED_TABLES {
            db.execute(&format!("DELETE FROM {table}")).await;
        }
        // Not even a folder it could write to is needed.
        let blocked = db.folder.path().join("blocked");
        std::fs::write(&blocked, "").unwrap();
        let dirs = Dirs {
            configured: Some(blocked.clone()),
            volume: None,
            fallback: blocked,
        };
        db.try_run(&dirs).await.unwrap();
        assert!(!db.accepts("SELECT 1 FROM studios").await, "{backend:?}");
        if let Some(folder) = db.database_folder() {
            assert_eq!(archives(&folder), Vec::<PathBuf>::new());
        }
    }
}

#[tokio::test]
async fn an_archive_goes_to_the_first_folder_that_takes_it() {
    let cases = backends()
        .into_iter()
        .flat_map(|backend| [(backend, true), (backend, false)]);
    for (backend, has_volume) in cases {
        let db = Before::step(ARCHIVE, NEWEST, backend).await;
        let blocked = db.folder.path().join("blocked");
        std::fs::write(&blocked, "").unwrap();
        let volume = db.folder.path().join("volume");
        let fallback = db.folder.path().join("fallback");
        let dirs = Dirs {
            configured: Some(blocked),
            volume: has_volume.then(|| volume.clone()),
            fallback: fallback.clone(),
        };
        db.try_run(&dirs).await.unwrap();
        let database = db.database_folder();
        let expected = match &database {
            Some(folder) => folder,
            None if has_volume => &volume,
            None => &fallback,
        };
        for folder in database.iter().chain([&volume, &fallback]) {
            let count = usize::from(folder == expected);
            assert_eq!(archives(folder).len(), count, "{}", folder.display());
        }
    }
}

#[tokio::test]
async fn an_unwritable_archive_keeps_the_tables() {
    for backend in backends() {
        let db = Before::step(ARCHIVE, NEWEST, backend).await;
        let blocked = db.folder.path().join("blocked");
        std::fs::write(&blocked, "").unwrap();
        let beside = db.database_folder().map(|folder| folder.join("archives"));
        if let Some(beside) = &beside {
            std::fs::write(beside, "").unwrap();
        }
        let before = db.rows().await;
        let dirs = Dirs {
            configured: Some(blocked.clone()),
            volume: None,
            fallback: blocked.clone(),
        };

        let error = db.try_run(&dirs).await.unwrap_err().to_string();

        for part in ["20260815221245", "MYDIA_DATA_DIR", "blocked"] {
            assert!(error.contains(part), "{backend:?}: {error}");
        }
        assert!(db.rows().await == before, "{backend:?}: the rows changed");
        std::fs::remove_file(&blocked).unwrap();
        db.run().await;
        assert_eq!(archives(db.folder.path()).len(), 1, "{backend:?}");
    }
}

/// Reading the last table fails, when the files of the others are written.
#[tokio::test]
async fn an_archive_that_fails_halfway_leaves_nothing() {
    for backend in backends() {
        let db = Before::step(ARCHIVE, NEWEST, backend).await;
        let before = removed_rows(&db).await;
        // Two ways to a column that cannot be read.
        db.execute(match backend {
            Backend::Sqlite => {
                "ALTER TABLE studios ADD COLUMN broken INTEGER \
                 GENERATED ALWAYS AS (abs(-9223372036854775807 - 1))"
            }
            Backend::Postgres => {
                "ALTER TABLE studios ADD COLUMN broken int4range DEFAULT int4range(1, 2)"
            }
        })
        .await;
        let error = db.try_run(&to_folder(&db)).await.unwrap_err().to_string();
        assert!(error.contains("tables: studios: "), "{backend:?}: {error}");
        assert_eq!(archives(db.folder.path()), Vec::<PathBuf>::new());

        // Another SQLite connection may not have noticed the column yet, and
        // only a statement that reads makes it look.
        db.execute("SELECT 1 FROM studios; ALTER TABLE studios DROP COLUMN broken")
            .await;
        assert_eq!(removed_rows(&db).await, before, "{backend:?}");
    }
}

fn to_folder(db: &Before) -> Dirs {
    Dirs {
        configured: Some(db.folder.path().to_owned()),
        volume: None,
        fallback: PathBuf::from("unused"),
    }
}

/// The archive is complete and the tables but one are dropped when the step
/// fails. Nothing is committed, so the archive goes, or each restart would
/// leave another; one from before stays.
#[tokio::test]
async fn a_step_that_fails_after_the_archive_removes_only_its_own() {
    for backend in backends() {
        let db = Before::step(ARCHIVE, NEWEST, backend).await;
        let earlier = db.folder.path().join("archives/mba-20260101T000000000000Z");
        std::fs::create_dir_all(&earlier).unwrap();
        std::fs::write(earlier.join("studios.ndjson"), "{}\n").unwrap();
        // Keeps the last table from being dropped.
        let kind = match backend {
            Backend::Sqlite => "TEXT",
            Backend::Postgres => "uuid",
        };
        db.execute(&format!(
            "CREATE TABLE shelf (studio_id {kind} REFERENCES studios (id)); \
             INSERT INTO shelf SELECT id FROM studios"
        ))
        .await;
        let before = removed_rows(&db).await;
        for _ in 0..2 {
            let error = db.try_run(&to_folder(&db)).await.unwrap_err().to_string();
            assert!(error.contains("20260815221245"), "{error}");
            assert_eq!(removed_rows(&db).await, before, "{backend:?}");
            assert_eq!(archives(db.folder.path()), std::slice::from_ref(&earlier));
        }
        db.execute("DROP TABLE shelf").await;
        db.run().await;
        let [kept, new] = archives(db.folder.path()).try_into().unwrap();
        assert_eq!(kept, earlier);
        assert_eq!(read_archive(&new), before, "{backend:?}");
    }
}

/// Whether a commit that reports an error happened is unknown, and the tables
/// may be gone.
#[tokio::test]
async fn a_failed_commit_keeps_the_archive() {
    for backend in backends() {
        let db = Before::step(ARCHIVE, NEWEST, backend).await;
        // Checked at the commit only.
        db.execute(match backend {
            Backend::Sqlite => {
                "CREATE TABLE shelf (studio_id TEXT REFERENCES studios (id) \
                 DEFERRABLE INITIALLY DEFERRED); \
                 INSERT INTO shelf SELECT id FROM studios"
            }
            Backend::Postgres => {
                "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN RAISE EXCEPTION 'refused'; END $$; \
                 CREATE CONSTRAINT TRIGGER refuse AFTER INSERT ON schema_migrations \
                 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION refuse()"
            }
        })
        .await;
        let first_rows = removed_rows(&db).await;
        db.try_run(&to_folder(&db)).await.unwrap_err();
        assert_eq!(removed_rows(&db).await, first_rows, "{backend:?}");
        let [first] = archives(db.folder.path()).try_into().unwrap();
        assert_eq!(read_archive(&first), first_rows, "{backend:?}");

        // The next start writes its own, and leaves that one alone.
        db.execute(match backend {
            Backend::Sqlite => "DROP TABLE shelf",
            Backend::Postgres => "DROP TRIGGER refuse ON schema_migrations",
        })
        .await;
        db.execute("UPDATE studios SET name = 'Renamed since'")
            .await;
        let second_rows = removed_rows(&db).await;
        db.run().await;
        let [kept, second] = archives(db.folder.path()).try_into().unwrap();
        assert_eq!(kept, first);
        assert_eq!(read_archive(&first), first_rows, "{backend:?}");
        assert_eq!(read_archive(&second), second_rows, "{backend:?}");
    }
}

/// Adds the best match of a file.
async fn add_match(db: &Before, file: usize, columns: &str, values: &str) {
    db.execute(&format!(
        "INSERT INTO media_file_match_candidates (id, media_file_id, rank, inserted_at, \
         updated_at, {columns}) VALUES ('{}', '{}', 0, {TIME}, {TIME}, {values})",
        id(1000 + file),
        id(file)
    ))
    .await;
}

/// Files whose content nobody has identified, by library: 0 is of shows, 1 of
/// movies, 2 mixed.
async fn add_unresolved(db: &Before) {
    for (n, kind) in ["series", "movies", "mixed"].iter().enumerate() {
        add_library(db, n, &format!("/tide/{kind}"), kind).await;
    }
    for (n, library, relative) in [
        (10, 0, Some("Juniper Tram (2018)/Season 01/a.mkv")),
        (11, 0, Some("[Tide] Juniper.Tram/b.mkv")),
        (12, 0, Some("Loose Lantern S01E01.mkv")),
        (13, 0, Some("[Tide]/c.mkv")),
        (14, 0, Some("Tin Heron/Tin Heron.mkv")),
        (15, 1, Some("Pewter Gull (2017)/Pewter Gull.mkv")),
        (16, 2, Some("Copperleaf/d.mkv")),
        (17, 0, Some("Quartz Ferry/e.mkv")),
        (18, 0, Some("Quartz Ferry/f.mkv")),
        (19, 0, Some("Gone Tram/g.mkv")),
        (21, 0, Some("Known Tram/h.mkv")),
    ] {
        add_file(db, n, None, Some(library), relative).await;
    }
    set_file(db, 19, &format!("trashed_at = {TIME}")).await;
    add_item(db, 20, "movie").await;
    set_file(db, 21, &format!("media_item_id = '{}'", id(20))).await;
    let columns = "provider_type, provider_id, title, year, media_type, confidence, attempts, \
                   last_error, parsed_info, next_retry_at";
    let more = r#"2, 'timeout', '{"title":"Tram"}', '2025-07-01T12:00:00Z'"#;
    for (file, values) in [
        (10, "'tmdb', '7', 'Juniper Tram', 2018, 'tv_show', 0.75"),
        (11, "'tmdb', '7', 'Juniper Tram', 2018, 'tv_show', 0.5"),
        (14, "'tmdb', '9', 'Tin Heron', 2001, 'movie', 1.0"),
        (17, "'tmdb', '1', NULL, NULL, 'tv_show', 0.9"),
        (18, "'tmdb', '2', 'Quartz Ferry', NULL, 'tv_show', 0.8"),
    ] {
        add_match(db, file, columns, &format!("{values}, {more}")).await;
    }
}

#[tokio::test]
async fn unresolved_files_are_grouped_by_folder() {
    for backend in backends() {
        let db = Before::step(GROUPS, NEWEST, backend).await;
        add_unresolved(&db).await;
        db.run().await;

        // Only the last part of a file's group: the id it is made of has
        // another encoding on each backend.
        let sql = format!(
            "SELECT substr(CAST(f.id AS TEXT), 35) || ' ' || concat_ws('|', \
             CASE WHEN g.cluster_key LIKE 'file-%' THEN 'file' ELSE g.cluster_key END, \
             g.anchor_path, CASE WHEN g.cluster_key = g.display_title THEN '=' \
             ELSE g.display_title END, g.file_count, g.unresolved_count, g.media_type, \
             g.provider_id, g.suggested_title, g.suggested_year, g.min_confidence, g.evidence, \
             g.season_span, g.status) \
             FROM media_files f JOIN import_groups g ON g.id = f.import_group_id \
             WHERE f.id IN ({}) ORDER BY f.id",
            (10..=21)
                .map(|n| format!("'{}'", id(n)))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let found: Vec<String> = db.column(&sql).await;
        let same = r#"{"disagreement":false,"candidates":1}"#;
        let none = r#"{"disagreement":false,"candidates":0}"#;
        let mixed = r#"{"disagreement":true,"candidates":2}"#;
        let tram = format!(
            "juniper tram|Juniper Tram (2018)/Season 01|Juniper Tram|2|2|tv_show|7|\
             Juniper Tram|2018|0.5|{same}|[]|pending"
        );
        let root = format!("__root__||Loose Lantern S01E01|2|2|{none}|[]|pending");
        let ferry = format!("quartz ferry|Quartz Ferry|=|2|2|tv_show|1|{mixed}|[]|pending");
        assert_eq!(
            found,
            [
                format!("10 {tram}"),
                format!("11 {tram}"),
                format!("12 {root}"),
                format!("13 {root}"),
                format!(
                    "14 file|Tin Heron|Tin Heron|1|1|movie|9|Tin Heron|2001|1|{same}|[]|pending"
                ),
                format!("15 file|Pewter Gull (2017)|=|1|1|{none}|[]|pending"),
                format!("17 {ferry}"),
                format!("18 {ferry}"),
            ],
            "{backend:?}"
        );
        let keys = "SELECT cluster_key FROM import_groups WHERE cluster_key LIKE 'file-%'";
        let keys: Vec<String> = db.column(keys).await;
        let length = "file-".len() + if backend == Backend::Sqlite { 48 } else { 22 };
        assert!(keys.iter().all(|key| key.len() == length), "{keys:?}");
    }
}

/// What a test compares of a candidate.
async fn candidates(db: &Before) -> Vec<String> {
    db.column(
        "SELECT concat_ws('|', substr(CAST(library_path_id AS TEXT), 36), relative_path, \
         anchor_key, size, provider_type, provider_id, title, year, media_type, confidence, \
         parsed_info, attempts, last_error, substr(CAST(next_retry_at AS TEXT), 1, 10), \
         substr(CAST(discovered_at AS TEXT), 1, 10), dismissed_at) \
         FROM import_candidates WHERE CAST(library_path_id AS TEXT) LIKE '7e57%' \
         ORDER BY library_path_id, relative_path",
    )
    .await
}

#[tokio::test]
async fn unresolved_files_become_candidates() {
    for (release, backend) in shapes(NEWEST) {
        let db = Before::step(CANDIDATES, release, backend).await;
        add_unresolved(&db).await;
        set_file(&db, 10, "size = 5000000000").await;
        // A lower-ranked match does not count.
        db.execute(&format!(
            "INSERT INTO media_file_match_candidates (id, media_file_id, rank, title, \
             inserted_at, updated_at) VALUES ('{}', '{}', 1, 'Other', {TIME}, {TIME})",
            id(2000),
            id(12)
        ))
        .await;
        let known = columns(db.db()).await;
        let before = db.rows().await;

        let log = db.run_logged().await;

        let tram = r#"{"title":"Tram"}|2|timeout|2025-07-01|2025-06-01"#;
        let mut expected = vec![
            format!(
                "0|Juniper Tram (2018)/Season 01/a.mkv|juniper tram|5000000000|tmdb|7|\
                 Juniper Tram|2018|tv_show|0.75|{tram}"
            ),
            "0|Loose Lantern S01E01.mkv|__root__|0|2025-06-01".to_owned(),
            format!("0|Quartz Ferry/e.mkv|quartz ferry|tmdb|1|tv_show|0.9|{tram}"),
            format!("0|Quartz Ferry/f.mkv|quartz ferry|tmdb|2|Quartz Ferry|tv_show|0.8|{tram}"),
            format!("0|Tin Heron/Tin Heron.mkv|tin heron|tmdb|9|Tin Heron|2001|movie|1|{tram}"),
            format!(
                "0|[Tide] Juniper.Tram/b.mkv|juniper tram|tmdb|7|Juniper Tram|2018|tv_show|0.5|\
                 {tram}"
            ),
            // A name made of brackets normalises to nothing, as in Elixir.
            "0|[Tide]/c.mkv||0|2025-06-01".to_owned(),
            "1|Pewter Gull (2017)/Pewter Gull.mkv|pewter gull|0|2025-06-01".to_owned(),
            "2|Copperleaf/d.mkv|copperleaf|0|2025-06-01".to_owned(),
        ];
        let mut found = candidates(&db).await;
        // The databases sort brackets differently.
        found.sort();
        expected.sort();
        assert_eq!(found, expected, "{release} on {backend:?}");
        assert_eq!(
            numbers(&db, "media_files", "id").await,
            BTreeSet::from([21])
        );
        // Trashed, so not a candidate.
        assert!(log.contains(&id(19)), "{log}");

        let known: Vec<_> = known.difference(&columns(db.db()).await).cloned().collect();
        let gone = |column: &&String| {
            column.as_str() != "media_files.import_group_id"
                && !column.starts_with("import_groups.")
                && !column.starts_with("media_file_match_candidates.")
        };
        assert_eq!(known.iter().filter(gone).count(), 0, "{known:?}");

        // Everything else keeps its rows.
        let after = db.rows().await;
        for (table, rows) in before.as_object().unwrap() {
            match table.as_str() {
                "media_file_match_candidates" | "import_groups" => {}
                "media_files" => {
                    for (id, file) in after[table].as_object().unwrap() {
                        let mut old = rows[id].clone();
                        let old = old.as_object_mut().unwrap();
                        old.remove("import_group_id");
                        if backend == Backend::Sqlite {
                            old["supersedes_media_file_id"] = Value::Null;
                        }
                        assert_eq!(Value::Object(old.clone()), *file);
                    }
                }
                _ => assert_eq!(*rows, after[table], "{release} on {backend:?}: {table}"),
            }
        }
    }
}

#[tokio::test]
async fn a_file_needs_a_parent_from_now_on() {
    for (release, backend) in shapes(NEWEST) {
        let db = Before::step(CANDIDATES, release, backend).await;
        add_library(&db, 1, "/tide", "series").await;
        add_item(&db, 2, "tv_show").await;
        add_episode(&db, 3, 2).await;
        add_file(&db, 4, Some(("episode_id", 3)), Some(1), Some("a.mkv")).await;
        db.run().await;
        for refused in [
            format!(
                "INSERT INTO media_files (id, library_path_id, relative_path, inserted_at, \
                 updated_at) VALUES ('{}', '{}', 'b.mkv', {TIME}, {TIME})",
                id(5),
                id(1)
            ),
            format!("DELETE FROM episodes WHERE id = '{}'", id(3)),
        ] {
            assert!(!db.accepts(&refused).await, "{release}: {refused}");
        }
        let files = numbers(&db, "media_files", "id").await;
        assert_eq!(files, BTreeSet::from([4]), "{release} on {backend:?}");
    }
}

/// Elixir fails on these: its unique index refuses the second row.
#[tokio::test]
async fn one_path_makes_one_candidate() {
    for backend in backends() {
        let db = Before::step(CANDIDATES, NEWEST, backend).await;
        for (n, path) in [(1, "/tide"), (2, "/ebb")] {
            add_library(&db, n, path, "movies").await;
        }
        // The one with a match wins, whatever else.
        for n in [40, 41, 42] {
            add_file(&db, n, None, Some(1), Some("d.mkv")).await;
            set_file(&db, n, &format!("size = {n}")).await;
        }
        set_file(&db, 41, "inserted_at = '2025-06-09T12:00:00Z'").await;
        add_match(&db, 41, "title, attempts", "'Low Ebb', 3").await;
        add_dependent(&db, "subtitles", 101, 42, "y").await;
        add_dependent(&db, "subtitles", 102, 42, "z").await;
        // Then the one with more attached, whatever its age.
        add_file(&db, 10, None, Some(1), Some("a.mkv")).await;
        add_file(&db, 11, None, Some(1), Some("a.mkv")).await;
        set_file(&db, 11, "size = 11, inserted_at = '2025-06-09T12:00:00Z'").await;
        add_dependent(&db, "subtitles", 100, 11, "x").await;
        // Then the oldest, then the lowest id.
        for n in [20, 21, 22] {
            add_file(&db, n, None, Some(1), Some("b.mkv")).await;
            set_file(&db, n, &format!("size = {n}")).await;
        }
        set_file(&db, 20, "inserted_at = '2025-06-02T12:00:00Z'").await;
        // Another library, and a trashed one, are no duplicates.
        add_file(&db, 30, None, Some(2), Some("b.mkv")).await;
        add_file(&db, 31, None, Some(1), Some("c.mkv")).await;
        add_file(&db, 32, None, Some(1), Some("c.mkv")).await;
        set_file(&db, 32, &format!("trashed_at = {TIME}")).await;

        let warnings = warnings(&db).await;

        assert_eq!(
            candidates(&db).await,
            [
                "1|a.mkv|__root__|11|0|2025-06-09",
                "1|b.mkv|__root__|21|0|2025-06-01",
                "1|c.mkv|__root__|0|2025-06-01",
                "1|d.mkv|__root__|41|Low Ebb|3|2025-06-09",
                "2|b.mkv|__root__|0|2025-06-01",
            ],
            "{backend:?}"
        );
        assert_warned_of(&warnings, &[10, 20, 22, 32, 40, 42]);
        // What was attached to them, the ones moved included.
        for (n, rows) in [(11, 1), (42, 2)] {
            assert!(
                logs_attached(&warnings.join("\n"), "subtitles", n, rows),
                "{n}: {warnings:?}"
            );
        }
    }
}

/// Whether `log` counts the rows of `table` deleted with file `n`.
fn logs_attached(log: &str, table: &str, n: usize, rows: usize) -> bool {
    log.lines().any(|line| {
        line.contains(&format!("table=\"{table}\" media_file=\"{}\"", id(n)))
            && line.ends_with(&format!(" rows={rows}"))
    })
}

/// That each of these test rows is named by a warning of its own.
fn assert_warned_of(warnings: &[String], rows: &[usize]) {
    for n in rows {
        let own = format!("id=\"{}\"", id(*n));
        let named = warnings.iter().filter(|line| line.contains(&own)).count();
        assert_eq!(named, 1, "{n}: {warnings:?}");
    }
    let ours = warnings.iter().filter(|line| line.contains("id=\"7e57"));
    assert_eq!(ours.count(), rows.len(), "{warnings:?}");
}

/// Elixir fails on a file with a library and no path in it, and deletes the
/// others without a word.
#[tokio::test]
async fn a_file_that_cannot_be_a_candidate_is_named() {
    for backend in backends() {
        let db = Before::step(CANDIDATES, NEWEST, backend).await;
        add_library(&db, 1, "/tide/", "movies").await;
        for (n, library, path, relative) in [
            // The path says where in the library it is.
            (10, Some(1), Some("/tide/Low Ebb/a.mkv"), None),
            (11, Some(1), Some("/tide/b.mkv"), None),
            (12, Some(1), None, Some("b.mkv")),
            // It does not.
            (13, Some(1), Some("/tidewater/c.mkv"), None),
            (14, Some(1), Some("/tide/"), None),
            (15, Some(1), None, None),
            (16, None, Some("/elsewhere/d.mkv"), None),
            (17, Some(1), None, Some("e.mkv")),
        ] {
            add_file(&db, n, None, library, relative).await;
            set_file(&db, n, &format!("path = {}", literal(path))).await;
        }
        let trashed = format!(
            "trashed_at = {TIME}, metadata = {}",
            quoted(r#"{"trashed_path": "/tide/.trash/17/e.mkv"}"#)
        );
        set_file(&db, 17, &trashed).await;

        let warnings = warnings(&db).await;

        assert_eq!(
            candidates(&db).await,
            [
                "1|Low Ebb/a.mkv|low ebb|0|2025-06-01",
                "1|b.mkv|__root__|0|2025-06-01",
            ],
            "{backend:?}"
        );
        assert_warned_of(&warnings, &[12, 13, 14, 15, 16, 17]);
        let warnings = warnings.join("\n");
        for path in [
            "/tidewater/c.mkv",
            "/elsewhere/d.mkv",
            "/tide/.trash/17/e.mkv",
        ] {
            assert!(warnings.contains(path), "{path}: {warnings}");
        }
    }
}

/// Adds the `n`th row, attached to `file`, whose unique key is `key`.
async fn add_dependent(db: &Before, table: &str, n: usize, file: usize, key: &str) {
    let (columns, values) = match table {
        "subtitles" => (
            "language, provider, format, file_path, subtitle_hash",
            format!("'en', 'invented', 'srt', '/tide/{n}.srt', '{key}'"),
        ),
        "subtitle_track_settings" => ("track_ref", quoted(key)),
        "transcode_jobs" => {
            let (resolution, kind) = key.split_once(' ').unwrap();
            (
                "status, resolution, type",
                format!("'ready', '{resolution}', '{kind}'"),
            )
        }
        "media_segments" => (
            "start_ms, end_ms, source, confidence, type",
            format!("1, 2, 'fingerprint', 0.5, '{key}'"),
        ),
        "media_hashes" => {
            db.execute(&format!(
                "INSERT INTO media_hashes (media_file_id, opensubtitles_hash, file_size, \
                 calculated_at) VALUES ('{}', '{key}', 1, {TIME})",
                id(file)
            ))
            .await;
            return;
        }
        other => panic!("{other}"),
    };
    db.execute(&format!(
        "INSERT INTO {table} (id, media_file_id, inserted_at, updated_at, {columns}) \
         VALUES ('{}', '{}', {TIME}, {TIME}, {values})",
        id(n),
        id(file)
    ))
    .await;
}

/// The rows of `table` attached to `file`, as numbers.
async fn attached(db: &Before, table: &str, file: usize) -> BTreeSet<usize> {
    let sql = format!(
        "SELECT CAST(id AS TEXT) FROM {table} WHERE media_file_id = '{}'",
        id(file)
    );
    let ids: Vec<String> = db.column(&sql).await;
    ids.iter().map(|id| id[24..].parse().unwrap()).collect()
}

const DEPENDENTS: [(&str, [&str; 3]); 4] = [
    ("subtitles", ["a", "b", "c"]),
    ("subtitle_track_settings", ["a", "b", "c"]),
    (
        "transcode_jobs",
        ["1080p download", "720p download", "1080p stream"],
    ),
    ("media_segments", ["intro", "credits", "recap"]),
];

/// Elixir fails on PostgreSQL as soon as there is one duplicate.
#[tokio::test]
async fn duplicates_fold_into_the_one_with_most_attached() {
    for (release, backend) in shapes(NEWEST) {
        let db = Before::step(DUPLICATES, release, backend).await;
        add_library(&db, 1, "/tide", "movies").await;
        add_item(&db, 2, "movie").await;
        let parent = Some(("media_item_id", 2));
        // 10 is the oldest, 12 has the most.
        for n in [10, 11, 12, 13] {
            let relative = if n == 13 { "other.mkv" } else { "a.mkv" };
            add_file(&db, n, parent, Some(1), Some(relative)).await;
        }
        set_file(&db, 12, "inserted_at = '2025-06-09T12:00:00Z'").await;
        for (at, (table, keys)) in DEPENDENTS.iter().enumerate() {
            let n = 100 * (at + 1);
            // The winner has the first two keys, the loser the last two.
            add_dependent(&db, table, n, 12, keys[0]).await;
            add_dependent(&db, table, n + 1, 12, keys[1]).await;
            if at > 0 {
                add_dependent(&db, table, n + 2, 10, keys[1]).await;
            }
            add_dependent(&db, table, n + 3, 10, keys[2]).await;
        }
        add_dependent(&db, "media_hashes", 0, 11, "from-11").await;
        // To a loser, from outside, from the winner, and from the other loser.
        for (n, superseded) in [(13, 10), (12, 10), (11, 10)] {
            let set = format!("supersedes_media_file_id = '{}'", id(superseded));
            set_file(&db, n, &set).await;
        }

        let log = db.run_logged().await;

        let files = numbers(&db, "media_files", "id").await;
        assert_eq!(files, BTreeSet::from([12, 13]), "{release} on {backend:?}");
        for (at, (table, _)) in DEPENDENTS.iter().enumerate() {
            let n = 100 * (at + 1);
            let kept = BTreeSet::from([n, n + 1, n + 3]);
            assert_eq!(attached(&db, table, 12).await, kept, "{backend:?}: {table}");
            assert_eq!(
                numbers(&db, table, "id").await,
                kept,
                "{backend:?}: {table}"
            );
        }
        let hash = format!(
            "SELECT opensubtitles_hash FROM media_hashes WHERE media_file_id = '{}'",
            id(12)
        );
        assert_eq!(db.column::<String>(&hash).await, ["from-11"]);
        let supersedes = |n| text(&db, "media_files", "supersedes_media_file_id", n);
        assert_eq!(supersedes(13).await, Some(id(12)), "{backend:?}");
        assert_eq!(supersedes(12).await, None, "{backend:?}");
        for loser in [10, 11] {
            assert!(log.contains(&format!("id=\"{}\"", id(loser))), "{log}");
        }
        for (at, (table, _)) in DEPENDENTS.iter().enumerate() {
            assert_eq!(logs_attached(&log, table, 10, 1), at > 0, "{table}: {log}");
        }
        // The index.
        assert!(!db.accepts(&copy_of(12, 50, "relative_path")).await);
        set_file(&db, 12, &format!("trashed_at = {TIME}")).await;
        assert!(db.accepts(&copy_of(12, 50, "relative_path")).await);
    }
}

/// A subtitle's timing correction is saved under its id, and of two files' same
/// subtitle one is deleted.
#[tokio::test]
async fn a_timing_correction_follows_its_subtitle() {
    for (release, backend) in shapes(NEWEST) {
        let db = Before::step(DUPLICATES, release, backend).await;
        add_library(&db, 1, "/tide", "movies").await;
        add_item(&db, 2, "movie").await;
        for n in [10, 12] {
            add_file(&db, n, Some(("media_item_id", 2)), Some(1), Some("a.mkv")).await;
        }
        for (n, hash) in [(120, "a"), (121, "b"), (122, "c"), (123, "only here")] {
            add_dependent(&db, "subtitles", n, 12, hash).await;
        }
        for (n, hash) in [(100, "a"), (101, "b"), (102, "c"), (103, "only there")] {
            add_dependent(&db, "subtitles", n, 10, hash).await;
        }
        // So that 12 has the most attached and is kept.
        for n in 130..140 {
            add_dependent(&db, "subtitles", n, 12, &format!("more {n}")).await;
        }
        // The kept file has its own for `b`, and the other one has one for `c`
        // under both ids. An embedded track goes by its number.
        let settings = [
            (201, 10, id(100)),
            (202, 10, id(101)),
            (203, 12, id(121)),
            (204, 10, id(102)),
            (205, 10, id(122)),
            (206, 10, id(103)),
            (207, 10, "3".to_owned()),
            (208, 12, "4".to_owned()),
        ];
        for (n, file, track) in &settings {
            add_dependent(&db, "subtitle_track_settings", *n, *file, track).await;
        }

        db.run().await;

        let kept = numbers(&db, "media_files", "id").await;
        assert_eq!(kept, BTreeSet::from([12]), "{release} on {backend:?}");
        let mut tracks = BTreeMap::new();
        for n in attached(&db, "subtitle_track_settings", 12).await {
            let track = text(&db, "subtitle_track_settings", "track_ref", n).await;
            tracks.insert(n, track.unwrap());
        }
        let expected = [
            (201, id(120)),
            (203, id(121)),
            (204, id(102)),
            (205, id(122)),
            (206, id(103)),
            (207, "3".to_owned()),
            (208, "4".to_owned()),
        ];
        assert_eq!(tracks, BTreeMap::from(expected), "{release} on {backend:?}");
    }
}

/// An `INSERT` of file `n` again as file `new`, not trashed.
fn copy_of(n: usize, new: usize, relative: &str) -> String {
    format!(
        "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
         inserted_at, updated_at) SELECT '{}', media_item_id, library_path_id, {relative}, \
         inserted_at, updated_at FROM media_files WHERE id = '{}'",
        id(new),
        id(n)
    )
}

#[tokio::test]
async fn which_files_are_duplicates() {
    // Library roots, then for each file its library, relative path and
    // whether it is trashed; then the files that stay.
    let libraries = ["/tide", "/tide/shows/", "/ebb/../tide", "shore", "./shore"];
    let files: [(usize, Option<&str>, bool); 16] = [
        // One path three ways, across libraries.
        (0, Some("shows/a.mkv"), false),
        (1, Some("a.mkv"), false),
        (2, Some("shows/./x/../a.mkv"), false),
        // Trashed.
        (0, Some("b.mkv"), true),
        (0, Some("b.mkv"), false),
        // Relative roots: the text counts.
        (3, Some("c.mkv"), false),
        (3, Some("c.mkv"), false),
        (3, Some("./c.mkv"), false),
        (4, Some("c.mkv"), false),
        // Case and spaces count.
        (0, Some("d.mkv"), false),
        (0, Some("D.mkv"), false),
        (0, Some("d.mkv "), false),
        // No path.
        (0, None, false),
        (0, None, false),
        // A leading separator does not.
        (0, Some("/e.mkv"), false),
        (0, Some("e.mkv"), false),
    ];
    let kept = BTreeSet::from([0, 3, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14]);
    for backend in backends() {
        let db = Before::step(DUPLICATES, NEWEST, backend).await;
        add_item(&db, 200, "movie").await;
        for (n, path) in libraries.iter().enumerate() {
            add_library(&db, 100 + n, path, "movies").await;
        }
        for (n, (library, relative, trashed)) in files.iter().enumerate() {
            let parent = Some(("media_item_id", 200));
            add_file(&db, n, parent, Some(100 + library), *relative).await;
            if *trashed {
                set_file(&db, n, &format!("trashed_at = {TIME}")).await;
            }
        }
        db.run().await;
        assert_eq!(numbers(&db, "media_files", "id").await, kept, "{backend:?}");
    }
}

/// The file stays, and what it was linked to loses it: worth a warning.
#[tokio::test]
async fn a_duplicate_of_something_else_is_warned_about() {
    for backend in backends() {
        let db = Before::step(DUPLICATES, NEWEST, backend).await;
        add_library(&db, 1, "/tide", "series").await;
        add_item(&db, 2, "tv_show").await;
        for n in [3, 4] {
            add_episode(&db, n, 2).await;
        }
        for (n, episode, path) in [(10, 3, "a"), (11, 4, "a"), (12, 3, "b"), (13, 3, "b")] {
            add_file(&db, n, Some(("episode_id", episode)), Some(1), Some(path)).await;
        }
        assert_warned_of(&warnings(&db).await, &[11]);
        let files = numbers(&db, "media_files", "id").await;
        assert_eq!(files, BTreeSet::from([10, 12]), "{backend:?}");
    }
}

/// A SQLite text need not be UTF-8. Two such names must not look the same.
#[tokio::test]
async fn names_that_are_not_utf_8() {
    for step in [ARCHIVE, GROUPS, CANDIDATES, DUPLICATES, EPISODES] {
        let db = Before::step(step, NEWEST, Backend::Sqlite).await;
        add_library(&db, 1, "/tide", "series").await;
        add_item(&db, 2, "tv_show").await;
        add_episode(&db, 3, 2).await;
        for (n, name) in [(10, "X'6C6FFF'"), (11, "X'6C6FFE'"), (12, "X'6C6FFF'")] {
            let parent = (step > CANDIDATES).then_some(("episode_id", 3));
            // Two files at one path are only possible before the index.
            if n == 12 && step > DUPLICATES {
                continue;
            }
            add_file(&db, n, parent, Some(1), None).await;
            set_file(&db, n, &format!("relative_path = CAST({name} AS TEXT)")).await;
        }
        if step == ARCHIVE {
            let name = "UPDATE studios SET name = CAST(X'6C6FFF' AS TEXT)";
            db.execute(name).await;
        }
        db.run().await;
        let count = "SELECT CAST(count(DISTINCT CAST(relative_path AS BLOB)) AS TEXT) || ' ' || \
                     count(*) FROM";
        let (table, expected) = match step {
            CANDIDATES => ("import_candidates", "2 2"),
            DUPLICATES | EPISODES => ("media_files", "2 2"),
            _ => ("media_files", "2 3"),
        };
        let sql = format!("{count} {table} WHERE library_path_id = '{}'", id(1));
        assert_eq!(db.column::<String>(&sql).await, [expected], "{step}");
    }
}

#[tokio::test]
async fn multi_episode_files_are_linked_to_every_episode() {
    // The first episode, the file, whether it is trashed, and its links.
    let cases: [(usize, Option<&str>, bool, &[usize]); 10] = [
        (9, Some("Tide/Tide - S01E09E10.mkv"), false, &[9, 10]),
        (9, Some("Tide.S01E09-E11.1080p.mkv"), false, &[9, 10, 11]),
        // The season of the first episode counts, not the one in the name.
        (9, Some("Tide.S04E09E10.mkv"), false, &[9, 10]),
        // No episode 13. Without 12 there is nothing to add either.
        (11, Some("Tide.S01E11E12E13.mkv"), false, &[11, 12]),
        (12, Some("Tide.S01E12E13.mkv"), false, &[12]),
        (9, Some("Tide.S01E09.mkv"), false, &[9]),
        (9, Some("Tide.S01E09E10.sample.mkv"), true, &[9]),
        (9, None, false, &[9]),
        // Not the first of the file: only what the name says is added.
        (9, Some("Tide.S01E10E11.mkv"), false, &[9, 10, 11]),
        // The folder does not count.
        (9, Some("Tide.S01E09E10/Tide.S01E09.mkv"), false, &[9]),
    ];
    for (release, backend) in shapes(NEWEST) {
        let db = Before::step(EPISODES, release, backend).await;
        add_library(&db, 100, "/tide", "series").await;
        add_item(&db, 101, "tv_show").await;
        for n in 9..=12 {
            add_episode(&db, n, 101).await;
        }
        for (n, (episode, relative, trashed, _)) in cases.iter().enumerate() {
            let n = 200 + n;
            add_file(&db, n, Some(("episode_id", *episode)), Some(100), *relative).await;
            db.execute(&format!(
                "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, \
                 updated_at) VALUES ('{}', '{}', '{}', {TIME}, {TIME})",
                id(100 + n),
                id(n),
                id(*episode)
            ))
            .await;
            if *trashed {
                set_file(&db, n, &format!("trashed_at = {TIME}")).await;
            }
        }
        db.run().await;
        for (n, case) in cases.iter().enumerate() {
            let sql = format!(
                "SELECT CAST(episode_id AS TEXT) FROM media_file_episodes \
                 WHERE media_file_id = '{}' ORDER BY episode_id",
                id(200 + n)
            );
            let links: Vec<String> = db.column(&sql).await;
            let expected: Vec<String> = case.3.iter().copied().map(id).collect();
            assert_eq!(links, expected, "{release} on {backend:?}: {case:?}");
        }
        // As the server writes them.
        let odd = "SELECT CAST(count(*) AS TEXT) FROM media_file_episodes \
                   WHERE length(CAST(id AS TEXT)) <> 36 OR inserted_at IS NULL";
        assert_eq!(db.column::<String>(odd).await, ["0"], "{backend:?}");
    }
}

/// More files than one page, the last of them with two episodes.
#[tokio::test]
async fn every_page_of_files_is_read() {
    for backend in backends() {
        let db = Before::step(EPISODES, NEWEST, backend).await;
        add_library(&db, 1, "/tide", "series").await;
        add_item(&db, 2, "tv_show").await;
        for n in [3, 4] {
            add_episode(&db, n, 2).await;
        }
        let rows: Vec<String> = (1000..2100)
            .map(|n| {
                format!(
                    "('{}', '{}', '{}', '{n}.S01E03E04.mkv', {TIME}, {TIME})",
                    id(n),
                    id(3),
                    id(1)
                )
            })
            .collect();
        db.execute(&format!(
            "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, \
             inserted_at, updated_at) VALUES {}",
            rows.join(", ")
        ))
        .await;
        db.run().await;
        let sql = format!(
            "SELECT CAST(count(*) AS TEXT) FROM media_file_episodes WHERE episode_id = '{}'",
            id(4)
        );
        assert_eq!(db.column::<String>(&sql).await, ["1100"], "{backend:?}");
    }
}
