//! Installed plugin configuration rows (`plugin_configs`,
//! `Mydia.Settings.PluginConfig` and the `ServiceConfigs` plugin functions).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use mydia_config::ConfigHandle;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::entities::plugin_configs;
use crate::error::PluginError;

/// A decoded `plugin_configs` row.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigRecord {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub version: Option<String>,
    pub enabled: bool,
    pub priority: i32,
    pub settings: Map<String, Value>,
    pub granted_capabilities: Map<String, Value>,
    pub role_ceilings: Map<String, Value>,
    pub source_url: Option<String>,
    pub plugin_source_id: Option<Uuid>,
    pub integrity_hash: Option<String>,
    pub manifest: Option<Value>,
    pub wasm_module: Option<Vec<u8>>,
    pub last_scheduled_at: Option<DateTime<Utc>>,
    pub consecutive_schedule_failures: i32,
    pub updated_by_id: Option<Uuid>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ConfigRecord {
    pub fn from_model(m: plugin_configs::Model) -> Self {
        Self {
            id: m.id.0,
            slug: m.slug,
            name: m.name,
            version: m.version,
            enabled: m.enabled.unwrap_or(false),
            priority: m.priority.unwrap_or(1),
            settings: parse_map(m.settings.as_deref()),
            granted_capabilities: parse_map(m.granted_capabilities.as_deref()),
            role_ceilings: parse_map(m.role_ceilings.as_deref()),
            source_url: m.source_url,
            plugin_source_id: m.plugin_source_id.map(|id| id.0),
            integrity_hash: m.integrity_hash,
            manifest: m
                .manifest
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok()),
            wasm_module: m.wasm_module,
            last_scheduled_at: m.last_scheduled_at.map(|t| t.get()),
            consecutive_schedule_failures: m.consecutive_schedule_failures,
            updated_by_id: m.updated_by_id.map(|id| id.0),
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }

    pub fn delivery(&self) -> crate::plugin::Delivery {
        match self.settings.get("delivery").and_then(Value::as_str) {
            Some("durable") => crate::plugin::Delivery::Durable,
            _ => crate::plugin::Delivery::Inline,
        }
    }
}

pub fn parse_map(raw: Option<&str>) -> Map<String, Value> {
    raw.filter(|s| !s.trim().is_empty())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default()
}

fn encode_map(map: &Map<String, Value>) -> Option<String> {
    serde_json::to_string(map).ok()
}

fn encode_json(value: &Value) -> Option<String> {
    serde_json::to_string(value).ok()
}

/// Fields accepted by a create/update (`PluginConfig.changeset/2`).
#[derive(Debug, Clone, Default)]
pub struct ConfigChanges {
    pub slug: Option<String>,
    pub name: Option<String>,
    pub version: Option<String>,
    pub enabled: Option<bool>,
    pub priority: Option<i32>,
    pub settings: Option<Map<String, Value>>,
    pub granted_capabilities: Option<Map<String, Value>>,
    pub role_ceilings: Option<Map<String, Value>>,
    pub source_url: Option<String>,
    pub plugin_source_id: Option<Option<Uuid>>,
    pub integrity_hash: Option<Option<String>>,
    pub manifest: Option<Option<Value>>,
    pub wasm_module: Option<Option<Vec<u8>>>,
    pub updated_by_id: Option<Option<Uuid>>,
}

/// `PluginConfig.changeset/2` validation.
pub fn validate_config(slug: &str, name: &str, priority: i32) -> Result<(), PluginError> {
    if slug.trim().is_empty() {
        return Err(PluginError::invalid_config("slug can't be blank"));
    }
    if name.trim().is_empty() {
        return Err(PluginError::invalid_config("name can't be blank"));
    }
    let valid_slug = {
        let mut chars = slug.chars();
        match chars.next() {
            Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {
                chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
            }
            _ => false,
        }
    };
    if !valid_slug {
        return Err(PluginError::invalid_config(
            "slug must be lowercase alphanumeric with - or _",
        ));
    }
    if priority <= 0 {
        return Err(PluginError::invalid_config(
            "priority must be greater than 0",
        ));
    }
    Ok(())
}

pub async fn list_db_configs(db: &Db) -> Result<Vec<ConfigRecord>, PluginError> {
    let rows = plugin_configs::Entity::find()
        .order_by_asc(plugin_configs::Column::Slug)
        .all(db.conn())
        .await?;
    Ok(rows.into_iter().map(ConfigRecord::from_model).collect())
}

pub async fn get_by_slug(db: &Db, slug: &str) -> Result<Option<ConfigRecord>, PluginError> {
    Ok(plugin_configs::Entity::find()
        .filter(plugin_configs::Column::Slug.eq(slug))
        .one(db.conn())
        .await?
        .map(ConfigRecord::from_model))
}

