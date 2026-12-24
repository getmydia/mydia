//! The steps from September 2026, branch by branch. The start of 0.14.0 holds
//! the seeded rows, on which `releases.rs` compares them with Elixir.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use mydia_db::Backend;
use mydia_db::harness::backends;
use serde_json::{Value, json};

use crate::step::{Before, TIME, id, quoted, text};
use crate::steps_2026_10::{CATEGORY_CHECK, LEGACY_CONFIG_SETTINGS};

const USERNAMES: i64 = 20_260_905_143_001;
const INLINE_UNIQUE: i64 = 20_260_906_003_007;
const REMOTE_ACCESS: i64 = 20_260_911_131_949;
const SUBTITLE_LANGUAGE: i64 = 20_260_920_043_401;
const INFO_HASH: i64 = 20_260_922_084_004;
const PLUGIN_INSTANCES: i64 = 20_260_929_141_207;
const PLEX: i64 = 20_260_929_141_855;

const RELEASE: &str = "0.14.0";

/// Runs `version` with warnings on, and returns those.
async fn warnings(db: &Before) -> Vec<String> {
    let log = db.run_logged().await;
    let warnings = log.lines().filter(|line| line.contains("WARN"));
    warnings.map(str::to_owned).collect()
}

/// `username`, `email` and `subject` are SQL literals.
async fn add_user(db: &Before, n: usize, username: &str, email: &str, subject: &str) {
    db.execute(&format!(
        "INSERT INTO users (id, username, email, oidc_sub, role, inserted_at, updated_at) \
         VALUES ('{}', {username}, {email}, {subject}, 'user', {TIME}, {TIME})",
        id(n)
    ))
    .await;
}

#[tokio::test]
async fn users_without_a_name_get_one() {
    let long = "x".repeat(60);
    let long_email = format!("'{long}@example.test'");
    let same_long = format!("'{long}@elsewhere.test'");
    let cases = [
        ("NULL", "'Pier.Keeper@example.test'", "'a1'", "pier.keeper"),
        (
            "''",
            "'pier.keeper@elsewhere.test'",
            "'a2'",
            "pier.keeper-2",
        ),
        ("'   '", "'pier.keeper@third.test'", "'a3'", "pier.keeper-3"),
        // Too short, or nothing left: the subject.
        ("NULL", "'ab@example.test'", "'AB_cd/efgh'", "oidc-ab_cd-ef"),
        ("NULL", "'...@example.test'", "'99'", "oidc-99"),
        ("NULL", "NULL", "'0123456789'", "oidc-01234567"),
        ("NULL", &long_email, "NULL", &long[..50]),
        ("NULL", &same_long, "NULL", &format!("{}-2", &long[..48])),
    ];
    for backend in backends() {
        let db = Before::step(USERNAMES, RELEASE, backend).await;
        for (n, (username, email, subject, _)) in cases.iter().enumerate() {
            add_user(&db, n, username, email, subject).await;
        }
        db.run().await;
        for (n, case) in cases.iter().enumerate() {
            let found = text(&db, "users", "username", n).await;
            assert_eq!(found.as_deref(), Some(case.3), "{backend:?}: {case:?}");
            let source = text(&db, "users", "username_source", n).await.unwrap();
            let expected = if case.3.starts_with("oidc-") {
                "sub"
            } else {
                "email"
            };
            assert_eq!(source, expected, "{backend:?}: {case:?}");
        }
    }
}

#[tokio::test]
async fn a_name_that_differs_only_in_case_is_taken() {
    for backend in backends() {
        let db = Before::step(USERNAMES, RELEASE, backend).await;
        add_user(&db, 0, "'PierKeeper'", "NULL", "NULL").await;
        add_user(&db, 1, "NULL", "'pierkeeper@example.test'", "NULL").await;
        db.run().await;
        let chosen = text(&db, "users", "username", 0).await.unwrap();
        assert_eq!(chosen, "PierKeeper", "{backend:?}");
        assert_eq!(text(&db, "users", "username_source", 0).await, None);
        let derived = text(&db, "users", "username", 1).await.unwrap();
        assert_eq!(derived, "pierkeeper-2", "{backend:?}");
    }
}

