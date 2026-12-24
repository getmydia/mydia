//! Two small steps from August 2026.

use mydia_db::Backend;
use sea_orm::ConnectionTrait as _;
use serde_json::Value;

use super::json::{Documents, rewrite_in};
use super::{StepCtx, get};
use crate::StepError;

/// Marks the Plex servers whose accounts are linked as linked before, or the
/// links someone deleted would come back.
pub(super) async fn backfill_plex_links_seeded_at(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    const KEY: &str = "plex_links_seeded_at";
    let linked =
        "type = 'plex' AND id IN (SELECT media_server_config_id FROM media_server_user_links)";
    let servers = Documents::new(ctx, "media_server_configs", "connection_settings", linked);
    let now = ctx.now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    rewrite_in(servers.or_empty(), |settings| {
        let is_new = !settings.contains_key(KEY);
        if is_new {
            settings.insert(KEY.to_owned(), Value::from(now.as_str()));
        }
        is_new
    })
    .await
}

/// Lifts the limit of 255 characters that Ecto's `:string` has on PostgreSQL.
/// Oban and `ErrorTracker` own their tables.
pub(super) async fn widen_all_varchar_columns_to_text(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    if ctx.backend != Backend::Postgres {
        return Ok(());
    }
    let sql = r"SELECT format('ALTER TABLE %I ALTER COLUMN %I TYPE %s', c.table_name, c.column_name,
                  CASE c.data_type WHEN 'ARRAY' THEN 'text[]' ELSE 'text' END)
                FROM information_schema.columns AS c
                JOIN information_schema.tables AS t USING (table_schema, table_name)
                WHERE c.table_schema = current_schema() AND t.table_type = 'BASE TABLE'
                AND c.udt_name IN ('varchar', '_varchar') AND c.table_name <> 'schema_migrations'
                AND c.table_name NOT LIKE 'oban\_%' AND c.table_name NOT LIKE 'error\_tracker\_%'";
    for row in ctx.txn.query_all_raw(ctx.statement(sql, [])).await? {
        let alter: String = get(&row, 0)?;
        ctx.txn.execute_unprepared(&alter).await?;
    }
    Ok(())
}
