//! Plugin shelves: declarations, per-user rows, verified items, feedback
//! (`plugin_shelves`, `plugin_shelf_items`, `plugin_shelf_dismissals`,
//! `Mydia.Plugins.Shelves`).

use std::collections::HashSet;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use futures::StreamExt as _;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcMicros};
use mydia_events::EventBus;
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entities::{plugin_shelf_dismissals, plugin_shelf_items, plugin_shelves};
use crate::error::{PluginError, PluginErrorType};
use crate::events::ShelfUpdated;
use crate::hooks::{MediaRef, MetadataSummary, PlatformHooks, ProviderKey};
use crate::registry::Registry;
use crate::service::{PluginEvent, PluginsService};

pub const RAIL_LIMIT: usize = 12;
pub const FILL_LIMIT: usize = 24;
pub const MIN_ITEMS: usize = 3;
const CANDIDATE_HEADROOM: usize = 4;
/// Candidates looked up at the same time (`Verifier` `@resolve_concurrency`).
const RESOLVE_CONCURRENCY: usize = 6;
/// How long each lookup may take (`Verifier` `@resolve_timeout`).
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
const ERROR_MAX: usize = 500;
const FEEDBACK_LIMIT: usize = 50;
const MIN_REFRESH_SECONDS: i64 = 3_600;
const REASON_MAX: usize = 140;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfDeclared {
    pub slug: String,
    pub key: String,
    pub title: String,
    pub placement: String,
    pub scope: String,
    pub ttl_seconds: i64,
    pub refresh_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfRecord {
    pub id: Uuid,
    pub plugin_slug: String,
    pub shelf_key: String,
    pub user_id: Uuid,
    pub status: String,
    pub filled_at: Option<DateTime<Utc>>,
    pub stale_at: Option<DateTime<Utc>>,
    pub failure_count: i32,
    pub last_error: Option<String>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ShelfRecord {
    fn from_model(m: plugin_shelves::Model) -> Self {
        Self {
            id: m.id.0,
            plugin_slug: m.plugin_slug,
            shelf_key: m.shelf_key,
            user_id: m.user_id.0,
            status: m.status,
            filled_at: m.filled_at.map(|t| t.get()),
            stale_at: m.stale_at.map(|t| t.get()),
            failure_count: m.failure_count,
            last_error: m.last_error,
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
#[schema(as = PluginShelfItemSnapshot)]
pub struct ShelfItemRecord {
    pub id: Uuid,
    pub shelf_id: Uuid,
    pub position: i32,
    pub media_type: String,
    pub provider: String,
    pub provider_id: i32,
    pub reason: Option<String>,
    pub title: String,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ShelfItemRecord {
    fn from_model(m: plugin_shelf_items::Model) -> Self {
        Self {
            id: m.id.0,
            shelf_id: m.shelf_id.0,
            position: m.position,
            media_type: m.media_type,
            provider: m.provider,
            provider_id: m.provider_id,
            reason: m.reason,
            title: m.title,
            year: m.year,
            poster_path: m.poster_path,
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }

    pub fn provider_key(&self) -> ProviderKey {
        ProviderKey {
            media_type: self.media_type.clone(),
            provider: self.provider.clone(),
            provider_id: self.provider_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShelfFeedbackRecord {
    pub id: Uuid,
    pub plugin_slug: String,
    pub shelf_key: String,
    pub user_id: Uuid,
    pub media_type: String,
    pub provider: String,
    pub provider_id: i32,
    pub rating: String,
    pub via: Option<String>,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub inserted_at: DateTime<Utc>,
}

impl ShelfFeedbackRecord {
    fn from_model(m: plugin_shelf_dismissals::Model) -> Self {
        Self {
            id: m.id.0,
            plugin_slug: m.plugin_slug,
            shelf_key: m.shelf_key,
            user_id: m.user_id.0,
            media_type: m.media_type,
            provider: m.provider,
            provider_id: m.provider_id,
            rating: m.rating,
            via: m.via,
            title: m.title,
            year: m.year,
            inserted_at: m.inserted_at.get(),
        }
    }

    pub fn provider_key(&self) -> ProviderKey {
        ProviderKey {
            media_type: self.media_type.clone(),
            provider: self.provider.clone(),
            provider_id: self.provider_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShelfView {
    pub declared: ShelfDeclared,
    pub shelf: ShelfRecord,
    pub items: Vec<ShelfItemRecord>,
    pub stale: bool,
    pub added: HashSet<ProviderKey>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShelfFillOutcome {
    Filled,
    Kept,
    Failed,
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureSummary {
    pub failing: u64,
    pub last_error: Option<String>,
}

/// Every shelf declared by an enabled plugin holding `surfaces:shelf`.
pub fn declared(registry: &Registry) -> Vec<ShelfDeclared> {
    let mut out = Vec::new();
    for plugin in registry.list() {
        if !plugin.enabled || !plugin.granted("surfaces:shelf") {
            continue;
        }
        for shelf in &plugin.shelves {
            let Some(map) = shelf.as_object() else {
                continue;
            };
            let Some(key) = map.get("key").and_then(Value::as_str) else {
                continue;
            };
            let Some(title) = map.get("title").and_then(Value::as_str) else {
                continue;
            };
            let placement = map
                .get("placement")
                .and_then(Value::as_str)
                .unwrap_or("home");
            let scope = map.get("scope").and_then(Value::as_str).unwrap_or("user");
            let ttl_seconds = map
                .get("ttl_seconds")
                .and_then(Value::as_i64)
                .unwrap_or(3_600);
            let refresh_on = map
                .get("refresh_on")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            out.push(ShelfDeclared {
                slug: plugin.slug.clone(),
                key: key.to_owned(),
                title: title.to_owned(),
                placement: placement.to_owned(),
                scope: scope.to_owned(),
                ttl_seconds,
                refresh_on,
            });
        }
    }
    out
}

pub fn declared_for(registry: &Registry, placement: &str) -> Vec<ShelfDeclared> {
    declared(registry)
        .into_iter()
        .filter(|d| d.placement == placement)
        .collect()
}

pub fn get_declared(registry: &Registry, slug: &str, key: &str) -> Option<ShelfDeclared> {
    declared(registry)
        .into_iter()
        .find(|d| d.slug == slug && d.key == key)
}

pub fn is_stale(shelf: &ShelfRecord, now: DateTime<Utc>) -> bool {
    shelf.stale_at.is_none_or(|stale_at| now >= stale_at)
}

pub async fn get_shelf(db: &Db, id: Uuid) -> Result<Option<ShelfRecord>, PluginError> {
    Ok(plugin_shelves::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await?
        .map(ShelfRecord::from_model))
}

pub async fn ensure_shelf(
    db: &Db,
    clock: &dyn Clock,
    declared: &ShelfDeclared,
    user_id: Uuid,
) -> Result<ShelfRecord, PluginError> {
    if let Some(row) = plugin_shelves::Entity::find()
        .filter(plugin_shelves::Column::PluginSlug.eq(&declared.slug))
        .filter(plugin_shelves::Column::ShelfKey.eq(&declared.key))
        .filter(plugin_shelves::Column::UserId.eq(DbUuid(user_id)))
        .one(db.conn())
        .await?
    {
        return Ok(ShelfRecord::from_model(row));
    }
    let now = UtcMicros::new(clock.now());
    let active = plugin_shelves::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        plugin_slug: Set(declared.slug.clone()),
        shelf_key: Set(declared.key.clone()),
        user_id: Set(DbUuid(user_id)),
        status: Set("idle".to_owned()),
        filled_at: Set(None),
        stale_at: Set(None),
        failure_count: Set(0),
        last_error: Set(None),
        inserted_at: Set(now),
        updated_at: Set(now),
    };
    plugin_shelves::Entity::insert(active)
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec(db.conn())
        .await?;
    let row = plugin_shelves::Entity::find()
        .filter(plugin_shelves::Column::PluginSlug.eq(&declared.slug))
        .filter(plugin_shelves::Column::ShelfKey.eq(&declared.key))
        .filter(plugin_shelves::Column::UserId.eq(DbUuid(user_id)))
        .one(db.conn())
        .await?
        .ok_or_else(|| PluginError::internal("shelf row disappeared"))?;
    Ok(ShelfRecord::from_model(row))
}

pub async fn items(db: &Db, shelf_id: Uuid) -> Result<Vec<ShelfItemRecord>, PluginError> {
    let rows = plugin_shelf_items::Entity::find()
        .filter(plugin_shelf_items::Column::ShelfId.eq(DbUuid(shelf_id)))
        .order_by_asc(plugin_shelf_items::Column::Position)
        .order_by_asc(plugin_shelf_items::Column::InsertedAt)
        .all(db.conn())
        .await?;
    Ok(rows.into_iter().map(ShelfItemRecord::from_model).collect())
}

pub async fn list_for_user(
    db: &Db,
    clock: &dyn Clock,
    registry: &Registry,
    user_id: Uuid,
    placement: &str,
) -> Result<Vec<ShelfView>, PluginError> {
    let now = clock.now();
    let mut out = Vec::new();
    for declared in declared_for(registry, placement) {
        let shelf = ensure_shelf(db, clock, &declared, user_id).await?;
        let items = items(db, shelf.id).await?;
        let stale = is_stale(&shelf, now);
        let added = added_item_keys(db, &shelf).await?;
        out.push(ShelfView {
            declared,
            shelf,
            items,
            stale,
            added,
        });
    }
    Ok(out)
}

async fn titled_feedback(
    db: &Db,
    shelf: &ShelfRecord,
) -> Result<Vec<ShelfFeedbackRecord>, PluginError> {
    let rows = plugin_shelf_dismissals::Entity::find()
        .filter(plugin_shelf_dismissals::Column::PluginSlug.eq(&shelf.plugin_slug))
        .filter(plugin_shelf_dismissals::Column::ShelfKey.eq(&shelf.shelf_key))
        .filter(plugin_shelf_dismissals::Column::UserId.eq(DbUuid(shelf.user_id)))
        .filter(plugin_shelf_dismissals::Column::Title.is_not_null())
        .order_by_desc(plugin_shelf_dismissals::Column::InsertedAt)
        .all(db.conn())
        .await?;
    Ok(rows
        .into_iter()
        .map(ShelfFeedbackRecord::from_model)
        .collect())
}

pub async fn added_item_keys(
    db: &Db,
    shelf: &ShelfRecord,
) -> Result<HashSet<ProviderKey>, PluginError> {
    Ok(titled_feedback(db, shelf)
        .await?
        .into_iter()
        .filter(|f| f.rating == "up" && f.via.as_deref() == Some("added"))
        .map(|f| f.provider_key())
        .collect())
}

pub async fn dismissed_keys(
    db: &Db,
    shelf: &ShelfRecord,
) -> Result<HashSet<ProviderKey>, PluginError> {
    let rows = plugin_shelf_dismissals::Entity::find()
        .filter(plugin_shelf_dismissals::Column::PluginSlug.eq(&shelf.plugin_slug))
        .filter(plugin_shelf_dismissals::Column::ShelfKey.eq(&shelf.shelf_key))
        .filter(plugin_shelf_dismissals::Column::UserId.eq(DbUuid(shelf.user_id)))
        .all(db.conn())
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| ShelfFeedbackRecord::from_model(r).provider_key())
        .collect())
}

pub async fn feedback_values(db: &Db, shelf: &ShelfRecord) -> Result<Vec<Value>, PluginError> {
    let mut rows = titled_feedback(db, shelf).await?;
    rows.truncate(FEEDBACK_LIMIT);
    Ok(rows
        .into_iter()
        .map(|f| {
            let (tmdb_id, tvdb_id) = if f.provider == "tmdb" {
                (Some(f.provider_id), None)
            } else {
                (None, Some(f.provider_id))
            };
            json!({
                "item": {
                    "media_type": f.media_type,
                    "tmdb_id": tmdb_id,
                    "tvdb_id": tvdb_id,
                    "imdb_id": Value::Null,
                },
                "title": f.title.unwrap_or_default(),
                "year": f.year,
                "rating": f.rating,
                "via": f.via,
            })
        })
        .collect())
}

pub async fn exclude_values(db: &Db, shelf: &ShelfRecord) -> Result<Vec<Value>, PluginError> {
    let current: HashSet<ProviderKey> = items(db, shelf.id)
        .await?
        .into_iter()
        .map(|i| i.provider_key())
        .collect();
    let dismissed = dismissed_keys(db, shelf).await?;
    let mut all: Vec<ProviderKey> = current.into_iter().collect();
    for key in dismissed {
        if !all.contains(&key) {
            all.push(key);
        }
    }
    Ok(all
        .into_iter()
        .map(|key| {
            let (tmdb_id, tvdb_id) = if key.provider == "tmdb" {
                (Some(key.provider_id), None)
            } else {
                (None, Some(key.provider_id))
            };
            json!({
                "media_type": key.media_type,
                "tmdb_id": tmdb_id,
                "tvdb_id": tvdb_id,
                "imdb_id": Value::Null,
            })
        })
        .collect())
}

/// Marks a user's shelves stale when a matching event fires
/// (`Shelves.mark_stale/2`).
pub async fn mark_stale(
    db: &Db,
    registry: &Registry,
    event: &PluginEvent,
    now: DateTime<Utc>,
) -> Result<(), PluginError> {
    if event.actor_type.as_deref() != Some("user") {
        return Ok(());
    }
    let Some(user_id) = event
        .actor_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return Ok(());
    };
    let watching: Vec<(String, String)> = declared(registry)
        .into_iter()
        .filter(|d| d.refresh_on.iter().any(|e| e == &event.event_type))
        .map(|d| (d.slug, d.key))
        .collect();
    if watching.is_empty() {
        return Ok(());
    }
    let shelves = plugin_shelves::Entity::find()
        .filter(plugin_shelves::Column::UserId.eq(DbUuid(user_id)))
        .filter(plugin_shelves::Column::FilledAt.is_not_null())
        .all(db.conn())
        .await?;
    for row in shelves {
        if !watching.contains(&(row.plugin_slug.clone(), row.shelf_key.clone())) {
            continue;
        }
        let Some(stale_at) = row.stale_at else {
            continue;
        };
        let Some(filled_at) = row.filled_at else {
            continue;
        };
        let earliest = filled_at.get() + TimeDelta::seconds(MIN_REFRESH_SECONDS);
        let target = if now < earliest { earliest } else { now };
        if target < stale_at.get() {
            let mut active: plugin_shelves::ActiveModel = row.into();
            active.stale_at = Set(Some(UtcMicros::new(target)));
            active.updated_at = Set(UtcMicros::new(now));
            active.update(db.conn()).await?;
        }
    }
    Ok(())
}

/// Empties every shelf of a user and marks them stale, so the next visit
/// refills under whatever rules now apply (`Shelves.reset_for_user/1`). One
/// transaction; like Elixir's `update_all` it leaves `updated_at` alone.
/// Publishes [`ShelfUpdated`] per shelf after the commit.
pub async fn reset_for_user(db: &Db, events: &EventBus, user_id: Uuid) -> Result<(), PluginError> {
    let shelf_ids: Vec<DbUuid> = plugin_shelves::Entity::find()
        .filter(plugin_shelves::Column::UserId.eq(DbUuid(user_id)))
        .all(db.conn())
        .await?
        .into_iter()
        .map(|s| s.id)
        .collect();
    if shelf_ids.is_empty() {
        return Ok(());
    }
    let ids = shelf_ids.clone();
    db.write_txn(move |txn| {
        Box::pin(async move {
            plugin_shelf_items::Entity::delete_many()
                .filter(plugin_shelf_items::Column::ShelfId.is_in(ids.iter().copied()))
                .exec(txn)
                .await?;
            plugin_shelves::Entity::update_many()
                .col_expr(
                    plugin_shelves::Column::StaleAt,
                    Expr::value(Option::<UtcMicros>::None),
                )
                .col_expr(
                    plugin_shelves::Column::FilledAt,
                    Expr::value(Option::<UtcMicros>::None),
                )
                .filter(plugin_shelves::Column::Id.is_in(ids.iter().copied()))
                .exec(txn)
                .await?;
            Ok(())
        })
    })
    .await?;
    for shelf_id in shelf_ids {
        events.publish(ShelfUpdated {
            user_id,
            shelf_id: shelf_id.0,
        });
    }
    Ok(())
}

pub async fn purge(db: &Db, slug: &str) -> Result<(), PluginError> {
    plugin_shelves::Entity::delete_many()
        .filter(plugin_shelves::Column::PluginSlug.eq(slug))
        .exec(db.conn())
        .await?;
    plugin_shelf_dismissals::Entity::delete_many()
        .filter(plugin_shelf_dismissals::Column::PluginSlug.eq(slug))
        .exec(db.conn())
        .await?;
    Ok(())
}

pub async fn failure_summary(db: &Db, slug: &str) -> Result<FailureSummary, PluginError> {
    let failed = plugin_shelves::Entity::find()
        .filter(plugin_shelves::Column::PluginSlug.eq(slug))
        .filter(plugin_shelves::Column::Status.eq("failed"))
        .all(db.conn())
        .await?;
    let failing = failed.len() as u64;
    let last_error = failed
        .into_iter()
        .max_by_key(|s| s.updated_at)
        .and_then(|s| s.last_error);
    Ok(FailureSummary {
        failing,
        last_error,
    })
}

async fn owned_item(
    db: &Db,
    user_id: Uuid,
    item_id: Uuid,
) -> Result<(ShelfRecord, ShelfItemRecord), PluginError> {
    let Some(item) = plugin_shelf_items::Entity::find_by_id(DbUuid(item_id))
        .one(db.conn())
        .await?
    else {
        return Err(PluginError::not_found("shelf item not found"));
    };
    let Some(shelf) = plugin_shelves::Entity::find_by_id(item.shelf_id)
        .one(db.conn())
        .await?
    else {
        return Err(PluginError::not_found("shelf item not found"));
    };
    if shelf.user_id.0 != user_id {
        return Err(PluginError::not_found("shelf item not found"));
    }
    Ok((
        ShelfRecord::from_model(shelf),
        ShelfItemRecord::from_model(item),
    ))
}

async fn upsert_feedback(
    db: &Db,
    clock: &dyn Clock,
    shelf: &ShelfRecord,
    item: &ShelfItemRecord,
    rating: &str,
    via: Option<&str>,
) -> Result<(), PluginError> {
    let now = UtcMicros::new(clock.now());
    let existing = plugin_shelf_dismissals::Entity::find()
        .filter(plugin_shelf_dismissals::Column::PluginSlug.eq(&shelf.plugin_slug))
        .filter(plugin_shelf_dismissals::Column::ShelfKey.eq(&shelf.shelf_key))
        .filter(plugin_shelf_dismissals::Column::UserId.eq(DbUuid(shelf.user_id)))
        .filter(plugin_shelf_dismissals::Column::MediaType.eq(&item.media_type))
        .filter(plugin_shelf_dismissals::Column::Provider.eq(&item.provider))
        .filter(plugin_shelf_dismissals::Column::ProviderId.eq(item.provider_id))
        .one(db.conn())
        .await?;
    match existing {
        Some(row) => {
            let mut active: plugin_shelf_dismissals::ActiveModel = row.into();
            active.rating = Set(rating.to_owned());
            active.via = Set(via.map(str::to_owned));
            active.title = Set(Some(item.title.clone()));
            active.year = Set(item.year);
            active.inserted_at = Set(now);
            active.update(db.conn()).await?;
        }
        None => {
            plugin_shelf_dismissals::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                plugin_slug: Set(shelf.plugin_slug.clone()),
                shelf_key: Set(shelf.shelf_key.clone()),
                user_id: Set(DbUuid(shelf.user_id)),
                media_type: Set(item.media_type.clone()),
                provider: Set(item.provider.clone()),
                provider_id: Set(item.provider_id),
                inserted_at: Set(now),
                rating: Set(rating.to_owned()),
                via: Set(via.map(str::to_owned)),
                title: Set(Some(item.title.clone())),
                year: Set(item.year),
            }
            .insert(db.conn())
            .await?;
        }
    }
    Ok(())
}

/// Rates an item `up`/`down` and removes its card (`Shelves.rate_item/3`).
pub async fn rate_item(
    db: &Db,
    clock: &dyn Clock,
    user_id: Uuid,
    item_id: Uuid,
    rating: &str,
) -> Result<ShelfItemRecord, PluginError> {
    if !matches!(rating, "up" | "down") {
        return Err(PluginError::invalid_request("rating must be up or down"));
    }
    let (shelf, item) = owned_item(db, user_id, item_id).await?;
    upsert_feedback(
        db,
        clock,
        &shelf,
        &item,
        rating,
        (rating == "up").then_some("seen"),
    )
    .await?;
    plugin_shelf_items::Entity::delete_many()
        .filter(plugin_shelf_items::Column::Id.eq(DbUuid(item.id)))
        .exec(db.conn())
        .await?;
    Ok(item)
}

/// Records that the user added an item from the shelf (`record_added/2`).
pub async fn record_added(
    db: &Db,
    clock: &dyn Clock,
    user_id: Uuid,
    item_id: Uuid,
) -> Result<(), PluginError> {
    let (shelf, item) = owned_item(db, user_id, item_id).await?;
    upsert_feedback(db, clock, &shelf, &item, "up", Some("added")).await
}

/// Takes back a rating made by `rate_item` (`undo_rating/2`). Publishes
/// [`ShelfUpdated`] whenever the shelf is the user's, including when the card
/// is not restored (`{:ok, :not_restored}`); a missing or foreign shelf
/// publishes nothing.
pub async fn undo_rating(
    db: &Db,
    events: &EventBus,
    clock: &dyn Clock,
    user_id: Uuid,
    item: &ShelfItemRecord,
) -> Result<bool, PluginError> {
    let Some(shelf_row) = plugin_shelves::Entity::find_by_id(DbUuid(item.shelf_id))
        .one(db.conn())
        .await?
    else {
        return Ok(false);
    };
    if shelf_row.user_id.0 != user_id {
        return Ok(false);
    }
    let shelf = ShelfRecord::from_model(shelf_row);
    plugin_shelf_dismissals::Entity::delete_many()
        .filter(plugin_shelf_dismissals::Column::PluginSlug.eq(&shelf.plugin_slug))
        .filter(plugin_shelf_dismissals::Column::ShelfKey.eq(&shelf.shelf_key))
        .filter(plugin_shelf_dismissals::Column::UserId.eq(DbUuid(shelf.user_id)))
        .filter(plugin_shelf_dismissals::Column::MediaType.eq(&item.media_type))
        .filter(plugin_shelf_dismissals::Column::Provider.eq(&item.provider))
        .filter(plugin_shelf_dismissals::Column::ProviderId.eq(item.provider_id))
        .exec(db.conn())
        .await?;
    // same_fill?/2: the card still belongs to the shelf when no refill or
    // reset has happened since it was dealt.
    let filled_at = plugin_shelves::Entity::find_by_id(DbUuid(shelf.id))
        .one(db.conn())
        .await?
        .and_then(|r| r.filled_at.map(|t| t.get()));
    let all_items = items(db, shelf.id).await?;
    let same_fill = filled_at.is_some()
        && all_items.iter().all(|i| i.inserted_at == item.inserted_at)
        && (!all_items.is_empty() || filled_at == Some(item.inserted_at));
    if same_fill {
        let now = UtcMicros::new(clock.now());
        plugin_shelf_items::Entity::insert(plugin_shelf_items::ActiveModel {
            id: Set(DbUuid(item.id)),
            shelf_id: Set(DbUuid(item.shelf_id)),
            position: Set(item.position),
            media_type: Set(item.media_type.clone()),
            provider: Set(item.provider.clone()),
            provider_id: Set(item.provider_id),
            reason: Set(item.reason.clone()),
            title: Set(item.title.clone()),
            year: Set(item.year),
            poster_path: Set(item.poster_path.clone()),
            inserted_at: Set(UtcMicros::new(item.inserted_at)),
            updated_at: Set(now),
        })
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec(db.conn())
        .await?;
    }
    // After the write, so a subscriber that reloads sees the card back.
    events.publish(ShelfUpdated {
        user_id,
        shelf_id: shelf.id,
    });
    Ok(same_fill)
}

fn backoff_seconds(failures: i32, ttl: i64) -> i64 {
    let ttl = ttl.max(1);
    match failures {
        1 => ttl.min(3_600),
        2 => ttl.min(21_600),
        _ => ttl,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "each argument is a separate input of the call"
)]
async fn update_shelf(
    db: &Db,
    clock: &dyn Clock,
    shelf: &ShelfRecord,
    status: &str,
    filled_at: Option<DateTime<Utc>>,
    stale_at: Option<DateTime<Utc>>,
    failure_count: i32,
    last_error: Option<&str>,
) -> Result<ShelfRecord, PluginError> {
    let model = plugin_shelves::Entity::find_by_id(DbUuid(shelf.id))
        .one(db.conn())
        .await?
        .ok_or_else(|| PluginError::not_found("shelf not found"))?;
    let mut active: plugin_shelves::ActiveModel = model.into();
    active.status = Set(status.to_owned());
    active.filled_at = Set(filled_at.map(UtcMicros::new));
    active.stale_at = Set(stale_at.map(UtcMicros::new));
    active.failure_count = Set(failure_count);
    active.last_error = Set(last_error.map(|e| e.chars().take(ERROR_MAX).collect()));
    active.updated_at = Set(UtcMicros::new(clock.now()));
    let saved = active.update(db.conn()).await?;
    Ok(ShelfRecord::from_model(saved))
}

impl PluginsService {
    async fn fill_claim(
        &self,
        shelf: &ShelfRecord,
        ttl: i64,
        now: DateTime<Utc>,
    ) -> Result<ShelfRecord, PluginError> {
        let stale_at = now + TimeDelta::seconds(backoff_seconds(shelf.failure_count + 1, ttl));
        update_shelf(
            &self.db,
            self.clock.as_ref(),
            shelf,
            &shelf.status,
            shelf.filled_at,
            Some(stale_at),
            shelf.failure_count,
            shelf.last_error.as_deref(),
        )
        .await
    }

    async fn release_claim(
        &self,
        shelf: &ShelfRecord,
        stale_at: Option<DateTime<Utc>>,
    ) -> Result<(), PluginError> {
        update_shelf(
            &self.db,
            self.clock.as_ref(),
            shelf,
            &shelf.status,
            shelf.filled_at,
            stale_at,
            shelf.failure_count,
            shelf.last_error.as_deref(),
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn mark_shelf_failed(
        &self,
        shelf: &ShelfRecord,
        declared: &ShelfDeclared,
        message: &str,
        now: DateTime<Utc>,
    ) -> ShelfFillOutcome {
        let failures = shelf.failure_count + 1;
        let stale_at = now + TimeDelta::seconds(backoff_seconds(failures, declared.ttl_seconds));
        let _ = update_shelf(
            &self.db,
            self.clock.as_ref(),
            shelf,
            "failed",
            shelf.filled_at,
            Some(stale_at),
            failures,
            Some(message),
        )
        .await;
        ShelfFillOutcome::Failed
    }

    async fn mark_shelf_filled(
        &self,
        shelf: &ShelfRecord,
        declared: &ShelfDeclared,
        now: DateTime<Utc>,
    ) -> Result<(), PluginError> {
        let stale_at = now + TimeDelta::seconds(declared.ttl_seconds.max(1));
        update_shelf(
            &self.db,
            self.clock.as_ref(),
            shelf,
            "idle",
            Some(now),
            Some(stale_at),
            0,
            None,
        )
        .await?;
        Ok(())
    }

    /// Fills one shelf (`Shelves.fill/3`). Runs the guest through the runtime;
    /// a fake `GuestRuntime` in tests can return scripted picks.
    pub async fn fill_shelf(&self, shelf_id: Uuid) -> Result<ShelfFillOutcome, PluginError> {
        let now = self.clock.now();
        let Some(shelf) = get_shelf(&self.db, shelf_id).await? else {
            return Ok(ShelfFillOutcome::Kept);
        };
        let Some(declared) = get_declared(&self.registry, &shelf.plugin_slug, &shelf.shelf_key)
        else {
            return Ok(ShelfFillOutcome::Kept);
        };
        let Some(user) = self.principal_for_user(shelf.user_id).await? else {
            return Ok(ShelfFillOutcome::Kept);
        };
        let exclude = exclude_values(&self.db, &shelf).await?;
        let feedback = feedback_values(&self.db, &shelf).await?;
        let claimed = self.fill_claim(&shelf, declared.ttl_seconds, now).await?;
        let raw = self
            .invoke_fill_shelf(
                &declared.slug,
                &declared.key,
                user.user_id,
                user.role.as_str().to_owned(),
                exclude,
                feedback,
                u32::try_from(FILL_LIMIT).unwrap_or(24),
                now,
            )
            .await;
        match raw {
            Ok(items) => {
                self.store_picks(&claimed, &declared, &user, items, now)
                    .await
            }
            Err(error) if error.kind == PluginErrorType::Busy => {
                self.release_claim(&claimed, shelf.stale_at).await?;
                Ok(ShelfFillOutcome::Busy)
            }
            Err(error) => Ok(self
                .mark_shelf_failed(&claimed, &declared, &error.message, now)
                .await),
        }
    }

    async fn store_picks(
        &self,
        shelf: &ShelfRecord,
        declared: &ShelfDeclared,
        user: &mydia_core::auth::Principal,
        raw: Vec<Value>,
        now: DateTime<Utc>,
    ) -> Result<ShelfFillOutcome, PluginError> {
        let picks: Vec<Pick> = raw.iter().map(Pick::from_json).collect();
        let dismissed = dismissed_keys(&self.db, shelf).await?;
        let owned = self.hooks.owned_external_keys().await?;
        let requested = self.hooks.outstanding_request_keys().await?;
        let mut taken: HashSet<ProviderKey> = HashSet::new();
        taken.extend(dismissed);
        taken.extend(owned);
        taken.extend(requested);
        let mut candidates: Vec<(ProviderKey, Pick)> = Vec::new();
        let mut seen: HashSet<ProviderKey> = HashSet::new();
        for pick in picks {
            let Some(key) = pick.key() else {
                continue;
            };
            if taken.contains(&key) || !seen.insert(key.clone()) {
                continue;
            }
            candidates.push((key, pick));
        }
        let max_candidates = RAIL_LIMIT * CANDIDATE_HEADROOM;
        candidates.truncate(max_candidates);
        let any_candidate = !candidates.is_empty();
        let found = resolve_candidates(self.hooks.as_ref(), candidates).await;
        let any_found = !found.is_empty();
        let mut resolved: Vec<ResolvedPick> = Vec::new();
        for (key, pick, meta) in found {
            if self.hooks.metadata_allowed(user, &meta).await? {
                resolved.push((key, pick, meta));
            }
        }
        if any_candidate && !any_found {
            return Ok(self
                .mark_shelf_failed(
                    shelf,
                    declared,
                    "could not verify picks: the metadata relay is unavailable",
                    now,
                )
                .await);
        }
        if resolved.len() < MIN_ITEMS {
            self.mark_shelf_filled(shelf, declared, now).await?;
            return Ok(ShelfFillOutcome::Kept);
        }
        resolved.truncate(RAIL_LIMIT);
        let rows: Vec<plugin_shelf_items::ActiveModel> = resolved
            .into_iter()
            .enumerate()
            .map(|(position, (key, pick, meta))| {
                let stamp = UtcMicros::new(now);
                plugin_shelf_items::ActiveModel {
                    id: Set(DbUuid(Uuid::new_v4())),
                    shelf_id: Set(DbUuid(shelf.id)),
                    position: Set(i32::try_from(position).unwrap_or(i32::MAX)),
                    media_type: Set(key.media_type),
                    provider: Set(key.provider),
                    provider_id: Set(key.provider_id),
                    reason: Set(clean_reason(pick.reason.as_deref())),
                    title: Set(meta.title),
                    year: Set(meta.year),
                    poster_path: Set(meta.poster_path),
                    inserted_at: Set(stamp),
                    updated_at: Set(stamp),
                }
            })
            .collect();
        let shelf_id = shelf.id;
        self.db
            .write_txn(move |txn| {
                Box::pin(async move {
                    plugin_shelf_items::Entity::delete_many()
                        .filter(plugin_shelf_items::Column::ShelfId.eq(DbUuid(shelf_id)))
                        .exec(txn)
                        .await?;
                    for row in rows {
                        row.insert(txn).await?;
                    }
                    Ok(())
                })
            })
            .await?;
        self.mark_shelf_filled(shelf, declared, now).await?;
        // After the commit, so a subscriber that reloads sees the new rows.
        self.events.publish(ShelfUpdated {
            user_id: shelf.user_id,
            shelf_id,
        });
        Ok(ShelfFillOutcome::Filled)
    }

    pub async fn shelves_for_user(
        &self,
        user_id: Uuid,
        placement: &str,
    ) -> Result<Vec<ShelfView>, PluginError> {
        list_for_user(
            &self.db,
            self.clock.as_ref(),
            &self.registry,
            user_id,
            placement,
        )
        .await
    }
}

/// Records a crash/failure for a shelf outside `fill_shelf` (the `ShelfFill`
/// job backstop).
pub async fn record_crash(
    service: &PluginsService,
    shelf: &ShelfRecord,
    declared: &ShelfDeclared,
    message: &str,
) -> Result<(), PluginError> {
    let _ = service
        .mark_shelf_failed(shelf, declared, message, service.clock.now())
        .await;
    Ok(())
}

type ResolvedPick = (ProviderKey, Pick, MetadataSummary);

/// `Verifier.resolve_all/3`: the candidates the metadata relay knows, in the
/// plugin's order. Each has its own deadline, so one slow lookup cannot hold
/// the whole fill; a late, unknown or failed one is left out.
async fn resolve_candidates(
    hooks: &dyn PlatformHooks,
    candidates: Vec<(ProviderKey, Pick)>,
) -> Vec<ResolvedPick> {
    futures::stream::iter(candidates)
        .map(|(key, pick)| async move {
            let media_ref = MediaRef {
                media_type: pick.media_type.clone().unwrap_or_default(),
                tmdb_id: pick.tmdb_id,
                tvdb_id: pick.tvdb_id,
                imdb_id: pick.imdb_id.clone(),
            };
            let lookup = hooks.resolve_metadata(&media_ref);
            match tokio::time::timeout(RESOLVE_TIMEOUT, lookup).await {
                Ok(Ok(Some(meta))) => Some((key, pick, meta)),
                Ok(Ok(None) | Err(_)) | Err(_) => None,
            }
        })
        .buffered(RESOLVE_CONCURRENCY)
        .filter_map(std::future::ready)
        .collect()
        .await
}

#[derive(Debug, Clone, Default)]
struct Pick {
    media_type: Option<String>,
    tmdb_id: Option<i32>,
    tvdb_id: Option<i32>,
    imdb_id: Option<String>,
    reason: Option<String>,
}

impl Pick {
    fn from_json(value: &Value) -> Self {
        let item = value.get("item").and_then(Value::as_object);
        let get = |key: &str| item.and_then(|m| m.get(key));
        let int = |key: &str| {
            get(key)
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .filter(|v| *v > 0)
        };
        let media_type = get("media_type")
            .and_then(Value::as_str)
            .filter(|t| matches!(*t, "movie" | "tv_show"))
            .map(str::to_owned);
        Self {
            media_type,
            tmdb_id: int("tmdb_id"),
            tvdb_id: int("tvdb_id"),
            imdb_id: get("imdb_id").and_then(Value::as_str).map(str::to_owned),
            reason: value
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
    }

    fn key(&self) -> Option<ProviderKey> {
        let media_type = self.media_type.as_deref()?;
        if let Some(tmdb) = self.tmdb_id {
            return Some(ProviderKey {
                media_type: media_type.to_owned(),
                provider: "tmdb".to_owned(),
                provider_id: tmdb,
            });
        }
        if media_type == "tv_show"
            && let Some(tvdb) = self.tvdb_id
        {
            return Some(ProviderKey {
                media_type: media_type.to_owned(),
                provider: "tvdb".to_owned(),
                provider_id: tvdb,
            });
        }
        None
    }
}

fn clean_reason(reason: Option<&str>) -> Option<String> {
    let text = reason?.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        None
    } else {
        Some(text.chars().take(REASON_MAX).collect())
    }
}

/// Enqueue a `Mydia.Jobs.ShelfFill` for one shelf (`Shelves.request_fill/1`).
pub async fn request_fill(jobs: &mydia_jobs::Jobs, shelf_id: Uuid) -> Result<(), PluginError> {
    use mydia_jobs::WorkerDef;
    let def = crate::jobs::SHELF_FILL;
    let _: &WorkerDef = &def;
    jobs.insert(def.new_job(json!({"shelf_id": shelf_id.to_string()})))
        .await
        .map(|_| ())
        .map_err(|error| {
            tracing::warn!(%shelf_id, %error, "failed to enqueue ShelfFill");
            PluginError::internal(error.to_string())
        })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::time::Instant;

    use super::*;

    /// Answers a lookup of title `id` after `delay(id)`.
    struct SlowRelay {
        delay: fn(i32) -> Duration,
        running: Mutex<(usize, usize)>,
    }

    #[async_trait::async_trait]
    impl PlatformHooks for SlowRelay {
        async fn resolve_metadata(
            &self,
            target: &MediaRef,
        ) -> Result<Option<MetadataSummary>, PluginError> {
            let id = target.tmdb_id.unwrap();
            {
                let mut running = self.running.lock().unwrap();
                running.0 += 1;
                running.1 = running.1.max(running.0);
            }
            tokio::time::sleep((self.delay)(id)).await;
            self.running.lock().unwrap().0 -= 1;
            Ok(Some(MetadataSummary {
                title: format!("Title {id}"),
                year: None,
                poster_path: None,
                media_type: "movie".to_owned(),
                content_rating: None,
                provider: "tmdb".to_owned(),
                provider_id: id.to_string(),
                genres: Vec::new(),
                origin_country: Vec::new(),
                original_language: None,
            }))
        }
    }

    fn candidates(count: i32) -> Vec<(ProviderKey, Pick)> {
        (1..=count)
            .map(|id| {
                let raw = json!({"item": {"media_type": "movie", "tmdb_id": id}});
                let pick = Pick::from_json(&raw);
                (pick.key().unwrap(), pick)
            })
            .collect()
    }

    fn relay(delay: fn(i32) -> Duration) -> SlowRelay {
        SlowRelay {
            delay,
            running: Mutex::default(),
        }
    }

    fn titles(resolved: &[ResolvedPick]) -> Vec<&str> {
        resolved.iter().map(|(_, _, m)| m.title.as_str()).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn candidates_resolve_six_at_once_in_the_plugins_order() {
        // The first of each six is the slowest.
        let relay = relay(|id| Duration::from_secs(if id % 6 == 1 { 3 } else { 1 }));
        let began = Instant::now();
        let resolved = resolve_candidates(&relay, candidates(12)).await;
        let expected: Vec<String> = (1..=12).map(|id| format!("Title {id}")).collect();
        assert_eq!(titles(&resolved), expected);
        assert_eq!(relay.running.lock().unwrap().1, RESOLVE_CONCURRENCY);
        assert!(began.elapsed() <= Duration::from_secs(6));
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_candidate_is_dropped_after_ten_seconds() {
        let relay = relay(|id| Duration::from_secs(if id == 2 { 3_600 } else { 1 }));
        let began = Instant::now();
        let resolved = resolve_candidates(&relay, candidates(4)).await;
        assert_eq!(titles(&resolved), ["Title 1", "Title 3", "Title 4"]);
        assert_eq!(began.elapsed().as_secs(), 10);
    }
}
