//! Host-owned account links and credentials (`plugin_account_links`,
//! `Mydia.Plugins.AccountLink`, `Mydia.Plugins.AccountLinks`).

use std::fmt;

use chrono::{DateTime, Utc};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcMicros};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde_json::Value;
use uuid::Uuid;

use crate::entities::plugin_account_links;
use crate::error::PluginError;
use crate::instances;

pub const ROLES: &[&str] = &["owner", "endpoint", "user"];
pub const STATUSES: &[&str] = &["active", "error", "disabled"];
pub const SOURCES: &[&str] = &["user_flow", "admin_mapped", "seeded", "setup"];

#[derive(Clone, PartialEq, Eq)]
pub struct LinkRecord {
    pub id: Uuid,
    pub instance_id: Uuid,
    pub plugin_slug: String,
    pub user_id: Option<Uuid>,
    pub role: String,
    pub source: String,
    pub status: String,
    /// Never printed in `Debug` or logs (`redact: true` in Elixir).
    pub access_token: Option<String>,
    pub external_user_id: Option<String>,
    pub external_username: Option<String>,
    pub last_error: Option<String>,
    pub meta: Value,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl fmt::Debug for LinkRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkRecord")
            .field("id", &self.id)
            .field("instance_id", &self.instance_id)
            .field("plugin_slug", &self.plugin_slug)
            .field("user_id", &self.user_id)
            .field("role", &self.role)
            .field("source", &self.source)
            .field("status", &self.status)
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "<redacted>"),
            )
            .field("external_user_id", &self.external_user_id)
            .field("external_username", &self.external_username)
            .field("last_error", &self.last_error)
            .finish_non_exhaustive()
    }
}