pub async fn get_by_id(db: &Db, id: Uuid) -> Result<Option<ConfigRecord>, PluginError> {
    Ok(plugin_configs::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await?
        .map(ConfigRecord::from_model))
}

pub async fn create_config(db: &Db, changes: ConfigChanges) -> Result<ConfigRecord, PluginError> {
    let slug = changes.slug.clone().unwrap_or_default();
    let name = changes.name.clone().unwrap_or_default();
    let priority = changes.priority.unwrap_or(1);
    validate_config(&slug, &name, priority)?;
    let now = UtcSeconds::new(Utc::now());
    let active = plugin_configs::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        slug: Set(slug),
        name: Set(name),
        version: Set(changes.version),
        enabled: Set(Some(changes.enabled.unwrap_or(false))),
        priority: Set(Some(priority)),
        settings: Set(changes.settings.as_ref().and_then(encode_map)),
        granted_capabilities: Set(changes.granted_capabilities.as_ref().and_then(encode_map)),
        source_url: Set(changes.source_url),
        integrity_hash: Set(changes.integrity_hash.unwrap_or(None)),
        updated_by_id: Set(changes.updated_by_id.unwrap_or(None).map(DbUuid)),
        inserted_at: Set(now),
        updated_at: Set(now),
        wasm_module: Set(changes.wasm_module.unwrap_or(None)),
        manifest: Set(changes
            .manifest
            .unwrap_or(None)
            .and_then(|v| encode_json(&v))),
        last_scheduled_at: Set(None),
        consecutive_schedule_failures: Set(0),
        role_ceilings: Set(changes.role_ceilings.as_ref().and_then(encode_map)),
        plugin_source_id: Set(changes.plugin_source_id.unwrap_or(None).map(DbUuid)),
    };
    let inserted = active.insert(db.conn()).await.map_err(|e| {
        if is_unique_violation(&e) {
            PluginError::conflict("slug has already been taken")
        } else {
            PluginError::from(mydia_db::DbError::Query(e))
        }
    })?;
    Ok(ConfigRecord::from_model(inserted))
}

pub async fn update_config(
    db: &Db,
    record: &ConfigRecord,
    changes: &ConfigChanges,
) -> Result<ConfigRecord, PluginError> {
    let slug = changes.slug.clone().unwrap_or_else(|| record.slug.clone());
    let name = changes.name.clone().unwrap_or_else(|| record.name.clone());
    let priority = changes.priority.unwrap_or(record.priority);
    validate_config(&slug, &name, priority)?;
    let existing = plugin_configs::Entity::find_by_id(DbUuid(record.id))
        .one(db.conn())
        .await?
        .ok_or_else(|| {
            PluginError::not_found(format!("no installed plugin for slug {}", record.slug))
        })?;
    let mut active: plugin_configs::ActiveModel = existing.into();
    active.slug = Set(slug);
    active.name = Set(name);
    active.priority = Set(Some(priority));
    if let Some(v) = &changes.version {
        active.version = Set(Some(v.clone()));
    }
    if let Some(v) = changes.enabled {
        active.enabled = Set(Some(v));
    }
    if let Some(v) = &changes.settings {
        active.settings = Set(encode_map(v));
    }
    if let Some(v) = &changes.granted_capabilities {
        active.granted_capabilities = Set(encode_map(v));
    }
    if let Some(v) = &changes.role_ceilings {
        active.role_ceilings = Set(encode_map(v));
    }
    if let Some(v) = &changes.source_url {
        active.source_url = Set(Some(v.clone()));
    }
    if let Some(v) = changes.plugin_source_id {
        active.plugin_source_id = Set(v.map(DbUuid));
    }
    if let Some(v) = &changes.integrity_hash {
        active.integrity_hash = Set(v.clone());
    }
    if let Some(v) = &changes.manifest {
        active.manifest = Set(v.as_ref().and_then(encode_json));
    }
    if let Some(v) = &changes.wasm_module {
        active.wasm_module = Set(v.clone());
    }
    if let Some(v) = changes.updated_by_id {
        active.updated_by_id = Set(v.map(DbUuid));
    }
    active.updated_at = Set(UtcSeconds::new(Utc::now()));
    let updated = active.update(db.conn()).await.map_err(|e| {
        if is_unique_violation(&e) {
            PluginError::conflict("slug has already been taken")
        } else {
            PluginError::from(mydia_db::DbError::Query(e))
        }
    })?;
    Ok(ConfigRecord::from_model(updated))
}

/// Insert or update by slug (`ServiceConfigs.upsert_plugin_config/1`).
pub async fn upsert_by_slug(db: &Db, changes: ConfigChanges) -> Result<ConfigRecord, PluginError> {
    let slug = changes.slug.clone().unwrap_or_default();
    match get_by_slug(db, &slug).await? {
        Some(existing) => update_config(db, &existing, &changes).await,
        None => create_config(db, changes).await,
    }
}

