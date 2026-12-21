//! The write side and host confirmation of plugin pages
//! (`Mydia.Plugins.PageActions`, `PageWrites`, `Grants`, `PendingWrite`,
//! `Journal`) plus page reads (`PageReads`).

use chrono::{DateTime, TimeDelta, Utc};
use mydia_core::auth::{Principal, Role};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcMicros, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, DatabaseTransaction, EntityTrait as _,
    QueryFilter as _, QueryOrder as _, Set,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::entities::plugin_pending_writes;
use crate::error::{PluginError, PluginErrorType};
use crate::grants;
use crate::hooks::{
    CollectionInput, CollectionSnapshot, ContentRef, FavoriteResult, MediaRef, ProgressSnapshot,
    ProgressWrite, RequestCreateResult, RequestInput, SearchHit, WatchWriteStatus,
};
use crate::journal::{self, Inverse, JournalRecord};
use crate::plugin::Plugin;
use crate::service::PluginsService;

const PENDING_TTL_SECONDS: i64 = 3600;
const MAX_PENDING_PER_SESSION: usize = 50;
const MAX_NAME_LENGTH: usize = 200;
const SEARCH_LIMIT_CAP: usize = 25;
const SEARCH_LIMIT_DEFAULT: usize = 10;

/// Pending writes awaiting the user's decision.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingRecord {
    pub id: Uuid,
    pub plugin_slug: String,
    pub user_id: Uuid,
    pub session_id: String,
    pub op: String,
    pub surface: String,
    pub args: Value,
    pub description: String,
    pub expires_at: DateTime<Utc>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl PendingRecord {
    pub fn from_model(m: plugin_pending_writes::Model) -> Self {
        let args = serde_json::from_str(&m.args).unwrap_or_else(|_| json!({}));
        Self {
            id: m.id.0,
            plugin_slug: m.plugin_slug,
            user_id: m.user_id.0,
            session_id: m.session_id,
            op: m.op,
            surface: m.surface,
            args,
            description: m.description,
            expires_at: m.expires_at.get(),
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }
}

/// Why an undo was refused (`Journal.undo_entry/2`).
#[derive(Debug, Clone, PartialEq)]
pub enum UndoError {
    NotFound,
    Conflict,
    Irreversible,
    AlreadyUndone,
    Other(PluginError),
}

impl From<PluginError> for UndoError {
    fn from(error: PluginError) -> Self {
        Self::Other(error)
    }
}

/// Outcome of a page write (`write-outcome`).
#[derive(Debug, Clone, PartialEq)]
pub enum WriteOutcome {
    Done(Value),
    NeedsConfirmation(Uuid),
}

impl WriteOutcome {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Done(result) => json!({"done": result.to_string()}),
            Self::NeedsConfirmation(id) => json!({"needs-confirmation": id.to_string()}),
        }
    }
}

fn surface_of(op: &str) -> Result<&'static str, PluginError> {
    match op {
        "watch_state" => Ok("playback:watched"),
        "favorite_add" => Ok("collections:favorite"),
        "collection_create"
        | "collection_update"
        | "collection_add_items"
        | "collection_remove_items" => Ok("collections:write"),
        "media_request" | "media_add" => Ok("media:add"),
        other => Err(PluginError::invalid_request(format!(
            "unknown page write op {other}"
        ))),
    }
}

pub fn surface_label(surface: &str) -> &str {
    grants::surface_label(surface)
}

fn parse_uuid(value: &Value) -> Option<Uuid> {
    value.as_str().and_then(|s| Uuid::parse_str(s).ok())
}

fn role_rank(role: Role) -> i32 {
    match role {
        Role::Admin => 4,
        Role::User => 3,
        Role::Readonly => 2,
        Role::Guest => 1,
    }
}

impl PluginsService {
    // ── page reads / host function entry points ───────────────────────────