/// No name to derive, no free one left, or one that fails to save: the user
/// stays, the others are named, and nothing personal is logged.
#[tokio::test]
async fn a_user_who_cannot_be_named_is_skipped() {
    for backend in backends() {
        let db = Before::step(USERNAMES, RELEASE, backend).await;
        db.execute("DELETE FROM users").await;
        add_user(&db, 0, "NULL", "'x@example.test'", "NULL").await;
        add_user(&db, 1, "NULL", "'barnacle@example.test'", "NULL").await;
        add_user(&db, 2, "NULL", "'refused@example.test'", "NULL").await;
        add_user(&db, 3, "NULL", "'pier@example.test'", "NULL").await;
        add_user(&db, 100, "'barnacle'", "NULL", "NULL").await;
        for n in 2..=50 {
            add_user(&db, 100 + n, &format!("'barnacle-{n}'"), "NULL", "NULL").await;
        }
        db.execute(match backend {
            Backend::Sqlite => {
                "CREATE TRIGGER refuse BEFORE UPDATE ON users WHEN new.username = 'refused' \
                 BEGIN SELECT RAISE(ABORT, 'no'); END"
            }
            Backend::Postgres => {
                "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN RAISE EXCEPTION 'no'; END $$; \
                 CREATE TRIGGER refuse BEFORE UPDATE ON users FOR EACH ROW \
                 WHEN (new.username = 'refused') EXECUTE FUNCTION refuse()"
            }
        })
        .await;

        let warnings = warnings(&db).await;

        assert_eq!(warnings.len(), 3, "{backend:?}: {warnings:?}");
        for (n, warning) in warnings.iter().enumerate() {
            assert!(warning.contains(&id(n)), "{backend:?}: {warning}");
            assert!(!warning.contains("example.test"), "{backend:?}: {warning}");
            assert_eq!(text(&db, "users", "username", n).await, None);
        }
        let named = text(&db, "users", "username", 3).await;
        assert_eq!(named.as_deref(), Some("pier"), "{backend:?}");
    }
}

/// The table the first releases created, with the columns added since. No
/// release since 0.14 creates it, so no fixture has it.
const LEGACY_MEDIA_ITEMS: &str = "
    PRAGMA foreign_keys=OFF;
    CREATE TABLE legacy (
      id TEXT PRIMARY KEY NOT NULL,
      type TEXT NOT NULL CHECK(type IN ('movie', 'tv_show')),
      title TEXT NOT NULL,
      original_title TEXT,
      year INTEGER,
      tmdb_id INTEGER UNIQUE,
      imdb_id TEXT,
      metadata TEXT,
      monitored INTEGER DEFAULT 1 CHECK(monitored IN (0, 1)),
      inserted_at TEXT NOT NULL,
      updated_at TEXT NOT NULL,
      quality_profile_id TEXT REFERENCES quality_profiles(id) ON DELETE SET NULL,
      category TEXT,
      category_override INTEGER DEFAULT false NOT NULL,
      seasons_refreshed_at TEXT,
      tvdb_id INTEGER,
      metadata_source TEXT,
      last_upgrade_check_at TEXT,
      library_path_id TEXT REFERENCES library_paths(id) ON DELETE SET NULL,
      monitor_new_seasons TEXT DEFAULT 'all',
      season_order TEXT,
      content_rating_age INTEGER
    );
    INSERT INTO legacy SELECT * FROM media_items;
    DROP TABLE media_items;
    ALTER TABLE legacy RENAME TO media_items;
    CREATE UNIQUE INDEX media_items_type_tmdb_id_index ON media_items (type, tmdb_id)
      WHERE tmdb_id IS NOT NULL;
    PRAGMA foreign_keys=ON;";

const MEDIA_SCHEMA: &str = "SELECT sql FROM sqlite_master WHERE tbl_name = 'media_items' \
     AND sql IS NOT NULL ORDER BY type DESC, name";

/// Every row that hangs off a movie or show.
const MEDIA_ROWS: &str = "
    SELECT json_array(id, type, title, year, tmdb_id, metadata, monitored, inserted_at)
      FROM media_items
    UNION ALL SELECT json_array(id, media_item_id, title) FROM episodes
    UNION ALL SELECT json_array(id, media_item_id, episode_id, relative_path) FROM media_files
    UNION ALL SELECT json_array(id, media_item_id, episode_id, title) FROM downloads
    UNION ALL SELECT json_array(id, media_item_id, episode_id, user_id) FROM playback_progress
    UNION ALL SELECT json_array(id, media_item_id, episode_id, remote_id) FROM remote_item_mappings
    ORDER BY 1";

/// A show with the TMDB id of the seeded movie.
const SHOW_WITH_A_MOVIES_ID: &str = "INSERT INTO media_items \
     (id, type, title, tmdb_id, inserted_at, updated_at) VALUES ('7e57', 'tv_show', \
     'Harbor Bells', 900000021, '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z')";

