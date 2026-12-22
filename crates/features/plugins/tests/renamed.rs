//! The Assistant's move from the `assistant-openai` slug to `assistant`.
#![allow(clippy::unwrap_used, reason = "test: a setup failure must fail it")]

use std::collections::HashMap;
use std::path::PathBuf;

use mydia_config::{LoadOptions, load};
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_plugins::manifest::Manifest;
use mydia_plugins::renamed::migrations;
use mydia_plugins::runtime_config::load_declared;
use sea_orm::{ConnectionTrait, Statement};

const CONFIG: &str = "4951f013-5c08-5eb7-b816-97d3948d04e7";
const USER: &str = "d2432f96-d24d-5cfe-9a65-4aadc6736888";
const NOW: &str = "2026-08-18T21:01:36Z";

async fn count(db: &TestDb, table: &str, condition: &str) -> i64 {
    let conn = db.db().conn();
    conn.query_one_raw(Statement::from_string(
        conn.get_database_backend(),
        format!("SELECT count(*) FROM {table} WHERE {condition}"),
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get_by_index(0)
    .unwrap()
}

fn config_row(id: &str, slug: &str) -> String {
    format!(
        "INSERT INTO plugin_configs (id, slug, name, inserted_at, updated_at) \
         VALUES ('{id}', '{slug}', 'Assistant', '{NOW}', '{NOW}')"
    )
}

#[tokio::test]
async fn an_installed_assistant_keeps_its_data_under_the_new_slug() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let rows = [
            format!(
                "INSERT INTO users (id, role, inserted_at, updated_at) \
                 VALUES ('{USER}', 'admin', '{NOW}', '{NOW}')"
            ),
            config_row(CONFIG, "assistant-openai"),
            config_row("4951f013-5c08-5eb7-b816-97d3948d04e8", "plex"),
            format!(
                "INSERT INTO plugin_kv (id, plugin_config_id, plugin_slug, key, inserted_at, updated_at) \
                 VALUES ('{CONFIG}', '{CONFIG}', 'assistant-openai', 'chat', '{NOW}', '{NOW}')"
            ),
            format!(
                "INSERT INTO plugin_write_grants (id, plugin_slug, user_id, surface, scope, inserted_at, updated_at) \
                 VALUES ('{CONFIG}', 'assistant-openai', '{USER}', 'media:add', 'always', '{NOW}', '{NOW}')"
            ),
        ];
        execute_all(db.db(), &rows.each_ref().map(String::as_str)).await;

        mydia_db::migrate(db.db(), migrations()).await.unwrap();

        for (table, column) in [
            ("plugin_configs", "slug"),
            ("plugin_kv", "plugin_slug"),
            ("plugin_write_grants", "plugin_slug"),
        ] {
            assert_eq!(
                count(&db, table, &format!("{column} = 'assistant'")).await,
                1
            );
            assert_eq!(
                count(&db, table, &format!("{column} = 'assistant-openai'")).await,
                0
            );
        }
        assert_eq!(count(&db, "plugin_configs", "slug = 'plex'").await, 1);
    }
}

#[tokio::test]
async fn another_plugin_named_assistant_is_not_overwritten() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let rows = [
            config_row(CONFIG, "assistant-openai"),
            config_row("4951f013-5c08-5eb7-b816-97d3948d04e8", "assistant"),
        ];
        execute_all(db.db(), &rows.each_ref().map(String::as_str)).await;

        mydia_db::migrate(db.db(), migrations()).await.unwrap();

        assert_eq!(
            count(&db, "plugin_configs", "slug = 'assistant-openai'").await,
            1
        );
    }
}

#[tokio::test]
async fn the_old_slug_still_works_in_manifests_and_declared_settings() {
    let mut published: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../plugins-extra/assistant/manifest.json"
    ))
    .unwrap();
    assert_eq!(published["slug"], "assistant");
    published["slug"] = "assistant-openai".into();
    let manifest = Manifest::parse(&published).unwrap();
    assert_eq!(manifest.slug, "assistant");

    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::from([
            ("PLUGIN_0_SLUG".to_owned(), "assistant-openai".to_owned()),
            (
                "PLUGIN_0_SETTINGS".to_owned(),
                r#"{"model":"m"}"#.to_owned(),
            ),
        ]),
    };
    let declared = load_declared(&load(&opts, db.db()).await.unwrap()).unwrap();
    assert_eq!(declared.plugin_settings[0].slug, "assistant");
}