    pub async fn page_search(
        &self,
        ctx: &crate::host_functions::HostContext,
        req: Value,
    ) -> Result<Value, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        if !plugin.granted("data:search") {
            return Err(PluginError::capability_denied("data:search not granted"));
        }
        let user = self.page_user_principal(ctx).await?;
        let map = req
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("search request must be an object"))?;
        let query = map.get("query").and_then(Value::as_str).unwrap_or_default();
        let limit = map
            .get("limit")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .map_or(SEARCH_LIMIT_DEFAULT, |n| (n as usize).min(SEARCH_LIMIT_CAP));
        let types: Vec<String> = match map.get("media-type").and_then(Value::as_str) {
            Some("movie") => vec!["movie".to_owned()],
            Some("tv_show") => vec!["tv_show".to_owned()],
            _ => vec!["movie".to_owned(), "tv_show".to_owned()],
        };
        let kind = map.get("kind").and_then(Value::as_str).unwrap_or_default();
        let hits: Vec<SearchHit> = match kind {
            "library" => {
                self.hooks
                    .search_library(&user, query, &types, limit)
                    .await?
            }
            "catalog" => {
                self.hooks
                    .search_catalog(&user, query, &types, limit)
                    .await?
            }
            _ => {
                return Err(PluginError::invalid_request("unknown search kind"));
            }
        };
        let items: Vec<Value> = hits
            .into_iter()
            .map(|hit| {
                json!({
                    "kind": hit.kind,
                    "item-type": hit.item_type,
                    "title": hit.title,
                    "year": hit.year,
                    "media-item-id": hit.media_item_id.map(|u| u.to_string()),
                    "tmdb-id": hit.tmdb_id,
                    "tvdb-id": hit.tvdb_id,
                    "poster-path": hit.poster_path,
                    "overview": hit.overview,
                    "vote-count": hit.vote_count,
                })
            })
            .collect();
        Ok(Value::Array(items))
    }

    async fn page_user_principal(
        &self,
        ctx: &crate::host_functions::HostContext,
    ) -> Result<Principal, PluginError> {
        if !matches!(
            ctx.handler,
            crate::runtime::Handler::OnHttp | crate::runtime::Handler::FillShelf
        ) {
            return Err(PluginError::capability_denied(
                "this call needs an acting user",
            ));
        }
        let user_id = ctx
            .acting_user_id
            .ok_or_else(|| PluginError::capability_denied("this call needs an acting user"))?;
        self.principal_for_user(user_id)
            .await?
            .ok_or_else(|| PluginError::capability_denied("unknown user"))
    }

    // ── page writes ───────────────────────────────────────────────────────

    pub async fn page_media_add(
        &self,
        ctx: &crate::host_functions::HostContext,
        target: Value,
    ) -> Result<WriteOutcome, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        let user = self.page_only_principal(ctx).await?;
        let map = target
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("media-add target must be an object"))?;
        let media_type = map
            .get("media-type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !matches!(media_type, "movie" | "tv_show") {
            return Err(PluginError::invalid_request(
                "media-type must be movie or tv_show",
            ));
        }
        let tmdb_id = map
            .get("tmdb-id")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok());
        let tvdb_id = map
            .get("tvdb-id")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok());
        let (provider, provider_id) = if media_type == "tv_show" {
            match (tvdb_id, tmdb_id) {
                (Some(tvdb), _) => ("tvdb", tvdb),
                (_, Some(tmdb)) => ("tmdb", tmdb),
                _ => {
                    return Err(PluginError::invalid_request("tvdb-id or tmdb-id required"));
                }
            }
        } else {
            match tmdb_id {
                Some(tmdb) => ("tmdb", tmdb),
                None => {
                    return Err(PluginError::invalid_request("tmdb-id required for a movie"));
                }
            }
        };
        let media_ref = MediaRef {
            media_type: media_type.to_owned(),
            tmdb_id: (provider == "tmdb").then_some(provider_id),
            tvdb_id: (provider == "tvdb").then_some(provider_id),
            imdb_id: None,
        };
        let Some(meta) = self.hooks.resolve_metadata(&media_ref).await? else {
            return Err(PluginError::not_found("no catalog entry for that id"));
        };
        let can_request = user.role == Role::Guest;
        let can_add = user.at_least(Role::User);
        let (op, args) = if can_request {
            (
                "media_request",
                json!({
                    "media_type": media_type,
                    "tmdb_id": (provider == "tmdb").then_some(provider_id),
                    "tvdb_id": (provider == "tvdb").then_some(provider_id),
                    "title": meta.title,
                    "year": meta.year,
                }),
            )
        } else if can_add {
            (
                "media_add",
                json!({
                    "media_type": media_type,
                    "provider": provider,
                    "provider_id": provider_id,
                    "title": meta.title,
                    "year": meta.year,
                }),
            )
        } else {
            return Err(PluginError::capability_denied(format!(
                "role {} cannot add media",
                user.role.as_str()
            )));
        };
        let mut ctx_for_perform = ctx.clone();
        ctx_for_perform.role = Some(user.role.as_str().to_owned());
        self.perform_write(&plugin, &ctx_for_perform, &user, op, args)
            .await
    }

    pub async fn page_collection_create(
        &self,
        ctx: &crate::host_functions::HostContext,
        attrs: Value,
    ) -> Result<WriteOutcome, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        let user = self.page_only_principal(ctx).await?;
        let map = attrs
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("collection attrs must be an object"))?;
        let name = opt_str(map.get("name"));
        if let Some(name) = &name
            && name.len() > MAX_NAME_LENGTH
        {
            return Err(PluginError::invalid_request("collection name is too long"));
        }
        let args = json!({
            "name": name,
            "description": opt_str(map.get("description")),
            "type": opt_str(map.get("kind")).unwrap_or_else(|| "manual".to_owned()),
            "smart_rules": opt_str(map.get("smart-rules-json")),
        });
        self.perform_write(&plugin, ctx, &user, "collection_create", args)
            .await
    }

    pub async fn page_collection_update(
        &self,
        ctx: &crate::host_functions::HostContext,
        id: &str,
        attrs: Value,
    ) -> Result<WriteOutcome, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        let user = self.page_only_principal(ctx).await?;
        let map = attrs
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("collection attrs must be an object"))?;
        let mut changes = Map::new();
        for (source, target) in [
            ("name", "name"),
            ("description", "description"),
            ("smart-rules-json", "smart_rules"),
        ] {
            if let Some(value) = map.get(source)
                && !value.is_null()
            {
                if target == "name" && value.as_str().is_some_and(|s| s.len() > MAX_NAME_LENGTH) {
                    return Err(PluginError::invalid_request("collection name is too long"));
                }
                changes.insert(target.to_owned(), value.clone());
            }
        }
        let args = json!({"id": id, "attrs": Value::Object(changes)});
        self.perform_write(&plugin, ctx, &user, "collection_update", args)
            .await
    }

    pub async fn page_collection_add_items(
        &self,
        ctx: &crate::host_functions::HostContext,
        id: &str,
        ids: Vec<String>,
    ) -> Result<WriteOutcome, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        let user = self.page_only_principal(ctx).await?;
        let args = json!({"id": id, "media_item_ids": ids});
        self.perform_write(&plugin, ctx, &user, "collection_add_items", args)
            .await
    }

    pub async fn page_collection_remove_items(
        &self,
        ctx: &crate::host_functions::HostContext,
        id: &str,
        ids: Vec<String>,
    ) -> Result<WriteOutcome, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        let user = self.page_only_principal(ctx).await?;
        let args = json!({"id": id, "media_item_ids": ids});
        self.perform_write(&plugin, ctx, &user, "collection_remove_items", args)
            .await
    }

    pub async fn page_mark_watched_state(
        &self,
        ctx: &crate::host_functions::HostContext,
        target: Value,
    ) -> Result<WriteOutcome, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        let user = self.page_only_principal(ctx).await?;
        let map = target
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("watch target must be an object"))?;
        let content = self
            .match_content_ref(map)
            .await?
            .ok_or_else(|| PluginError::not_found("no library item matches"))?;
        let content_json = match content {
            ContentRef::Movie(id) => json!({"media_item_id": id.to_string()}),
            ContentRef::Episode(id) => json!({"episode_id": id.to_string()}),
        };
        let args = json!({
            "content": content_json,
            "watched": map.get("watched").and_then(Value::as_bool) == Some(true),
            "position_seconds": map.get("position-seconds").and_then(Value::as_i64),
            "duration_seconds": map.get("duration-seconds").and_then(Value::as_i64),
        });
        self.perform_write(&plugin, ctx, &user, "watch_state", args)
            .await
    }

    pub async fn page_add_favorite(
        &self,
        ctx: &crate::host_functions::HostContext,
        target: Value,
    ) -> Result<WriteOutcome, PluginError> {
        let plugin = self.host_plugin(&ctx.slug).await?;
        let user = self.page_only_principal(ctx).await?;
        let map = target
            .as_object()
            .ok_or_else(|| PluginError::invalid_request("favorite target must be an object"))?;
        let ids = crate::hooks::ExternalIds {
            imdb: opt_str(map.get("imdb-id")),
            tmdb: map
                .get("tmdb-id")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            tvdb: map
                .get("tvdb-id")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            ..Default::default()
        };
        let Some(media_item_id) = self.hooks.media_by_external_ids(&ids, None).await? else {
            return Err(PluginError::not_found("no library item matches"));
        };
        let args = json!({"media_item_id": media_item_id.to_string()});
        self.perform_write(&plugin, ctx, &user, "favorite_add", args)
            .await
    }

    async fn match_content_ref(
        &self,
        target: &Map<String, Value>,
    ) -> Result<Option<ContentRef>, PluginError> {
        let ids = crate::hooks::ExternalIds {
            imdb: opt_str(target.get("imdb-id")),
            tmdb: target
                .get("tmdb-id")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            tvdb: target
                .get("tvdb-id")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            season: target
                .get("season-number")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            episode: target
                .get("episode-number")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
        };
        if let (Some(season), Some(episode)) = (ids.season, ids.episode) {
            let Some(show) = self
                .hooks
                .media_by_external_ids(&ids, Some("tv_show"))
                .await?
            else {
                return Ok(None);
            };
            let Some(episode_id) = self.hooks.episode_id(show, season, episode).await? else {
                return Ok(None);
            };
            return Ok(Some(ContentRef::Episode(episode_id)));
        }
        let Some(movie) = self
            .hooks
            .media_by_external_ids(&ids, Some("movie"))
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(ContentRef::Movie(movie)))
    }

    async fn perform_write(
        &self,
        plugin: &Plugin,
        ctx: &crate::host_functions::HostContext,
        user: &Principal,
        op: &str,
        args: Value,
    ) -> Result<WriteOutcome, PluginError> {
        let surface = surface_of(op)?;
        self.require_surface_granted(plugin, surface)?;
        self.require_write_role(plugin, user, op).await?;
        let args_map = args.as_object().cloned().unwrap_or_default();
        let description = self.describe_write(op, &args_map, user).await;
        let session_id = ctx.session_id.clone().unwrap_or_default();
        let granted = grants::granted(
            &self.db,
            &plugin.slug,
            user.user_id,
            user.role.as_str(),
            surface,
            &session_id,
        )
        .await?;
        if granted {
            let outcome = self
                .execute_and_journal(
                    &plugin.slug,
                    user,
                    op,
                    &args,
                    &description,
                    &ctx.invocation_id,
                )
                .await?;
            Ok(WriteOutcome::Done(outcome))
        } else {
            self.park_pending(plugin, user, &session_id, op, surface, &args, &description)
                .await
        }
    }

    fn require_surface_granted(&self, plugin: &Plugin, surface: &str) -> Result<(), PluginError> {
        if plugin.granted_scoped("surfaces:write", surface) {
            Ok(())
        } else {
            Err(PluginError::capability_denied(format!(
                "surfaces:write {surface} not granted"
            )))
        }
    }

    async fn require_write_role(
        &self,
        plugin: &Plugin,
        user: &Principal,
        op: &str,
    ) -> Result<(), PluginError> {
        let ceiling = grants::ceiling(&self.db, &plugin.slug, user.role.as_str()).await?;
        if ceiling == "none" {
            return Err(PluginError::capability_denied(format!(
                "role {} cannot write through {}",
                user.role.as_str(),
                plugin.slug
            )));
        }
        let allowed = match op {
            "media_add" => role_rank(user.role) >= role_rank(Role::User),
            "media_request" => user.role == Role::Guest,
            _ => true,
        };
        if !allowed {
            return Err(PluginError::capability_denied(format!(
                "role {} cannot do this",
                user.role.as_str()
            )));
        }
        Ok(())
    }

    async fn describe_write(
        &self,
        op: &str,
        args: &Map<String, Value>,
        user: &Principal,
    ) -> String {
        match op {
            "media_request" => format!("Request {}", title_year(args)),
            "media_add" => format!("Add {} to the library", title_year(args)),
            "favorite_add" => {
                let title = match parse_uuid(args.get("media_item_id").unwrap_or(&Value::Null)) {
                    Some(id) => self
                        .hooks
                        .visible_media_item(user, id)
                        .await
                        .ok()
                        .flatten()
                        .map_or_else(|| "an item".to_owned(), |item| item.title),
                    None => "an item".to_owned(),
                };
                format!("Add {title} to Favorites")
            }
            "collection_create" => format!(
                "Create the collection \"{}\"",
                args.get("name").and_then(Value::as_str).unwrap_or_default()
            ),
            "collection_update" => format!(
                "Edit the collection \"{}\"",
                self.collection_name(user, args).await
            ),
            "collection_add_items" => format!(
                "Add {} item(s) to \"{}\"",
                args.get("media_item_ids")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len),
                self.collection_name(user, args).await
            ),
            "collection_remove_items" => format!(
                "Remove {} item(s) from \"{}\"",
                args.get("media_item_ids")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len),
                self.collection_name(user, args).await
            ),
            "watch_state" => {
                let verb = if args.get("watched").and_then(Value::as_bool) == Some(true) {
                    "Mark as watched:"
                } else {
                    "Mark as unwatched:"
                };
                let title = match args
                    .get("content")
                    .and_then(Value::as_object)
                    .and_then(|c| {
                        c.get("media_item_id")
                            .and_then(parse_uuid)
                            .map(|id| (None, Some(id)))
                            .or_else(|| {
                                c.get("episode_id")
                                    .and_then(parse_uuid)
                                    .map(|id| (Some(id), None))
                            })
                    }) {
                    Some((None, Some(id))) => self
                        .hooks
                        .media_item_for(Some(user), id)
                        .await
                        .ok()
                        .flatten()
                        .map_or_else(|| "an item".to_owned(), |item| item.title),
                    Some((Some(id), None)) => self
                        .hooks
                        .episode_label(user, id)
                        .await
                        .ok()
                        .flatten()
                        .map_or_else(
                            || "an episode".to_owned(),
                            |label| {
                                format!(
                                    "{} S{:02}E{:02}",
                                    label.show_title, label.season_number, label.episode_number
                                )
                            },
                        ),
                    _ => "an episode".to_owned(),
                };
                format!("{verb} {title}")
            }
            _ => op.to_owned(),
        }
    }

    async fn collection_name(&self, user: &Principal, args: &Map<String, Value>) -> String {
        let Some(id) = args.get("id").and_then(parse_uuid) else {
            return "a collection".to_owned();
        };
        match self.hooks.collection_state(user, id).await {
            Ok(Some(state)) => state.name,
            _ => "a collection".to_owned(),
        }
    }

    async fn prepare_op(
        &self,
        op: &str,
        args: &Value,
        user: &Principal,
    ) -> Result<Option<crate::hooks::PreparedAdd>, PluginError> {
        if op != "media_add" {
            return Ok(None);
        }
        let map = args.as_object().cloned().unwrap_or_default();
        let media_type = map
            .get("media_type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let provider = map
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let provider_id = map
            .get("provider_id")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok());
        let (tmdb_id, tvdb_id) = if provider == "tmdb" {
            (provider_id, None)
        } else {
            (None, provider_id)
        };
        self.hooks
            .prepare_media_add(user, media_type, tmdb_id, tvdb_id)
            .await
            .map(Some)
    }

    async fn execute_op(
        &self,
        txn: &DatabaseTransaction,
        op: &str,
        args: &Value,
        user: &Principal,
        origin: &str,
        prepared: Option<&crate::hooks::PreparedAdd>,
    ) -> Result<(Value, Inverse), PluginError> {
        let map = args.as_object().cloned().unwrap_or_default();
        match op {
            "watch_state" => {
                let content = parse_content(&map)?;
                let prior = self
                    .hooks
                    .get_progress_in(txn, user.user_id, content)
                    .await?;
                let position = map
                    .get("position_seconds")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok());
                let duration = map
                    .get("duration_seconds")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok());
                let watched = map.get("watched").and_then(Value::as_bool) == Some(true);
                if position.is_some() {
                    self.hooks
                        .save_progress_in(
                            txn,
                            user.user_id,
                            content,
                            &ProgressWrite {
                                watched,
                                position_seconds: position,
                                duration_seconds: duration,
                                watched_at: None,
                                authoritative_watched: true,
                            },
                            origin,
                        )
                        .await
                        .map_err(|_| PluginError::invalid_request("could not save progress"))?;
                } else if watched {
                    let status = self
                        .hooks
                        .ensure_watched_in(txn, user.user_id, content, None, origin)
                        .await?;
                    if status == WatchWriteStatus::NotFound {
                        return Err(PluginError::new(
                            PluginErrorType::Internal,
                            "could not mark watched",
                        ));
                    }
                } else {
                    match self
                        .hooks
                        .delete_progress_in(txn, user.user_id, content, origin)
                        .await
                    {
                        Ok(()) => {}
                        Err(error) if error.kind == PluginErrorType::NotFound => {}
                        Err(_) => {
                            return Err(PluginError::new(
                                PluginErrorType::Internal,
                                "could not clear progress",
                            ));
                        }
                    }
                }
                let post = self
                    .hooks
                    .get_progress_in(txn, user.user_id, content)
                    .await?;
                Ok((
                    json!({"status": "changed"}),
                    Inverse::Map(json!({
                        "prior": snapshot_json(prior.as_ref()),
                        "post": snapshot_json(post.as_ref()),
                    })),
                ))
            }
            "favorite_add" => {
                let id = map
                    .get("media_item_id")
                    .and_then(parse_uuid)
                    .ok_or_else(|| PluginError::invalid_request("missing media_item_id"))?;
                if !self
                    .hooks
                    .visible_item_ids_in(txn, user, &[id])
                    .await?
                    .contains(&id)
                {
                    return Err(PluginError::new(
                        PluginErrorType::Internal,
                        "could not add favorite",
                    ));
                }
                match self.hooks.add_favorite_in(txn, user, id).await? {
                    FavoriteResult::AlreadyFavorited => {
                        Ok((json!({"status": "already-favorited"}), Inverse::Noop))
                    }
                    FavoriteResult::NotFound => Err(PluginError::new(
                        PluginErrorType::Internal,
                        "could not add favorite",
                    )),
                    FavoriteResult::Changed => Ok((
                        json!({"status": "changed"}),
                        Inverse::Map(json!({"media_item_id": id.to_string()})),
                    )),
                }
            }
            "collection_create" => {
                let input = collection_input_from_args(&map);
                if map
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.len() > MAX_NAME_LENGTH)
                {
                    return Err(PluginError::invalid_request("collection name is too long"));
                }
                let id = self.hooks.create_collection_in(txn, user, &input).await?;
                let after = self
                    .hooks
                    .collection_state_in(txn, user, id)
                    .await?
                    .map(|state| snapshot_fields(&state, &["name", "description", "smart_rules"]))
                    .unwrap_or_else(|| {
                        json!({
                            "name": map.get("name").cloned().unwrap_or(Value::Null),
                            "description": map.get("description").cloned().unwrap_or(Value::Null),
                            "smart_rules": map.get("smart_rules").cloned().unwrap_or(Value::Null),
                        })
                    });
                Ok((
                    json!({"id": id.to_string()}),
                    Inverse::Map(json!({"id": id.to_string(), "after": after})),
                ))
            }
            "collection_update" => {
                let id = map
                    .get("id")
                    .and_then(parse_uuid)
                    .ok_or_else(|| PluginError::invalid_request("missing collection id"))?;
                let current = self.owned_collection_in(txn, user, id).await?;
                let attrs = map
                    .get("attrs")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let keys: Vec<&str> = attrs.keys().map(String::as_str).collect();
                let prior = snapshot_fields(&current, &keys);
                let input = collection_input_from_args(&attrs);
                self.hooks
                    .update_collection_in(txn, user, id, &input)
                    .await?;
                let updated = self
                    .hooks
                    .collection_state_in(txn, user, id)
                    .await?
                    .ok_or_else(|| {
                        PluginError::new(PluginErrorType::Internal, "collection disappeared")
                    })?;
                let after = snapshot_fields(&updated, &keys);
                Ok((
                    json!({"id": id.to_string()}),
                    Inverse::Map(json!({"prior": prior, "after": after})),
                ))
            }
            "collection_add_items" => {
                let id = map
                    .get("id")
                    .and_then(parse_uuid)
                    .ok_or_else(|| PluginError::invalid_request("missing collection id"))?;
                let current = self.owned_collection_in(txn, user, id).await?;
                if current.kind != "manual" {
                    return Err(PluginError::invalid_request(
                        "smart collections have no manual items",
                    ));
                }
                let ids = parse_id_list(map.get("media_item_ids"));
                let visible_ids: std::collections::HashSet<Uuid> = self
                    .hooks
                    .visible_item_ids_in(txn, user, &ids)
                    .await?
                    .into_iter()
                    .collect();
                let mut visible = Vec::new();
                for id in ids {
                    if visible_ids.contains(&id) && !visible.contains(&id) {
                        visible.push(id);
                    }
                }
                let present: std::collections::HashSet<Uuid> = self
                    .hooks
                    .collection_item_ids_in(txn, user, id)
                    .await?
                    .into_iter()
                    .collect();
                let added: Vec<Uuid> = visible
                    .into_iter()
                    .filter(|id| !present.contains(id))
                    .collect();
                if added.is_empty() {
                    return Ok((json!({"added": 0}), Inverse::Noop));
                }
                let added_count = self
                    .hooks
                    .add_collection_items_in(txn, user, id, &added)
                    .await?;
                Ok((
                    json!({"added": added_count}),
                    Inverse::Map(json!({
                        "media_item_ids": added.iter().map(Uuid::to_string).collect::<Vec<_>>()
                    })),
                ))
            }
            "collection_remove_items" => {
                let id = map
                    .get("id")
                    .and_then(parse_uuid)
                    .ok_or_else(|| PluginError::invalid_request("missing collection id"))?;
                let current = self.owned_collection_in(txn, user, id).await?;
                if current.kind != "manual" {
                    return Err(PluginError::invalid_request(
                        "smart collections have no manual items",
                    ));
                }
                let ids = parse_id_list(map.get("media_item_ids"));
                let present: std::collections::HashSet<Uuid> = self
                    .hooks
                    .collection_item_ids_in(txn, user, id)
                    .await?
                    .into_iter()
                    .collect();
                let removed: Vec<Uuid> =
                    ids.into_iter().filter(|id| present.contains(id)).collect();
                if removed.is_empty() {
                    return Ok((json!({"removed": 0}), Inverse::Noop));
                }
                for item in &removed {
                    self.hooks
                        .remove_collection_item_in(txn, user, id, *item)
                        .await?;
                }
                Ok((
                    json!({"removed": removed.len()}),
                    Inverse::Map(json!({
                        "media_item_ids": removed.iter().map(Uuid::to_string).collect::<Vec<_>>()
                    })),
                ))
            }
            "media_request" => {
                let input = RequestInput {
                    media_type: map
                        .get("media_type")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    title: map
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    year: map
                        .get("year")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok()),
                    tmdb_id: map
                        .get("tmdb_id")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok()),
                    tvdb_id: map
                        .get("tvdb_id")
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok()),
                };
                match self.hooks.create_request_in(txn, user, &input).await? {
                    RequestCreateResult::Created(id) => Ok((
                        json!({"request_id": id.to_string()}),
                        Inverse::Map(json!({"request_id": id.to_string()})),
                    )),
                    RequestCreateResult::AlreadyRequested => {
                        Ok((json!({"status": "already-requested"}), Inverse::Noop))
                    }
                    RequestCreateResult::AlreadyInLibrary => {
                        Ok((json!({"status": "already-in-library"}), Inverse::Noop))
                    }
                }
            }
            "media_add" => {
                let prepared = prepared.ok_or_else(|| {
                    PluginError::new(
                        PluginErrorType::Internal,
                        "media_add must be prepared before it is executed",
                    )
                })?;
                match self.hooks.execute_media_add_in(txn, user, prepared).await? {
                    result if result.already_in_library => Ok((
                        json!({
                            "media_item_id": result.media_item_id.to_string(),
                            "status": "already-in-library",
                        }),
                        Inverse::Noop,
                    )),
                    result => Ok((
                        json!({"media_item_id": result.media_item_id.to_string()}),
                        Inverse::Map(json!({
                            "media_item_id": result.media_item_id.to_string()
                        })),
                    )),
                }
            }
            other => Err(PluginError::invalid_request(format!(
                "unknown page write op {other}"
            ))),
        }
    }

    async fn owned_collection_in(
        &self,
        txn: &DatabaseTransaction,
        user: &Principal,
        id: Uuid,
    ) -> Result<CollectionSnapshot, PluginError> {
        let Some(state) = self.hooks.collection_state_in(txn, user, id).await? else {
            return Err(PluginError::not_found(format!("collection {id} not found")));
        };
        if state.owner != user.user_id || state.is_system {
            return Err(PluginError::not_found(format!("collection {id} not found")));
        }
        Ok(state)
    }

    async fn execute_and_journal(
        &self,
        slug: &str,
        user: &Principal,
        op: &str,
        args: &Value,
        description: &str,
        batch_id: &str,
    ) -> Result<Value, PluginError> {
        let prepared = self.prepare_op(op, args, user).await?;
        let origin = format!("plugin:{slug}");
        let surface = surface_of(op)?;
        let service = self.clone();
        let slug = slug.to_owned();
        let op = op.to_owned();
        let user = user.clone();
        let args = args.clone();
        let description = description.to_owned();
        let batch_id = batch_id.to_owned();
        let now = UtcMicros::new(self.clock.now());
        self.db
            .write_txn_with(move |txn| {
                Box::pin(async move {
                    let (result, inverse) = service
                        .execute_op(txn, &op, &args, &user, &origin, prepared.as_ref())
                        .await?;
                    journal::record_in(
                        txn,
                        now,
                        &slug,
                        user.user_id,
                        &op,
                        surface,
                        &args,
                        &result,
                        inverse,
                        &description,
                        &batch_id,
                    )
                    .await
                    .map_err(|_| {
                        PluginError::new(
                            PluginErrorType::Internal,
                            "could not record the write in the journal",
                        )
                    })?;
                    Ok::<Value, PluginError>(result)
                })
            })
            .await
    }

    async fn park_pending(
        &self,
        plugin: &Plugin,
        user: &Principal,
        session_id: &str,
        op: &str,
        surface: &str,
        args: &Value,
        description: &str,
    ) -> Result<WriteOutcome, PluginError> {
        let now = self.clock.now();
        plugin_pending_writes::Entity::delete_many()
            .filter(plugin_pending_writes::Column::PluginSlug.eq(&plugin.slug))
            .filter(plugin_pending_writes::Column::UserId.eq(DbUuid(user.user_id)))
            .filter(plugin_pending_writes::Column::ExpiresAt.lte(UtcSeconds::new(now)))
            .exec(self.db.conn())
            .await?;
        let count = plugin_pending_writes::Entity::find()
            .filter(plugin_pending_writes::Column::PluginSlug.eq(&plugin.slug))
            .filter(plugin_pending_writes::Column::UserId.eq(DbUuid(user.user_id)))
            .filter(plugin_pending_writes::Column::SessionId.eq(session_id))
            .all(self.db.conn())
            .await?
            .len();
        if count >= MAX_PENDING_PER_SESSION {
            return Err(PluginError::invalid_request(
                "too many writes are waiting for confirmation",
            ));
        }
        let now_seconds = UtcSeconds::new(now);
        let active = plugin_pending_writes::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            plugin_slug: Set(plugin.slug.clone()),
            user_id: Set(DbUuid(user.user_id)),
            session_id: Set(session_id.to_owned()),
            op: Set(op.to_owned()),
            surface: Set(surface.to_owned()),
            args: Set(args.to_string()),
            description: Set(description.to_owned()),
            expires_at: Set(UtcSeconds::new(
                now + TimeDelta::seconds(PENDING_TTL_SECONDS),
            )),
            inserted_at: Set(now_seconds),
            updated_at: Set(now_seconds),
        };
        let inserted = active.insert(self.db.conn()).await.map_err(|_| {
            PluginError::new(PluginErrorType::Internal, "could not queue the write")
        })?;
        Ok(WriteOutcome::NeedsConfirmation(inserted.id.0))
    }

    // ── pending list / confirm / deny ─────────────────────────────────────

    pub async fn pending(
        &self,
        slug: &str,
        user_id: Uuid,
        session_id: &str,
        ids: &[Uuid],
    ) -> Result<Vec<PendingRecord>, PluginError> {
        let now = UtcSeconds::new(self.clock.now());
        let mut query = plugin_pending_writes::Entity::find()
            .filter(plugin_pending_writes::Column::PluginSlug.eq(slug))
            .filter(plugin_pending_writes::Column::UserId.eq(DbUuid(user_id)))
            .filter(plugin_pending_writes::Column::SessionId.eq(session_id))
            .filter(plugin_pending_writes::Column::ExpiresAt.gt(now));
        if !ids.is_empty() {
            query = query
                .filter(plugin_pending_writes::Column::Id.is_in(ids.iter().copied().map(DbUuid)));
        }
        let rows = query
            .order_by_asc(plugin_pending_writes::Column::InsertedAt)
            .all(self.db.conn())
            .await?;
        let mut unique: Vec<Uuid> = ids.to_vec();
        unique.sort_unstable();
        unique.dedup();
        if !ids.is_empty() && rows.len() != unique.len() {
            return Err(PluginError::invalid_request(
                "pending writes expired or not found",
            ));
        }
        Ok(rows.into_iter().map(PendingRecord::from_model).collect())
    }

    pub async fn confirm_pending(
        &self,
        slug: &str,
        user: &Principal,
        session_id: &str,
        ids: &[Uuid],
        choice: &str,
    ) -> Result<Vec<Value>, PluginError> {
        if ids.is_empty() {
            return Err(PluginError::invalid_request("no pending writes to confirm"));
        }
        let choices = grants::allowed_choices(&self.db, slug, user.role.as_str()).await?;
        if !choices.iter().any(|c| c == choice) {
            return Err(PluginError::capability_denied("choice not allowed"));
        }
        let now = UtcSeconds::new(self.clock.now());
        let ids_owned: Vec<Uuid> = ids.to_vec();
        let slug_owned = slug.to_owned();
        let session_owned = session_id.to_owned();
        let user_id = user.user_id;
        let rows = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let err = |e: sea_orm::DbErr| mydia_db::DbError::Query(e);
                    let mut unique = ids_owned.clone();
                    unique.sort_unstable();
                    unique.dedup();
                    let rows = plugin_pending_writes::Entity::find()
                        .filter(plugin_pending_writes::Column::PluginSlug.eq(&slug_owned))
                        .filter(plugin_pending_writes::Column::UserId.eq(DbUuid(user_id)))
                        .filter(plugin_pending_writes::Column::SessionId.eq(&session_owned))
                        .filter(
                            plugin_pending_writes::Column::Id
                                .is_in(unique.iter().copied().map(DbUuid)),
                        )
                        .filter(plugin_pending_writes::Column::ExpiresAt.gt(now))
                        .all(txn)
                        .await
                        .map_err(err)?;
                    if rows.len() != unique.len() {
                        return Err(mydia_db::DbError::Query(sea_orm::DbErr::Custom(
                            "invalid".to_owned(),
                        )));
                    }
                    plugin_pending_writes::Entity::delete_many()
                        .filter(
                            plugin_pending_writes::Column::Id
                                .is_in(unique.iter().copied().map(DbUuid)),
                        )
                        .exec(txn)
                        .await
                        .map_err(err)?;
                    Ok(rows)
                })
            })
            .await
            .map_err(|error| match error {
                mydia_db::DbError::Query(sea_orm::DbErr::Custom(message))
                    if message == "invalid" =>
                {
                    PluginError::invalid_request("pending writes expired or not found")
                }
                other => PluginError::from(other),
            })?;
        let mut rows = rows;
        rows.sort_by_key(|r| r.inserted_at.get());
        let mut surfaces: Vec<String> = rows.iter().map(|r| r.surface.clone()).collect();
        surfaces.sort();
        surfaces.dedup();
        for surface in surfaces {
            grants::grant(&self.db, slug, user.user_id, &surface, choice, session_id).await?;
        }
        let batch_id = Uuid::new_v4().to_string();
        let mut results = Vec::new();
        for row in rows {
            let record = PendingRecord::from_model(row);
            let result = self.run_confirmed(slug, user, &record, &batch_id).await;
            results.push(result);
        }
        Ok(results)
    }

    async fn run_confirmed(
        &self,
        slug: &str,
        user: &Principal,
        row: &PendingRecord,
        batch_id: &str,
    ) -> Value {
        let config = match crate::configs::get_by_slug(&self.db, slug).await {
            Ok(Some(config)) if config.enabled => config,
            _ => {
                return json!({
                    "id": row.id.to_string(),
                    "ok": false,
                    "result": Value::Null,
                    "error": format!("plugin {slug} is not running"),
                });
            }
        };
        if !config
            .granted_capabilities
            .get("surfaces:write")
            .and_then(Value::as_array)
            .is_some_and(|list| {
                list.iter()
                    .any(|v| v.as_str() == Some(row.surface.as_str()))
            })
        {
            return json!({
                "id": row.id.to_string(),
                "ok": false,
                "result": Value::Null,
                "error": format!("surfaces:write {} not granted", row.surface),
            });
        }
        if let Err(error) = self.require_role_by_slug(slug, user, &row.op).await {
            return json!({
                "id": row.id.to_string(),
                "ok": false,
                "result": Value::Null,
                "error": error.message,
            });
        }
        match self
            .execute_and_journal(slug, user, &row.op, &row.args, &row.description, batch_id)
            .await
        {
            Ok(result) => json!({
                "id": row.id.to_string(),
                "ok": true,
                "result": result,
                "error": Value::Null,
            }),
            Err(error) => json!({
                "id": row.id.to_string(),
                "ok": false,
                "result": Value::Null,
                "error": error.message,
            }),
        }
    }

    async fn require_role_by_slug(
        &self,
        slug: &str,
        user: &Principal,
        op: &str,
    ) -> Result<(), PluginError> {
        let ceiling = grants::ceiling(&self.db, slug, user.role.as_str()).await?;
        if ceiling == "none" {
            return Err(PluginError::capability_denied(format!(
                "role {} cannot write through {slug}",
                user.role.as_str()
            )));
        }
        let allowed = match op {
            "media_add" => role_rank(user.role) >= role_rank(Role::User),
            "media_request" => user.role == Role::Guest,
            _ => true,
        };
        if !allowed {
            return Err(PluginError::capability_denied(format!(
                "role {} cannot do this",
                user.role.as_str()
            )));
        }
        Ok(())
    }

    pub async fn deny_pending(
        &self,
        slug: &str,
        user_id: Uuid,
        session_id: &str,
        ids: &[Uuid],
    ) -> Result<(), PluginError> {
        plugin_pending_writes::Entity::delete_many()
            .filter(plugin_pending_writes::Column::PluginSlug.eq(slug))
            .filter(plugin_pending_writes::Column::UserId.eq(DbUuid(user_id)))
            .filter(plugin_pending_writes::Column::SessionId.eq(session_id))
            .filter(plugin_pending_writes::Column::Id.is_in(ids.iter().copied().map(DbUuid)))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    // ── journal listing and undo ──────────────────────────────────────────

    pub async fn journal_list(
        &self,
        slug: &str,
        user_id: Uuid,
        limit: usize,
    ) -> Result<Vec<JournalRecord>, PluginError> {
        journal::list(&self.db, slug, user_id, limit).await
    }

    pub async fn journal_undo_entry(
        &self,
        user: &Principal,
        entry_id: Uuid,
    ) -> Result<JournalRecord, UndoError> {
        let Some(entry) = journal::get_for_user(&self.db, user.user_id, entry_id).await? else {
            return Err(UndoError::NotFound);
        };
        self.undo_record(user, entry).await
    }

    pub async fn journal_undo_batch(
        &self,
        user: &Principal,
        slug: &str,
        batch_id: &str,
    ) -> Result<Vec<JournalRecord>, PluginError> {
        let entries = journal::applied_batch(&self.db, user.user_id, slug, batch_id).await?;
        let mut out = Vec::new();
        for entry in entries {
            match self.undo_record(user, entry.clone()).await {
                Ok(updated) => out.push(updated),
                Err(_) => {
                    if let Some(refreshed) = journal::get(&self.db, entry.id).await? {
                        out.push(refreshed);
                    }
                }
            }
        }
        Ok(out)
    }

    async fn undo_record(
        &self,
        user: &Principal,
        entry: JournalRecord,
    ) -> Result<JournalRecord, UndoError> {
        match entry.status.as_str() {
            "undone" => return Err(UndoError::AlreadyUndone),
            "irreversible" => return Err(UndoError::Irreversible),
            "conflict" => return Err(UndoError::Conflict),
            _ => {}
        }
        if !journal::claim(&self.db, entry.id).await? {
            return Err(UndoError::AlreadyUndone);
        }
        let origin = format!("plugin:{}", entry.plugin_slug);
        let inverse = match entry.inverse.clone() {
            Some(inverse) => inverse,
            None => {
                journal::set_status(&self.db, entry.id, "irreversible").await?;
                return Err(UndoError::Irreversible);
            }
        };
        let outcome = self
            .undo_op(
                &entry.op,
                &entry.args,
                &entry.result,
                &inverse,
                user,
                &origin,
            )
            .await;
        match outcome {
            Ok(()) => {
                let updated = journal::get(&self.db, entry.id)
                    .await?
                    .ok_or(UndoError::NotFound)?;
                Ok(updated)
            }
            Err(UndoError::Conflict) => {
                journal::set_status(&self.db, entry.id, "conflict").await?;
                Err(UndoError::Conflict)
            }
            Err(UndoError::Irreversible) => {
                journal::set_status(&self.db, entry.id, "irreversible").await?;
                Err(UndoError::Irreversible)
            }
            Err(other) => {
                journal::set_status(&self.db, entry.id, "applied").await?;
                Err(other)
            }
        }
    }

    async fn undo_op(
        &self,
        op: &str,
        args: &Value,
        result: &Value,
        inverse: &Value,
        user: &Principal,
        origin: &str,
    ) -> Result<(), UndoError> {
        let _ = result;
        let args_map = args.as_object().cloned().unwrap_or_default();
        let inverse_map = inverse.as_object().cloned().unwrap_or_default();
        match op {
            "watch_state" => {
                let content = parse_content(&args_map).map_err(UndoError::Other)?;
                let current = self
                    .hooks
                    .get_progress(user.user_id, content)
                    .await
                    .map_err(UndoError::Other)?;
                let expected = parse_snapshot(inverse_map.get("post"));
                if snapshot_json(current.as_ref()) != snapshot_json(expected.as_ref()) {
                    return Err(UndoError::Conflict);
                }
                match parse_snapshot(inverse_map.get("prior")) {
                    None => match self
                        .hooks
                        .delete_progress(user.user_id, content, origin)
                        .await
                    {
                        Ok(()) => Ok(()),
                        Err(error) if error.kind == PluginErrorType::NotFound => Ok(()),
                        Err(error) => Err(UndoError::Other(error)),
                    },
                    Some(prior) => self
                        .hooks
                        .save_progress(
                            user.user_id,
                            content,
                            &ProgressWrite {
                                watched: prior.watched,
                                position_seconds: prior.position_seconds,
                                duration_seconds: prior.duration_seconds,
                                watched_at: None,
                                authoritative_watched: true,
                            },
                            origin,
                        )
                        .await
                        .map_err(|_| {
                            UndoError::Other(PluginError::new(
                                PluginErrorType::Internal,
                                "could not restore progress",
                            ))
                        }),
                }
            }
            "favorite_add" => {
                let id = inverse_map
                    .get("media_item_id")
                    .and_then(parse_uuid)
                    .ok_or(UndoError::Conflict)?;
                match self.hooks.remove_favorite(user, id).await {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind == PluginErrorType::Conflict => {
                        Err(UndoError::Conflict)
                    }
                    Err(error) => Err(UndoError::Other(error)),
                }
            }
            "collection_create" => {
                let id = inverse_map
                    .get("id")
                    .and_then(parse_uuid)
                    .ok_or(UndoError::Conflict)?;
                let Some(state) = self
                    .hooks
                    .collection_state(user, id)
                    .await
                    .map_err(UndoError::Other)?
                else {
                    return Err(UndoError::Conflict);
                };
                if state.owner != user.user_id || state.is_system {
                    return Err(UndoError::Conflict);
                }
                let keys: Vec<&str> = inverse_map
                    .get("after")
                    .and_then(Value::as_object)
                    .map(|m| m.keys().map(String::as_str).collect())
                    .unwrap_or_default();
                if !snapshot_matches(&state, &keys, inverse_map.get("after")) {
                    return Err(UndoError::Conflict);
                }
                if state.kind == "manual" {
                    let count = self
                        .hooks
                        .collection_item_count(user, id)
                        .await
                        .map_err(UndoError::Other)?;
                    if count > 0 {
                        return Err(UndoError::Conflict);
                    }
                }
                self.hooks
                    .delete_collection(user, id)
                    .await
                    .map_err(UndoError::Other)
            }
            "collection_update" => {
                let id = inverse_map
                    .get("id")
                    .or_else(|| args_map.get("id"))
                    .and_then(parse_uuid)
                    .ok_or(UndoError::Conflict)?;
                let Some(state) = self
                    .hooks
                    .collection_state(user, id)
                    .await
                    .map_err(UndoError::Other)?
                else {
                    return Err(UndoError::Conflict);
                };
                if state.owner != user.user_id || state.is_system {
                    return Err(UndoError::Conflict);
                }
                let after = inverse_map.get("after").and_then(Value::as_object);
                let keys: Vec<&str> = after
                    .map(|m| m.keys().map(String::as_str).collect())
                    .unwrap_or_default();
                if !snapshot_matches(&state, &keys, inverse_map.get("after")) {
                    return Err(UndoError::Conflict);
                }
                let prior = inverse_map
                    .get("prior")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let input = collection_input_from_args(&prior);
                self.hooks
                    .update_collection(user, id, &input)
                    .await
                    .map_err(UndoError::Other)
            }
            "collection_add_items" => {
                let id = args_map
                    .get("id")
                    .and_then(parse_uuid)
                    .ok_or(UndoError::Conflict)?;
                let state = self
                    .hooks
                    .collection_state(user, id)
                    .await
                    .map_err(UndoError::Other)?
                    .ok_or(UndoError::Conflict)?;
                if state.owner != user.user_id || state.is_system || state.kind != "manual" {
                    return Err(UndoError::Conflict);
                }
                let added = parse_id_list(inverse_map.get("media_item_ids"));
                let present: std::collections::HashSet<Uuid> = self
                    .hooks
                    .collection_item_ids(user, id)
                    .await
                    .map_err(UndoError::Other)?
                    .into_iter()
                    .collect();
                if !added.iter().all(|item| present.contains(item)) {
                    return Err(UndoError::Conflict);
                }
                for item in added {
                    self.hooks
                        .remove_collection_item(user, id, item)
                        .await
                        .map_err(UndoError::Other)?;
                }
                Ok(())
            }
            "collection_remove_items" => {
                let id = args_map
                    .get("id")
                    .and_then(parse_uuid)
                    .ok_or(UndoError::Conflict)?;
                let state = self
                    .hooks
                    .collection_state(user, id)
                    .await
                    .map_err(UndoError::Other)?
                    .ok_or(UndoError::Conflict)?;
                if state.owner != user.user_id || state.is_system || state.kind != "manual" {
                    return Err(UndoError::Conflict);
                }
                let removed = parse_id_list(inverse_map.get("media_item_ids"));
                let present: std::collections::HashSet<Uuid> = self
                    .hooks
                    .collection_item_ids(user, id)
                    .await
                    .map_err(UndoError::Other)?
                    .into_iter()
                    .collect();
                if removed.iter().any(|item| present.contains(item)) {
                    return Err(UndoError::Conflict);
                }
                self.hooks
                    .add_collection_items(user, id, &removed)
                    .await
                    .map_err(UndoError::Other)?;
                Ok(())
            }
            "media_request" => {
                let request_id = inverse_map
                    .get("request_id")
                    .and_then(parse_uuid)
                    .ok_or(UndoError::Conflict)?;
                let requests = self
                    .hooks
                    .list_user_requests(user)
                    .await
                    .map_err(UndoError::Other)?;
                if !requests.iter().any(|r| r.id == request_id) {
                    return Err(UndoError::Conflict);
                }
                match self.hooks.cancel_request(user, request_id).await {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind == PluginErrorType::NotFound => {
                        Err(UndoError::Conflict)
                    }
                    Err(error)
                        if matches!(
                            error.kind,
                            PluginErrorType::Conflict | PluginErrorType::InvalidRequest
                        ) =>
                    {
                        Err(UndoError::Irreversible)
                    }
                    Err(error) if error.kind == PluginErrorType::CapabilityDenied => {
                        Err(UndoError::Conflict)
                    }
                    Err(error) => Err(UndoError::Other(error)),
                }
            }
            "media_add" => {
                let id = inverse_map
                    .get("media_item_id")
                    .and_then(parse_uuid)
                    .ok_or(UndoError::Conflict)?;
                if !matches!(user.role, Role::Admin | Role::User) {
                    return Err(UndoError::Other(PluginError::capability_denied(
                        "this user may not remove media",
                    )));
                }
                if self
                    .hooks
                    .visible_media_item(user, id)
                    .await
                    .map_err(UndoError::Other)?
                    .is_none()
                {
                    return Err(UndoError::Conflict);
                }
                if self
                    .hooks
                    .media_item_in_use(user.user_id, id)
                    .await
                    .map_err(UndoError::Other)?
                {
                    return Err(UndoError::Conflict);
                }
                self.hooks
                    .delete_media_item(id)
                    .await
                    .map_err(UndoError::Other)
            }
            other => Err(UndoError::Other(PluginError::invalid_request(format!(
                "unknown page write op {other}"
            )))),
        }
    }
}