#[tokio::test]
async fn the_inline_unique_on_tmdb_id_is_dropped() {
    let db = Before::step(INLINE_UNIQUE, RELEASE, Backend::Sqlite).await;
    db.execute(LEGACY_MEDIA_ITEMS).await;
    let rows: Vec<String> = db.column(MEDIA_ROWS).await;
    assert!(rows.len() > 20, "{rows:?}");
    let conn = db.db().conn();
    let refused = sea_orm::ConnectionTrait::execute_unprepared(conn, SHOW_WITH_A_MOVIES_ID).await;
    assert!(refused.unwrap_err().to_string().contains("UNIQUE"));

    db.run().await;

    assert_eq!(db.column::<String>(MEDIA_ROWS).await, rows);
    db.execute(SHOW_WITH_A_MOVIES_ID).await;
    // As Elixir 0.21 left the same table, which had lost `content_rating_age`.
    assert_eq!(
        db.column::<String>(MEDIA_SCHEMA).await,
        [
            r#"CREATE TABLE "media_items" ("id" TEXT NOT NULL PRIMARY KEY, "type" TEXT NOT NULL, "title" TEXT NOT NULL, "original_title" TEXT, "year" INTEGER, "tmdb_id" INTEGER, "imdb_id" TEXT, "metadata" TEXT, "monitored" INTEGER DEFAULT true, "quality_profile_id" TEXT CONSTRAINT "media_items_new_quality_profile_id_fkey" REFERENCES "quality_profiles"("id") ON DELETE SET NULL, "category" TEXT, "category_override" INTEGER DEFAULT false NOT NULL, "seasons_refreshed_at" TEXT, "tvdb_id" INTEGER, "metadata_source" TEXT, "last_upgrade_check_at" TEXT, "library_path_id" TEXT CONSTRAINT "media_items_new_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE SET NULL, "monitor_new_seasons" TEXT DEFAULT 'all', "season_order" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL, "content_rating_age" INTEGER)"#,
            r#"CREATE INDEX "media_items_category_index" ON "media_items" ("category")"#,
            r#"CREATE INDEX "media_items_content_rating_age_index" ON "media_items" ("content_rating_age")"#,
            r#"CREATE INDEX "media_items_imdb_id_index" ON "media_items" ("imdb_id")"#,
            r#"CREATE INDEX "media_items_last_upgrade_check_at_index" ON "media_items" ("last_upgrade_check_at")"#,
            r#"CREATE INDEX "media_items_library_path_id_index" ON "media_items" ("library_path_id")"#,
            r#"CREATE INDEX "media_items_quality_profile_id_index" ON "media_items" ("quality_profile_id")"#,
            r#"CREATE INDEX "media_items_title_index" ON "media_items" ("title")"#,
            r#"CREATE INDEX "media_items_type_index" ON "media_items" ("type")"#,
            r#"CREATE UNIQUE INDEX "media_items_type_tmdb_id_index" ON "media_items" ("type", "tmdb_id") WHERE tmdb_id IS NOT NULL"#,
            r#"CREATE UNIQUE INDEX "media_items_type_tvdb_id_index" ON "media_items" ("type", "tvdb_id") WHERE tvdb_id IS NOT NULL"#,
        ]
    );
}

#[tokio::test]
async fn media_items_without_the_inline_unique_are_untouched() {
    let db = Before::step(INLINE_UNIQUE, RELEASE, Backend::Sqlite).await;
    // Another constraint is no reason to rebuild.
    db.execute(&LEGACY_MEDIA_ITEMS.replace("tmdb_id INTEGER UNIQUE", "tmdb_id INTEGER"))
        .await;
    let schema: Vec<String> = db.column(MEDIA_SCHEMA).await;
    let rows: Vec<String> = db.column(MEDIA_ROWS).await;
    db.run().await;
    assert_eq!(db.column::<String>(MEDIA_SCHEMA).await, schema);
    assert_eq!(db.column::<String>(MEDIA_ROWS).await, rows);
}

#[tokio::test]
async fn remote_access_turned_off_becomes_a_setting() {
    /// The rows' switches with their dates, the setting there is, what it ends as.
    type Case = (
        &'static [(&'static str, &'static str)],
        Option<&'static str>,
        Option<&'static str>,
    );

    const OLDER: &str = "'2024-01-01T00:00:00Z'";
    const NEWER: &str = TIME;
    let cases: [Case; 6] = [
        (&[("false", OLDER)], None, Some("false")),
        (&[("true", OLDER)], None, None),
        (&[("true", NEWER), ("false", OLDER)], None, Some("false")),
        (&[("false", NEWER), ("true", OLDER)], None, None),
        (&[("false", OLDER)], Some("true"), Some("true")),
        (&[], None, None),
    ];
    for backend in backends() {
        for (rows, setting, expected) in cases {
            let db = Before::step(REMOTE_ACCESS, RELEASE, backend).await;
            db.execute("DELETE FROM remote_access_config").await;
            for (n, (enabled, at)) in rows.iter().enumerate() {
                db.execute(&format!(
                    "INSERT INTO remote_access_config (id, instance_id, enabled, inserted_at, \
                     updated_at) VALUES ('{}', 'instance-{n}', {enabled}, {at}, {at})",
                    id(n)
                ))
                .await;
            }
            if let Some(value) = setting {
                add_setting(&db, "remote_access.enabled", value).await;
            }
            db.run().await;
            let found: Vec<String> = db
                .column(
                    "SELECT value FROM config_settings WHERE key = 'remote_access.enabled' \
                     AND category = 'remote_access'",
                )
                .await;
            let expected: Vec<&str> = expected.into_iter().collect();
            assert_eq!(found, expected, "{backend:?}: {rows:?} {setting:?}");
            let kept: Vec<String> = db
                .column("SELECT instance_id FROM remote_access_config")
                .await;
            assert_eq!(kept.len(), rows.len(), "{backend:?}");
            let gone = "SELECT enabled FROM remote_access_config";
            let gone = sea_orm::ConnectionTrait::execute_unprepared(db.db().conn(), gone).await;
            assert!(gone.is_err(), "{backend:?}: the column is still there");
        }
    }
}

