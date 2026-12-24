//! The comparison itself: what `dump` hides and what it must not.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::path::PathBuf;

use chrono::{TimeDelta, Utc};
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::{Backend, Db};
use mydia_elixir_upgrade::{Dirs, check};
use serde_json::{Value, json};

use crate::compare::{Difference, Exception, differences, problems};
use crate::support::dump::{KnownIds, dump};

const USER: &str = "5eed0000-0000-4000-8000-000000000001";
const SETTING: &str = "5eed0000-0000-4000-8000-000000000061";

/// Captured steps with nothing but captured steps after the first one missing.
const SQL_STEPS: [i64; 4] = [
    20_261_127_191_049, // smart space tables
    20_261_128_174_841, // renames settings
    20_261_204_202_431, // custom themes
    20_261_213_123_300, // calendar feed tokens
];

fn known() -> KnownIds {
    KnownIds::in_sql(&format!("'{USER}', '{SETTING}'"))
}

/// The baseline with a user and one setting, not adopted by the Rust server.
async fn baseline(backend: Backend, setting: (&str, &str)) -> TestDb {
    let db = TestDb::migrated(backend).await;
    let (key, category) = setting;
    let at = "'2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z'";
    execute_all(
        db.db(),
        &[
            "DROP TABLE mydia_migrations",
            &format!(
                "INSERT INTO users (id, username, role, inserted_at, updated_at) \
                 VALUES ('{USER}', 'harbormaster', 'admin', {at})"
            ),
            &format!(
                "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                 VALUES ('{SETTING}', '{key}', 'invented', '{category}', {at})"
            ),
        ],
    )
    .await;
    db
}

async fn upgraded_baseline(backend: Backend) -> TestDb {
    baseline(backend, ("vpn.provider", "vpn")).await
}

fn paths(found: &[Difference]) -> Vec<&str> {
    found.iter().map(|d| d.path.as_str()).collect()
}

#[tokio::test]
async fn an_upgrade_by_captured_steps_matches_the_baseline() {
    for backend in backends() {
        let expected = dump(upgraded_baseline(backend).await.db(), &known(), false).await;

        let old = baseline(backend, ("built_in_torrent.vpn_provider", "downloads")).await;
        let old = old.db();
        for table in [
            "smart_space_keeps",
            "smart_space_overrides",
            "custom_themes",
            "calendar_feed_tokens",
        ] {
            execute_all(old, &[&format!("DROP TABLE {table}")]).await;
        }
        for version in SQL_STEPS {
            let sql = format!("DELETE FROM schema_migrations WHERE version = {version}");
            execute_all(old, &[&sql]).await;
        }
        let before = differences(&expected, &dump(old, &known(), false).await);
        for path in [
            "schema/table/custom_themes",
            "schema/index/custom_themes_slug_index",
            "rows/custom_themes",
            "rows/schema_migrations/{\"version\":20261204202431}",
            &format!("rows/config_settings/{SETTING}/key"),
        ] {
            assert!(paths(&before).contains(&path), "{backend:?}: {path}");
        }

        let dirs = Dirs {
            configured: None,
            volume: None,
            fallback: PathBuf::from("unused"),
        };
        let upgrade = check(old).await.unwrap().unwrap();
        assert_eq!(upgrade.run(old, &dirs).await.unwrap(), SQL_STEPS);

        let found = differences(&expected, &dump(old, &known(), false).await);
        assert_eq!(problems(found, &[]), [""; 0], "{backend:?}");
    }
}

#[tokio::test]
async fn a_change_shows_where_it_is() {
    for backend in backends() {
        let db = upgraded_baseline(backend).await;
        let db = db.db();
        execute_all(
            db,
            &["CREATE TABLE probe (id TEXT PRIMARY KEY, state TEXT DEFAULT 'pending')"],
        )
        .await;
        let default = match backend {
            Backend::Sqlite => "schema/table/probe",
            Backend::Postgres => "schema/column/probe.state",
        };
        let user = format!("rows/users/{USER}");
        // One script each: another SQLite connection may not have noticed a
        // dropped table yet.
        let changes = [
            (
                "UPDATE users SET username = 'lamplighter'",
                format!("{user}/username"),
            ),
            ("DELETE FROM users", user),
            (
                "DROP INDEX custom_themes_slug_index",
                "schema/index/custom_themes_slug_index".to_owned(),
            ),
            (
                "DROP TABLE probe; \
                 CREATE TABLE probe (id TEXT PRIMARY KEY, state TEXT DEFAULT 'done')",
                default.to_owned(),
            ),
        ];
        let mut before = dump(db, &known(), false).await;
        for (sql, path) in changes {
            execute_all(db, &[sql]).await;
            let after = dump(db, &known(), false).await;
            assert_eq!(
                paths(&differences(&before, &after)),
                [path],
                "{backend:?}: {sql}"
            );
            before = after;
        }
    }
}

