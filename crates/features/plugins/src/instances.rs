//! Plugin instances (`plugin_instances`, `Mydia.Plugins.Instance`,
//! `Mydia.Plugins.Instances`).

use chrono::{DateTime, Utc};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcMicros};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::configs;
use crate::entities::plugin_instances;
use crate::error::PluginError;
use crate::net_gate::Endpoint;

/// A decoded `plugin_instances` row.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceRecord {
    pub id: Uuid,
    pub plugin_config_id: Option<Uuid>,
    pub plugin_slug: String,
    pub name: String,
    pub enabled: bool,
    pub settings: Map<String, Value>,
    pub approved_endpoints: Vec<Endpoint>,
    pub remote_accounts: Vec<RemoteAccount>,
    pub last_scheduled_at: Option<DateTime<Utc>>,
    pub schedule_failures: i32,
    pub runtime_key: Option<String>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct RemoteAccount {
    pub id: String,
    pub name: String,
    pub admin: bool,
}

impl InstanceRecord {
    /// True for instances declared in YAML/env (they have a `runtime_key`).
    pub fn is_runtime(&self) -> bool {
        self.runtime_key.is_some()
    }

    pub fn from_model(m: plugin_instances::Model) -> Self {
        Self {
            id: m.id.0,
            plugin_config_id: m.plugin_config_id.map(|id| id.0),
            plugin_slug: m.plugin_slug,
            name: m.name,
            enabled: m.enabled,
            settings: parse_object(m.settings.as_deref()),
            approved_endpoints: parse_endpoints(m.approved_endpoints.as_deref()),
            remote_accounts: parse_remote_accounts(m.remote_accounts.as_deref()),
            last_scheduled_at: m.last_scheduled_at.map(|t| t.get()),
            schedule_failures: m.schedule_failures,
            runtime_key: m.runtime_key,
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }

    /// The config map injected into every guest call for this instance:
    /// the settings plus `instance_id`.
    pub fn config_for(&self) -> Map<String, Value> {
        let mut map = self.settings.clone();
        map.insert("instance_id".into(), Value::String(self.id.to_string()));
        map
    }
}

fn parse_object(raw: Option<&str>) -> Map<String, Value> {
    raw.and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default()
}

fn parse_endpoints(raw: Option<&str>) -> Vec<Endpoint> {
    raw.and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| match v {
            Value::Array(items) => Some(items),
            _ => None,
        })
        .map(|items| {
            items
                .into_iter()
                .filter_map(|item| endpoint_from_value(&item))
                .collect()
        })
        .unwrap_or_default()
}

fn endpoint_from_value(value: &Value) -> Option<Endpoint> {
    let scheme = value.get("scheme")?.as_str()?.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return None;
    }
    let host = value.get("host")?.as_str()?.to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let port = match value.get("port") {
        Some(Value::Number(n)) => n.as_u64().and_then(|p| u16::try_from(p).ok()),
        Some(Value::String(s)) => s.parse::<u16>().ok(),
        _ => None,
    }?;
    if port == 0 {
        return None;
    }
    Some(Endpoint { scheme, host, port })
}

fn endpoints_json(endpoints: &[Endpoint]) -> String {
    serde_json::to_string(
        &endpoints
            .iter()
            .map(|e| serde_json::json!({"scheme": e.scheme, "host": e.host, "port": e.port}))
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| "[]".to_owned())
}

fn parse_remote_accounts(raw: Option<&str>) -> Vec<RemoteAccount> {
    raw.and_then(|s| serde_json::from_str::<Vec<RemoteAccount>>(s).ok())
        .unwrap_or_default()
}

pub async fn list(db: &Db, slug: &str) -> Result<Vec<InstanceRecord>, PluginError> {
    let rows = plugin_instances::Entity::find()
        .filter(plugin_instances::Column::PluginSlug.eq(slug))
        .order_by_asc(plugin_instances::Column::Name)
        .order_by_asc(plugin_instances::Column::InsertedAt)
        .all(db.conn())
        .await?;
    Ok(rows.into_iter().map(InstanceRecord::from_model).collect())
}

pub async fn list_enabled(db: &Db, slug: &str) -> Result<Vec<InstanceRecord>, PluginError> {
    Ok(list(db, slug)
        .await?
        .into_iter()
        .filter(|i| i.enabled)
        .collect())
}

pub async fn get(db: &Db, id: Uuid) -> Result<Option<InstanceRecord>, PluginError> {
    Ok(plugin_instances::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await?
        .map(InstanceRecord::from_model))
}

pub async fn get_in_slug(
    db: &Db,
    slug: &str,
    id: Uuid,
) -> Result<Option<InstanceRecord>, PluginError> {
    Ok(get(db, id)
        .await?
        .filter(|instance| instance.plugin_slug == slug))
}