fn opt_str(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

fn parse_content(map: &Map<String, Value>) -> Result<ContentRef, PluginError> {
    let content = map
        .get("content")
        .and_then(Value::as_object)
        .ok_or_else(|| PluginError::invalid_request("missing content"))?;
    if let Some(id) = content.get("media_item_id").and_then(parse_uuid) {
        return Ok(ContentRef::Movie(id));
    }
    if let Some(id) = content.get("episode_id").and_then(parse_uuid) {
        return Ok(ContentRef::Episode(id));
    }
    Err(PluginError::invalid_request("invalid content reference"))
}

fn parse_id_list(value: Option<&Value>) -> Vec<Uuid> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(parse_uuid).collect())
        .unwrap_or_default()
}

fn title_year(args: &Map<String, Value>) -> String {
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("a title");
    match args
        .get("year")
        .and_then(Value::as_i64)
        .and_then(|y| i32::try_from(y).ok())
    {
        Some(year) => format!("{title} ({year})"),
        None => title.to_owned(),
    }
}

fn collection_input_from_args(map: &Map<String, Value>) -> CollectionInput {
    let description = match map.get("description") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        Some(other) => Some(Some(other.to_string())),
    };
    let smart_rules = match map.get("smart_rules") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        Some(other) => Some(Some(other.to_string())),
    };
    CollectionInput {
        name: opt_str(map.get("name")),
        description,
        kind: opt_str(map.get("type")).or_else(|| opt_str(map.get("kind"))),
        smart_rules,
    }
}

