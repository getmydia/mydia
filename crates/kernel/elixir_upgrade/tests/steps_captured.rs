//! Captured steps that do not replay exactly what Elixir sent.

use mydia_db::Backend;
use mydia_db::harness::backends;

use crate::step::{Before, TIME, id};

const INDEXER_BASE_URL: i64 = 20_260_119_194_743;

/// Elixir copied the columns by position, in another order, and failed on
/// every SQLite database with an indexer.
#[tokio::test]
async fn an_indexer_keeps_its_values() {
    for backend in backends() {
        let db = Before::step(INDEXER_BASE_URL, "0.7.4", backend).await;
        let user = id(1);
        db.execute(&format!(
            "INSERT INTO users (id, username, role, inserted_at, updated_at) \
             VALUES ('{user}', 'invented', 'admin', {TIME}, {TIME})"
        ))
        .await;
        db.execute(&format!(
            "INSERT INTO indexer_configs (id, name, type, enabled, priority, base_url, api_key, \
             indexer_ids, categories, rate_limit, connection_settings, env_name, updated_by_id, \
             inserted_at, updated_at) \
             VALUES ('{}', 'Invented Jackett', 'jackett', {}, 7, 'http://jackett.example.test', \
             'invented', '[\"1\",\"2\"]', '[\"2000\"]', 30, '{{}}', 'SHORE', '{user}', \
             '2025-06-02T12:00:00Z', '2025-06-03T12:00:00Z')",
            id(2),
            match backend {
                Backend::Sqlite => "0",
                Backend::Postgres => "false",
            },
        ))
        .await;
        let row = format!(
            "SELECT concat_ws(' | ', id, name, type, enabled, priority, base_url, api_key, \
             indexer_ids, categories, rate_limit, connection_settings, env_name, updated_by_id, \
             inserted_at, updated_at) \
             FROM indexer_configs WHERE id = '{}'",
            id(2)
        );
        let before: Vec<String> = db.column(&row).await;
        assert_eq!(before.len(), 1);

        db.run().await;

        assert_eq!(db.column::<String>(&row).await, before, "{backend:?}");
        db.execute(&format!(
            "UPDATE indexer_configs SET base_url = NULL WHERE id = '{}'",
            id(2)
        ))
        .await;
    }
}