pub async fn find_runtime(
    db: &Db,
    slug: &str,
    key: &str,
) -> Result<Option<InstanceRecord>, PluginError> {
    Ok(plugin_instances::Entity::find()
        .filter(plugin_instances::Column::PluginSlug.eq(slug))
        .filter(plugin_instances::Column::RuntimeKey.eq(key))
        .one(db.conn())
        .await?
        .map(InstanceRecord::from_model))
}

fn is_multi_instance(config: Option<&configs::ConfigRecord>) -> bool {
    config
        .and_then(|c| c.manifest.as_ref())
        .and_then(|m| m.get("multi_instance"))
        .and_then(Value::as_bool)
        == Some(true)
}

/// The first instance of a slug, created on first use for single-instance
/// plugins. A `multi_instance` plugin has no default instance.
pub async fn default_instance(db: &Db, slug: &str) -> Result<Option<InstanceRecord>, PluginError> {
    let config = configs::get_by_slug(db, slug).await?;
    if is_multi_instance(config.as_ref()) {
        return Ok(None);
    }
    if let Some(instance) = plugin_instances::Entity::find()
        .filter(plugin_instances::Column::PluginSlug.eq(slug))
        .order_by_asc(plugin_instances::Column::InsertedAt)
        .one(db.conn())
        .await?
    {
        return Ok(Some(InstanceRecord::from_model(instance)));
    }
    let name = config
        .as_ref()
        .map(|c| c.name.clone())
        .unwrap_or_else(|| slug.to_owned());
    let settings = config
        .as_ref()
        .map(|c| c.settings.clone())
        .unwrap_or_default();
    create(
        db,
        slug,
        InstanceChanges {
            name: Some(name),
            settings: Some(settings),
            ..InstanceChanges::default()
        },
    )
    .await
    .map(Some)
}