/// The rows of a table `probe` and of one that references it.
async fn probe(backend: Backend, start: &str, inserts: &[&str]) -> Value {
    let db = TestDb::empty(backend).await;
    let db: &Db = db.db();
    let (id, at) = match backend {
        Backend::Sqlite => ("TEXT", "TEXT"),
        Backend::Postgres => ("uuid", "timestamp"),
    };
    let tables = format!(
        "CREATE TABLE probe (id {id}, name TEXT, at {at}); CREATE TABLE child (probe_id {id});"
    );
    execute_all(db, &[&tables]).await;
    execute_all(db, inserts).await;
    dump(db, &KnownIds::in_sql(start), false).await["rows"].clone()
}

const NEW: [&str; 2] = [
    "0b0c1d2e-3f40-4152-8637-48596a7b8c9d",
    "f0e1d2c3-b4a5-4697-8879-6a5b4c3d2e1f",
];

/// Two new rows with the given ids and a row that references `parent`.
async fn two_new_rows(backend: Backend, [north, south]: [&str; 2], parent: &str) -> Value {
    let probes = format!("INSERT INTO probe VALUES ('{north}', 'north'), ('{south}', 'south')")
        .replace("INTO probe", "INTO probe (id, name)");
    let child = format!("INSERT INTO child VALUES ('{parent}')");
    probe(backend, "", &[&probes, &child]).await
}

#[tokio::test]
async fn new_ids_are_equal_but_not_interchangeable() {
    for backend in backends() {
        let [a, b] = NEW;
        let first = two_new_rows(backend, [a, b], a).await;
        assert_eq!(
            first["child"],
            json!({"{\"probe_id\":\"<new probe 1>\"}": {"probe_id": "<new probe 1>"}}),
            "{backend:?}"
        );
        assert_eq!(first, two_new_rows(backend, [b, a], b).await, "{backend:?}");
        assert_ne!(first, two_new_rows(backend, [a, b], b).await, "{backend:?}");
    }
}

/// Which of two equal rows is meant cannot be compared.
#[tokio::test]
#[should_panic(expected = "probe has new rows with the same content")]
async fn a_reference_to_one_of_two_equal_rows_fails() {
    equal_rows(Some(NEW[0])).await;
}

#[tokio::test]
async fn equal_rows_nothing_references_are_equal() {
    let rows = equal_rows(None).await;
    let names: Vec<&String> = rows["probe"].as_object().unwrap().keys().collect();
    assert_eq!(names, ["<new probe 1>", "<new probe 1> #2"]);
}

/// Two new rows with the same content and a row that references `parent`.
async fn equal_rows(parent: Option<&str>) -> Value {
    let [a, b] = NEW;
    let probes = format!("INSERT INTO probe (id, name) VALUES ('{a}', 'x'), ('{b}', 'x')");
    let parent = parent.map_or("NULL".to_owned(), |id| format!("'{id}'"));
    let child = format!("INSERT INTO child VALUES ({parent})");
    probe(Backend::Sqlite, "", &[&probes, &child]).await
}

/// Only the layout of a definition is no difference.
#[tokio::test]
async fn spaces_in_a_literal_are_compared() {
    for backend in backends() {
        let shown = async |view: &str| {
            let db = TestDb::empty(backend).await;
            execute_all(db.db(), &[view]).await;
            dump(db.db(), &known(), false).await["schema"]["view"]["probe"].clone()
        };
        let one = shown("CREATE VIEW probe AS SELECT 'a  b' AS \"c  d\"").await;
        assert_eq!(
            one,
            shown("CREATE VIEW probe  AS\n SELECT  'a  b' AS \"c  d\"").await,
            "{backend:?}"
        );
        for other in ["'a b' AS \"c  d\"", "'a  b' AS \"c d\""] {
            let other = shown(&format!("CREATE VIEW probe AS SELECT {other}")).await;
            assert_ne!(one, other, "{backend:?}");
        }
    }
    let commented = "CREATE VIEW probe AS SELECT 1 -- the  pier's\n  AS   a, 'b  c'";
    let db = TestDb::empty(Backend::Sqlite).await;
    execute_all(db.db(), &[commented]).await;
    assert_eq!(
        dump(db.db(), &known(), false).await["schema"]["view"]["probe"],
        "CREATE VIEW probe AS SELECT 1 -- the pier's\nAS a, 'b  c'"
    );
}

