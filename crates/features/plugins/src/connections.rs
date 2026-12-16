//! Pre-1.5 per-user plugin connections (`Mydia.Plugins.Connections`), built
//! over `:user` account links on a plugin's default instance.

use mydia_core::clock::Clock;
use mydia_db::Db;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _};
use uuid::Uuid;

use crate::account_links::{self, LinkRecord, UserLinkAttrs};
use crate::configs;
use crate::entities::plugin_account_links;
use crate::error::PluginError;
use crate::instances;

/// Normalizes a connection status input.
pub fn normalize_status(status: Option<&str>) -> Result<String, PluginError> {
    match status.unwrap_or("active") {
        "active" | "connected" => Ok("active".to_owned()),
        "error" => Ok("error".to_owned()),
        "disabled" => Ok("disabled".to_owned()),
        other => Err(PluginError::invalid_request(format!(
            "invalid status {other}"
        ))),
    }
}

pub async fn connect(
    db: &Db,
    clock: &dyn Clock,
    slug: &str,
    user_id: Uuid,
    mut attrs: UserLinkAttrs,
) -> Result<LinkRecord, PluginError> {
    if configs::get_by_slug(db, slug).await?.is_none() {
        return Err(PluginError::not_found("plugin is not installed"));
    }
    let Some(instance) = instances::default_instance(db, slug).await? else {
        return Err(PluginError::invalid_config("plugin is not connectable"));
    };
    attrs.status = Some(normalize_status(attrs.status.as_deref())?);
    attrs.source = Some("user_flow".to_owned());
    account_links::upsert_user_flow_link(db, clock, instance.id, user_id, attrs).await
}

pub async fn get(
    db: &Db,
    slug: &str,
    user_id: Uuid,
) -> Result<Option<LinkRecord>, PluginError> {
    let Some(instance) = instances::default_instance(db, slug).await? else {
        return Ok(None);
    };
    account_links::user_link(db, instance.id, user_id).await
}

pub async fn get_by_id(
    db: &Db,
    slug: &str,
    id: Uuid,
) -> Result<Option<LinkRecord>, PluginError> {
    Ok(plugin_account_links::Entity::find_by_id(mydia_db::types::DbUuid(id))
        .filter(plugin_account_links::Column::PluginSlug.eq(slug))
        .filter(plugin_account_links::Column::Role.eq("user"))
        .one(db.conn())
        .await?
        .map(LinkRecord::from_model))
}

pub async fn list_for_plugin(db: &Db, slug: &str) -> Result<Vec<LinkRecord>, PluginError> {
    let rows = plugin_account_links::Entity::find()
        .filter(plugin_account_links::Column::PluginSlug.eq(slug))
        .filter(plugin_account_links::Column::Role.eq("user"))
        .order_by_asc(plugin_account_links::Column::InsertedAt)
        .all(db.conn())
        .await?;
    Ok(rows.into_iter().map(LinkRecord::from_model).collect())
}

pub async fn list_for_user(db: &Db, user_id: Uuid) -> Result<Vec<LinkRecord>, PluginError> {
    account_links::list_for_user(db, user_id).await
}

/// User ids with an active link to the plugin: the consent boundary.
pub async fn connected_user_ids(db: &Db, slug: &str) -> Result<Vec<Uuid>, PluginError> {
    let rows = plugin_account_links::Entity::find()
        .filter(plugin_account_links::Column::PluginSlug.eq(slug))
        .filter(plugin_account_links::Column::Role.eq("user"))
        .filter(plugin_account_links::Column::Status.eq("active"))
        .all(db.conn())
        .await?;
    let mut out = Vec::new();
    for row in rows {
        if let Some(user_id) = row.user_id
            && !out.contains(&user_id.0)
        {
            out.push(user_id.0);
        }
    }
    Ok(out)
}

pub async fn active(db: &Db, slug: &str, user_id: Uuid) -> Result<bool, PluginError> {
    Ok(plugin_account_links::Entity::find()
        .filter(plugin_account_links::Column::PluginSlug.eq(slug))
        .filter(plugin_account_links::Column::Role.eq("user"))
        .filter(plugin_account_links::Column::UserId.eq(mydia_db::types::DbUuid(user_id)))
        .filter(plugin_account_links::Column::Status.eq("active"))
        .one(db.conn())
        .await?
        .is_some())
}

/// Deletes the default-instance connection for `{slug, user_id}`.
pub async fn delete(db: &Db, slug: &str, user_id: Uuid) -> Result<(), PluginError> {
    if let Some(link) = get(db, slug, user_id).await? {
        plugin_account_links::Entity::delete_by_id(mydia_db::types::DbUuid(link.id))
            .exec(db.conn())
            .await?;
    }
    Ok(())
}

/// Disconnects `{slug, user_id}`: deletes the link and sweeps its store.
pub async fn disconnect(db: &Db, slug: &str, user_id: Uuid) -> Result<(), PluginError> {
    if let Some(link) = get(db, slug, user_id).await? {
        account_links::delete(db, &link).await?;
    }
    Ok(())
}

/// Marks the named users' active links to the plugin (every instance) as
/// `:error`.
pub async fn mark_errored(
    db: &Db,
    slug: &str,
    user_ids: &[Uuid],
) -> Result<u64, PluginError> {
    let mut total = 0;
    for instance in instances::list(db, slug).await? {
        total += account_links::mark_errored(db, instance.id, user_ids).await?;
    }
    Ok(total)
}

pub async fn count_for_plugin(db: &Db, slug: &str) -> Result<u64, PluginError> {
    let rows = plugin_account_links::Entity::find()
        .filter(plugin_account_links::Column::PluginSlug.eq(slug))
        .filter(plugin_account_links::Column::Role.eq("user"))
        .all(db.conn())
        .await?;
    Ok(rows.len() as u64)
}

/// Connectable plugins for the Integrations page.
#[derive(Debug, Clone)]
pub struct ConnectablePlugin {
    pub slug: String,
    pub name: String,
    pub descriptor: serde_json::Value,
    pub client_id: Option<String>,
    pub allowed_hosts: Vec<String>,
}

pub async fn list_connectable(db: &Db) -> Result<Vec<ConnectablePlugin>, PluginError> {
    let mut out = Vec::new();
    for config in configs::list_db_configs(db).await? {
        if !config.enabled {
            continue;
        }
        let Some(manifest) = config.manifest.as_ref() else {
            continue;
        };
        let Some(descriptor) = manifest
            .get("connection")
            .filter(|c| c.get("type").and_then(serde_json::Value::as_str) == Some("oauth_device"))
        else {
            continue;
        };
        let client_id = config
            .settings
            .get("client_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                descriptor
                    .get("client_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            });
        let mut hosts = Vec::new();
        if let Some(list) = config
            .granted_capabilities
            .get("net:http")
            .and_then(serde_json::Value::as_array)
        {
            for host in list {
                if let Some(host) = host.as_str() {
                    hosts.push(host.to_owned());
                }
            }
        }
        out.push(ConnectablePlugin {
            slug: config.slug.clone(),
            name: config.name.clone(),
            descriptor: descriptor.clone(),
            client_id,
            allowed_hosts: hosts,
        });
    }
    Ok(out)
}