/// On is the default, so a switch nobody can read must not turn it on.
#[tokio::test]
async fn an_unreadable_remote_access_switch_counts_as_off() {
    for (enabled, off) in [
        ("'maybe'", true),
        ("2", true),
        ("''", true),
        ("X'01'", true),
        ("NULL", false),
        ("1", false),
        ("0", true),
    ] {
        let db = Before::step(REMOTE_ACCESS, RELEASE, Backend::Sqlite).await;
        db.execute(&format!(
            "DELETE FROM remote_access_config; \
             ALTER TABLE remote_access_config DROP COLUMN enabled; \
             ALTER TABLE remote_access_config ADD COLUMN enabled INTEGER; \
             INSERT INTO remote_access_config \
             (id, instance_id, enabled, inserted_at, updated_at) \
             VALUES ('{}', 'instance', {enabled}, {TIME}, {TIME})",
            id(1)
        ))
        .await;
        let warnings = warnings(&db).await;
        let setting = "SELECT value FROM config_settings WHERE key = 'remote_access.enabled'";
        let expected: &[&str] = if off { &["false"] } else { &[] };
        assert_eq!(db.column::<String>(setting).await, expected, "{enabled}");
        if ["NULL", "1", "0"].contains(&enabled) {
            assert!(warnings.is_empty(), "{enabled}: {warnings:?}");
        } else {
            let [warning] = warnings.as_slice() else {
                panic!("{enabled}: {warnings:?}");
            };
            assert!(
                warning.contains("remote_access_config") && warning.contains(&id(1)),
                "{warning}"
            );
        }
    }
}

/// The oldest databases refuse the setting's category until a later step.
#[tokio::test]
async fn remote_access_stays_off_under_the_legacy_category_check() {
    let db = Before::step(REMOTE_ACCESS, RELEASE, Backend::Sqlite).await;
    db.execute("DELETE FROM config_settings WHERE category = 'streaming'")
        .await;
    db.execute(LEGACY_CONFIG_SETTINGS).await;
    db.execute("UPDATE remote_access_config SET enabled = 0")
        .await;
    let settings = "SELECT key || '=' || coalesce(value, '') FROM config_settings ORDER BY key";
    let mut expected: Vec<String> = db.column(settings).await;
    assert!(!expected.is_empty());
    expected.push("remote_access.enabled=false".to_owned());
    expected.sort();

    db.run_through(CATEGORY_CHECK).await;

    assert_eq!(db.column::<String>(settings).await, expected);
}

/// In the category its key starts with.
async fn add_setting(db: &Before, key: &str, value: &str) {
    let category = key.split('.').next().unwrap();
    db.execute(&format!(
        "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
         VALUES ('{}', '{key}', '{value}', '{category}', {TIME}, {TIME})",
        id(key.bytes().map(usize::from).sum())
    ))
    .await;
}

