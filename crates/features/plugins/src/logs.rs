//! Per-invocation plugin debug logs (`plugin_logs`, `Mydia.Plugins.Log`,
//! `Mydia.Plugins.Logs`).

use chrono::{DateTime, TimeDelta, Utc};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcMicros};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _, Set,
};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::entities::plugin_logs;
use crate::error::PluginError;

pub const SOURCES: &[&str] = &["guest", "wasi", "host"];
pub const LEVELS: &[&str] = &["debug", "info", "warn", "error"];
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LogRecord {
    pub id: Uuid,
    pub plugin_config_id: Option<Uuid>,
    pub slug: String,
    pub invocation_id: String,
    pub source: String,
    pub level: String,
    pub message: Option<String>,
    pub metadata: Value,
    pub test_run: bool,
    pub inserted_at: DateTime<Utc>,
    pub instance_id: Option<Uuid>,
}

impl LogRecord {
    pub fn from_model(m: plugin_logs::Model) -> Self {
        let metadata = m
            .metadata
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| serde_json::json!({}));
        Self {
            id: m.id.0,
            plugin_config_id: m.plugin_config_id.map(|u| u.0),
            slug: m.slug,
            invocation_id: m.invocation_id,
            source: m.source,
            level: m.level,
            message: m.message,
            metadata,
            test_run: m.test_run,
            inserted_at: m.inserted_at.get(),
            instance_id: m.instance_id.map(|u| u.0),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct NewLog {
    pub plugin_config_id: Option<Uuid>,
    pub slug: String,
    pub invocation_id: String,
    pub source: String,
    pub level: String,
    pub message: Option<String>,
    pub metadata: Option<Value>,
    pub test_run: bool,
    pub instance_id: Option<Uuid>,
}

/// Numeric rank of a level for threshold comparisons (debug=0 .. error=3).
pub fn level_rank(level: &str) -> u8 {
    match level {
        "debug" => 0,
        "info" => 1,
        "warn" => 2,
        "error" => 3,
        _ => 1,
    }
}

/// Sanitizes and caps a log message (`Log.changeset/2`).
pub fn clean_message(message: &str) -> String {
    let repaired: String = message
        .chars()
        .map(|c| if c == '\u{FFFD}' { '\u{FFFD}' } else { c })
        .collect();
    if repaired.len() <= MAX_MESSAGE_BYTES {
        return repaired;
    }
    let mut end = MAX_MESSAGE_BYTES;
    while !repaired.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} … [truncated]", &repaired[..end])
}

pub fn sanitize_bytes(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub async fn create(
    db: &Db,
    clock: &dyn mydia_core::clock::Clock,
    new: NewLog,
) -> Result<LogRecord, PluginError> {
    let metadata = new
        .metadata
        .unwrap_or_else(|| serde_json::json!({}))
        .to_string();
    let active = plugin_logs::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        plugin_config_id: Set(new.plugin_config_id.map(DbUuid)),
        slug: Set(new.slug),
        invocation_id: Set(new.invocation_id),
        source: Set(new.source),
        level: Set(new.level),
        message: Set(new.message.map(|m| clean_message(&m))),
        metadata: Set(Some(metadata)),
        test_run: Set(new.test_run),
        inserted_at: Set(UtcMicros::new(clock.now())),
        instance_id: Set(new.instance_id.map(DbUuid)),
    };
    let inserted = active.insert(db.conn()).await?;
    Ok(LogRecord::from_model(inserted))
}

/// Recent log rows for `slug`, newest first, with optional minimum level and
/// case-insensitive message substring filter.
pub async fn recent(
    db: &Db,
    slug: &str,
    min_level: Option<&str>,
    query: Option<&str>,
    limit: usize,
) -> Result<Vec<LogRecord>, PluginError> {
    let mut select = plugin_logs::Entity::find()
        .filter(plugin_logs::Column::Slug.eq(slug))
        .order_by_desc(plugin_logs::Column::InsertedAt)
        .order_by_desc(plugin_logs::Column::Id)
        .limit(limit as u64);
    if let Some(level) = min_level.filter(|l| *l != "debug") {
        let keep: Vec<String> = LEVELS
            .iter()
            .filter(|l| level_rank(l) >= level_rank(level))
            .map(|l| (*l).to_owned())
            .collect();
        select = select.filter(plugin_logs::Column::Level.is_in(keep));
    }
    if let Some(term) = query.map(str::trim).filter(|q| !q.is_empty()) {
        let pattern = format!("%{}%", term.to_lowercase());
        let p = match db.backend() {
            mydia_db::Backend::Sqlite => "?",
            mydia_db::Backend::Postgres => "$1",
        };
        let expr = Expr::cust_with_values(
            format!("lower(\"plugin_logs\".\"message\") LIKE {p}"),
            [sea_orm::Value::from(pattern)],
        );
        select = select.filter(expr);
    }
    let rows = select.all(db.conn()).await?;
    Ok(rows.into_iter().map(LogRecord::from_model).collect())
}

/// Prunes logs by age and per-plugin invocation cap (`Logs.prune/1`).
/// Returns the number of deleted rows.
pub async fn prune(
    db: &Db,
    now: DateTime<Utc>,
    max_age_days: i64,
    max_invocations_per_plugin: usize,
) -> Result<u64, PluginError> {
    let mut deleted: u64 = 0;
    if max_age_days > 0 {
        let cutoff = UtcMicros::new(now - TimeDelta::days(max_age_days));
        let result = plugin_logs::Entity::delete_many()
            .filter(plugin_logs::Column::InsertedAt.lt(cutoff))
            .exec(db.conn())
            .await?;
        deleted += result.rows_affected;
    }
    if max_invocations_per_plugin > 0 {
        let rows = plugin_logs::Entity::find().all(db.conn()).await?;
        let mut grouped: std::collections::HashMap<
            String,
            std::collections::HashMap<String, DateTime<Utc>>,
        > = std::collections::HashMap::new();
        for row in rows {
            let entry = grouped
                .entry(row.slug)
                .or_default()
                .entry(row.invocation_id)
                .or_insert_with(|| row.inserted_at.get());
            let at = row.inserted_at.get();
            if at > *entry {
                *entry = at;
            }
        }
        let mut stale: Vec<String> = Vec::new();
        for invocations in grouped.values() {
            let mut sorted: Vec<(&String, &DateTime<Utc>)> = invocations.iter().collect();
            sorted.sort_by(|a, b| b.1.cmp(a.1));
            for (invocation, _) in sorted.into_iter().skip(max_invocations_per_plugin) {
                stale.push(invocation.clone());
            }
        }
        for chunk in stale.chunks(900) {
            let result = plugin_logs::Entity::delete_many()
                .filter(plugin_logs::Column::InvocationId.is_in(chunk.iter().cloned()))
                .exec(db.conn())
                .await?;
            deleted += result.rows_affected;
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;

    #[test]
    fn message_is_capped_and_truncated() {
        let long = "a".repeat(MAX_MESSAGE_BYTES + 100);
        let clean = clean_message(&long);
        assert!(clean.len() <= MAX_MESSAGE_BYTES + 16);
        assert!(clean.ends_with("… [truncated]"));
    }

    #[test]
    fn level_rank_matches_elixir() {
        assert_eq!(level_rank("debug"), 0);
        assert_eq!(level_rank("info"), 1);
        assert_eq!(level_rank("warn"), 2);
        assert_eq!(level_rank("error"), 3);
        assert_eq!(level_rank("unknown"), 1);
    }
}
