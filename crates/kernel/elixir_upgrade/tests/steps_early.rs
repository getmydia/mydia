//! The steps up to 11 August 2026, branch by branch.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use mydia_db::Backend;
use mydia_db::harness::backends;
use serde_json::{Value, json};

use crate::fixtures::columns;
use crate::step::{Before, TIME, id, quoted, text};

const AIR_DATES: i64 = 20_251_112_034_834;
const PROFILE_RULES: i64 = 20_251_124_184_927;
const LIBRARY_TYPES: i64 = 20_251_128_014_213;
const RELATIVE_PATHS: i64 = 20_251_129_041_018;
const EPISODE_LINKS: i64 = 20_260_322_000_000;
const METADATA_SOURCE: i64 = 20_260_604_120_100;
const PROFILES: i64 = 20_260_628_000_000;
const TRASHED_FILES: i64 = 20_260_731_120_000;
const EXCLUDED_SOURCES: i64 = 20_260_804_182_323;
const MEDIA_SERVER_URL: i64 = 20_260_811_105_000;
const DEFAULT_LIBRARIES: i64 = 20_260_811_173_217;

const NOT_JSON: &str = r#"{"cut": "#;
/// JSON that `serde_json` cannot read and Elixir can.
fn huge_number() -> String {
    format!(r#"{{"kept": 1{}}}"#, "0".repeat(400))
}

/// `text` as an SQL literal.
fn literal(text: Option<&str>) -> String {
    text.map_or_else(|| "NULL".to_owned(), quoted)
}

async fn parsed(db: &Before, table: &str, column: &str, n: usize) -> Option<Value> {
    let found = text(db, table, column, n).await?;
    Some(serde_json::from_str(&found).unwrap_or_else(|err| panic!("{found}: {err}")))
}

/// Runs the step and returns its warnings.
async fn warnings(db: &Before) -> Vec<String> {
    let log = db.run_logged().await;
    let warnings = log.lines().filter(|line| line.contains("WARN"));
    warnings.map(str::to_owned).collect()
}

/// That exactly the rows `left` were warned about.
fn assert_warned(warnings: &[String], left: &[usize], backend: Backend) {
    for n in left {
        let named = warnings.iter().any(|warning| warning.contains(&id(*n)));
        assert!(named, "{backend:?}: no warning for {n}: {warnings:?}");
    }
    for warning in warnings {
        let named = left.iter().any(|n| warning.contains(&id(*n)));
        assert!(named, "{backend:?}: {warning}");
    }
}

/// Runs a step that rebuilds a table, which must lose no row and no column.
async fn run_keeping_everything(db: &Before) {
    let (rows, known) = (db.rows().await, columns(db.db()).await);
    db.run().await;
    assert!(db.rows().await == rows, "the rebuild changed rows");
    assert_eq!(columns(db.db()).await, known);
}

async fn add_item(db: &Before, n: usize, kind: &str) {
    db.execute(&format!(
        "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
         VALUES ('{}', '{kind}', 'Harbor Bells {n}', {TIME}, {TIME})",
        id(n)
    ))
    .await;
}

async fn add_episode(db: &Before, n: usize, item: usize) {
    db.execute(&format!(
        "INSERT INTO episodes (id, media_item_id, season_number, episode_number, inserted_at, \
         updated_at) VALUES ('{}', '{}', 1, {n}, {TIME}, {TIME})",
        id(n),
        id(item)
    ))
    .await;
}

async fn add_library(db: &Before, n: usize, path: &str, kind: &str) {
    db.execute(&format!(
        "INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at) \
         VALUES ('{}', {}, '{kind}', true, {TIME}, {TIME})",
        id(n),
        quoted(path)
    ))
    .await;
}

/// The oldest shape of the tables, with inline constraints, and the newest one
/// that lacks `version`, whose newest release is `last`.
fn shapes(last: &'static str) -> Vec<(&'static str, Backend)> {
    let mut shapes = vec![("0.1.0", Backend::Sqlite)];
    shapes.extend(backends().into_iter().map(|backend| (last, backend)));
    shapes
}

#[tokio::test]
async fn air_dates_come_from_the_metadata() {
    let nested = r#"{"air_date": {"year": 2024}}"#;
    let huge = huge_number();
    let cases: [(Option<&str>, Option<&str>, Option<&str>); 10] = [
        (
            Some(r#"{"air_date": "2024-03-09"}"#),
            None,
            Some("2024-03-09"),
        ),
        (Some(r#"{"air_date": ""}"#), None, None),
        (Some(r#"{"air_date": null}"#), None, None),
        (Some(r#"{"name": "Low Tide"}"#), None, None),
        (Some("[]"), None, None),
        (None, None, None),
        // Set already.
        (
            Some(r#"{"air_date": "2024-03-09"}"#),
            Some("2020-01-02"),
            Some("2020-01-02"),
        ),
        (Some(NOT_JSON), None, None),
        (Some(nested), None, None),
        (Some(&huge), None, None),
    ];
    for backend in backends() {
        let db = match backend {
            Backend::Sqlite => Before::step(AIR_DATES, "0.4.2", backend).await,
            Backend::Postgres => Before::step_again(AIR_DATES, "0.6.0", backend).await,
        };
        add_item(&db, 100, "tv_show").await;
        for (n, (metadata, air_date, _)) in cases.iter().enumerate() {
            add_episode(&db, n, 100).await;
            db.execute(&format!(
                "UPDATE episodes SET metadata = {}, air_date = {} WHERE id = '{}'",
                literal(*metadata),
                literal(*air_date),
                id(n)
            ))
            .await;
        }
        let warnings = warnings(&db).await;
        assert_warned(&warnings, &[7, 8, 9], backend);
        for (n, case) in cases.iter().enumerate() {
            let found = text(&db, "episodes", "air_date", n).await;
            assert_eq!(found.as_deref(), case.2, "{backend:?}: {case:?}");
        }
    }
}

/// Elixir stores any text on SQLite. The server could then read no episode.
#[tokio::test]
async fn an_air_date_that_is_no_date() {
    for backend in backends() {
        let db = match backend {
            Backend::Sqlite => Before::step(AIR_DATES, "0.4.2", backend).await,
            Backend::Postgres => Before::step_again(AIR_DATES, "0.6.0", backend).await,
        };
        add_item(&db, 100, "tv_show").await;
        let dates = [
            (r#""soon""#, None),
            ("2024", None),
            (r#""0000-01-01""#, None),
            (r#""+12024-01-01""#, None),
            (r#""2024-02-30""#, None),
            (r#""2024-3-9""#, Some("2024-03-09")),
        ];
        for (n, (date, _)) in dates.iter().enumerate() {
            add_episode(&db, n, 100).await;
            let metadata = quoted(&format!(r#"{{"air_date": {date}}}"#));
            let sql = format!(
                "UPDATE episodes SET metadata = {metadata} WHERE id = '{}'",
                id(n)
            );
            db.execute(&sql).await;
        }
        let warnings = warnings(&db).await;
        assert_warned(&warnings, &[0, 1, 2, 3, 4], backend);
        for (n, (date, expected)) in dates.iter().enumerate() {
            let found = text(&db, "episodes", "air_date", n).await;
            assert_eq!(found.as_deref(), *expected, "{backend:?}: {date}");
        }
    }
}

/// Adds a profile with `values` for `columns`, SQL text.
async fn add_profile(db: &Before, n: usize, columns: &str, values: &str) {
    db.execute(&format!(
        "INSERT INTO quality_profiles (id, name, inserted_at, updated_at, {columns}) \
         VALUES ('{}', 'Invented {n}', {TIME}, {TIME}, {values})",
        id(n)
    ))
    .await;
}

/// A database just before the rules are converted.
async fn with_rules(backend: Backend) -> Before {
    match backend {
        Backend::Sqlite => Before::step(PROFILE_RULES, "0.5.3", backend).await,
        // No release with PostgreSQL had the column.
        Backend::Postgres => {
            let db = Before::step_again(PROFILE_RULES, "0.6.0", backend).await;
            db.execute("ALTER TABLE quality_profiles ADD COLUMN rules text")
                .await;
            db
        }
    }
}

#[tokio::test]
async fn rules_become_standards() {
    /// The rules and the standards and description they become.
    type Case = (Option<&'static str>, Value, Option<&'static str>);
    let cases: [Case; 13] = [
        (
            Some(
                r#"{"min_size_mb": 1001, "max_size_mb": 20480,
                    "preferred_sources": ["BluRay", "WEB-DL"], "description": "Quayside"}"#,
            ),
            json!({
                "movie_min_size_mb": 1001,
                "movie_max_size_mb": 20480,
                "episode_min_size_mb": 500,
                "episode_max_size_mb": 10240,
                "preferred_sources": ["BluRay", "WEB-DL"],
            }),
            Some("Quayside"),
        ),
        (
            Some(r#"{"min_size_mb": -3}"#),
            json!({"movie_min_size_mb": -3, "episode_min_size_mb": -1}),
            None,
        ),
        (
            Some(r#"{"max_size_mb": 0, "min_size_mb": null}"#),
            json!({"movie_max_size_mb": 0, "episode_max_size_mb": 0}),
            None,
        ),
        // Not a number: copied, but not halved.
        (
            Some(r#"{"max_size_mb": "9000"}"#),
            json!({"movie_max_size_mb": "9000"}),
            None,
        ),
        (Some(r#"{"preferred_sources": []}"#), json!({}), None),
        (Some(r#"{"preferred_sources": "BluRay"}"#), json!({}), None),
        (
            Some(r#"{"unknown": 1, "description": false}"#),
            json!({}),
            None,
        ),
        (Some("{}"), json!({}), None),
        (Some("null"), json!({}), None),
        (None, json!({}), None),
        // Elixir raises on these. The columns stay as they were.
        (Some(NOT_JSON), Value::Null, None),
        (Some(r#"{"max_size_mb": 1.5}"#), Value::Null, None),
        (Some("[1]"), Value::Null, None),
    ];
    for backend in backends() {
        let db = with_rules(backend).await;
        for (n, (rules, ..)) in cases.iter().enumerate() {
            let values = format!("'[]', {}", literal(*rules));
            add_profile(&db, n, "qualities, rules", &values).await;
        }
        let warnings = warnings(&db).await;
        assert_warned(&warnings, &[10, 11, 12], backend);
        for (n, case) in cases.iter().enumerate() {
            let standards = parsed(&db, "quality_profiles", "quality_standards", n).await;
            assert_eq!(standards.unwrap_or_default(), case.1, "{backend:?}: {n}");
            let description = text(&db, "quality_profiles", "description", n).await;
            assert_eq!(description.as_deref(), case.2, "{backend:?}: {n}");
        }
    }
}

/// `{}` as text is not the empty map Elixir looks for.
#[tokio::test]
async fn standards_and_descriptions_that_are_set_stay() {
    for backend in backends() {
        let db = with_rules(backend).await;
        let columns = "qualities, rules, quality_standards, description";
        let rules = r#"'{"min_size_mb": 10, "description": "From the rules"}'"#;
        for (n, standards) in [r#"'{"kept": 1}'"#, "'{}'", "NULL"].iter().enumerate() {
            let values = format!("'[]', {rules}, {standards}, 'Mine'");
            add_profile(&db, n, columns, &values).await;
        }
        db.run().await;
        for (n, expected) in [
            json!({"kept": 1}),
            json!({}),
            json!({"movie_min_size_mb": 10, "episode_min_size_mb": 5}),
        ]
        .into_iter()
        .enumerate()
        {
            let standards = parsed(&db, "quality_profiles", "quality_standards", n).await;
            assert_eq!(standards, Some(expected), "{backend:?}");
            let description = text(&db, "quality_profiles", "description", n).await;
            assert_eq!(description.as_deref(), Some("Mine"), "{backend:?}");
        }
    }
}

/// Elixir raises on it only where it would store it.
#[tokio::test]
async fn an_unusable_description_matters_only_without_one() {
    for backend in backends() {
        let db = with_rules(backend).await;
        let rules = r#"'{"min_size_mb": 10, "description": {"en": "Quayside"}}'"#;
        for (n, description) in ["'Mine'", "NULL"].iter().enumerate() {
            let values = format!("'[]', {rules}, {description}");
            add_profile(&db, n, "qualities, rules, description", &values).await;
        }
        assert_warned(&warnings(&db).await, &[1], backend);
        let converted = json!({"movie_min_size_mb": 10, "episode_min_size_mb": 5});
        for (n, expected) in [Some(converted), None].into_iter().enumerate() {
            let standards = parsed(&db, "quality_profiles", "quality_standards", n).await;
            assert_eq!(standards, expected, "{backend:?}: {n}");
        }
    }
}

#[tokio::test]
async fn new_library_types_are_accepted_and_files_stay() {
    for (release, backend) in shapes("0.6.0") {
        let db = Before::step(LIBRARY_TYPES, release, backend).await;
        add_item(&db, 1, "movie").await;
        add_library(&db, 2, "/tide/movies", "movies").await;
        db.execute(&format!(
            "INSERT INTO media_files (id, media_item_id, path, library_path_id, inserted_at, \
             updated_at) VALUES ('{}', '{}', '/tide/movies/a.mkv', '{}', {TIME}, {TIME})",
            id(3),
            id(1),
            id(2)
        ))
        .await;

        run_keeping_everything(&db).await;

        for (n, kind) in ["music", "books", "adult"].iter().enumerate() {
            add_library(&db, 10 + n, &format!("/tide/{kind}"), kind).await;
        }
        let other = "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) VALUES \
             ('7e57ffff-0000-4000-8000-000000000000', '/tide/tapes', 'tapes', \
             '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z')";
        assert!(!db.accepts(other).await, "{release} on {backend:?}");
    }
}

#[tokio::test]
async fn files_get_the_path_inside_their_library() {
    // Path, library and relative path before, and after.
    type Place = (Option<usize>, Option<&'static str>);
    let cases: [(&str, Place, Place); 9] = [
        (
            "/tide/movies/Low Tide/low.mkv",
            (None, None),
            (Some(100), Some("Low Tide/low.mkv")),
        ),
        // The longest library that matches, whichever was added first.
        (
            "/tide/movies/archive/old.mkv",
            (None, None),
            (Some(101), Some("old.mkv")),
        ),
        // Compared as text: this library does not hold the file.
        (
            "/tide/movies-4k/bell.mkv",
            (None, None),
            (Some(100), Some("-4k/bell.mkv")),
        ),
        (
            "/tide/shows///bell.mkv",
            (None, None),
            (Some(102), Some("bell.mkv")),
        ),
        ("/tide/movies", (None, None), (Some(100), Some(""))),
        ("/Tide/movies/a.mkv", (None, None), (None, None)),
        // Only what is missing is written, but the library is always chosen anew.
        (
            "/tide/movies/kept.mkv",
            (None, Some("mine.mkv")),
            (Some(100), Some("mine.mkv")),
        ),
        (
            "/tide/movies/moved.mkv",
            (Some(102), None),
            (Some(100), Some("moved.mkv")),
        ),
        (
            "/tide/movies/done.mkv",
            (Some(102), Some("done")),
            (Some(102), Some("done")),
        ),
    ];
    for (release, backend) in shapes("0.6.0") {
        let db = Before::step(RELATIVE_PATHS, release, backend).await;
        add_item(&db, 200, "movie").await;
        add_library(&db, 100, "/tide/movies", "movies").await;
        add_library(&db, 101, "/tide/movies/archive/", "movies").await;
        add_library(&db, 102, "/tide/shows", "series").await;
        for (n, (path, (library, relative), _)) in cases.iter().enumerate() {
            db.execute(&format!(
                "INSERT INTO media_files (id, media_item_id, path, library_path_id, \
                 relative_path, inserted_at, updated_at) \
                 VALUES ('{}', '{}', {}, {}, {}, {TIME}, {TIME})",
                id(n),
                id(200),
                quoted(path),
                literal(library.map(id).as_deref()),
                literal(*relative),
            ))
            .await;
        }
        let log = db.run_logged().await;
        let outside =
            "SELECT CAST(count(*) AS TEXT) FROM media_files WHERE library_path_id IS NULL";
        let outside: Vec<String> = db.column(outside).await;
        assert!(log.contains(&format!("files={}", outside[0])), "{log}");
        for (n, case) in cases.iter().enumerate() {
            let library = text(&db, "media_files", "library_path_id", n).await;
            let relative = text(&db, "media_files", "relative_path", n).await;
            let (expected, expected_relative) = &case.2;
            assert_eq!(library, expected.map(id), "{backend:?}: {case:?}");
            assert_eq!(
                relative.as_deref(),
                *expected_relative,
                "{backend:?}: {case:?}"
            );
        }
    }
}

#[tokio::test]
async fn deleting_an_episode_keeps_what_belonged_to_it() {
    for (release, backend) in shapes("0.9.0") {
        let db = Before::step(EPISODE_LINKS, release, backend).await;
        add_item(&db, 1, "tv_show").await;
        add_episode(&db, 2, 1).await;
        let user = id(3);
        db.execute(&format!(
            "INSERT INTO users (id, username, role, inserted_at, updated_at) \
             VALUES ('{user}', 'invented', 'user', {TIME}, {TIME})"
        ))
        .await;
        let episode = id(2);
        for (table, columns, values) in [
            ("media_files", "path", "'/tide/bell.mkv'".to_owned()),
            ("downloads", "title", "'Harbor Bells S01E02'".to_owned()),
            (
                "playback_progress",
                "position_seconds, duration_seconds, completion_percentage, last_watched_at, \
                 user_id",
                format!("100, 1000, 12.5, {TIME}, '{user}'"),
            ),
        ] {
            db.execute(&format!(
                "INSERT INTO {table} (id, episode_id, inserted_at, updated_at, {columns}) \
                 VALUES ('{}', '{episode}', {TIME}, {TIME}, {values})",
                id(4)
            ))
            .await;
        }

        run_keeping_everything(&db).await;

        db.execute(&format!("DELETE FROM episodes WHERE id = '{episode}'"))
            .await;
        for table in ["media_files", "downloads", "playback_progress"] {
            let link = text(&db, table, "episode_id", 4).await;
            assert_eq!(link, None, "{release} on {backend:?}: {table}");
        }
    }
}

#[tokio::test]
async fn shows_get_the_source_of_their_metadata() {
    /// Type, TVDB id, TMDB id, metadata, source.
    type Case = (
        &'static str,
        Option<i32>,
        Option<i32>,
        Option<&'static str>,
        Option<&'static str>,
    );
    let cases: [Case; 15] = [
        (
            "tv_show",
            Some(1),
            Some(2),
            Some(r#"{"provider_id": "1"}"#),
            Some("tvdb"),
        ),
        (
            "tv_show",
            Some(3),
            Some(4),
            Some(r#"{"provider_id": "4"}"#),
            Some("tmdb"),
        ),
        (
            "tv_show",
            Some(5),
            Some(6),
            Some(r#"{"provider_id": 6}"#),
            Some("tmdb"),
        ),
        // Both: TVDB is looked at first.
        (
            "tv_show",
            Some(7),
            Some(7),
            Some(r#"{"provider_id": "7"}"#),
            Some("tvdb"),
        ),
        // Neither, absent or unreadable: by the ids there are.
        (
            "tv_show",
            Some(8),
            Some(9),
            Some(r#"{"provider_id": "10"}"#),
            Some("tvdb"),
        ),
        (
            "tv_show",
            Some(11),
            Some(12),
            Some(r#"{"provider_id": null}"#),
            Some("tvdb"),
        ),
        ("tv_show", Some(13), Some(14), Some("{}"), Some("tvdb")),
        ("tv_show", Some(15), Some(16), Some(NOT_JSON), Some("tvdb")),
        ("tv_show", Some(17), Some(18), Some("[]"), Some("tvdb")),
        ("tv_show", Some(19), Some(20), None, Some("tvdb")),
        ("tv_show", None, Some(21), None, Some("tmdb")),
        (
            "tv_show",
            None,
            Some(22),
            Some(r#"{"provider_id": "9"}"#),
            Some("tmdb"),
        ),
        ("tv_show", Some(23), None, Some(""), Some("tvdb")),
        (
            "tv_show",
            None,
            None,
            Some(r#"{"provider_id": "24"}"#),
            None,
        ),
        (
            "movie",
            None,
            Some(25),
            Some(r#"{"provider_id": "25"}"#),
            None,
        ),
    ];
    let number = |id: Option<i32>| id.map_or_else(|| "NULL".to_owned(), |id| id.to_string());
    for backend in backends() {
        let db = Before::step(METADATA_SOURCE, "0.11.0", backend).await;
        for (n, (kind, tvdb_id, tmdb_id, metadata, _)) in cases.iter().enumerate() {
            add_item(&db, n, kind).await;
            db.execute(&format!(
                "UPDATE media_items SET tvdb_id = {}, tmdb_id = {}, metadata = {} WHERE id = '{}'",
                number(*tvdb_id),
                number(*tmdb_id),
                literal(*metadata),
                id(n)
            ))
            .await;
        }
        db.run().await;
        for (n, case) in cases.iter().enumerate() {
            let source = text(&db, "media_items", "metadata_source", n).await;
            assert_eq!(source.as_deref(), case.4, "{backend:?}: {case:?}");
        }
    }
}

const ALL: [&str; 6] = ["360p", "480p", "576p", "720p", "1080p", "2160p"];

/// What `QualityProfileBackfill` is tested with, and what its caller decodes.
#[tokio::test]
async fn profiles_prefer_the_resolutions_they_allowed() {
    let resolutions = |list: &[&str], min: &str, max: &str| json!({"preferred_resolutions": list, "min_resolution": min, "max_resolution": max});
    let kept = json!({"preferred_resolutions": ["1080p"], "min_resolution": "1080p"});
    let cases = [
        (
            r#"["1080p", "720p", "2160p"]"#,
            Some("{}"),
            resolutions(&["1080p", "720p", "2160p"], "720p", "2160p"),
        ),
        (r#"["720p", "2160p"]"#, Some(&*kept.to_string()), kept),
        (
            r#"["1080p"]"#,
            None,
            resolutions(&["1080p"], "1080p", "1080p"),
        ),
        (
            r#"["weird", "1080p"]"#,
            Some("{}"),
            resolutions(&["weird", "1080p"], "1080p", "1080p"),
        ),
        (
            r#"["weird"]"#,
            Some("{}"),
            json!({"preferred_resolutions": ["weird"]}),
        ),
        ("[]", Some("{}"), resolutions(&ALL, "360p", "2160p")),
        ("", Some(""), resolutions(&ALL, "360p", "2160p")),
        (NOT_JSON, Some("{}"), resolutions(&ALL, "360p", "2160p")),
        (
            r#"{"720p": 1}"#,
            Some("{}"),
            resolutions(&ALL, "360p", "2160p"),
        ),
        // An empty or odd list is replaced. A bound that is there stays, even null.
        (
            r#"["720p"]"#,
            Some(
                r#"{"preferred_resolutions": [], "min_resolution": null,
                    "max_resolution": "4320p", "movie_max_size_mb": 9}"#,
            ),
            json!({"preferred_resolutions": ["720p"], "min_resolution": null,
                "max_resolution": "4320p", "movie_max_size_mb": 9}),
        ),
        (
            r#"["720p"]"#,
            Some(r#"{"preferred_resolutions": "1080p"}"#),
            resolutions(&["720p"], "720p", "720p"),
        ),
        // Standards that are no object are lost, as in Elixir.
        (
            r#"["720p"]"#,
            Some(NOT_JSON),
            resolutions(&["720p"], "720p", "720p"),
        ),
        (
            r#"["720p"]"#,
            Some("[1]"),
            resolutions(&["720p"], "720p", "720p"),
        ),
    ];
    for backend in backends() {
        let db = Before::step(PROFILES, "0.12.0", backend).await;
        for (n, (qualities, standards, _)) in cases.iter().enumerate() {
            let values = format!("{}, {}", quoted(qualities), literal(*standards));
            add_profile(&db, n, "qualities, quality_standards", &values).await;
        }
        db.run().await;
        for (n, case) in cases.iter().enumerate() {
            let standards = parsed(&db, "quality_profiles", "quality_standards", n).await;
            assert_eq!(standards.as_ref(), Some(&case.2), "{backend:?}: {case:?}");
        }
    }
}

#[tokio::test]
async fn profiles_in_use_lose_only_the_dead_columns() {
    for (release, backend) in shapes("0.12.0") {
        let db = Before::step(PROFILES, release, backend).await;
        add_profile(&db, 1, "qualities", "'[]'").await;
        add_item(&db, 2, "movie").await;
        add_library(&db, 3, "/tide/movies", "movies").await;
        let profile = id(1);
        db.execute(&format!(
            "INSERT INTO media_files (id, media_item_id, path, inserted_at, updated_at) \
             VALUES ('{}', '{}', '/tide/movies/a.mkv', {TIME}, {TIME})",
            id(4),
            id(2)
        ))
        .await;
        let users = [("media_items", 2), ("library_paths", 3), ("media_files", 4)];
        for (table, n) in users {
            db.execute(&format!(
                "UPDATE {table} SET quality_profile_id = '{profile}' WHERE id = '{}'",
                id(n)
            ))
            .await;
        }
        let before = columns(db.db()).await;

        db.run().await;

        let after = columns(db.db()).await;
        let dropped: Vec<_> = before.difference(&after).map(String::as_str).collect();
        assert_eq!(
            dropped,
            [
                "quality_profiles.customizations",
                "quality_profiles.metadata_preferences",
                "quality_profiles.qualities"
            ],
            "{release} on {backend:?}"
        );
        for (table, n) in users {
            let used = text(&db, table, "quality_profile_id", n).await;
            assert_eq!(used.as_ref(), Some(&profile), "{release} on {backend:?}");
        }
    }
}

#[tokio::test]
async fn every_trashed_file_counts_as_missing() {
    let marked = json!({"trashed_missing": true});
    let moved = json!({"trashed_path": "/bin/a.mkv", "kept": 1});
    let cases = [
        (
            Some(r#"{"kept": {"deep": [1]}, "trashed_missing": false}"#),
            json!({"kept": {"deep": [1]}, "trashed_missing": true}),
        ),
        (None, marked.clone()),
        (Some(""), marked.clone()),
        (Some(NOT_JSON), marked.clone()),
        (Some("[1]"), marked.clone()),
        // Moved to the trash: not missing.
        (Some(r#"{"trashed_path": "/bin/a.mkv", "kept": 1}"#), moved),
        // No path to find it at.
        (
            Some(r#"{"trashed_path": null}"#),
            json!({"trashed_path": null, "trashed_missing": true}),
        ),
        (
            Some(r#"{"trashed_path": ""}"#),
            json!({"trashed_path": "", "trashed_missing": true}),
        ),
    ];
    for backend in backends() {
        let db = Before::step(TRASHED_FILES, "0.12.0", backend).await;
        // One of the seeded rows gets a warning of its own.
        db.execute("UPDATE media_files SET metadata = NULL").await;
        add_item(&db, 100, "movie").await;
        let add_file = async |n: usize, metadata: Option<&str>, trashed_at: &str| {
            db.execute(&format!(
                "INSERT INTO media_files (id, media_item_id, path, metadata, trashed_at, \
                 inserted_at, updated_at) \
                 VALUES ('{}', '{}', '/tide/{n}.mkv', {}, {trashed_at}, {TIME}, {TIME})",
                id(n),
                id(100),
                literal(metadata)
            ))
            .await;
        };
        for (n, (metadata, _)) in cases.iter().enumerate() {
            add_file(n, *metadata, TIME).await;
        }
        add_file(50, None, "NULL").await;
        add_file(51, Some(r#"{ "kept": 1 }"#), "NULL").await;
        let warnings = warnings(&db).await;

        // What was replaced.
        assert_warned(&warnings, &[3, 4], backend);
        for (n, case) in cases.iter().enumerate() {
            let metadata = parsed(&db, "media_files", "metadata", n).await;
            assert_eq!(metadata.as_ref(), Some(&case.1), "{backend:?}: {case:?}");
        }
        for (n, kept) in [(50, None), (51, Some(r#"{ "kept": 1 }"#))] {
            let metadata = text(&db, "media_files", "metadata", n).await;
            assert_eq!(metadata.as_deref(), kept, "{backend:?}: {n}");
        }
    }
}

/// Without a marker it can read, the server deletes the file in the library.
/// `parsed` reads the metadata as the server does.
#[tokio::test]
async fn trashed_files_with_unreadable_metadata_are_marked_too() {
    let nested = |depth: usize| format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
    let marked = json!({"trashed_missing": true});
    let kept = json!({"kept": 1, "trashed_missing": true});
    let cases = [
        (huge_number(), marked.clone()),
        (
            format!(r#"{{"kept": 1, "bad": 1{}}}"#, "0".repeat(400)),
            kept.clone(),
        ),
        (
            format!(r#"{{"kept": 1, "bad": {}}}"#, nested(200)),
            kept.clone(),
        ),
        // Too deep only inside the object.
        (
            format!(r#"{{"kept": 1, "bad": {}}}"#, nested(127)),
            kept.clone(),
        ),
        (r#"{"kept": 1, "bad": "\ud800"}"#.to_owned(), kept.clone()),
        (r#"{"kept": 1, "\ud800": 2}"#.to_owned(), marked.clone()),
        (
            r#"{"trashed_path": "/bin/a.mkv", "bad": "\ud800"}"#.to_owned(),
            json!({"trashed_path": "/bin/a.mkv"}),
        ),
        (r#"{"trashed_path": "\ud800", "kept": 1}"#.to_owned(), kept),
        (nested(200), marked.clone()),
        (r#""text""#.to_owned(), marked.clone()),
        ("7".to_owned(), marked.clone()),
    ];
    for backend in backends() {
        let db = Before::step(TRASHED_FILES, "0.12.0", backend).await;
        // One of the seeded rows gets a warning of its own.
        db.execute("UPDATE media_files SET metadata = NULL").await;
        add_item(&db, 100, "movie").await;
        let mut metadata: Vec<String> = cases.iter().map(|case| quoted(&case.0)).collect();
        // Text that is not UTF-8, which PostgreSQL refuses to hold.
        if backend == Backend::Sqlite {
            metadata.push("CAST(x'7b2261223a22ff227d' AS TEXT)".to_owned());
        }
        for (n, metadata) in metadata.iter().enumerate() {
            db.execute(&format!(
                "INSERT INTO media_files (id, media_item_id, path, metadata, trashed_at, \
                 inserted_at, updated_at) \
                 VALUES ('{}', '{}', '/tide/{n}.mkv', {metadata}, {TIME}, {TIME}, {TIME})",
                id(n),
                id(100)
            ))
            .await;
        }

        let warnings = warnings(&db).await;

        let all: Vec<usize> = (0..metadata.len()).collect();
        assert_warned(&warnings, &all, backend);
        for n in all {
            let found = parsed(&db, "media_files", "metadata", n).await;
            let expected = cases.get(n).map_or(&marked, |case| &case.1);
            assert_eq!(found.as_ref(), Some(expected), "{backend:?}: {n}");
        }
    }
}

#[tokio::test]
async fn profiles_exclude_camera_recordings() {
    let cam = json!(["CAM", "Telesync", "Telecine", "Screener", "Workprint"]);
    let only = json!({"excluded_sources": cam});
    let cases = [
        (
            Some(r#"{"movie_max_size_mb": 9}"#),
            json!({"movie_max_size_mb": 9, "excluded_sources": cam}),
        ),
        (Some("{}"), only.clone()),
        (None, only.clone()),
        (Some(""), only.clone()),
        (Some(NOT_JSON), only.clone()),
        (Some("[1]"), only),
        (
            Some(r#"{"excluded_sources": ["CAM"]}"#),
            json!({"excluded_sources": ["CAM"]}),
        ),
        (
            Some(r#"{"excluded_sources": []}"#),
            json!({"excluded_sources": []}),
        ),
        (
            Some(r#"{"excluded_sources": null}"#),
            json!({"excluded_sources": null}),
        ),
    ];
    for backend in backends() {
        let db = Before::step(EXCLUDED_SOURCES, "0.12.0", backend).await;
        for (n, (standards, _)) in cases.iter().enumerate() {
            add_profile(&db, n, "quality_standards", &literal(*standards)).await;
        }
        db.run().await;
        for (n, case) in cases.iter().enumerate() {
            let standards = parsed(&db, "quality_profiles", "quality_standards", n).await;
            assert_eq!(standards.as_ref(), Some(&case.1), "{backend:?}: {case:?}");
        }
    }
}

#[tokio::test]
async fn a_media_server_needs_no_url() {
    for (release, backend) in shapes("0.13.1") {
        let db = Before::step(MEDIA_SERVER_URL, release, backend).await;
        let add = |n: usize, url: &str| {
            format!(
                "INSERT INTO media_server_configs (id, name, type, url, token, inserted_at, \
                 updated_at) VALUES ('{}', 'Invented {n}', 'plex', {url}, 'blanked', {TIME}, \
                 {TIME})",
                id(n)
            )
        };
        db.execute(&add(1, "'http://plex.example.test'")).await;
        assert!(!db.accepts(&add(2, "NULL")).await);

        run_keeping_everything(&db).await;

        assert!(db.accepts(&add(2, "NULL")).await, "{release}: {backend:?}");
        let again = add(3, "NULL").replace("Invented 3", "Invented 1");
        assert!(!db.accepts(&again).await, "the name must stay unique");
    }
}

/// `(type, monitored, disabled, day, flagged for movies already)` for each
/// library, and which end as the default for movies and for series.
type Libraries = (
    &'static [(&'static str, &'static str, bool, u32, bool)],
    Option<usize>,
    Option<usize>,
);

#[tokio::test]
async fn the_oldest_monitored_library_of_a_kind_is_its_default() {
    let cases: [Libraries; 7] = [
        (
            &[
                ("movies", "true", false, 3, false),
                ("movies", "true", false, 2, false),
                ("series", "true", false, 4, false),
                ("music", "true", false, 1, false),
            ],
            Some(1),
            Some(2),
        ),
        // One for both kinds.
        (
            &[
                ("movies", "true", false, 3, false),
                ("mixed", "true", false, 2, false),
                ("series", "true", false, 2, false),
            ],
            Some(1),
            Some(1),
        ),
        // The same age: by id.
        (
            &[
                ("mixed", "true", false, 2, false),
                ("mixed", "true", false, 2, false),
            ],
            Some(0),
            Some(0),
        ),
        // Not monitored or disabled, both older.
        (
            &[
                ("movies", "false", false, 1, false),
                ("movies", "NULL", false, 1, false),
                ("movies", "true", true, 1, false),
                ("movies", "true", false, 5, false),
            ],
            Some(3),
            None,
        ),
        (&[("series", "false", false, 1, false)], None, None),
        // Chosen already.
        (
            &[
                ("mixed", "true", false, 1, false),
                ("movies", "true", false, 2, true),
            ],
            Some(1),
            Some(0),
        ),
        (&[], None, None),
    ];
    for backend in backends() {
        let db = Before::step(DEFAULT_LIBRARIES, "0.13.1", backend).await;
        for case in &cases {
            db.execute("DELETE FROM library_paths").await;
            db.execute(&format!(
                "DELETE FROM schema_migrations WHERE version = {DEFAULT_LIBRARIES}"
            ))
            .await;
            for (n, (kind, monitored, disabled, day, flagged)) in case.0.iter().enumerate() {
                db.execute(&format!(
                    "INSERT INTO library_paths (id, path, type, monitored, disabled, \
                     default_for_movies, inserted_at, updated_at) VALUES ('{}', '/tide/{n}', \
                     '{kind}', {monitored}, {disabled}, {flagged}, '2025-06-0{day}T12:00:00Z', \
                     {TIME})",
                    id(n)
                ))
                .await;
            }
            db.run().await;
            for (column, expected) in [
                ("default_for_movies", case.1),
                ("default_for_series", case.2),
            ] {
                let sql = format!("SELECT CAST(id AS TEXT) FROM library_paths WHERE {column}");
                let flagged: Vec<String> = db.column(&sql).await;
                let expected: Vec<String> = expected.map(id).into_iter().collect();
                assert_eq!(flagged, expected, "{backend:?}: {column} of {case:?}");
            }
        }
    }
}

#[tokio::test]
async fn profiles_without_the_old_columns_are_untouched() {
    for backend in backends() {
        let db = Before::step(PROFILES, "0.12.0", backend).await;
        for column in ["qualities", "metadata_preferences", "customizations"] {
            db.execute(&format!(
                "ALTER TABLE quality_profiles DROP COLUMN {column}"
            ))
            .await;
        }
        run_keeping_everything(&db).await;
    }
}
