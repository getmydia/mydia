//! The steps from October 2026 on, branch by branch.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use mydia_db::Backend;
use mydia_db::harness::{backends, execute_all};
use serde_json::{Value, json};

use crate::step::Before;

const MAPPING_TIMES: i64 = 20_261_012_195_307;
const CATEGORY_CHECK: i64 = 20_261_013_015_421;
const EAC3: i64 = 20_261_017_144_407;
const INTERFACE_LANGUAGE: i64 = 20_261_024_164_324;
const BDRIP: i64 = 20_261_025_170_251;
const TRASHED_BYTES: i64 = 20_261_028_014_807;
const MINIMUM_AVAILABILITY: i64 = 20_261_123_155_008;
const HERO: i64 = 20_261_210_172_735;

const RELEASE: &str = "0.16.0";
const TIME: &str = "'2025-06-01T12:00:00Z'";

fn id(n: usize) -> String {
    format!("7e570000-0000-4000-8000-{n:012}")
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// What the `n`th inserted row holds in `column`, as text.
async fn text(db: &Before, table: &str, column: &str, n: usize) -> Option<String> {
    let id = id(n);
    let sql = format!("SELECT CAST({column} AS TEXT) FROM {table} WHERE id = '{id}'");
    let rows: Vec<Option<String>> = db.column(&sql).await;
    assert_eq!(rows.len(), 1, "{table} {id}");
    rows.into_iter().next().unwrap()
}

/// The `n`th user, with these preferences: an SQL literal.
async fn add_preferences(db: &Before, n: usize, preferences: &str) {
    let id = id(n);
    db.execute(&format!(
        "INSERT INTO users (id, username, email, password_hash, role, inserted_at, updated_at) \
         VALUES ('{id}', 'user-{n}', 'user-{n}@example.test', 'not-a-hash', 'user', {TIME}, {TIME})"
    ))
    .await;
    db.execute(&format!(
        "INSERT INTO user_preferences (id, user_id, preferences, inserted_at, updated_at) \
         VALUES ('{id}', '{id}', {preferences}, {TIME}, {TIME})"
    ))
    .await;
}

/// Runs `version` on users with the preferences `before` and compares with
/// `after`. One that is meant to stay must keep its text too.
async fn check_preferences(version: i64, cases: &[(Value, Value)]) {
    for backend in backends() {
        let db = Before::step(version, RELEASE, backend).await;
        let mut stored = Vec::new();
        for (n, (before, _)) in cases.iter().enumerate() {
            add_preferences(&db, n, &quoted(&before.to_string())).await;
            stored.push(text(&db, "user_preferences", "preferences", n).await);
        }
        db.run().await;
        for (n, (before, after)) in cases.iter().enumerate() {
            let found = text(&db, "user_preferences", "preferences", n).await;
            if before == after {
                assert_eq!(found, stored[n], "{backend:?}: {before}");
            }
            let found: Value = serde_json::from_str(&found.unwrap()).unwrap();
            assert_eq!(found, *after, "{backend:?}: {before}");
        }
    }
}

/// Preferences no step can read, as Elixir could not, and `matching` as a JSON
/// string. Elixir reads that string as the preferences it holds in `jsonb`,
/// where its driver has decoded it once, and not in SQLite's text.
async fn check_malformed_preferences(version: i64, matching: Value, changed: Value) {
    for backend in backends() {
        let db = Before::step(version, RELEASE, backend).await;
        let double = Value::from(matching.to_string()).to_string();
        let mut unreadable = vec!["NULL".to_owned(), "'[\"en\"]'".to_owned(), "'7'".to_owned()];
        if backend == Backend::Sqlite {
            let cut = matching.to_string().replace('}', "");
            unreadable.extend(["''".to_owned(), quoted(&cut), "X'7BFF7D'".to_owned()]);
            unreadable.push(quoted(&double));
        }
        // `quote` shows bytes that are not text.
        let show = match backend {
            Backend::Sqlite => "quote(preferences)",
            Backend::Postgres => "preferences",
        };
        let mut stored = Vec::new();
        for (n, preferences) in unreadable.iter().enumerate() {
            add_preferences(&db, n, preferences).await;
            stored.push(text(&db, "user_preferences", show, n).await);
        }
        let readable = unreadable.len();
        let last = match backend {
            Backend::Sqlite => matching.to_string(),
            Backend::Postgres => double,
        };
        add_preferences(&db, readable, &quoted(&last)).await;

        db.run().await;

        for (n, before) in stored.iter().enumerate() {
            let found = text(&db, "user_preferences", show, n).await;
            assert_eq!(found, *before, "{backend:?}: {}", unreadable[n]);
        }
        let found = text(&db, "user_preferences", "preferences", readable).await;
        let found: Value = serde_json::from_str(&found.unwrap()).unwrap();
        assert_eq!(found, changed, "{backend:?}");
    }
}

#[tokio::test]
async fn every_mapping_is_restamped() {
    for backend in backends() {
        let db = Before::step(MAPPING_TIMES, RELEASE, backend).await;
        db.execute("DELETE FROM remote_item_mappings").await;
        for (n, time) in [TIME, "'2024-02-03T04:05:06Z'"].iter().enumerate() {
            let id = id(n);
            db.execute(&format!(
                "INSERT INTO remote_item_mappings (id, provider, provider_instance_id, remote_id, \
                 inserted_at, updated_at) VALUES ('{id}', 'plex', 'attic', '{n}', {time}, {TIME})"
            ))
            .await;
        }
        let select = |column: &str| {
            format!("SELECT DISTINCT CAST({column} AS TEXT) FROM remote_item_mappings")
        };
        let updated: Vec<String> = db.column(&select("updated_at")).await;

        db.run().await;

        let stamps: Vec<String> = db.column(&select("inserted_at")).await;
        assert_eq!(stamps.len(), 1, "{backend:?}: {stamps:?}");
        assert!(stamps[0].as_str() > "2026-12", "{backend:?}: {stamps:?}");
        if backend == Backend::Sqlite {
            assert!(
                stamps[0].ends_with('Z') && stamps[0].len() == 20,
                "{stamps:?}"
            );
        }
        assert_eq!(db.column::<String>(&select("updated_at")).await, updated);
    }
}

/// The table the first releases created. No release since 0.16 creates it, so
/// no fixture has it.
const LEGACY_CONFIG_SETTINGS: &str = "
    CREATE TABLE legacy (
      id TEXT PRIMARY KEY NOT NULL,
      key TEXT NOT NULL UNIQUE,
      value TEXT,
      category TEXT NOT NULL CHECK(category IN ('server', 'auth', 'media', 'downloads')),
      description TEXT,
      updated_by_id TEXT REFERENCES users(id) ON DELETE SET NULL,
      inserted_at TEXT NOT NULL,
      updated_at TEXT NOT NULL
    );
    INSERT INTO legacy SELECT * FROM config_settings;
    DROP TABLE config_settings;
    ALTER TABLE legacy RENAME TO config_settings;
    CREATE INDEX config_settings_category_index ON config_settings (category);
    CREATE INDEX config_settings_key_index ON config_settings (key);";

const ADD_NEW_CATEGORY: &str = "INSERT INTO config_settings \
     (id, key, category, inserted_at, updated_at) VALUES ('7e57', 'cardigann.engine', \
     'cardigann', '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z')";

const CONFIG_SETTINGS: &str = "SELECT json_array(id, key, value, category, description, \
     updated_by_id, inserted_at, updated_at) FROM config_settings ORDER BY id";
const CONFIG_SCHEMA: &str = "SELECT sql FROM sqlite_master \
     WHERE tbl_name = 'config_settings' AND sql IS NOT NULL ORDER BY type DESC, name";

#[tokio::test]
async fn the_legacy_category_check_is_dropped() {
    let db = Before::step(CATEGORY_CHECK, RELEASE, Backend::Sqlite).await;
    db.execute(LEGACY_CONFIG_SETTINGS).await;
    let rows: Vec<String> = db.column(CONFIG_SETTINGS).await;
    assert!(rows.len() > 1, "{rows:?}");
    let refused = sea_orm::ConnectionTrait::execute_unprepared(db.db().conn(), ADD_NEW_CATEGORY);
    assert!(refused.await.unwrap_err().to_string().contains("CHECK"));

    db.run().await;

    assert_eq!(db.column::<String>(CONFIG_SETTINGS).await, rows);
    // As Elixir 0.21 left the same table.
    assert_eq!(
        db.column::<String>(CONFIG_SCHEMA).await,
        [
            r#"CREATE TABLE "config_settings" ("id" TEXT NOT NULL PRIMARY KEY, "key" TEXT NOT NULL, "value" TEXT, "category" TEXT NOT NULL, "description" TEXT, "updated_by_id" TEXT CONSTRAINT "config_settings_new_updated_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL)"#,
            r#"CREATE INDEX "config_settings_category_index" ON "config_settings" ("category")"#,
            r#"CREATE UNIQUE INDEX "config_settings_key_index" ON "config_settings" ("key")"#,
        ]
    );
    execute_all(db.db(), &[ADD_NEW_CATEGORY]).await;
}

#[tokio::test]
async fn settings_without_the_legacy_check_are_untouched() {
    let db = Before::step(CATEGORY_CHECK, RELEASE, Backend::Sqlite).await;
    let rows: Vec<String> = db.column(CONFIG_SETTINGS).await;
    let schema: Vec<String> = db.column(CONFIG_SCHEMA).await;
    db.run().await;
    assert_eq!(db.column::<String>(CONFIG_SETTINGS).await, rows);
    assert_eq!(db.column::<String>(CONFIG_SCHEMA).await, schema);
}

/// A file of a seeded movie, with `columns` set to `values`.
async fn add_file(db: &Before, n: usize, columns: &str, values: &str) {
    let id = id(n);
    db.execute(&format!(
        "INSERT INTO media_files (id, media_item_id, relative_path, inserted_at, updated_at, \
         {columns}) VALUES ('{id}', '5eed0000-0000-4000-8000-000000000021', '{n}.mkv', {TIME}, \
         {TIME}, {values})"
    ))
    .await;
}

#[tokio::test]
async fn only_mislabelled_eac3_is_relabelled() {
    let cases = [
        ("'ac3'", r#"'{"audio_codec_raw":"DD+ 5.1"}'"#, Some("eac3")),
        ("'ac3'", r#"'{"audio_codec_raw":"DD 5.1"}'"#, Some("ac3")),
        ("'ac3'", r#"'{"container":"mkv"}'"#, Some("ac3")),
        ("'ac3'", "NULL", Some("ac3")),
        (
            "'truehd'",
            r#"'{"audio_codec_raw":"DD+ 5.1"}'"#,
            Some("truehd"),
        ),
        ("NULL", r#"'{"audio_codec_raw":"DD+ 5.1"}'"#, None),
        // Elixir compares the text and never parses it.
        ("'ac3'", r#"'{"audio_codec_raw":"DD+ 5.1'"#, Some("eac3")),
    ];
    for backend in backends() {
        let db = Before::step(EAC3, RELEASE, backend).await;
        for (n, (codec, metadata, _)) in cases.iter().enumerate() {
            add_file(
                &db,
                n,
                "audio_codec, metadata",
                &format!("{codec}, {metadata}"),
            )
            .await;
        }
        db.run().await;
        for (n, (codec, metadata, after)) in cases.iter().enumerate() {
            assert_eq!(
                text(&db, "media_files", "audio_codec", n).await.as_deref(),
                *after,
                "{backend:?}: {codec} {metadata}"
            );
        }
    }
}

#[tokio::test]
async fn the_default_interface_language_is_removed() {
    check_preferences(
        INTERFACE_LANGUAGE,
        &[
            (
                json!({"interface_language": "en", "theme": "dark", "metadata_language": "en"}),
                json!({"theme": "dark", "metadata_language": "en"}),
            ),
            (json!({"interface_language": "en"}), json!({})),
            (
                json!({"interface_language": "fr"}),
                json!({"interface_language": "fr"}),
            ),
            (
                json!({"interface_language": null}),
                json!({"interface_language": null}),
            ),
            (json!({"theme": "dark"}), json!({"theme": "dark"})),
        ],
    )
    .await;
}

#[tokio::test]
async fn interface_language_malformed_json_is_left_alone() {
    check_malformed_preferences(
        INTERFACE_LANGUAGE,
        json!({"interface_language": "en", "theme": "dark"}),
        json!({"theme": "dark"}),
    )
    .await;
}

#[tokio::test]
async fn a_rewrite_keeps_what_it_does_not_change() {
    for backend in backends() {
        let db = Before::step(INTERFACE_LANGUAGE, RELEASE, backend).await;
        let preferences = r#"'{"interface_language": "en", "big": 123456789012345678901234567890,
            "ratio": 0.1, "whole": 2.0, "name": "caf\u00e9 \ud83c\udfac", "nested": {"a": [1, null]}}'"#;
        add_preferences(&db, 0, preferences).await;
        db.run().await;
        let found = text(&db, "user_preferences", "preferences", 0)
            .await
            .unwrap();
        for number in ["123456789012345678901234567890", "0.1", "2.0"] {
            assert!(found.contains(number), "{backend:?}: {found}");
        }
        let mut found: Value = serde_json::from_str(&found).unwrap();
        found.as_object_mut().unwrap().remove("big");
        assert_eq!(
            found,
            json!({"ratio": 0.1, "whole": 2.0, "name": "café 🎬", "nested": {"a": [1, null]}}),
            "{backend:?}"
        );
    }
}

async fn add_profile(db: &Before, n: usize, standards: &str) {
    let id = id(n);
    db.execute(&format!(
        "INSERT INTO quality_profiles (id, name, quality_standards, inserted_at, updated_at) \
         VALUES ('{id}', 'Profile {n}', {standards}, {TIME}, {TIME})"
    ))
    .await;
}

#[tokio::test]
async fn bdrip_sources_become_bluray() {
    let cases = [
        (
            r#"{"preferred_sources":["BDRip","WEB-DL","BRRip"],"max_resolution":"1080p"}"#,
            json!({"preferred_sources": ["BluRay", "WEB-DL"], "max_resolution": "1080p"}),
        ),
        (
            r#"{"preferred_sources":["WEB-DL","BluRay","BDRip"]}"#,
            json!({"preferred_sources": ["WEB-DL", "BluRay"]}),
        ),
        (
            r#"{"excluded_sources":["BRRip","CAM","BDRip"],"preferred_sources":["DVD","DVD"]}"#,
            // Elixir removes the repeated one too, once it touches a profile.
            json!({"excluded_sources": ["CAM"], "preferred_sources": ["DVD"]}),
        ),
        (
            r#"{"excluded_sources":["BDRip"],"preferred_sources":"BDRip"}"#,
            json!({"excluded_sources": [], "preferred_sources": "BDRip"}),
        ),
    ];
    for backend in backends() {
        let db = Before::step(BDRIP, RELEASE, backend).await;
        for (n, (standards, _)) in cases.iter().enumerate() {
            add_profile(&db, n, &quoted(standards)).await;
        }
        db.run().await;
        for (n, (standards, after)) in cases.iter().enumerate() {
            let found = text(&db, "quality_profiles", "quality_standards", n).await;
            let found: Value = serde_json::from_str(&found.unwrap()).unwrap();
            assert_eq!(found, *after, "{backend:?}: {standards}");
        }
    }
}

/// Profiles without those sources, readable or not, keep every byte.
#[tokio::test]
async fn bdrip_malformed_json_is_left_alone() {
    let cases = [
        r#"'{ "preferred_sources" : ["WEB-DL", "DVD", "DVD"], "a": 1.0 }'"#,
        r#"'{"preferred_sources":"BDRip","excluded_sources":{"BDRip":true}}'"#,
        r#"'{"preferred_sources":["BDRip"]'"#,
        r#"'["BDRip"]'"#,
        r#"'"{\"preferred_sources\":[\"BDRip\"]}"'"#,
        "''",
        "NULL",
    ];
    for backend in backends() {
        let db = Before::step(BDRIP, RELEASE, backend).await;
        let mut stored = Vec::new();
        for (n, standards) in cases.iter().enumerate() {
            add_profile(&db, n, standards).await;
            stored.push(text(&db, "quality_profiles", "quality_standards", n).await);
        }
        db.run().await;
        for (n, before) in stored.iter().enumerate() {
            let found = text(&db, "quality_profiles", "quality_standards", n).await;
            assert_eq!(found, *before, "{backend:?}");
        }
    }
}

#[tokio::test]
async fn only_unreadable_json_is_logged() {
    for backend in backends() {
        let db = Before::step(BDRIP, RELEASE, backend).await;
        db.execute("DELETE FROM quality_profiles").await;
        let quiet = ["NULL", "''", r#"'["BDRip"]'"#, r#"'{"a":1}'"#];
        for (n, standards) in quiet.iter().enumerate() {
            add_profile(&db, n, standards).await;
        }
        add_profile(&db, quiet.len(), r#"'{"preferred_sources":["BDRip"]'"#).await;

        let log = db.run_logged().await;

        let warnings: Vec<&str> = log.lines().filter(|line| line.contains("WARN")).collect();
        let [warning] = warnings.as_slice() else {
            panic!("{backend:?}: {log}");
        };
        for part in ["quality_profiles", "quality_standards", &id(quiet.len())] {
            assert!(warning.contains(part), "{backend:?}: {warning}");
        }
    }
}

#[tokio::test]
async fn rows_on_every_page_are_rewritten() {
    const ROWS: usize = 1100;
    for backend in backends() {
        let db = Before::step(BDRIP, RELEASE, backend).await;
        let rows: Vec<String> = (0..ROWS)
            .map(|n| {
                let standards = r#"'{"preferred_sources":["BDRip"]}'"#;
                format!("('{}', 'Profile {n}', {standards}, {TIME}, {TIME})", id(n))
            })
            .collect();
        db.execute(&format!(
            "INSERT INTO quality_profiles (id, name, quality_standards, inserted_at, updated_at) \
             VALUES {}",
            rows.join(", ")
        ))
        .await;
        db.run().await;
        let folded: Vec<String> = db
            .column(
                "SELECT name FROM quality_profiles \
                 WHERE quality_standards = '{\"preferred_sources\":[\"BluRay\"]}'",
            )
            .await;
        assert_eq!(folded.len(), ROWS, "{backend:?}");
    }
}

#[tokio::test]
async fn missing_files_that_were_moved_to_the_trash_are_shown() {
    let trashed = "'2025-11-01T00:00:00Z'";
    let moved = r#"'{"trashed_path":"/seed/.mydia-trash/1.mkv"}'"#;
    let cases = [
        (trashed, "'missing'", moved, None),
        (
            trashed,
            "'missing'",
            r#"'{"container":"mkv"}'"#,
            Some("missing"),
        ),
        (
            trashed,
            "'missing'",
            r#"'{"trashed_path":""}'"#,
            Some("missing"),
        ),
        (
            trashed,
            "'missing'",
            r#"'{"trashed_path":7}'"#,
            Some("missing"),
        ),
        (trashed, "'upgraded'", moved, Some("upgraded")),
        ("NULL", "'missing'", moved, Some("missing")),
    ];
    check_trashed(&cases).await;
}

#[tokio::test]
async fn trashed_bytes_malformed_json_is_left_alone() {
    let trashed = "'2025-11-01T00:00:00Z'";
    let cases = [
        (
            trashed,
            "'missing'",
            r#"'{"trashed_path":"/seed/1.mkv"'"#,
            Some("missing"),
        ),
        (
            trashed,
            "'missing'",
            r#"'["trashed_path"]'"#,
            Some("missing"),
        ),
        (trashed, "'missing'", "''", Some("missing")),
        (trashed, "'missing'", "NULL", Some("missing")),
    ];
    check_trashed(&cases).await;
}

/// `(trashed_at, trashed_reason, metadata, reason after the step)`
async fn check_trashed(cases: &[(&str, &str, &str, Option<&str>)]) {
    for backend in backends() {
        let db = Before::step(TRASHED_BYTES, RELEASE, backend).await;
        for (n, (at, reason, metadata, _)) in cases.iter().enumerate() {
            let values = format!("{at}, {reason}, {metadata}");
            add_file(&db, n, "trashed_at, trashed_reason, metadata", &values).await;
        }
        db.run().await;
        for (n, case) in cases.iter().enumerate() {
            let found = text(&db, "media_files", "trashed_reason", n).await;
            assert_eq!(found.as_deref(), case.3, "{backend:?}: {case:?}");
        }
    }
}

const AVAILABILITY: &str = "SELECT value || ' ' || category FROM config_settings \
     WHERE key = 'media.minimum_availability'";

#[tokio::test]
async fn an_install_with_movies_keeps_searching_early() {
    for backend in backends() {
        let db = Before::step(MINIMUM_AVAILABILITY, RELEASE, backend).await;
        db.run().await;
        let found: Vec<String> = db.column(AVAILABILITY).await;
        assert_eq!(found, ["announced media"], "{backend:?}");
        let movies: Vec<Option<String>> = db
            .column("SELECT minimum_availability FROM media_items WHERE type = 'movie'")
            .await;
        assert!(
            !movies.is_empty() && movies.iter().all(Option::is_none),
            "{movies:?}"
        );
    }
}

#[tokio::test]
async fn an_install_without_movies_gets_the_default_availability() {
    for backend in backends() {
        let db = Before::step(MINIMUM_AVAILABILITY, RELEASE, backend).await;
        db.execute("DELETE FROM media_items WHERE type = 'movie'")
            .await;
        db.run().await;
        let found: Vec<String> = db.column(AVAILABILITY).await;
        assert_eq!(found, [""; 0], "{backend:?}");
        let shows: Vec<Option<String>> = db
            .column("SELECT minimum_availability FROM media_items")
            .await;
        assert!(!shows.is_empty(), "{backend:?}");
    }
}

#[tokio::test]
async fn a_chosen_availability_is_kept() {
    for backend in backends() {
        let db = Before::step(MINIMUM_AVAILABILITY, RELEASE, backend).await;
        db.execute(&format!(
            "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
             VALUES ('{}', 'media.minimum_availability', 'in_cinemas', 'media', {TIME}, {TIME})",
            id(0)
        ))
        .await;
        db.run().await;
        let found: Vec<String> = db.column(AVAILABILITY).await;
        assert_eq!(found, ["in_cinemas media"], "{backend:?}");
    }
}

#[tokio::test]
async fn the_hero_is_added_to_saved_layouts() {
    let same = |preferences: Value| (preferences.clone(), preferences);
    check_preferences(
        HERO,
        &[
            (
                json!({"home_widgets": ["up_next", "calendar"], "theme": "dark"}),
                json!({"home_widgets": ["hero", "up_next", "calendar"], "theme": "dark"}),
            ),
            same(json!({"home_widgets": []})),
            same(json!({"home_widgets": ["up_next", "hero"]})),
            same(json!({"home_widgets": "up_next"})),
            same(json!({"home_widgets": null})),
            same(json!({"theme": "dark"})),
        ],
    )
    .await;
}

#[tokio::test]
async fn hero_malformed_json_is_left_alone() {
    check_malformed_preferences(
        HERO,
        json!({"home_widgets": ["up_next"]}),
        json!({"home_widgets": ["hero", "up_next"]}),
    )
    .await;
}