#[tokio::test]
async fn the_subtitle_language_moves_unless_it_has() {
    let (old, new) = ("streaming.subtitle_language", "downloads.subtitle_language");
    let cases: [(&[&str], &[&str]); 4] = [
        (
            &[old],
            &["downloads.subtitle_language downloads from-streaming"],
        ),
        (
            &[old, new],
            &["downloads.subtitle_language downloads from-downloads"],
        ),
        (
            &[new],
            &["downloads.subtitle_language downloads from-downloads"],
        ),
        (&[], &[]),
    ];
    for backend in backends() {
        for (keys, expected) in cases {
            let db = Before::step(SUBTITLE_LANGUAGE, RELEASE, backend).await;
            let settings = "FROM config_settings WHERE key LIKE '%subtitle_language'";
            db.execute(&format!("DELETE {settings}")).await;
            for key in keys {
                let value = format!("from-{}", key.split('.').next().unwrap());
                add_setting(&db, key, &value).await;
            }
            db.run().await;
            let sql = format!("SELECT key || ' ' || category || ' ' || value {settings}");
            assert_eq!(
                db.column::<String>(&sql).await,
                expected,
                "{backend:?}: {keys:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_guid_that_is_a_hash_becomes_the_info_hash() {
    let hash = "0123456789abcdefABCDEF0123456789abcdef01";
    let lower = hash.to_lowercase();
    let cases = [
        (hash.to_owned(), Some(lower.as_str())),
        (format!("sha256:{hash}"), None),
        (format!("https://indexer.example.test/{hash}"), None),
        (hash[1..].to_owned(), None),
        (format!("{hash}0"), None),
        (format!("{}g", &hash[1..]), None),
        (format!("{hash}\n"), None),
    ];
    for backend in backends() {
        let db = Before::step(INFO_HASH, RELEASE, backend).await;
        for (n, (guid, _)) in cases.iter().enumerate() {
            db.execute(&format!(
                "INSERT INTO release_blacklist (id, indexer, guid, title, failure_reason, \
                 inserted_at) VALUES ('{}', 'Harbor Index', '{guid}', 'Tide', 'No seeds', {TIME})",
                id(n)
            ))
            .await;
        }
        db.run().await;
        for (n, (guid, expected)) in cases.iter().enumerate() {
            let found = text(&db, "release_blacklist", "info_hash", n).await;
            assert_eq!(found.as_deref(), *expected, "{backend:?}: {guid:?}");
            assert_eq!(
                text(&db, "release_blacklist", "guid", n).await.as_ref(),
                Some(guid)
            );
        }
    }
}

const SEEDED_PLUGIN: &str = "5eed0000-0000-4000-8000-000000000241";

#[tokio::test]
async fn every_plugin_gets_an_instance_with_its_rows() {
    for backend in backends() {
        let db = Before::step(PLUGIN_INSTANCES, RELEASE, backend).await;
        let plugins: Vec<String> = db
            .column("SELECT slug FROM plugin_configs ORDER BY 1")
            .await;
        assert!(plugins.len() > 1, "{plugins:?}");

        db.run().await;

        let of_plugins = "SELECT c.slug FROM plugin_instances i JOIN plugin_configs c \
             ON c.id = i.plugin_config_id AND c.slug = i.plugin_slug AND c.name = i.name \
             AND c.settings = i.settings AND i.schedule_failures = c.consecutive_schedule_failures \
             WHERE i.approved_endpoints = '[]' AND i.remote_accounts = '[]' ORDER BY 1";
        assert_eq!(
            db.column::<String>(of_plugins).await,
            plugins,
            "{backend:?}"
        );
        let instance =
            format!("(SELECT id FROM plugin_instances WHERE plugin_config_id = '{SEEDED_PLUGIN}')");
        let count =
            |table: &str| format!("SELECT count(*) FROM {table} WHERE instance_id = {instance}");
        assert_eq!(
            db.column::<i64>(&count("plugin_kv")).await,
            [2],
            "{backend:?}"
        );
        assert_eq!(
            db.column::<i64>(&count("plugin_logs")).await,
            [2],
            "{backend:?}"
        );
        // The status, and the first of the two users keeps the shared account.
        let links = "SELECT status || ' ' || coalesce(external_user_id, '-') || ' ' \
             || access_token || ' ' || role || ' ' || source FROM plugin_account_links ORDER BY id";
        assert_eq!(
            db.column::<String>(links).await,
            [
                "active - invented-251 user user_flow",
                "active tide-9 invented-252 user user_flow",
                "error - invented-253 user user_flow",
            ],
            "{backend:?}"
        );
    }
}

/// Two instances of a plugin may use the same key from now on.
#[tokio::test]
async fn store_keys_are_unique_per_instance() {
    for backend in backends() {
        let db = Before::step(PLUGIN_INSTANCES, RELEASE, backend).await;
        db.run().await;
        let (uuid, now) = match backend {
            Backend::Sqlite => ("", TIME),
            Backend::Postgres => ("uuid ", "now()"),
        };
        let add = |n: usize, instance: &str| {
            format!(
                "INSERT INTO plugin_kv (id, plugin_config_id, plugin_slug, key, instance_id, \
                 inserted_at, updated_at) SELECT {uuid}'{}', {uuid}'{SEEDED_PLUGIN}', \
                 'tide-notes', 'cursor', id, {now}, {now} FROM plugin_instances WHERE {instance}",
                id(n)
            )
        };
        db.execute(&add(0, "plugin_slug = 'simkl_sync'")).await;
        let repeated = add(1, "plugin_slug = 'tide-notes'");
        let refused = sea_orm::ConnectionTrait::execute_unprepared(db.db().conn(), &repeated).await;
        assert!(refused.is_err(), "{backend:?}");
    }
}

/// Removes the seeded servers, to look at one alone.
async fn plex_without_servers(backend: Backend) -> Before {
    let db = Before::step(PLEX, RELEASE, backend).await;
    db.execute(
        "DELETE FROM media_server_user_links; DELETE FROM media_server_configs; \
         DELETE FROM watch_sync_states; DELETE FROM remote_item_mappings",
    )
    .await;
    db
}

/// `columns` and `values` beside the ones every server has.
async fn add_server(db: &Before, n: usize, columns: &str, values: &str) {
    db.execute(&format!(
        "INSERT INTO media_server_configs (id, name, type, inserted_at, updated_at, {columns}) \
         VALUES ('{}', 'Plex {n}', 'plex', {TIME}, {TIME}, {values})",
        id(n)
    ))
    .await;
}

async fn add_link(db: &Before, n: usize, server: usize, user: usize, values: &str) {
    db.execute(&format!(
        "INSERT INTO media_server_user_links (id, media_server_config_id, user_id, inserted_at, \
         updated_at, remote_user_id, access_token, enabled) VALUES ('{}', '{}', \
         '5eed0000-0000-4000-8000-{user:012}', {TIME}, {TIME}, {values})",
        id(n),
        id(server)
    ))
    .await;
}

/// The instance settings and approved endpoints of a server with these columns.
async fn instance(backend: Backend, columns: &str, values: &str) -> (Value, Value) {
    let db = plex_without_servers(backend).await;
    add_server(&db, 0, columns, values).await;
    db.run().await;
    let plex = "FROM plugin_instances WHERE plugin_slug = 'plex'";
    let settings: Vec<String> = db.column(&format!("SELECT settings {plex}")).await;
    let endpoints: Vec<String> = db
        .column(&format!("SELECT approved_endpoints {plex}"))
        .await;
    let [settings] = settings.as_slice() else {
        panic!("{backend:?}: {settings:?}");
    };
    (
        serde_json::from_str(settings).unwrap(),
        serde_json::from_str(&endpoints[0]).unwrap(),
    )
}

#[tokio::test]
async fn plex_sync_settings_are_carried_over() {
    let cases = [
        ("NULL", "off", "bidirectional"),
        ("''", "off", "bidirectional"),
        (r#"'{"sync_watched":true'"#, "off", "bidirectional"),
        (r#"'["sync_watched"]'"#, "off", "bidirectional"),
        (r#"'{"sync_watched":true}'"#, "on", "bidirectional"),
        (
            r#"'{"sync_watched":"true","sync_watched_direction":"export"}'"#,
            "on",
            "export",
        ),
        (
            r#"'{"sync_watched":"yes","sync_watched_direction":"import"}'"#,
            "off",
            "import",
        ),
        (
            r#"'{"sync_watched":1,"sync_watched_direction":"sideways"}'"#,
            "off",
            "bidirectional",
        ),
    ];
    for backend in backends() {
        for (stored, sync, direction) in cases {
            let (settings, _) = instance(backend, "connection_settings", stored).await;
            let expected = json!({"sync_watched": sync, "sync_watched_direction": direction});
            assert_eq!(settings, expected, "{backend:?}: {stored}");
        }
    }
}

#[tokio::test]
async fn the_plugin_may_reach_every_address_of_a_plex_server() {
    let connections = json!([
        {"uri": "https://attic.example.test:32400"},
        {"uri": "http://10.0.0.5:32400"},
        {"uri": "not an address"},
        "https://ignored.example.test",
    ]);
    for backend in backends() {
        let values = format!(
            "' HTTPS://Attic.Example.test:32400/web ', {}",
            quoted(&connections.to_string())
        );
        let (settings, endpoints) = instance(backend, "url, connections", &values).await;
        assert_eq!(settings["url"], "HTTPS://Attic.Example.test:32400/web");
        assert_eq!(
            endpoints,
            json!([
                {"scheme": "https", "host": "attic.example.test", "port": 32400},
                {"scheme": "http", "host": "10.0.0.5", "port": 32400},
            ]),
            "{backend:?}"
        );
    }
}

/// `role user status token` of every Plex account link.
const PLEX_LINKS: &str = "SELECT role || ' ' || coalesce(CAST(user_id AS TEXT), '-') || ' ' \
     || status || ' ' || coalesce(access_token, '-') FROM plugin_account_links \
     WHERE plugin_slug = 'plex' ORDER BY role, 1";

#[tokio::test]
async fn plex_tokens_are_kept_and_never_logged() {
    let user = "5eed0000-0000-4000-8000-00000000000";
    let cases = [
        (
            "' owner-token ', 'server-token'",
            vec![
                "endpoint - active server-token",
                "owner - active owner-token",
            ],
        ),
        (
            "'owner-token', 'owner-token '",
            vec!["owner - active owner-token"],
        ),
        (
            "NULL, 'server-token'",
            vec!["endpoint - active server-token"],
        ),
        ("'  ', NULL", vec![]),
    ];
    for backend in backends() {
        for (tokens, credentials) in &cases {
            let db = plex_without_servers(backend).await;
            add_server(&db, 0, "token, server_access_token", tokens).await;
            add_link(&db, 0, 0, 1, "'77', 'user-token', true").await;
            add_link(&db, 1, 0, 2, "NULL, NULL, false").await;

            let log = db.run_logged().await;

            let mut expected: Vec<String> = credentials.iter().map(|&link| link.into()).collect();
            expected.push(format!("user {user}1 active user-token"));
            expected.push(format!("user {user}2 disabled -"));
            assert_eq!(
                db.column::<String>(PLEX_LINKS).await,
                expected,
                "{backend:?}: {tokens}"
            );
            assert!(!log.contains("token"), "{backend:?}: {log}");
            let left = "SELECT count(*) FROM media_server_configs";
            assert_eq!(db.column::<i64>(left).await, [0], "{backend:?}");
        }
    }
}

#[tokio::test]
async fn an_existing_plex_plugin_stays_turned_off() {
    for backend in backends() {
        let db = plex_without_servers(backend).await;
        db.execute(&format!(
            "INSERT INTO plugin_configs (id, slug, name, enabled, settings, source_url, \
             inserted_at, updated_at) VALUES ('{}', 'plex', 'My Plex', false, '{{}}', 'bundled', \
             {TIME}, {TIME})",
            id(9)
        ))
        .await;
        for n in 0..2 {
            add_server(&db, n, "enabled", if n == 0 { "NULL" } else { "false" }).await;
        }
        db.run().await;
        let plugin = "SELECT name || ' ' || CAST(CAST(enabled AS INTEGER) AS TEXT) \
             FROM plugin_configs WHERE slug = 'plex'";
        assert_eq!(
            db.column::<String>(plugin).await,
            ["My Plex 0"],
            "{backend:?}"
        );
        let instances = format!(
            "SELECT name || ' ' || CAST(CAST(enabled AS INTEGER) AS TEXT) FROM plugin_instances \
             WHERE plugin_config_id = '{}' ORDER BY name",
            id(9)
        );
        assert_eq!(
            db.column::<String>(&instances).await,
            ["Plex 0 1", "Plex 1 0"],
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn without_a_plex_server_nothing_is_added() {
    for backend in backends() {
        let db = Before::step(PLEX, RELEASE, backend).await;
        db.execute("DELETE FROM media_server_configs WHERE type = 'plex'")
            .await;
        let servers = "SELECT name FROM media_server_configs";
        assert_eq!(db.column::<String>(servers).await, ["Porch Jellyfin"]);
        db.run().await;
        assert_eq!(db.column::<String>(servers).await, ["Porch Jellyfin"]);
        let plex = "SELECT count(*) FROM plugin_configs WHERE slug = 'plex'";
        assert_eq!(db.column::<i64>(plex).await, [0], "{backend:?}");
    }
}

/// More entries than one statement holds, and a user's cursor among them.
#[tokio::test]
async fn a_long_plex_history_is_carried_over() {
    const ITEMS: usize = 1100;
    for backend in backends() {
        let db = plex_without_servers(backend).await;
        add_server(&db, 0, "token", "'owner-token'").await;
        add_link(&db, 0, 0, 1, "'77', 'user-token', true").await;
        let rows =
            |row: &dyn Fn(usize) -> String| (0..ITEMS).map(row).collect::<Vec<_>>().join(", ");
        db.execute(&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, inserted_at, \
             updated_at) VALUES {}",
            rows(&|n| format!(
                "('{}', '5eed0000-0000-4000-8000-000000000023', 7, {n}, {TIME}, {TIME})",
                id(n)
            ))
        ))
        .await;
        db.execute(&format!(
            "INSERT INTO remote_item_mappings (id, provider, provider_instance_id, episode_id, \
             remote_id, inserted_at, updated_at) VALUES {}",
            rows(&|n| format!(
                "('{0}', 'plex', '{1}', '{0}', 'key-{n}', {TIME}, {TIME})",
                id(n),
                id(0)
            ))
        ))
        .await;
        db.execute(&format!(
            "INSERT INTO watch_sync_states (id, user_id, provider, provider_instance_id, \
             episode_id, synced_watched, synced_at, inserted_at, updated_at) VALUES {}",
            rows(&|n| format!(
                "('{0}', '5eed0000-0000-4000-8000-000000000001', 'plex', '{1}', '{0}', true, \
                 '2025-06-01T12:{2:02}:{3:02}Z', {TIME}, {TIME})",
                id(n),
                id(0),
                n / 60,
                n % 60
            ))
        ))
        .await;

        db.run().await;

        let count = |key: &str| {
            format!(
                "SELECT count(*) FROM plugin_kv WHERE plugin_slug = 'plex' AND key LIKE '{key}'"
            )
        };
        let states = db.column::<i64>(&count("link/%/state/key-%")).await;
        assert_eq!(states, [i64::try_from(ITEMS).unwrap()], "{backend:?}");
        let cursor = "SELECT value FROM plugin_kv WHERE key LIKE 'link/%/cursor/pull'";
        // 2025-06-01T12:18:19Z
        assert_eq!(
            db.column::<String>(cursor).await,
            ["1748780299"],
            "{backend:?}"
        );
        for table in ["watch_sync_states", "remote_item_mappings"] {
            let left = format!("SELECT count(*) FROM {table}");
            assert_eq!(db.column::<i64>(&left).await, [0], "{backend:?}: {table}");
        }
    }
}

/// Two users on one Plex account, which only a missing index allows: an account
/// has one link, the first.
#[tokio::test]
async fn a_shared_plex_account_keeps_one_link() {
    for backend in backends() {
        let db = plex_without_servers(backend).await;
        db.execute("DROP INDEX media_server_user_links_config_remote_user_index")
            .await;
        add_server(&db, 0, "token", "'owner-token'").await;
        for user in [1, 2] {
            add_link(&db, user, 0, user, &format!("'77', 'user-{user}', true")).await;
        }
        db.run().await;
        let links: Vec<String> = db.column(PLEX_LINKS).await;
        assert_eq!(links.len(), 2, "{backend:?}: {links:?}");
        assert!(links[1].starts_with("user "), "{backend:?}: {links:?}");
        let kept: Vec<String> = db
            .column(
                "SELECT CAST(user_id AS TEXT) || ' ' || access_token FROM plugin_account_links \
                 WHERE plugin_slug = 'plex' AND external_user_id = '77'",
            )
            .await;
        let first = "5eed0000-0000-4000-8000-000000000001 user-1";
        assert_eq!(kept, [first], "{backend:?}");
    }
}

/// Elixir stopped its start on this. Left behind, the server would keep the
/// server from listing any media server.
#[tokio::test]
async fn a_plex_server_with_an_unreadable_switch_moves_turned_off() {
    let db = plex_without_servers(Backend::Sqlite).await;
    add_server(&db, 1, "token, enabled", "'owner-token', 'maybe'").await;
    add_link(&db, 2, 1, 1, "'77', 'user-token', true").await;

    let warnings = warnings(&db).await;

    let [warning] = warnings.as_slice() else {
        panic!("{warnings:?}");
    };
    assert!(
        warning.contains("media_server_configs") && warning.contains(&id(1)),
        "{warning}"
    );
    assert!(warning.contains("turned off"), "{warning}");
    assert!(!warning.contains("token"), "{warning}");
    let instances = "SELECT enabled FROM plugin_instances WHERE plugin_slug = 'plex'";
    assert_eq!(db.column::<i64>(instances).await, [0]);
    assert_eq!(db.column::<String>(PLEX_LINKS).await.len(), 2);
    let left = "SELECT count(*) FROM media_server_configs";
    assert_eq!(db.column::<i64>(left).await, [0]);
}

/// Elixir stopped its start on this. Only SQLite can hold it.
#[tokio::test]
async fn an_unreadable_plex_link_is_dropped_and_the_rest_moves() {
    let db = plex_without_servers(Backend::Sqlite).await;
    add_server(&db, 1, "token", "'owner-token'").await;
    add_link(&db, 2, 1, 1, "'77', 'user-token', 'maybe'").await;
    add_link(&db, 3, 1, 2, "'78', 'healthy-token', true").await;

    let warnings = warnings(&db).await;

    let [warning] = warnings.as_slice() else {
        panic!("{warnings:?}");
    };
    assert!(
        warning.contains("media_server_user_links") && warning.contains(&id(2)),
        "{warning}"
    );
    assert!(!warning.contains("token"), "{warning}");
    assert_eq!(
        db.column::<String>(PLEX_LINKS).await,
        [
            "owner - active owner-token",
            "user 5eed0000-0000-4000-8000-000000000002 active healthy-token"
        ]
    );
    let left = "SELECT (SELECT count(*) FROM media_server_configs) \
         + (SELECT count(*) FROM media_server_user_links)";
    assert_eq!(db.column::<i64>(left).await, [0]);
}

/// Only SQLite can hold it.
#[tokio::test]
async fn an_unreadable_plex_server_is_left_whole() {
    let db = plex_without_servers(Backend::Sqlite).await;
    add_server(&db, 1, "token, url", "'owner-token', X'FF'").await;
    add_link(&db, 2, 1, 1, "'77', 'user-token', 'maybe'").await;
    add_server(&db, 3, "token", "'other-token'").await;

    let warnings = warnings(&db).await;

    let [warning] = warnings.as_slice() else {
        panic!("{warnings:?}");
    };
    assert!(
        warning.contains("media_server_configs") && warning.contains(&id(1)),
        "{warning}"
    );
    assert!(
        warning.contains("set the Plex server up again"),
        "{warning}"
    );
    assert!(!warning.contains("token"), "{warning}");
    let left = "SELECT token FROM media_server_configs \
         UNION ALL SELECT access_token FROM media_server_user_links";
    assert_eq!(
        db.column::<String>(left).await,
        ["owner-token", "user-token"]
    );
    assert_eq!(
        db.column::<String>(PLEX_LINKS).await,
        ["owner - active other-token"]
    );
}

#[tokio::test]
async fn an_unreadable_watch_state_is_left_and_the_rest_moves() {
    let db = Before::step(PLEX, RELEASE, Backend::Sqlite).await;
    // The newest state of the first user, a mapped one and an ignored one.
    let at = |n: usize, time: &str| {
        format!(
            "UPDATE watch_sync_states SET synced_at = '{time}' \
             WHERE id = '5eed0000-0000-4000-8000-{n:012}';"
        )
    };
    db.execute(&(at(334, "yesterday") + &at(331, "2025-13-01T00:00:00Z")))
        .await;

    let warnings = warnings(&db).await;

    assert_eq!(warnings.len(), 2, "{warnings:?}");
    for (warning, n) in warnings.iter().zip([331, 334]) {
        assert!(warning.contains(&format!("{n:012}")), "{warning}");
    }
    let left: Vec<String> = db
        .column("SELECT substr(id, -3) FROM watch_sync_states WHERE provider = 'plex' ORDER BY id")
        .await;
    assert_eq!(left, ["331", "334"]);
    let kept = "SELECT substr(key, 42) || ' ' || substr(value, 1, 10) FROM plugin_kv \
         WHERE plugin_slug = 'plex' AND key LIKE 'link/%' AND key NOT LIKE '%uses_owner' \
         AND substr(key, 6, 36) = (SELECT id FROM plugin_account_links \
         WHERE external_user_id = '101') ORDER BY 1";
    let kept: Vec<String> = db.column(kept).await;
    assert_eq!(kept.len(), 2, "{kept:?}");
    // 2025-09-03T20:00:00Z, the newest of those that can be read.
    assert_eq!(kept[0], "/cursor/pull 1756929600");
    assert!(kept[1].starts_with("/state/2031 "), "{kept:?}");
}