pub async fn merge_default_settings(
    db: &Db,
    slug: &str,
    settings: &Map<String, Value>,
) -> Result<(), PluginError> {
    let Some(instance) = default_instance(db, slug).await? else {
        return Ok(());
    };
    let mut merged = instance.settings.clone();
    let before = merged.clone();
    for (k, v) in settings {
        merged.insert(k.clone(), v.clone());
    }
    if merged != before {
        update(
            db,
            &instance,
            InstanceChanges {
                settings: Some(merged),
                ..InstanceChanges::default()
            },
        )
        .await?;
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct InstanceChanges {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub settings: Option<Map<String, Value>>,
    pub approved_endpoints: Option<Vec<Endpoint>>,
    pub remote_accounts: Option<Vec<RemoteAccount>>,
    pub last_scheduled_at: Option<Option<DateTime<Utc>>>,
    pub schedule_failures: Option<i32>,
    pub runtime_key: Option<Option<String>>,
}

fn validate_instance(name: &str) -> Result<(), PluginError> {
    if name.trim().is_empty() {
        return Err(PluginError::invalid_config("name can't be blank"));
    }
    if name.chars().count() > 200 {
        return Err(PluginError::invalid_config(
            "name should be at most 200 character(s)",
        ));
    }
    Ok(())
}

pub async fn create(
    db: &Db,
    slug: &str,
    changes: InstanceChanges,
) -> Result<InstanceRecord, PluginError> {
    let name = changes.name.unwrap_or_default();
    validate_instance(&name)?;
    let config_id = configs::get_by_slug(db, slug).await?.map(|c| c.id);
    let now = UtcMicros::new(Utc::now());
    let active = plugin_instances::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        plugin_config_id: Set(config_id.map(DbUuid)),
        plugin_slug: Set(slug.to_owned()),
        name: Set(name),
        enabled: Set(changes.enabled.unwrap_or(true)),
        settings: Set(Some(
            serde_json::to_string(&changes.settings.unwrap_or_default())
                .unwrap_or_else(|_| "{}".to_owned()),
        )),
        approved_endpoints: Set(Some(endpoints_json(
            &changes.approved_endpoints.unwrap_or_default(),
        ))),
        remote_accounts: Set(Some(
            serde_json::to_string(&changes.remote_accounts.unwrap_or_default())
                .unwrap_or_else(|_| "[]".to_owned()),
        )),
        last_scheduled_at: Set(None),
        schedule_failures: Set(changes.schedule_failures.unwrap_or(0)),
        runtime_key: Set(changes.runtime_key.unwrap_or(None)),
        inserted_at: Set(now),
        updated_at: Set(now),
    };
    let inserted = active.insert(db.conn()).await.map_err(|e| {
        if matches!(
            e.sql_err(),
            Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
        ) {
            PluginError::conflict("runtime_key has already been taken")
        } else {
            PluginError::from(mydia_db::DbError::Query(e))
        }
    })?;
    Ok(InstanceRecord::from_model(inserted))
}

pub async fn update(
    db: &Db,
    instance: &InstanceRecord,
    changes: InstanceChanges,
) -> Result<InstanceRecord, PluginError> {
    let model = plugin_instances::Entity::find_by_id(DbUuid(instance.id))
        .one(db.conn())
        .await?
        .ok_or_else(|| PluginError::not_found("plugin instance not found"))?;
    let mut active: plugin_instances::ActiveModel = model.into();
    if let Some(name) = changes.name {
        validate_instance(&name)?;
        active.name = Set(name);
    }
    if let Some(enabled) = changes.enabled {
        active.enabled = Set(enabled);
    }
    if let Some(settings) = changes.settings {
        active.settings = Set(Some(
            serde_json::to_string(&settings).unwrap_or_else(|_| "{}".to_owned()),
        ));
    }
    if let Some(endpoints) = changes.approved_endpoints {
        active.approved_endpoints = Set(Some(endpoints_json(&endpoints)));
    }
    if let Some(accounts) = changes.remote_accounts {
        active.remote_accounts = Set(Some(
            serde_json::to_string(&accounts).unwrap_or_else(|_| "[]".to_owned()),
        ));
    }
    if let Some(last) = changes.last_scheduled_at {
        active.last_scheduled_at = Set(last.map(UtcMicros::new));
    }
    if let Some(failures) = changes.schedule_failures {
        active.schedule_failures = Set(failures);
    }
    if let Some(runtime_key) = changes.runtime_key {
        active.runtime_key = Set(runtime_key);
    }
    active.updated_at = Set(UtcMicros::new(Utc::now()));
    let updated = active.update(db.conn()).await?;
    Ok(InstanceRecord::from_model(updated))
}

pub async fn delete(db: &Db, instance: &InstanceRecord) -> Result<(), PluginError> {
    plugin_instances::Entity::delete_by_id(DbUuid(instance.id))
        .exec(db.conn())
        .await?;
    Ok(())
}

/// Approves additional endpoints, merging with existing ones (`uniq`).
pub async fn approve_endpoints(
    db: &Db,
    instance: &InstanceRecord,
    endpoints: Vec<Endpoint>,
) -> Result<InstanceRecord, PluginError> {
    let mut merged = instance.approved_endpoints.clone();
    for endpoint in endpoints {
        if !merged.contains(&endpoint) {
            merged.push(endpoint);
        }
    }
    update(
        db,
        instance,
        InstanceChanges {
            approved_endpoints: Some(merged),
            ..InstanceChanges::default()
        },
    )
    .await
}

pub async fn replace_endpoints(
    db: &Db,
    instance: &InstanceRecord,
    endpoints: Vec<Endpoint>,
) -> Result<InstanceRecord, PluginError> {
    let mut wanted: Vec<Endpoint> = Vec::with_capacity(endpoints.len());
    for endpoint in endpoints {
        if !wanted.contains(&endpoint) {
            wanted.push(endpoint);
        }
    }
    update(
        db,
        instance,
        InstanceChanges {
            approved_endpoints: Some(wanted),
            ..InstanceChanges::default()
        },
    )
    .await
}

pub async fn remove_endpoint(
    db: &Db,
    instance: &InstanceRecord,
    endpoint: &Endpoint,
) -> Result<InstanceRecord, PluginError> {
    let kept: Vec<Endpoint> = instance
        .approved_endpoints
        .iter()
        .filter(|e| *e != endpoint)
        .cloned()
        .collect();
    update(
        db,
        instance,
        InstanceChanges {
            approved_endpoints: Some(kept),
            ..InstanceChanges::default()
        },
    )
    .await
}

pub async fn set_remote_accounts(
    db: &Db,
    instance: &InstanceRecord,
    accounts: Vec<RemoteAccount>,
) -> Result<InstanceRecord, PluginError> {
    let normalized: Vec<RemoteAccount> = accounts
        .into_iter()
        .map(|a| RemoteAccount {
            id: a.id,
            name: a.name.chars().take(200).collect(),
            admin: a.admin,
        })
        .collect();
    update(
        db,
        instance,
        InstanceChanges {
            remote_accounts: Some(normalized),
            ..InstanceChanges::default()
        },
    )
    .await
}

/// Validates a raw endpoint input (`scheme`, `host`, `port`), normalizing it.
pub fn normalize_endpoint_input(
    scheme: &str,
    host: &str,
    port: &Value,
) -> Result<Endpoint, PluginError> {
    let scheme = scheme.trim().to_ascii_lowercase();
    let host = host.trim().to_ascii_lowercase();
    let port = match port {
        Value::Number(n) => n.as_u64().and_then(|p| u16::try_from(p).ok()),
        Value::String(s) => s.parse::<u16>().ok(),
        _ => None,
    };
    match (scheme.as_str(), host.is_empty(), port) {
        ("http" | "https", false, Some(port)) if port > 0 => Ok(Endpoint { scheme, host, port }),
        _ => Err(PluginError::invalid_request(format!(
            "invalid endpoint {scheme}://{host}:{}",
            port.map_or_else(|| "?".to_owned(), |p| p.to_string())
        ))),
    }
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "matches the Elixir helper shape"
)]
pub fn endpoint_label(endpoint: &Endpoint) -> String {
    endpoint.label()
}