impl LinkRecord {
    pub fn from_model(m: plugin_account_links::Model) -> Self {
        let meta = m
            .meta
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        Self {
            id: m.id.0,
            instance_id: m.instance_id.0,
            plugin_slug: m.plugin_slug,
            user_id: m.user_id.map(|u| u.0),
            role: m.role,
            source: m.source,
            status: m.status,
            access_token: m.access_token,
            external_user_id: m.external_user_id,
            external_username: m.external_username,
            last_error: m.last_error,
            meta,
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }
}

pub async fn list(db: &Db, instance_id: Uuid) -> Result<Vec<LinkRecord>, PluginError> {
    let rows = plugin_account_links::Entity::find()
        .filter(plugin_account_links::Column::InstanceId.eq(DbUuid(instance_id)))
        .order_by_asc(plugin_account_links::Column::Role)
        .order_by_asc(plugin_account_links::Column::InsertedAt)
        .all(db.conn())
        .await?;
    Ok(rows.into_iter().map(LinkRecord::from_model).collect())
}

pub async fn get(db: &Db, link_id: Uuid) -> Result<Option<LinkRecord>, PluginError> {
    Ok(plugin_account_links::Entity::find_by_id(DbUuid(link_id))
        .one(db.conn())
        .await?
        .map(LinkRecord::from_model))
}

pub async fn get_in_instance(
    db: &Db,
    instance_id: Uuid,
    link_id: Uuid,
) -> Result<Option<LinkRecord>, PluginError> {
    Ok(plugin_account_links::Entity::find_by_id(DbUuid(link_id))
        .filter(plugin_account_links::Column::InstanceId.eq(DbUuid(instance_id)))
        .one(db.conn())
        .await?
        .map(LinkRecord::from_model))
}

pub async fn credential(
    db: &Db,
    instance_id: Uuid,
    role: &str,
) -> Result<Option<LinkRecord>, PluginError> {
    if !matches!(role, "owner" | "endpoint") {
        return Ok(None);
    }
    Ok(plugin_account_links::Entity::find()
        .filter(plugin_account_links::Column::InstanceId.eq(DbUuid(instance_id)))
        .filter(plugin_account_links::Column::Role.eq(role))
        .one(db.conn())
        .await?
        .map(LinkRecord::from_model))
}

pub async fn user_link(
    db: &Db,
    instance_id: Uuid,
    user_id: Uuid,
) -> Result<Option<LinkRecord>, PluginError> {
    Ok(plugin_account_links::Entity::find()
        .filter(plugin_account_links::Column::InstanceId.eq(DbUuid(instance_id)))
        .filter(plugin_account_links::Column::Role.eq("user"))
        .filter(plugin_account_links::Column::UserId.eq(DbUuid(user_id)))
        .one(db.conn())
        .await?
        .map(LinkRecord::from_model))
}

/// Creates or replaces the single owner/endpoint credential of an instance.
pub async fn put_credential(
    db: &Db,
    clock: &dyn mydia_core::clock::Clock,
    instance_id: Uuid,
    role: &str,
    token: &str,
) -> Result<LinkRecord, PluginError> {
    if !matches!(role, "owner" | "endpoint") {
        return Err(PluginError::invalid_request(format!(
            "invalid credential role {role}"
        )));
    }
    let Some(instance) = instances::get(db, instance_id).await? else {
        return Err(PluginError::not_found("plugin instance not found"));
    };
    let now = UtcMicros::new(clock.now());
    match credential(db, instance_id, role).await? {
        Some(existing) => {
            let model = plugin_account_links::Entity::find_by_id(DbUuid(existing.id))
                .one(db.conn())
                .await?
                .ok_or_else(|| PluginError::not_found("account link not found"))?;
            let mut active: plugin_account_links::ActiveModel = model.into();
            active.access_token = Set(Some(token.to_owned()));
            active.status = Set("active".to_owned());
            active.last_error = Set(None);
            active.updated_at = Set(now);
            let updated = active.update(db.conn()).await?;
            Ok(LinkRecord::from_model(updated))
        }
        None => {
            let active = plugin_account_links::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                instance_id: Set(DbUuid(instance.id)),
                plugin_slug: Set(instance.plugin_slug),
                user_id: Set(None),
                role: Set(role.to_owned()),
                source: Set("setup".to_owned()),
                status: Set("active".to_owned()),
                access_token: Set(Some(token.to_owned())),
                external_user_id: Set(None),
                external_username: Set(None),
                last_error: Set(None),
                meta: Set(Some("{}".to_owned())),
                inserted_at: Set(now),
                updated_at: Set(now),
            };
            let inserted = active.insert(db.conn()).await?;
            Ok(LinkRecord::from_model(inserted))
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct UserLinkAttrs {
    pub access_token: Option<String>,
    pub external_user_id: Option<String>,
    pub external_username: Option<String>,
    pub meta: Option<Value>,
    pub status: Option<String>,
    pub source: Option<String>,
}

/// Creates or refreshes a user link (`upsert_user_flow_link/3`).
pub async fn upsert_user_flow_link(
    db: &Db,
    clock: &dyn mydia_core::clock::Clock,
    instance_id: Uuid,
    user_id: Uuid,
    attrs: UserLinkAttrs,
) -> Result<LinkRecord, PluginError> {
    let Some(instance) = instances::get(db, instance_id).await? else {
        return Err(PluginError::not_found("plugin instance not found"));
    };
    let status = attrs.status.unwrap_or_else(|| "active".to_owned());
    if !STATUSES.contains(&status.as_str()) {
        return Err(PluginError::invalid_request(format!(
            "invalid status {status}"
        )));
    }
    let source = attrs
        .source
        .filter(|s| SOURCES.contains(&s.as_str()))
        .unwrap_or_else(|| "user_flow".to_owned());
    let now = UtcMicros::new(clock.now());
    let existing = user_link(db, instance_id, user_id).await?;
    let active = match existing {
        Some(existing) => {
            let model = plugin_account_links::Entity::find_by_id(DbUuid(existing.id))
                .one(db.conn())
                .await?
                .ok_or_else(|| PluginError::not_found("account link not found"))?;
            let mut active: plugin_account_links::ActiveModel = model.into();
            if let Some(token) = attrs.access_token {
                active.access_token = Set(Some(token));
            }
            if let Some(id) = attrs.external_user_id {
                active.external_user_id = Set(Some(id));
            }
            if let Some(name) = attrs.external_username {
                active.external_username = Set(Some(name));
            }
            if let Some(meta) = attrs.meta {
                active.meta = Set(Some(meta.to_string()));
            }
            active.status = Set(status);
            active.source = Set(source);
            active.updated_at = Set(now);
            active
        }
        None => plugin_account_links::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            instance_id: Set(DbUuid(instance.id)),
            plugin_slug: Set(instance.plugin_slug),
            user_id: Set(Some(DbUuid(user_id))),
            role: Set("user".to_owned()),
            source: Set(source),
            status: Set(status),
            access_token: Set(attrs.access_token),
            external_user_id: Set(attrs.external_user_id),
            external_username: Set(attrs.external_username),
            last_error: Set(None),
            meta: Set(Some(
                attrs
                    .meta
                    .map_or_else(|| "{}".to_owned(), |m| m.to_string()),
            )),
            inserted_at: Set(now),
            updated_at: Set(now),
        },
    };
    let saved = if existing_present(db, instance_id, user_id).await? {
        active.update(db.conn()).await?
    } else {
        active.insert(db.conn()).await?
    };
    Ok(LinkRecord::from_model(saved))
}

async fn existing_present(db: &Db, instance_id: Uuid, user_id: Uuid) -> Result<bool, PluginError> {
    Ok(user_link(db, instance_id, user_id).await?.is_some())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapping {
    pub remote_account_id: String,
    pub remote_username: Option<String>,
    pub user_id: Uuid,
}

/// Makes the instance's user links exactly `mappings`.
pub async fn replace_user_links(
    db: &Db,
    clock: &dyn mydia_core::clock::Clock,
    instance_id: Uuid,
    mappings: &[Mapping],
    source: &str,
) -> Result<Vec<LinkRecord>, PluginError> {
    let mut seen_accounts = std::collections::HashSet::new();
    let mut seen_users = std::collections::HashSet::new();
    for m in mappings {
        if !seen_accounts.insert(m.remote_account_id.clone()) {
            return Err(PluginError::invalid_request("duplicate_remote_account"));
        }
        if !seen_users.insert(m.user_id) {
            return Err(PluginError::invalid_request("duplicate_user"));
        }
    }
    let Some(instance) = instances::get(db, instance_id).await? else {
        return Err(PluginError::not_found("plugin instance not found"));
    };
    let now = UtcMicros::new(clock.now());
    let entries = mappings.to_vec();
    let source = source.to_owned();
    let (links, removed) = db
        .write_txn(move |txn| {
            Box::pin(async move { replace_in(txn, &instance, entries, &source, now).await })
        })
        .await?;
    for link_id in removed {
        let _ = crate::kv::delete_link_prefix(db, instance_id, link_id).await;
    }
    Ok(links)
}

/// The transaction of [`replace_user_links`]: the saved links and the ids of
/// the removed ones. A user who stays on the same remote account keeps their
/// token, status and last error, so a paused link stays paused.
async fn replace_in(
    txn: &sea_orm::DatabaseTransaction,
    instance: &instances::InstanceRecord,
    mappings: Vec<Mapping>,
    source: &str,
    now: UtcMicros,
) -> Result<(Vec<LinkRecord>, Vec<Uuid>), mydia_db::DbError> {
    let keep: Vec<Uuid> = mappings.iter().map(|m| m.user_id).collect();
    let (mut kept, dropped): (Vec<_>, Vec<_>) = plugin_account_links::Entity::find()
        .filter(plugin_account_links::Column::InstanceId.eq(DbUuid(instance.id)))
        .filter(plugin_account_links::Column::Role.eq("user"))
        .all(txn)
        .await?
        .into_iter()
        .partition(|link| link.user_id.is_some_and(|id| keep.contains(&id.0)));
    let removed: Vec<Uuid> = dropped.iter().map(|link| link.id.0).collect();
    for link_id in &removed {
        plugin_account_links::Entity::delete_by_id(DbUuid(*link_id))
            .exec(txn)
            .await?;
    }
    let mut links = Vec::with_capacity(mappings.len());
    for mapping in mappings {
        let existing = kept
            .iter()
            .position(|link| link.user_id.is_some_and(|id| id.0 == mapping.user_id))
            .map(|index| kept.swap_remove(index));
        let saved = if let Some(model) = existing {
            let same_account =
                model.external_user_id.as_deref() == Some(mapping.remote_account_id.as_str());
            let mut active: plugin_account_links::ActiveModel = model.into();
            active.external_user_id = Set(Some(mapping.remote_account_id));
            active.external_username = Set(mapping.remote_username);
            active.source = Set(source.to_owned());
            if !same_account {
                active.access_token = Set(None);
                active.status = Set("active".to_owned());
                active.last_error = Set(None);
            }
            active.updated_at = Set(now);
            active.update(txn).await?
        } else {
            plugin_account_links::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                instance_id: Set(DbUuid(instance.id)),
                plugin_slug: Set(instance.plugin_slug.clone()),
                user_id: Set(Some(DbUuid(mapping.user_id))),
                role: Set("user".to_owned()),
                source: Set(source.to_owned()),
                status: Set("active".to_owned()),
                access_token: Set(None),
                external_user_id: Set(Some(mapping.remote_account_id)),
                external_username: Set(mapping.remote_username),
                last_error: Set(None),
                meta: Set(Some("{}".to_owned())),
                inserted_at: Set(now),
                updated_at: Set(now),
            }
            .insert(txn)
            .await?
        };
        links.push(LinkRecord::from_model(saved));
    }
    Ok((links, removed))
}

pub async fn set_token(db: &Db, link_id: Uuid, token: &str) -> Result<(), PluginError> {
    let Some(link) = get(db, link_id).await? else {
        return Err(PluginError::not_found("account link not found"));
    };
    let model = plugin_account_links::Entity::find_by_id(DbUuid(link.id))
        .one(db.conn())
        .await?
        .ok_or_else(|| PluginError::not_found("account link not found"))?;
    let mut active: plugin_account_links::ActiveModel = model.into();
    active.access_token = Set(Some(token.to_owned()));
    if link.status != "disabled" {
        active.status = Set("active".to_owned());
        active.last_error = Set(None);
    }
    active.updated_at = Set(UtcMicros::new(Utc::now()));
    active.update(db.conn()).await?;
    Ok(())
}

pub async fn set_status(
    db: &Db,
    link_id: Uuid,
    status: &str,
    message: Option<&str>,
) -> Result<(), PluginError> {
    if !STATUSES.contains(&status) {
        return Err(PluginError::invalid_request(format!(
            "unknown link-status {status}"
        )));
    }
    let Some(link) = get(db, link_id).await? else {
        return Err(PluginError::not_found("account link not found"));
    };
    let model = plugin_account_links::Entity::find_by_id(DbUuid(link.id))
        .one(db.conn())
        .await?
        .ok_or_else(|| PluginError::not_found("account link not found"))?;
    let mut active: plugin_account_links::ActiveModel = model.into();
    active.status = Set(status.to_owned());
    active.last_error = Set(message.map(|m| m.chars().take(500).collect()));
    active.updated_at = Set(UtcMicros::new(Utc::now()));
    active.update(db.conn()).await?;
    Ok(())
}

/// Flips the named users' active links on an instance to `error`.
pub async fn mark_errored(
    db: &Db,
    instance_id: Uuid,
    user_ids: &[Uuid],
) -> Result<u64, PluginError> {
    if user_ids.is_empty() {
        return Ok(0);
    }
    let keys: Vec<DbUuid> = user_ids.iter().copied().map(DbUuid).collect();
    let result = plugin_account_links::Entity::update_many()
        .col_expr(
            plugin_account_links::Column::Status,
            sea_orm::sea_query::Expr::value("error"),
        )
        .col_expr(
            plugin_account_links::Column::UpdatedAt,
            sea_orm::sea_query::Expr::value(UtcMicros::new(Utc::now())),
        )
        .filter(plugin_account_links::Column::InstanceId.eq(DbUuid(instance_id)))
        .filter(plugin_account_links::Column::Role.eq("user"))
        .filter(plugin_account_links::Column::UserId.is_in(keys))
        .filter(plugin_account_links::Column::Status.eq("active"))
        .exec(db.conn())
        .await?;
    Ok(result.rows_affected)
}

pub async fn list_for_user(db: &Db, user_id: Uuid) -> Result<Vec<LinkRecord>, PluginError> {
    let rows = plugin_account_links::Entity::find()
        .filter(plugin_account_links::Column::UserId.eq(DbUuid(user_id)))
        .order_by_asc(plugin_account_links::Column::PluginSlug)
        .order_by_asc(plugin_account_links::Column::InsertedAt)
        .all(db.conn())
        .await?;
    Ok(rows.into_iter().map(LinkRecord::from_model).collect())
}

pub async fn delete(db: &Db, link: &LinkRecord) -> Result<(), PluginError> {
    plugin_account_links::Entity::delete_by_id(DbUuid(link.id))
        .exec(db.conn())
        .await?;
    let _ = crate::kv::delete_link_prefix(db, link.instance_id, link.id).await;
    Ok(())
}

/// Sweeps the link's reserved store prefixes.
pub async fn sweep_store(db: &Db, link: &LinkRecord) -> Result<(), PluginError> {
    let _ = crate::kv::delete_link_prefix(db, link.instance_id, link.id).await;
    Ok(())
}