#[tokio::test]
async fn ids_from_the_start_are_kept() {
    for backend in backends() {
        let insert = format!("INSERT INTO child VALUES ('{USER}')");
        let rows = probe(backend, &format!("('{USER}')"), &[&insert]).await;
        let key = format!("{{\"probe_id\":\"{USER}\"}}");
        assert_eq!(rows["child"][&key]["probe_id"], USER, "{backend:?}");
    }
}

#[tokio::test]
async fn only_new_times_are_hidden() {
    let start = "('2026-12-23 10:00:00', '2025-06-01 12:00:00')";
    let in_an_hour = (Utc::now() + TimeDelta::hours(1)).format("%Y-%m-%dT%H:%M:%S");
    for backend in backends() {
        let mut shown = Vec::new();
        for at in [
            "2025-06-02T12:00:00", // not recent
            "2026-12-23T10:00:00", // already in the start
            "2026-12-23T10:00:01",
            "2026-12-23T10:00:01.123400",
            &in_an_hour.to_string(),
            "9000-01-01T00:00:00",
        ] {
            let insert = format!("INSERT INTO probe (name, at) VALUES ('x', '{at}')");
            let rows = probe(backend, start, &[&insert]).await;
            let row = rows["probe"].as_object().unwrap().values().next().unwrap();
            shown.push(row["at"].as_str().unwrap().to_owned());
        }
        let fraction = match backend {
            Backend::Sqlite => "<now 0000-00-00T00:00:00.000000>",
            Backend::Postgres => "<now 0000-00-00T00:00:00.0>",
        };
        assert_eq!(
            shown,
            [
                "2025-06-02T12:00:00",
                "2026-12-23T10:00:00",
                "<now 0000-00-00T00:00:00>",
                fraction,
                "<now 0000-00-00T00:00:00>",
                "9000-01-01T00:00:00",
            ],
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn json_text_is_compared_as_json() {
    for backend in backends() {
        let named = async |name: &str| {
            let insert = format!("INSERT INTO probe (name) VALUES ('{name}')");
            probe(backend, "", &[&insert]).await
        };
        let one = named(r#"{"a": 1, "b": [2]}"#).await;
        assert_eq!(one, named(r#"{"b":[2],"a":1}"#).await, "{backend:?}");
        assert_ne!(one, named(r#"{"b":[2],"a":"1"}"#).await, "{backend:?}");
        assert_ne!(named("null").await, named("").await, "{backend:?}");
    }
}

#[tokio::test]
async fn sqlite_values_keep_their_type() {
    let hex = NEW[0].replace('-', "");
    let named = async |value: &str| {
        let insert = format!("INSERT INTO probe (id, name) VALUES ({value}, 'x')");
        probe(Backend::Sqlite, "", &[&insert]).await["probe"].clone()
    };
    let blob = named(&format!("X'{hex}'")).await;
    let text = named(&format!("'{}'", NEW[0])).await;
    assert_eq!(text["<new probe 1>"]["id"], "<new probe 1>");
    assert_ne!(blob, text);
    let row = blob.as_object().unwrap().values().next().unwrap();
    assert_eq!(row["id"], json!({"blob": "<new probe 1>"}));
}

/// Elixir stored the bytes of a UUID as text. Its result shows the UUID, and
/// that of a Rust step that does the same must not match it.
#[tokio::test]
async fn only_elixir_may_write_raw_candidate_ids() {
    let hex = NEW[0].replace('-', "");
    let candidates = async |id: &str, by_elixir: bool| {
        let db = TestDb::empty(Backend::Sqlite).await;
        let insert = format!("INSERT INTO import_candidates VALUES ({id})");
        execute_all(
            db.db(),
            &["CREATE TABLE import_candidates (id TEXT)", &insert],
        )
        .await;
        dump(db.db(), &known(), by_elixir).await["rows"]["import_candidates"].clone()
    };
    let raw = format!("CAST(X'{hex}' AS TEXT)");
    let text = format!("'{}'", NEW[0]);
    let elixir = candidates(&raw, true).await;
    assert_eq!(elixir, candidates(&text, false).await);
    assert_ne!(elixir, candidates(&raw, false).await);
}

#[tokio::test]
async fn ids_without_hyphens_are_new_but_hashes_are_not() {
    let hash = "00112233445566778899aabbccddeeff";
    let rows = async |ids: [&str; 2]| {
        let [north, south] = ids.map(|id| id.replace('-', ""));
        let probes = format!(
            "INSERT INTO probe (id, name) VALUES ('{north}', 'north'), ('{south}', '{hash}')"
        );
        let child = format!("INSERT INTO child VALUES ('{north}')");
        probe(Backend::Sqlite, "", &[&probes, &child]).await
    };
    let [a, b] = NEW;
    let first = rows([a, b]).await;
    assert_eq!(first, rows([b, a]).await);
    let names = ["<new probe 1, no hyphens>", "<new probe 2, no hyphens>"];
    assert_eq!(first["probe"][names[0]]["name"], hash);
    let child = first["child"].as_object().unwrap().values().next().unwrap();
    assert_eq!(child["probe_id"], names[1]);
}

#[tokio::test]
async fn a_changed_view_shows() {
    for backend in backends() {
        let mut dumps = Vec::new();
        for column in ["username", "email"] {
            let db = upgraded_baseline(backend).await;
            let view = format!("CREATE VIEW probe AS SELECT {column} AS name FROM users");
            execute_all(db.db(), &[&view]).await;
            dumps.push(dump(db.db(), &known(), false).await);
        }
        let found = differences(&dumps[0], &dumps[1]);
        assert_eq!(paths(&found), ["schema/view/probe"], "{backend:?}");
    }
}

#[test]
fn an_exception_covers_its_paths_and_must_match() {
    let exception = |path: &str, expected: &str, actual: &str| Exception {
        fixtures: vec!["0.14.0-sqlite".to_owned()],
        path: path.to_owned(),
        expected: expected.to_owned(),
        actual: actual.to_owned(),
        reason: "a test".to_owned(),
    };
    let found = || differences(&json!({"a": {"b": 1, "c": 2}}), &json!({"a": {"b": 2}}));
    assert_eq!(paths(&found()), ["a/b", "a/c"]);

    assert_eq!(
        problems(
            found(),
            &[exception("a/b", "1", "2"), exception("a/c", "2", "nothing")]
        ),
        [""; 0]
    );
    let rest = problems(found(), &[exception("a/b", "1", "2")]);
    assert_eq!(rest, ["a/c\n    expected 2\n    actual   nothing"]);
    let stale = problems(Vec::new(), &[exception("a", "1", "2")]);
    assert!(stale[0].contains("matches nothing"), "{stale:?}");
    let other = problems(
        found(),
        &[exception("a/b", "1", "3"), exception("a/c", "2", "nothing")],
    );
    assert_eq!(other.len(), 1, "{other:?}");
    assert!(
        other[0].ends_with("accepts other values than\nexpected = 1\nactual = 2"),
        "{other:?}"
    );
    let lost = differences(
        &json!({"a": {"b": {"d": 7}, "c": {}}}),
        &json!({"a": {"b": {"d": null}, "c": {"d": null}}}),
    );
    let lost = problems(lost, &[exception("a/*/d", "nothing", "null")]);
    assert_eq!(lost.len(), 1, "a value only Elixir kept: {lost:?}");
    assert!(lost[0].starts_with("a/b/d"), "{lost:?}");

    let rows = differences(&json!({}), &json!({"a": {"b": {"d": 1}, "c": {"d": 1}}}));
    assert_eq!(paths(&rows), ["a"], "one value where only one side has it");
    let rows = || {
        let [without, with] = [json!({}), json!({"d": 1, "e": 1})];
        differences(
            &json!({"a": {"b": without, "c": without}}),
            &json!({"a": {"b": with, "c": with}}),
        )
    };
    let rest = problems(rows(), &[exception("a/*/d", "nothing", "1")]);
    assert_eq!(rest.len(), 2, "{rest:?}");
    assert!(rest[0].starts_with("a/b/e") && rest[1].starts_with("a/c/e"));
    for path in ["a/*", "*/d", "a/*/*/*"] {
        assert_eq!(
            problems(rows(), &[exception(path, "nothing", "1")]).len(),
            5,
            "{path}"
        );
    }
}