fn snapshot_json(snapshot: Option<&ProgressSnapshot>) -> Value {
    match snapshot {
        None => Value::Null,
        Some(s) => json!({
            "watched": s.watched,
            "position_seconds": s.position_seconds,
            "duration_seconds": s.duration_seconds,
        }),
    }
}

fn parse_snapshot(value: Option<&Value>) -> Option<ProgressSnapshot> {
    let map = value?.as_object()?;
    Some(ProgressSnapshot {
        watched: map.get("watched").and_then(Value::as_bool).unwrap_or(false),
        position_seconds: map
            .get("position_seconds")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok()),
        duration_seconds: map
            .get("duration_seconds")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok()),
    })
}

fn snapshot_fields(state: &CollectionSnapshot, keys: &[&str]) -> Value {
    let mut map = Map::new();
    for key in keys {
        map.insert((*key).to_owned(), collection_field(state, key));
    }
    Value::Object(map)
}

fn collection_field(state: &CollectionSnapshot, key: &str) -> Value {
    match key {
        "name" => Value::String(state.name.clone()),
        "description" => state.description.clone().map_or(Value::Null, Value::String),
        "smart_rules" => state.smart_rules.clone().map_or(Value::Null, Value::String),
        "type" | "kind" => Value::String(state.kind.clone()),
        _ => Value::Null,
    }
}

fn snapshot_matches(state: &CollectionSnapshot, keys: &[&str], recorded: Option<&Value>) -> bool {
    let Some(recorded) = recorded.and_then(Value::as_object) else {
        return false;
    };
    keys.iter().all(|key| {
        let current = collection_field(state, key);
        let expected = recorded.get(*key).cloned().unwrap_or(Value::Null);
        json_normalize(&current) == json_normalize(&expected)
    })
}

fn json_normalize(value: &Value) -> Value {
    serde_json::from_str(&value.to_string()).unwrap_or_else(|_| value.clone())
}

/// Public helper for tests.
pub fn surface_for_op(op: &str) -> Result<&'static str, PluginError> {
    surface_of(op)
}

/// Keep `SearchHit` referenced when features change.
pub fn _search_hit_unused() -> Option<SearchHit> {
    None
}

/// Keep `Db` referenced.
pub fn _db_unused() -> Option<Db> {
    None
}
