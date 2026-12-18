//! Per-instance plugin store (`plugin_kv`, `Mydia.Plugins.Kv`).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use mydia_db::Backend;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcMicros};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _, Set,
};
use serde_json::Value;
use uuid::Uuid;

use crate::configs;
use crate::entities::plugin_kv;
use crate::error::{PluginError, PluginErrorType};
use crate::instances;
use crate::runtime_config::PluginSettings;

pub const MAX_VALUE_BYTES: usize = 64 * 1024;
pub const MAX_KEY_BYTES: usize = 512;
pub const MAX_BATCH: usize = 500;
pub const LIST_PAGE: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KvUsage {
    pub keys: i64,
    pub bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KvList {
    pub entries: Vec<(String, String)>,
    pub next_cursor: Option<String>,
}

pub async fn get(db: &Db, instance_id: Uuid, key: &str) -> Result<Option<String>, PluginError> {
    let row = plugin_kv::Entity::find()
        .filter(plugin_kv::Column::InstanceId.eq(DbUuid(instance_id)))
        .filter(plugin_kv::Column::Key.eq(key))
        .one(db.conn())
        .await?;
    Ok(row.and_then(|r| r.value))
}

pub async fn set(
    db: &Db,
    settings: &PluginSettings,
    instance_id: Uuid,
    key: &str,
    value: &str,
) -> Result<(), PluginError> {
    set_many(
        db,
        settings,
        instance_id,
        vec![(key.to_owned(), value.to_owned())],
    )
    .await
}

pub async fn set_many(
    db: &Db,
    settings: &PluginSettings,
    instance_id: Uuid,
    entries: Vec<(String, String)>,
) -> Result<(), PluginError> {
    if entries.is_empty() {
        return Ok(());
    }
    // Dedupe last wins (preserve last occurrence order).
    let mut deduped: Vec<(String, String)> = Vec::new();
    for entry in entries.into_iter().rev() {
        if !deduped.iter().any(|(k, _)| *k == entry.0) {
            deduped.push(entry);
        }
    }
    deduped.reverse();
    if deduped.len() > MAX_BATCH {
        return Err(PluginError::invalid_request(format!(
            "batch exceeds {MAX_BATCH} entries"
        )));
    }
    for (key, value) in &deduped {
        if key.is_empty() {
            return Err(PluginError::invalid_request(
                "kv key must be a non-empty string",
            ));
        }
        if key.len() > MAX_KEY_BYTES {
            return Err(PluginError::invalid_request(format!(
                "key exceeds {MAX_KEY_BYTES}-byte limit"
            )));
        }
        if value.len() > MAX_VALUE_BYTES {
            return Err(PluginError::invalid_request(format!(
                "value exceeds {MAX_VALUE_BYTES}-byte limit"
            )));
        }
    }
    let Some(instance) = instances::get(db, instance_id).await? else {
        return Err(PluginError::not_found(format!(
            "plugin instance {instance_id} does not exist"
        )));
    };
    let Some(config) = configs::get_by_slug(db, &instance.plugin_slug).await? else {
        return Err(PluginError::not_found(format!(
            "plugin {} is not installed",
            instance.plugin_slug
        )));
    };
    let max_keys = settings.store_max_keys.max(0);
    let max_bytes = settings.store_max_bytes.max(0);
    let now = UtcMicros::new(Utc::now());
    let entries_for_txn = deduped;
    let plugin_slug = instance.plugin_slug.clone();
    let txn_slug = plugin_slug.clone();
    db.write_txn(move |txn| {
        Box::pin(async move {
            let err = |e: sea_orm::DbErr| mydia_db::DbError::Query(e);
            let keys: Vec<String> = entries_for_txn.iter().map(|(k, _)| k.clone()).collect();
            let existing = plugin_kv::Entity::find()
                .filter(plugin_kv::Column::InstanceId.eq(DbUuid(instance_id)))
                .filter(plugin_kv::Column::Key.is_in(keys.iter().cloned()))
                .all(txn)
                .await
                .map_err(err)?;
            let existing_sizes: std::collections::HashMap<String, i64> = existing
                .iter()
                .map(|r| (r.key.clone(), r.size_bytes))
                .collect();
            let new_keys = entries_for_txn
                .iter()
                .filter(|(k, _)| !existing_sizes.contains_key(k))
                .count() as i64;
            let delta_bytes: i64 = entries_for_txn
                .iter()
                .map(|(k, v)| {
                    let size = (k.len() + v.len()) as i64;
                    size - existing_sizes.get(k).copied().unwrap_or(0)
                })
                .sum();
            let usage = usage_in(txn, instance_id).await.map_err(err)?;
            if new_keys > 0 && usage.keys + new_keys > max_keys {
                return Err(mydia_db::DbError::Query(sea_orm::DbErr::Custom(format!(
                    "store quota exceeded: {max_keys} keys per instance"
                ))));
            }
            if delta_bytes > 0 && usage.bytes + delta_bytes > max_bytes {
                return Err(mydia_db::DbError::Query(sea_orm::DbErr::Custom(format!(
                    "store quota exceeded: {max_bytes} bytes per instance"
                ))));
            }
            for (key, value) in &entries_for_txn {
                let size = (key.len() + value.len()) as i64;
                let existing_row = plugin_kv::Entity::find()
                    .filter(plugin_kv::Column::InstanceId.eq(DbUuid(instance_id)))
                    .filter(plugin_kv::Column::Key.eq(key.as_str()))
                    .one(txn)
                    .await
                    .map_err(err)?;
                if let Some(row) = existing_row {
                    let mut active: plugin_kv::ActiveModel = row.into();
                    active.value = Set(Some(value.clone()));
                    active.size_bytes = Set(size);
                    active.updated_at = Set(now);
                    active.update(txn).await.map_err(err)?;
                } else {
                    plugin_kv::ActiveModel {
                        id: Set(DbUuid(Uuid::new_v4())),
                        plugin_config_id: Set(DbUuid(config.id)),
                        plugin_slug: Set(txn_slug.clone()),
                        key: Set(key.clone()),
                        value: Set(Some(value.clone())),
                        inserted_at: Set(now),
                        updated_at: Set(now),
                        instance_id: Set(Some(DbUuid(instance_id))),
                        size_bytes: Set(size),
                    }
                    .insert(txn)
                    .await
                    .map_err(err)?;
                }
            }
            Ok(())
        })
    })
    .await
    .map_err(|error| match error {
        mydia_db::DbError::Query(sea_orm::DbErr::Custom(message))
            if message.starts_with("store quota exceeded") =>
        {
            PluginError::new(PluginErrorType::CapabilityDenied, message)
        }
        mydia_db::DbError::Query(err) if mydia_db::is_foreign_key_violation(&err) => {
            PluginError::not_found(format!("plugin {plugin_slug} is not installed"))
        }
        other => PluginError::from(other),
    })
}

pub async fn delete(db: &Db, instance_id: Uuid, key: &str) -> Result<(), PluginError> {
    plugin_kv::Entity::delete_many()
        .filter(plugin_kv::Column::InstanceId.eq(DbUuid(instance_id)))
        .filter(plugin_kv::Column::Key.eq(key))
        .exec(db.conn())
        .await?;
    Ok(())
}

/// Lists up to [`LIST_PAGE`] entries whose key starts with `prefix`, after
/// the opaque cursor.
pub async fn list(
    db: &Db,
    instance_id: Uuid,
    prefix: &str,
    cursor: Option<&str>,
) -> Result<KvList, PluginError> {
    let after = decode_cursor(cursor)?;
    let backend = db.backend();
    let mut query = plugin_kv::Entity::find()
        .filter(plugin_kv::Column::InstanceId.eq(DbUuid(instance_id)))
        .order_by_asc(plugin_kv::Column::Key)
        .limit((LIST_PAGE + 1) as u64);
    if !prefix.is_empty() {
        let len = prefix.chars().count() as i64;
        let (p1, p2) = placeholders(backend, 2);
        let expr = Expr::cust_with_values(
            format!("substr(\"plugin_kv\".\"key\", 1, CAST({p1} AS INTEGER)) = {p2}"),
            [
                sea_orm::Value::from(len),
                sea_orm::Value::from(prefix.to_owned()),
            ],
        );
        query = query.filter(expr);
    }
    if let Some(after_key) = after {
        query = query.filter(plugin_kv::Column::Key.gt(after_key));
    }
    let rows = query.all(db.conn()).await?;
    let more = rows.len() > LIST_PAGE;
    let page: Vec<(String, String)> = rows
        .into_iter()
        .take(LIST_PAGE)
        .map(|r| (r.key, r.value.unwrap_or_default()))
        .collect();
    let next_cursor = if more {
        page.last().map(|(key, _)| encode_cursor(key))
    } else {
        None
    };
    Ok(KvList {
        entries: page,
        next_cursor,
    })
}

fn placeholders(backend: Backend, count: usize) -> (String, String) {
    match backend {
        Backend::Sqlite => ("?".to_owned(), "?".to_owned()),
        Backend::Postgres => {
            let _ = count;
            ("$1".to_owned(), "$2".to_owned())
        }
    }
}

pub async fn delete_prefix(db: &Db, instance_id: Uuid, prefix: &str) -> Result<u64, PluginError> {
    if prefix.is_empty() {
        return Ok(0);
    }
    let backend = db.backend();
    let len = prefix.chars().count() as i64;
    let (p1, p2) = placeholders(backend, 2);
    let expr = Expr::cust_with_values(
        format!("substr(\"plugin_kv\".\"key\", 1, CAST({p1} AS INTEGER)) = {p2}"),
        [
            sea_orm::Value::from(len),
            sea_orm::Value::from(prefix.to_owned()),
        ],
    );
    let result = plugin_kv::Entity::delete_many()
        .filter(plugin_kv::Column::InstanceId.eq(DbUuid(instance_id)))
        .filter(expr)
        .exec(db.conn())
        .await?;
    Ok(result.rows_affected)
}

pub async fn delete_link_prefix(
    db: &Db,
    instance_id: Uuid,
    link_id: Uuid,
) -> Result<u64, PluginError> {
    let a = delete_prefix(db, instance_id, &format!("link/{link_id}/")).await?;
    let b = delete_prefix(db, instance_id, &format!("conn/{link_id}/")).await?;
    Ok(a + b)
}

pub async fn usage(db: &Db, instance_id: Uuid) -> Result<KvUsage, PluginError> {
    usage_in(db.conn(), instance_id)
        .await
        .map_err(PluginError::from)
}

async fn usage_in<C: sea_orm::ConnectionTrait>(
    conn: &C,
    instance_id: Uuid,
) -> Result<KvUsage, sea_orm::DbErr> {
    let rows = plugin_kv::Entity::find()
        .filter(plugin_kv::Column::InstanceId.eq(DbUuid(instance_id)))
        .all(conn)
        .await?;
    let keys = rows.len() as i64;
    let bytes = rows.iter().map(|r| r.size_bytes).sum();
    Ok(KvUsage { keys, bytes })
}

fn encode_cursor(key: &str) -> String {
    URL_SAFE_NO_PAD.encode(key.as_bytes())
}

fn decode_cursor(cursor: Option<&str>) -> Result<Option<String>, PluginError> {
    let Some(cursor) = cursor.filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    let bytes = URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| PluginError::invalid_request("malformed kv-list cursor"))?;
    let key = String::from_utf8(bytes)
        .map_err(|_| PluginError::invalid_request("malformed kv-list cursor"))?;
    Ok(Some(key))
}

/// Read the effective store quotas from a config handle.
pub fn quotas(settings: &PluginSettings) -> (i64, i64) {
    (settings.store_max_keys, settings.store_max_bytes)
}

/// Keep Value import used by helpers.
pub fn json_value(key: &str, value: &str) -> Value {
    serde_json::json!({"key": key, "value": value})
}