pub async fn delete_config(db: &Db, record: &ConfigRecord) -> Result<(), PluginError> {
    plugin_configs::Entity::delete_by_id(DbUuid(record.id))
        .exec(db.conn())
        .await?;
    Ok(())
}

fn is_unique_violation(err: &sea_orm::DbErr) -> bool {
    matches!(
        err.sql_err(),
        Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
    )
}

/// `Sources.origin/1`: where an installed plugin came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Bundled,
    Sideloaded,
    Official,
    Source(Uuid),
    Removed,
    Unknown,
}

impl Origin {
    pub fn of(record: &ConfigRecord, official_url: &str) -> Self {
        if record.source_url.as_deref() == Some("bundled") {
            return Self::Bundled;
        }
        if record
            .source_url
            .as_deref()
            .is_some_and(|u| u.starts_with("file://"))
        {
            return Self::Sideloaded;
        }
        if let Some(id) = record.plugin_source_id {
            return Self::Source(id);
        }
        if let Some(url) = record.source_url.as_deref() {
            let official_host = url::Url::parse(official_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned));
            let host = url::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned));
            if host.is_some() && host == official_host {
                return Self::Official;
            }
            return Self::Removed;
        }
        if record.source_url.is_none() && record.plugin_source_id.is_none() {
            return Self::Unknown;
        }
        Self::Removed
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bundled => "bundled",
            Self::Sideloaded => "sideloaded",
            Self::Official => "official",
            Self::Source(_) => "source",
            Self::Removed => "removed",
            Self::Unknown => "unknown",
        }
    }
}

/// The plugin store's comparison of a catalog entry with an installed row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallState {
    NotInstalled,
    Bundled,
    Installed,
    Update,
    Replace,
    OtherSource,
}

impl InstallState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotInstalled => "not_installed",
            Self::Bundled => "bundled",
            Self::Installed => "installed",
            Self::Update => "update",
            Self::Replace => "replace",
            Self::OtherSource => "other_source",
        }
    }
}

/// Semver-ish comparison: true when `candidate` is newer than `current`
/// (nil current counts oldest); falls back to string comparison.
pub fn version_newer(candidate: &str, current: Option<&str>) -> bool {
    let Some(current) = current else {
        return true;
    };
    match (parse_semver_key(candidate), parse_semver_key(current)) {
        (Some(c), Some(cur)) => c > cur,
        _ => candidate != current && candidate > current,
    }
}

fn parse_semver_key(text: &str) -> Option<(u64, u64, u64, bool, String)> {
    let core = text.split(['+', '-']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let has_pre = text.contains('-');
    let pre = text.split_once('-').map_or(String::new(), |(_, p)| {
        p.split('+').next().unwrap_or(p).to_owned()
    });
    Some((major, minor, patch, !has_pre, pre))
}

/// Host version floor check (`Mydia.Plugins.host_meets_floor?/2`).
pub fn host_meets_floor(floor: &str, host: &str) -> bool {
    let dev = host.split('-').nth(1).is_some_and(|p| p.starts_with("dev"));
    if dev {
        return true;
    }
    match (parse_semver_key(host), parse_semver_key(floor)) {
        (Some((hmaj, hmin, hpat, _, _)), Some((fmaj, fmin, fpat, _, _))) => {
            (hmaj, hmin, hpat) >= (fmaj, fmin, fpat)
        }
        _ => true,
    }
}

/// Configured plugin settings `BTreeMap` variant for comparisons.
pub fn sorted_caps(caps: &Map<String, Value>) -> BTreeMap<String, Vec<String>> {
    caps.iter()
        .map(|(k, v)| {
            let values = match v {
                Value::Array(items) => items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                _ => Vec::new(),
            };
            (k.clone(), values)
        })
        .collect()
}

/// Convenience: load settings config from a config handle (used by callers
/// that only need the resolved `plugins.*` values).
pub fn plugin_settings(handle: &ConfigHandle) -> crate::runtime_config::PluginSettings {
    crate::runtime_config::PluginSettings::from_config(&handle.current())
}

/// `settings` without the values of `secret` fields, which the API never
/// returns. Without a manifest nothing says which are secret, so none are
/// shown.
pub fn public_settings(
    manifest: Option<&Value>,
    settings: &Map<String, Value>,
) -> Map<String, Value> {
    let Some(manifest) = manifest else {
        return Map::new();
    };
    let secret = secret_keys(manifest);
    settings
        .iter()
        .filter(|(key, _)| !secret.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// The keys of a manifest's `secret` settings.
pub fn secret_keys(manifest: &Value) -> Vec<&str> {
    manifest
        .get("settings_schema")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|field| field.get("type").and_then(Value::as_str) == Some("secret"))
        .filter_map(|field| field.get("key").and_then(Value::as_str))
        .collect()
}
