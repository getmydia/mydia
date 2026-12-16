//! Standing page-write permissions (`plugin_write_grants`,
//! `Mydia.Plugins.Grants`) and role ceilings.

use chrono::{DateTime, Utc};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::sea_query::OnConflict;
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _, Set,
};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::configs;
use crate::entities::{plugin_pending_writes, plugin_write_grants};
use crate::error::PluginError;

const CHOICES: &[&str] = &["once", "session", "always"];
const ROLES: &[&str] = &["admin", "user", "guest", "readonly"];

fn default_ceilings() -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("admin".into(), Value::String("always".into()));
    map.insert("user".into(), Value::String("always".into()));
    map.insert("guest".into(), Value::String("session".into()));
    map.insert("readonly".into(), Value::String("none".into()));
    map
}

fn rank(scope: &str) -> i32 {
    match scope {
        "none" => 0,
        "once" => 1,
        "session" => 2,
        "always" => 3,
        _ => 0,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteGrantRecord {
    pub id: Uuid,
    pub plugin_slug: String,
    pub user_id: Uuid,
    pub surface: String,
    pub scope: String,
    pub session_id: String,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl WriteGrantRecord {
    pub fn from_model(m: plugin_write_grants::Model) -> Self {
        Self {
            id: m.id.0,
            plugin_slug: m.plugin_slug,
            user_id: m.user_id.0,
            surface: m.surface,
            scope: m.scope,
            session_id: m.session_id,
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }
}

/// The highest grant scope `role` may hold for `slug`.
pub async fn ceiling(db: &Db, slug: &str, role: &str) -> Result<String, PluginError> {
    let mut ceilings = default_ceilings();
    if let Some(config) = configs::get_by_slug(db, slug).await?
        && !config.role_ceilings.is_empty()
    {
        for (k, v) in &config.role_ceilings {
            ceilings.insert(k.clone(), v.clone());
        }
    }
    Ok(ceilings
        .get(role)
        .and_then(Value::as_str)
        .unwrap_or("none")
        .to_owned())
}

/// The confirmation choices `role` may pick, lowest first.
pub async fn allowed_choices(db: &Db, slug: &str, role: &str) -> Result<Vec<String>, PluginError> {
    let max = rank(&ceiling(db, slug, role).await?);
    Ok(CHOICES
        .iter()
        .filter(|choice| rank(choice) <= max)
        .map(|choice| (*choice).to_owned())
        .collect())
}

/// True when a stored grant lets this user/session write `surface`.
pub async fn granted(
    db: &Db,
    slug: &str,
    user_id: Uuid,
    role: &str,
    surface: &str,
    session_id: &str,
) -> Result<bool, PluginError> {
    let max = rank(&ceiling(db, slug, role).await?);
    if max <= 0 {
        return Ok(false);
    }
    let rows = plugin_write_grants::Entity::find()
        .filter(plugin_write_grants::Column::PluginSlug.eq(slug))
        .filter(plugin_write_grants::Column::UserId.eq(DbUuid(user_id)))
        .filter(plugin_write_grants::Column::Surface.eq(surface))
        .all(db.conn())
        .await?;
    Ok(rows.iter().any(|g| {
        (g.scope == "always" || (g.scope == "session" && g.session_id == session_id))
            && rank(&g.scope) <= max
    }))
}

/// Records the user's answer to a confirmation. `"once"` records nothing.
pub async fn grant(
    db: &Db,
    slug: &str,
    user_id: Uuid,
    surface: &str,
    scope: &str,
    session_id: &str,
) -> Result<(), PluginError> {
    if scope == "once" {
        return Ok(());
    }
    if !matches!(scope, "session" | "always") {
        return Err(PluginError::invalid_request("invalid scope"));
    }
    let now = UtcSeconds::new(Utc::now());
    let stored_session = if scope == "always" { "" } else { session_id };
    let active = plugin_write_grants::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        plugin_slug: Set(slug.to_owned()),
        user_id: Set(DbUuid(user_id)),
        surface: Set(surface.to_owned()),
        scope: Set(scope.to_owned()),
        session_id: Set(stored_session.to_owned()),
        inserted_at: Set(now),
        updated_at: Set(now),
    };
    plugin_write_grants::Entity::insert(active)
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec(db.conn())
        .await?;
    Ok(())
}

/// A user's standing (`always`) grants across all plugins, newest first.
pub async fn list_for_user(db: &Db, user_id: Uuid) -> Result<Vec<WriteGrantRecord>, PluginError> {
    let rows = plugin_write_grants::Entity::find()
        .filter(plugin_write_grants::Column::UserId.eq(DbUuid(user_id)))
        .filter(plugin_write_grants::Column::Scope.eq("always"))
        .order_by_desc(plugin_write_grants::Column::InsertedAt)
        .all(db.conn())
        .await?;
    Ok(rows.into_iter().map(WriteGrantRecord::from_model).collect())
}

/// Deletes the user's session grants for `slug` from other page sessions.
pub async fn prune_sessions(
    db: &Db,
    user_id: Uuid,
    slug: &str,
    session_id: &str,
) -> Result<(), PluginError> {
    plugin_write_grants::Entity::delete_many()
        .filter(plugin_write_grants::Column::UserId.eq(DbUuid(user_id)))
        .filter(plugin_write_grants::Column::PluginSlug.eq(slug))
        .filter(plugin_write_grants::Column::Scope.eq("session"))
        .filter(plugin_write_grants::Column::SessionId.ne(session_id))
        .exec(db.conn())
        .await?;
    Ok(())
}

/// Deletes every grant and pending write for `slug`.
pub async fn purge(db: &Db, slug: &str) -> Result<(), PluginError> {
    plugin_write_grants::Entity::delete_many()
        .filter(plugin_write_grants::Column::PluginSlug.eq(slug))
        .exec(db.conn())
        .await?;
    plugin_pending_writes::Entity::delete_many()
        .filter(plugin_pending_writes::Column::PluginSlug.eq(slug))
        .exec(db.conn())
        .await?;
    Ok(())
}

/// Deletes one of the user's own grants.
pub async fn revoke(db: &Db, user_id: Uuid, grant_id: Uuid) -> Result<(), PluginError> {
    let result = plugin_write_grants::Entity::delete_many()
        .filter(plugin_write_grants::Column::Id.eq(DbUuid(grant_id)))
        .filter(plugin_write_grants::Column::UserId.eq(DbUuid(user_id)))
        .exec(db.conn())
        .await?;
    if result.rows_affected == 0 {
        Err(PluginError::not_found("grant not found"))
    } else {
        Ok(())
    }
}

/// Validates role ceilings (`put_ceilings/2`).
pub fn validate_ceilings(ceilings: &Map<String, Value>) -> Result<(), PluginError> {
    let valid = ceilings.iter().all(|(role, scope)| {
        ROLES.contains(&role.as_str())
            && scope
                .as_str()
                .is_some_and(|scope| matches!(scope, "none" | "once" | "session" | "always"))
    });
    if valid {
        Ok(())
    } else {
        Err(PluginError::invalid_request("invalid role ceilings"))
    }
}

/// Surface label shown in confirmations (English msgids from
/// `PageWrites.surface_label/1`).
pub fn surface_label(surface: &str) -> &str {
    match surface {
        "playback:watched" => "Watch history",
        "collections:favorite" => "Favorites",
        "collections:write" => "Collections",
        "media:add" => "Adding media",
        other => other,
    }
}
