//! Third-party plugin catalogs (`plugin_sources`, `Mydia.Plugins.Sources`,
//! `PluginSource`, `DeclaredSources`).

use chrono::{DateTime, Utc};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcMicros};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use uuid::Uuid;

use crate::entities::plugin_sources;
use crate::error::PluginError;
use crate::runtime_config::PluginSourceDecl;
use crate::signature;

const NAME_MAX: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRecord {
    pub id: Uuid,
    pub url: String,
    pub name: Option<String>,
    pub public_key: String,
    pub key_id: String,
    pub declared: bool,
    pub enabled: bool,
    pub last_error: Option<String>,
    pub last_fetched_at: Option<DateTime<Utc>>,
    pub plugin_count: Option<i32>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl SourceRecord {
    pub fn from_model(m: plugin_sources::Model) -> Self {
        Self {
            id: m.id.0,
            url: m.url,
            name: m.name,
            public_key: m.public_key,
            key_id: m.key_id,
            declared: m.declared,
            enabled: m.enabled,
            last_error: m.last_error,
            last_fetched_at: m.last_fetched_at.map(|t| t.get()),
            plugin_count: m.plugin_count,
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SourceChanges {
    pub url: Option<String>,
    pub name: Option<String>,
    pub public_key: Option<String>,
    pub enabled: Option<bool>,
}

pub async fn list_sources(db: &Db) -> Result<Vec<SourceRecord>, PluginError> {
    let rows = plugin_sources::Entity::find()
        .order_by_asc(plugin_sources::Column::InsertedAt)
        .all(db.conn())
        .await?;
    Ok(rows.into_iter().map(SourceRecord::from_model).collect())
}

pub async fn enabled_sources(db: &Db) -> Result<Vec<SourceRecord>, PluginError> {
    let rows = plugin_sources::Entity::find()
        .filter(plugin_sources::Column::Enabled.eq(true))
        .order_by_asc(plugin_sources::Column::InsertedAt)
        .all(db.conn())
        .await?;
    Ok(rows.into_iter().map(SourceRecord::from_model).collect())
}

pub async fn get_source(db: &Db, id: Uuid) -> Result<Option<SourceRecord>, PluginError> {
    Ok(plugin_sources::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await?
        .map(SourceRecord::from_model))
}

pub async fn get_by_url(db: &Db, url: &str) -> Result<Option<SourceRecord>, PluginError> {
    Ok(plugin_sources::Entity::find()
        .filter(plugin_sources::Column::Url.eq(url.trim()))
        .one(db.conn())
        .await?
        .map(SourceRecord::from_model))
}

/// Validates and adds a source (`Sources.add_source/2`, `PluginSource.changeset/2`).
pub async fn add_source(
    db: &Db,
    changes: SourceChanges,
    official_url: &str,
    allow_private: bool,
) -> Result<SourceRecord, PluginError> {
    let url = changes.url.unwrap_or_default().trim().to_owned();
    let public_key = changes.public_key.unwrap_or_default().trim().to_owned();
    if url.is_empty() {
        return Err(PluginError::invalid_config("url can't be blank"));
    }
    if public_key.is_empty() {
        return Err(PluginError::invalid_config("public_key can't be blank"));
    }
    let scheme_ok = url::Url::parse(&url)
        .ok()
        .is_some_and(|u| allow_private || u.scheme() == "https");
    if !scheme_ok {
        return Err(PluginError::invalid_config("url must be an https URL"));
    }
    if same_url(&url, official_url) {
        return Err(PluginError::invalid_config(
            "url is the official plugin index",
        ));
    }
    if changes
        .name
        .as_ref()
        .is_some_and(|name| name.chars().count() > NAME_MAX)
    {
        return Err(PluginError::invalid_config(format!(
            "name must be at most {NAME_MAX} characters"
        )));
    }
    let parsed = signature::parse_public_key(&public_key)
        .map_err(|_| PluginError::invalid_config("public_key is not a minisign public key"))?;
    let key_id = signature::fingerprint(&parsed);
    let now = UtcMicros::new(Utc::now());
    let active = plugin_sources::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        url: Set(url),
        name: Set(changes.name.filter(|n| !n.trim().is_empty())),
        public_key: Set(parsed.encoded),
        key_id: Set(key_id),
        declared: Set(false),
        enabled: Set(changes.enabled.unwrap_or(true)),
        last_error: Set(None),
        last_fetched_at: Set(None),
        plugin_count: Set(None),
        inserted_at: Set(now),
        updated_at: Set(now),
    };
    let inserted = active.insert(db.conn()).await.map_err(|e| {
        if matches!(
            e.sql_err(),
            Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
        ) {
            PluginError::conflict("url has already been taken")
        } else {
            PluginError::from(mydia_db::DbError::Query(e))
        }
    })?;
    Ok(SourceRecord::from_model(inserted))
}

pub async fn remove_source(db: &Db, source: &SourceRecord) -> Result<(), PluginError> {
    if source.declared {
        return Err(PluginError::invalid_config(
            "declared plugin sources cannot be removed",
        ));
    }
    plugin_sources::Entity::delete_by_id(DbUuid(source.id))
        .exec(db.conn())
        .await?;
    Ok(())
}

/// Records a catalog fetch outcome on a source row. A `None` id (the official
/// index) is a no-op.
pub async fn record_fetch(
    db: &Db,
    id: Option<Uuid>,
    outcome: Result<(Option<String>, usize), String>,
) -> Result<(), PluginError> {
    let Some(id) = id else {
        return Ok(());
    };
    let Some(source) = get_source(db, id).await? else {
        return Ok(());
    };
    let model = plugin_sources::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await?
        .ok_or_else(|| PluginError::not_found("plugin source not found"))?;
    let mut active: plugin_sources::ActiveModel = model.into();
    let now = UtcMicros::new(Utc::now());
    match outcome {
        Ok((name, count)) => {
            if let Some(name) = name {
                let clipped: String = name.chars().take(NAME_MAX).collect();
                active.name = Set(Some(clipped));
            }
            active.plugin_count = Set(i32::try_from(count).ok());
            active.last_error = Set(None);
            active.last_fetched_at = Set(Some(now));
        }
        Err(message) => {
            active.last_error = Set(Some(message));
        }
    }
    active.updated_at = Set(now);
    active.update(db.conn()).await?;
    let _ = source;
    Ok(())
}

/// Persists declared sources (`DeclaredSources.sync/0`). The declaration is
/// authoritative; a vanished declaration leaves a disabled, non-declared row.
pub async fn sync_declared(
    db: &Db,
    decls: &[PluginSourceDecl],
    official_url: &str,
) -> Result<Vec<String>, PluginError> {
    let mut warnings = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut kept_urls = std::collections::HashSet::new();
    let now = UtcMicros::new(Utc::now());
    for decl in decls {
        if !seen.insert(decl.url.clone()) {
            let first = decls.iter().find(|d| d.url == decl.url);
            if first.is_some_and(|f| f.public_key != decl.public_key) {
                warnings.push(format!(
                    "plugin source {} is declared twice with different keys; keeping the first",
                    decl.url
                ));
            }
            continue;
        }
        kept_urls.insert(decl.url.clone());
        if same_url(&decl.url, official_url) {
            warnings.push(format!(
                "plugin source {} is the official plugin index; ignoring declaration",
                decl.url
            ));
            continue;
        }
        let parsed = match signature::parse_public_key(&decl.public_key) {
            Ok(k) => k,
            Err(e) => {
                warnings.push(format!(
                    "plugin source {} not saved: {}",
                    decl.url, e.message
                ));
                continue;
            }
        };
        let key_id = signature::fingerprint(&parsed);
        match get_by_url(db, &decl.url).await? {
            Some(existing) => {
                let model = plugin_sources::Entity::find_by_id(DbUuid(existing.id))
                    .one(db.conn())
                    .await?
                    .ok_or_else(|| PluginError::not_found("source disappeared"))?;
                let mut active: plugin_sources::ActiveModel = model.into();
                active.public_key = Set(parsed.encoded);
                active.key_id = Set(key_id);
                active.enabled = Set(true);
                active.declared = Set(true);
                active.updated_at = Set(now);
                active.update(db.conn()).await?;
            }
            None => {
                plugin_sources::ActiveModel {
                    id: Set(DbUuid(Uuid::new_v4())),
                    url: Set(decl.url.clone()),
                    name: Set(None),
                    public_key: Set(parsed.encoded),
                    key_id: Set(key_id),
                    declared: Set(true),
                    enabled: Set(true),
                    last_error: Set(None),
                    last_fetched_at: Set(None),
                    plugin_count: Set(None),
                    inserted_at: Set(now),
                    updated_at: Set(now),
                }
                .insert(db.conn())
                .await?;
            }
        }
    }
    let rows = plugin_sources::Entity::find()
        .filter(plugin_sources::Column::Declared.eq(true))
        .all(db.conn())
        .await?;
    for row in rows {
        if kept_urls.contains(&row.url) {
            continue;
        }
        let id = row.id;
        let mut active: plugin_sources::ActiveModel = row.into();
        active.declared = Set(false);
        active.enabled = Set(false);
        active.updated_at = Set(now);
        let _ = id;
        active.update(db.conn()).await?;
    }
    Ok(warnings)
}

fn same_url(url: &str, official: &str) -> bool {
    !official.is_empty() && url.trim_end_matches('/') == official.trim_end_matches('/')
}
