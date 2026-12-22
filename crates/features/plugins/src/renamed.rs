//! Official plugins whose slug changed after release.
//!
//! The Assistant was published as `assistant-openai`, though it works with any
//! provider. Its installed rows move to the new slug once, in [`migrations`].
//! [`current_slug`] keeps the old one working where it still arrives from
//! outside: a published index, a sideloaded manifest or a declared setting.

use mydia_db::Migration;
use sea_orm::{ConnectionTrait, DbErr, Statement};
use sea_orm_migration::{MigrationName, MigrationTrait, SchemaManager};

const OLD_ASSISTANT: &str = "assistant-openai";
const ASSISTANT: &str = "assistant";

/// The slug a plugin is installed under today.
pub fn current_slug(slug: &str) -> &str {
    if slug == OLD_ASSISTANT {
        ASSISTANT
    } else {
        slug
    }
}

/// The slug a plugin was installed under before it was renamed.
pub fn previous_slug(slug: &str) -> Option<&'static str> {
    (slug == ASSISTANT).then_some(OLD_ASSISTANT)
}

pub fn migrations() -> Vec<Migration> {
    vec![Migration {
        name: "20261222160000_rename_assistant_plugin".to_owned(),
        migration: Box::new(RenameAssistant),
    }]
}

struct RenameAssistant;

impl MigrationName for RenameAssistant {
    fn name(&self) -> &'static str {
        "rename_assistant_plugin"
    }
}

/// Every table that names a plugin by slug, and the column holding it.
const SLUG_COLUMNS: [(&str, &str); 10] = [
    ("plugin_configs", "slug"),
    ("plugin_logs", "slug"),
    ("plugin_kv", "plugin_slug"),
    ("plugin_instances", "plugin_slug"),
    ("plugin_account_links", "plugin_slug"),
    ("plugin_write_grants", "plugin_slug"),
    ("plugin_pending_writes", "plugin_slug"),
    ("plugin_write_journal", "plugin_slug"),
    ("plugin_shelves", "plugin_slug"),
    ("plugin_shelf_dismissals", "plugin_slug"),
];

#[async_trait::async_trait]
impl MigrationTrait for RenameAssistant {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        let taken = conn
            .query_one_raw(Statement::from_string(
                conn.get_database_backend(),
                format!(
                    "SELECT slug FROM plugin_configs WHERE slug = '{ASSISTANT}' \
                     UNION SELECT plugin_slug FROM plugin_instances \
                     WHERE plugin_slug = '{ASSISTANT}'"
                ),
            ))
            .await?;
        if taken.is_some() {
            tracing::warn!(
                "another plugin already uses the slug {ASSISTANT}; leaving {OLD_ASSISTANT} as it is"
            );
            return Ok(());
        }
        for (table, column) in SLUG_COLUMNS {
            conn.execute_unprepared(&format!(
                "UPDATE {table} SET {column} = '{ASSISTANT}' WHERE {column} = '{OLD_ASSISTANT}'"
            ))
            .await?;
        }
        conn.execute_unprepared(&format!(
            "UPDATE events SET actor_id = '{ASSISTANT}' \
             WHERE actor_type = 'system' AND actor_id = '{OLD_ASSISTANT}'"
        ))
        .await?;
        // `plugin:<slug>` or `plugin:<slug>:<instance>`.
        conn.execute_unprepared(&format!(
            "UPDATE playback_progress SET last_write_origin = \
             replace(last_write_origin, 'plugin:{OLD_ASSISTANT}', 'plugin:{ASSISTANT}') \
             WHERE last_write_origin = 'plugin:{OLD_ASSISTANT}' \
             OR last_write_origin LIKE 'plugin:{OLD_ASSISTANT}:%'"
        ))
        .await?;
        Ok(())
    }
}
