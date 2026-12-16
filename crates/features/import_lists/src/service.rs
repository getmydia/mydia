//! The [`ImportListsService`]: CRUD for `import_lists` and `import_list_items`,
//! preset management, provider syncing with exponential backoff, duplicate
//! detection against `media_items`, and auto-add orchestration.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mydia_config::ConfigHandle;
use mydia_core::auth::Role;
use mydia_core::clock::Clock;
use mydia_db::types::{DbUuid, JsonMap, UtcSeconds};
use mydia_db::{Db, is_foreign_key_violation};
use mydia_events::{Audience, Event, EventBus};
use mydia_http::AppState;
use mydia_library::entities::media_items;
use mydia_library::hooks::LibraryPathDirectory;
use mydia_metadata::image_url::image_url;
use mydia_net::Client;
use mydia_quality::QualityDirectory;
use sea_orm::sea_query::OnConflict;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _, Set, SqlErr,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::domain::{
    self, DEFAULT_SYNC_INTERVAL, EffectiveItemStatus, ImportListItemStatus, ImportListMediaType,
    ItemStatusFilter, PresetDefinition, VALID_SYNC_INTERVALS, clear_backoff_state,
    compatible_media_types_label, config_list_url, is_valid_type, record_backoff_failure,
    requires_config, supports_media_type, sync_due, validate_list_url_format,
};
use crate::entities::{import_list_items, import_lists};
use crate::error::ImportListsError;
use crate::provider::{self, ProviderItem};
use crate::settings;

const MEDIA_LOOKUP_CHUNK: usize = 500;

/// Event published when an import list sync completes or fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportListSyncCompleted {
    pub import_list_id: Uuid,
    pub ok: bool,
    pub new_items: usize,
    pub updated_items: usize,
    pub total_items: usize,
    pub error: Option<String>,
}

impl Event for ImportListSyncCompleted {
    const TOPIC: &'static str = "import_lists.sync_completed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// Counts of items in an import list grouped by effective status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImportListItemCounts {
    pub total: u64,
    pub pending: u64,
    pub in_library: u64,
    pub failed: u64,
}

/// API / service view of an `import_lists` row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "matches import_lists table boolean columns"
)]
pub struct ImportListView {
    pub id: Uuid,
    pub name: String,
    #[serde(rename = "type")]
    pub list_type: String,
    pub media_type: ImportListMediaType,
    pub enabled: bool,
    pub sync_interval: i32,
    pub auto_add: bool,
    pub monitored: bool,
    pub list_url: Option<String>,
    pub config: Value,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub sync_error: Option<String>,
    pub quality_profile_id: Option<Uuid>,
    pub library_path_id: Option<Uuid>,
    pub target_collection_id: Option<Uuid>,
    pub item_counts: ImportListItemCounts,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// API / service view of an `import_list_items` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImportListItemView {
    pub id: Uuid,
    pub import_list_id: Uuid,
    pub tmdb_id: i32,
    pub title: String,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub poster_url: Option<String>,
    pub status: ImportListItemStatus,
    pub effective_status: EffectiveItemStatus,
    pub in_library: bool,
    pub skip_reason: Option<String>,
    pub discovered_at: DateTime<Utc>,
    pub media_item_id: Option<Uuid>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Preset definition paired with whether it is already configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PresetView {
    #[serde(flatten)]
    pub preset: PresetDefinition,
    pub configured: bool,
}

/// Input for [`ImportListsService::create_import_list`].
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateImportListInput {
    pub name: String,
    #[serde(rename = "type")]
    pub list_type: String,
    pub media_type: ImportListMediaType,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub sync_interval: Option<i32>,
    #[serde(default)]
    pub auto_add: Option<bool>,
    #[serde(default)]
    pub monitored: Option<bool>,
    #[serde(default)]
    pub list_url: Option<String>,
    #[serde(default)]
    pub config: Option<Value>,
    #[serde(default)]
    pub quality_profile_id: Option<Uuid>,
    #[serde(default)]
    pub library_path_id: Option<Uuid>,
    #[serde(default)]
    pub target_collection_id: Option<Uuid>,
}

#[allow(
    clippy::option_option,
    reason = "tri-state field: omitted, null, value"
)]
/// Deserializes `null` as `Some(None)` and omitted field as `None`.
fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// Input for [`ImportListsService::update_import_list`].
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct UpdateImportListInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "type")]
    pub list_type: Option<String>,
    #[serde(default)]
    pub media_type: Option<ImportListMediaType>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub sync_interval: Option<i32>,
    #[serde(default)]
    pub auto_add: Option<bool>,
    #[serde(default)]
    pub monitored: Option<bool>,
    /// When present (even empty), replaces `config["list_url"]` and triggers format validation.
    /// When omitted, preserves the existing persisted `config["list_url"]`.
    #[serde(default)]
    pub list_url: Option<String>,
    #[serde(default)]
    pub config: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    #[schema(value_type = Option<Uuid>)]
    pub quality_profile_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    #[schema(value_type = Option<Uuid>)]
    pub library_path_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    #[schema(value_type = Option<Uuid>)]
    pub target_collection_id: Option<Option<Uuid>>,
}

/// Input for [`ImportListsService::create_from_preset`].
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct CreateFromPresetInput {
    #[serde(default)]
    pub sync_interval: Option<i32>,
    #[serde(default)]
    pub auto_add: Option<bool>,
    #[serde(default)]
    pub monitored: Option<bool>,
    #[serde(default)]
    pub quality_profile_id: Option<Uuid>,
    #[serde(default)]
    pub library_path_id: Option<Uuid>,
    #[serde(default)]
    pub target_collection_id: Option<Uuid>,
}

/// Input for [`ImportListsService::test_connection`].
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct TestConnectionInput {
    #[serde(rename = "type")]
    pub list_type: String,
    pub media_type: ImportListMediaType,
    #[serde(default)]
    pub list_url: Option<String>,
    #[serde(default)]
    pub config: Option<Value>,
}

/// Outcome of testing an import list connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TestConnectionResult {
    pub ok: bool,
    pub item_count: usize,
    pub sample_items: Vec<ProviderItem>,
    pub error: Option<String>,
}

/// Result of syncing a single import list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SyncStats {
    pub new_items: usize,
    pub updated_items: usize,
    pub total_items: usize,
    pub linked_items: usize,
}

/// Result of adding all pending items of an import list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AddPendingStats {
    pub added: usize,
    pub failed: usize,
}

/// Result of [`ImportListsService::upsert_import_list_item`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertOutcome {
    Created,
    Updated,
}

/// Context passed to [`ImportListAddHook::add_from_tmdb`].
#[derive(Debug, Clone)]
pub struct ImportListAddContext {
    pub import_list_id: Uuid,
    pub tmdb_id: i32,
    pub media_type: ImportListMediaType,
    pub title: String,
    pub year: Option<i32>,
    pub monitored: bool,
    pub quality_profile_id: Option<Uuid>,
    pub library_path_id: Option<Uuid>,
    pub target_collection_id: Option<Uuid>,
}

/// Outcome returned by [`ImportListAddHook::add_from_tmdb`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportListAddOutcome {
    pub media_item_id: Uuid,
    pub created: bool,
}

/// Optional hook registered in `Services` (`Arc<dyn ImportListAddHook>`) to
/// create a `media_items` row from TMDB metadata when adding import list items.
#[async_trait]
pub trait ImportListAddHook: Send + Sync {
    async fn add_from_tmdb(
        &self,
        ctx: &ImportListAddContext,
    ) -> Result<ImportListAddOutcome, String>;
}

/// Service owning `import_lists` and `import_list_items` CRUD, provider sync,
/// duplicate checking, and auto-add orchestration.
#[derive(Clone)]
pub struct ImportListsService {
    db: Db,
    clock: Arc<dyn Clock>,
    config: ConfigHandle,
    events: EventBus,
    net: Client,
    library_paths: Option<Arc<dyn LibraryPathDirectory>>,
    quality: Option<Arc<dyn QualityDirectory>>,
    add_hook: Option<Arc<dyn ImportListAddHook>>,
}

impl fmt::Debug for ImportListsService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportListsService")
            .field("has_library_paths", &self.library_paths.is_some())
            .field("has_quality", &self.quality.is_some())
            .field("has_add_hook", &self.add_hook.is_some())
            .finish_non_exhaustive()
    }
}

impl ImportListsService {
    /// Constructs a service from explicit dependencies.
    pub fn new(db: Db, clock: Arc<dyn Clock>, config: ConfigHandle, events: EventBus) -> Self {
        let net = Client::new(&config.current());
        Self {
            db,
            clock,
            config,
            events,
            net,
            library_paths: None,
            quality: None,
            add_hook: None,
        }
    }

    /// Attaches an optional library path directory for validating `library_path_id`.
    #[must_use]
    pub fn with_library_paths(mut self, paths: Arc<dyn LibraryPathDirectory>) -> Self {
        self.library_paths = Some(paths);
        self
    }

    /// Attaches an optional quality profile directory for validating `quality_profile_id`.
    #[must_use]
    pub fn with_quality(mut self, quality: Arc<dyn QualityDirectory>) -> Self {
        self.quality = Some(quality);
        self
    }

    /// Attaches an optional [`ImportListAddHook`] for creating library items from TMDB.
    #[must_use]
    pub fn with_add_hook(mut self, hook: Arc<dyn ImportListAddHook>) -> Self {
        self.add_hook = Some(hook);
        self
    }

    /// Builds [`ImportListsService`] from [`AppState`], wiring registered service hooks.
    pub fn from_state(state: &AppState) -> Self {
        let mut svc = state.services.get::<Self>().map_or_else(
            || {
                Self::new(
                    state.db.clone(),
                    state.clock.clone(),
                    state.config.clone(),
                    state.events.clone(),
                )
            },
            |arc| (*arc).clone(),
        );
        if svc.library_paths.is_none() {
            svc.library_paths = state.services.get::<dyn LibraryPathDirectory>();
        }
        if svc.quality.is_none() {
            svc.quality = state.services.get::<dyn QualityDirectory>();
        }
        if svc.add_hook.is_none() {
            svc.add_hook = state.services.get::<dyn ImportListAddHook>();
        }
        svc
    }

    /// Returns whether Import Lists is enabled via `ENABLE_IMPORT_LISTS`.
    pub fn is_enabled(&self) -> bool {
        settings::import_lists_enabled(&self.config.current())
    }

    /// Returns an error if `ENABLE_IMPORT_LISTS=false`.
    pub fn ensure_enabled(&self) -> Result<(), ImportListsError> {
        if self.is_enabled() {
            Ok(())
        } else {
            Err(ImportListsError::Disabled)
        }
    }

    /// Lists import lists ordered by `enabled DESC, name ASC`, optionally filtered.
    pub async fn list_import_lists(
        &self,
        enabled: Option<bool>,
        media_type: Option<ImportListMediaType>,
    ) -> Result<Vec<ImportListView>, ImportListsError> {
        let mut query = import_lists::Entity::find();
        if let Some(enabled) = enabled {
            query = query.filter(import_lists::Column::Enabled.eq(enabled));
        }
        if let Some(mt) = media_type {
            query = query.filter(import_lists::Column::MediaType.eq(mt.as_str()));
        }
        let rows = query
            .order_by_desc(import_lists::Column::Enabled)
            .order_by_asc(import_lists::Column::Name)
            .all(self.db.conn())
            .await?;

        self.build_list_views(rows).await
    }

    /// Fetches a single import list by ID.
    pub async fn get_import_list(&self, id: Uuid) -> Result<ImportListView, ImportListsError> {
        let row = import_lists::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(ImportListsError::NotFound)?;
        let mut views = self.build_list_views(vec![row]).await?;
        views.pop().ok_or(ImportListsError::NotFound)
    }

    /// Finds an import list by `(type, media_type)`.
    pub async fn get_import_list_by_type(
        &self,
        list_type: &str,
        media_type: ImportListMediaType,
    ) -> Result<Option<ImportListView>, ImportListsError> {
        let row = import_lists::Entity::find()
            .filter(import_lists::Column::Type.eq(list_type))
            .filter(import_lists::Column::MediaType.eq(media_type.as_str()))
            .one(self.db.conn())
            .await?;
        match row {
            Some(row) => {
                let mut views = self.build_list_views(vec![row]).await?;
                Ok(views.pop())
            }
            None => Ok(None),
        }
    }

    /// Creates an import list after validating fields, compatibility, URL, and references.
    #[allow(
        clippy::too_many_lines,
        reason = "one transactional port of the create flow"
    )]
    pub async fn create_import_list(
        &self,
        input: CreateImportListInput,
    ) -> Result<ImportListView, ImportListsError> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err(ImportListsError::Invalid("name can't be blank".to_owned()));
        }
        let list_type = input.list_type.trim().to_owned();
        if !is_valid_type(&list_type) {
            return Err(ImportListsError::Invalid(format!(
                "type is invalid: {list_type}"
            )));
        }
        let media_type = input.media_type;
        if !supports_media_type(&list_type, media_type.as_str()) {
            return Err(ImportListsError::Invalid(format!(
                "media_type is not supported by this list type ({} only supports {})",
                domain::type_label(&list_type),
                compatible_media_types_label(&list_type)
            )));
        }
        let sync_interval = input.sync_interval.unwrap_or(DEFAULT_SYNC_INTERVAL);
        if !VALID_SYNC_INTERVALS.contains(&sync_interval) {
            return Err(ImportListsError::Invalid(format!(
                "sync_interval must be one of {VALID_SYNC_INTERVALS:?}",
            )));
        }

        let mut config_map = match input.config {
            Some(Value::Object(map)) => map,
            Some(_) => {
                return Err(ImportListsError::Invalid(
                    "config must be a JSON object".to_owned(),
                ));
            }
            None => Map::new(),
        };

        if requires_config(&list_type) {
            let raw_url = input
                .list_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ImportListsError::Invalid("list_url is required for this list type".to_owned())
                })?;
            validate_list_url_format(&list_type, raw_url).map_err(ImportListsError::Invalid)?;
            config_map.insert("list_url".to_owned(), Value::String(raw_url.to_owned()));
        } else if let Some(raw_url) = input
            .list_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            config_map.insert("list_url".to_owned(), Value::String(raw_url.to_owned()));
        }

        self.validate_references(media_type, input.library_path_id, input.quality_profile_id)
            .await?;

        let now = UtcSeconds::new(self.clock.now());
        let id = Uuid::new_v4();
        let active = import_lists::ActiveModel {
            id: Set(DbUuid(id)),
            name: Set(name),
            r#type: Set(list_type),
            media_type: Set(media_type.as_str().to_owned()),
            enabled: Set(input.enabled.unwrap_or(true)),
            sync_interval: Set(sync_interval),
            auto_add: Set(input.auto_add.unwrap_or(false)),
            monitored: Set(input.monitored.unwrap_or(true)),
            config: Set(Some(JsonMap(Value::Object(config_map)))),
            last_synced_at: Set(None),
            sync_error: Set(None),
            quality_profile_id: Set(input.quality_profile_id.map(DbUuid)),
            library_path_id: Set(input.library_path_id.map(DbUuid)),
            target_collection_id: Set(input.target_collection_id.map(DbUuid)),
            inserted_at: Set(now),
            updated_at: Set(now),
        };

        let inserted = active
            .insert(self.db.conn())
            .await
            .map_err(map_list_write_err)?;
        let mut views = self.build_list_views(vec![inserted]).await?;
        views.pop().ok_or(ImportListsError::NotFound)
    }

    /// Updates an existing import list, preserving stored `config["list_url"]`
    /// when `list_url` is omitted and neither `type` nor `config` replaces it.
    #[allow(
        clippy::too_many_lines,
        reason = "one transactional port of the update flow"
    )]
    pub async fn update_import_list(
        &self,
        id: Uuid,
        input: UpdateImportListInput,
    ) -> Result<ImportListView, ImportListsError> {
        let existing = import_lists::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(ImportListsError::NotFound)?;

        let new_name = match input.name {
            Some(n) => {
                let trimmed = n.trim().to_owned();
                if trimmed.is_empty() {
                    return Err(ImportListsError::Invalid("name can't be blank".to_owned()));
                }
                trimmed
            }
            None => existing.name.clone(),
        };

        let new_type = match input.list_type {
            Some(t) => {
                let trimmed = t.trim().to_owned();
                if !is_valid_type(&trimmed) {
                    return Err(ImportListsError::Invalid(format!(
                        "type is invalid: {trimmed}"
                    )));
                }
                trimmed
            }
            None => existing.r#type.clone(),
        };

        let new_media_type = match input.media_type {
            Some(mt) => mt,
            None => ImportListMediaType::parse(&existing.media_type).ok_or_else(|| {
                ImportListsError::Invalid(format!("invalid media_type: {}", existing.media_type))
            })?,
        };

        if !supports_media_type(&new_type, new_media_type.as_str()) {
            return Err(ImportListsError::Invalid(format!(
                "media_type is not supported by this list type ({} only supports {})",
                domain::type_label(&new_type),
                compatible_media_types_label(&new_type)
            )));
        }

        let new_sync_interval = input.sync_interval.unwrap_or(existing.sync_interval);
        if !VALID_SYNC_INTERVALS.contains(&new_sync_interval) {
            return Err(ImportListsError::Invalid(format!(
                "sync_interval must be one of {VALID_SYNC_INTERVALS:?}",
            )));
        }

        let existing_config = existing
            .config
            .as_ref()
            .map_or_else(|| Value::Object(Map::new()), |c| c.0.clone());
        let persisted_url = config_list_url(Some(&existing_config));
        let type_changed = new_type != existing.r#type;

        let mut next_config_map = match input.config {
            Some(Value::Object(map)) => map,
            Some(_) => {
                return Err(ImportListsError::Invalid(
                    "config must be a JSON object".to_owned(),
                ));
            }
            None => existing_config.as_object().cloned().unwrap_or_default(),
        };

        let next_config_url = config_list_url(Some(&Value::Object(next_config_map.clone())));
        let stored_url_intact = persisted_url.is_some()
            && !type_changed
            && next_config_url.as_deref() == persisted_url.as_deref();

        if requires_config(&new_type) {
            if let Some(submitted) = input.list_url.as_deref() {
                let trimmed = submitted.trim();
                validate_list_url_format(&new_type, trimmed).map_err(ImportListsError::Invalid)?;
                next_config_map.insert("list_url".to_owned(), Value::String(trimmed.to_owned()));
            } else if !stored_url_intact {
                return Err(ImportListsError::Invalid(
                    "list_url is required for this list type".to_owned(),
                ));
            }
        } else if let Some(submitted) = input.list_url.as_deref() {
            let trimmed = submitted.trim();
            if trimmed.is_empty() {
                next_config_map.remove("list_url");
            } else {
                next_config_map.insert("list_url".to_owned(), Value::String(trimmed.to_owned()));
            }
        }

        let new_library_path_id = match input.library_path_id {
            Some(val) => val,
            None => existing.library_path_id.map(|u| u.0),
        };
        let new_quality_profile_id = match input.quality_profile_id {
            Some(val) => val,
            None => existing.quality_profile_id.map(|u| u.0),
        };
        let new_target_collection_id = match input.target_collection_id {
            Some(val) => val,
            None => existing.target_collection_id.map(|u| u.0),
        };

        let lib_changed = new_library_path_id != existing.library_path_id.map(|u| u.0)
            || new_media_type.as_str() != existing.media_type;
        let qp_changed = new_quality_profile_id != existing.quality_profile_id.map(|u| u.0);
        if lib_changed {
            self.validate_library_path(new_media_type, new_library_path_id)
                .await?;
        }
        if qp_changed {
            self.validate_quality_profile(new_quality_profile_id)
                .await?;
        }

        let now = UtcSeconds::new(self.clock.now());
        let mut active: import_lists::ActiveModel = existing.into();
        active.name = Set(new_name);
        active.r#type = Set(new_type);
        active.media_type = Set(new_media_type.as_str().to_owned());
        if let Some(enabled) = input.enabled {
            active.enabled = Set(enabled);
        }
        active.sync_interval = Set(new_sync_interval);
        if let Some(auto_add) = input.auto_add {
            active.auto_add = Set(auto_add);
        }
        if let Some(monitored) = input.monitored {
            active.monitored = Set(monitored);
        }
        active.config = Set(Some(JsonMap(Value::Object(next_config_map))));
        active.quality_profile_id = Set(new_quality_profile_id.map(DbUuid));
        active.library_path_id = Set(new_library_path_id.map(DbUuid));
        active.target_collection_id = Set(new_target_collection_id.map(DbUuid));
        active.updated_at = Set(now);

        let updated = active
            .update(self.db.conn())
            .await
            .map_err(map_list_write_err)?;
        let mut views = self.build_list_views(vec![updated]).await?;
        views.pop().ok_or(ImportListsError::NotFound)
    }

    /// Toggles `enabled` on an import list.
    pub async fn toggle_import_list(&self, id: Uuid) -> Result<ImportListView, ImportListsError> {
        let existing = import_lists::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(ImportListsError::NotFound)?;
        let now = UtcSeconds::new(self.clock.now());
        let next_enabled = !existing.enabled;
        let mut active: import_lists::ActiveModel = existing.into();
        active.enabled = Set(next_enabled);
        active.updated_at = Set(now);
        let updated = active.update(self.db.conn()).await?;
        let mut views = self.build_list_views(vec![updated]).await?;
        views.pop().ok_or(ImportListsError::NotFound)
    }

    /// Deletes an import list (and cascades its items).
    pub async fn delete_import_list(&self, id: Uuid) -> Result<(), ImportListsError> {
        let res = import_lists::Entity::delete_by_id(DbUuid(id))
            .exec(self.db.conn())
            .await?;
        if res.rows_affected == 0 {
            return Err(ImportListsError::NotFound);
        }
        Ok(())
    }

    /// Lists all presets with whether each `(type, media_type)` is already configured.
    pub async fn list_presets(&self) -> Result<Vec<PresetView>, ImportListsError> {
        let configured_pairs: HashSet<(String, String)> = import_lists::Entity::find()
            .select_only()
            .column(import_lists::Column::Type)
            .column(import_lists::Column::MediaType)
            .into_tuple::<(String, String)>()
            .all(self.db.conn())
            .await?
            .into_iter()
            .collect();

        Ok(domain::available_presets()
            .into_iter()
            .map(|preset| {
                let configured = configured_pairs.contains(&(
                    preset.list_type.clone(),
                    preset.media_type.as_str().to_owned(),
                ));
                PresetView { preset, configured }
            })
            .collect())
    }

    /// Creates an import list from a preset ID (e.g., `"tmdb_trending_movies"`).
    pub async fn create_from_preset(
        &self,
        preset_id: &str,
        input: CreateFromPresetInput,
    ) -> Result<ImportListView, ImportListsError> {
        let preset = domain::available_presets()
            .into_iter()
            .find(|p| p.id == preset_id)
            .ok_or(ImportListsError::PresetNotFound)?;

        self.create_import_list(CreateImportListInput {
            name: preset.name,
            list_type: preset.list_type,
            media_type: preset.media_type,
            enabled: Some(true),
            sync_interval: input.sync_interval,
            auto_add: input.auto_add,
            monitored: input.monitored,
            list_url: None,
            config: None,
            quality_profile_id: input.quality_profile_id,
            library_path_id: input.library_path_id,
            target_collection_id: input.target_collection_id,
        })
        .await
    }

    /// Lists items for a specific import list, with `in_library` and `effective_status`
    /// computed against `media_items`.
    pub async fn list_import_list_items(
        &self,
        import_list_id: Uuid,
        filter: ItemStatusFilter,
        limit: Option<usize>,
        offset: usize,
    ) -> Result<Vec<ImportListItemView>, ImportListsError> {
        let list = import_lists::Entity::find_by_id(DbUuid(import_list_id))
            .one(self.db.conn())
            .await?
            .ok_or(ImportListsError::NotFound)?;

        let rows = import_list_items::Entity::find()
            .filter(import_list_items::Column::ImportListId.eq(DbUuid(import_list_id)))
            .order_by_desc(import_list_items::Column::DiscoveredAt)
            .order_by_desc(import_list_items::Column::Id)
            .all(self.db.conn())
            .await?;

        let mut list_media_types = HashMap::new();
        list_media_types.insert(list.id.0, list.media_type);
        let views = self.enrich_items(rows, &list_media_types).await?;
        Ok(filter_and_paginate_items(views, filter, limit, offset))
    }

    /// Lists items across all import lists (optionally filtered to one `import_list_id`).
    pub async fn list_all_items(
        &self,
        import_list_id: Option<Uuid>,
        filter: ItemStatusFilter,
        limit: Option<usize>,
        offset: usize,
    ) -> Result<Vec<ImportListItemView>, ImportListsError> {
        let mut query = import_list_items::Entity::find();
        if let Some(lid) = import_list_id {
            query = query.filter(import_list_items::Column::ImportListId.eq(DbUuid(lid)));
        }
        let rows = query
            .order_by_desc(import_list_items::Column::DiscoveredAt)
            .order_by_desc(import_list_items::Column::Id)
            .all(self.db.conn())
            .await?;

        let list_ids: Vec<DbUuid> = rows
            .iter()
            .map(|r| r.import_list_id)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let list_media_types = self.load_list_media_types(&list_ids).await?;
        let views = self.enrich_items(rows, &list_media_types).await?;
        Ok(filter_and_paginate_items(views, filter, limit, offset))
    }

    /// Counts items for an import list matching `filter`.
    pub async fn count_import_list_items(
        &self,
        import_list_id: Uuid,
        filter: ItemStatusFilter,
    ) -> Result<u64, ImportListsError> {
        let items = self
            .list_import_list_items(import_list_id, filter, None, 0)
            .await?;
        Ok(u64::try_from(items.len()).unwrap_or(u64::MAX))
    }

    /// Returns pending items for an import list (where `in_library == false` and
    /// `status != "failed"`).
    pub async fn get_pending_items(
        &self,
        import_list_id: Uuid,
    ) -> Result<Vec<ImportListItemView>, ImportListsError> {
        self.list_import_list_items(import_list_id, ItemStatusFilter::Pending, None, 0)
            .await
    }

    /// Fetches a single import list item by ID.
    pub async fn get_import_list_item(
        &self,
        id: Uuid,
    ) -> Result<ImportListItemView, ImportListsError> {
        let row = import_list_items::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(ImportListsError::ItemNotFound)?;
        let list_media_types = self.load_list_media_types(&[row.import_list_id]).await?;
        let mut views = self.enrich_items(vec![row], &list_media_types).await?;
        views.pop().ok_or(ImportListsError::ItemNotFound)
    }

    /// Atomically inserts or updates cached display fields (`title`, `year`,
    /// `poster_path`) on conflict `(import_list_id, tmdb_id)`.
    pub async fn upsert_import_list_item(
        &self,
        import_list_id: Uuid,
        tmdb_id: i32,
        title: &str,
        year: Option<i32>,
        poster_path: Option<&str>,
        discovered_at: DateTime<Utc>,
    ) -> Result<(ImportListItemView, UpsertOutcome), ImportListsError> {
        let trimmed_title = title.trim();
        if trimmed_title.is_empty() {
            return Err(ImportListsError::Invalid("title can't be blank".to_owned()));
        }

        let candidate_id = Uuid::new_v4();
        let now = UtcSeconds::new(self.clock.now());
        let model = import_list_items::ActiveModel {
            id: Set(DbUuid(candidate_id)),
            import_list_id: Set(DbUuid(import_list_id)),
            tmdb_id: Set(tmdb_id),
            title: Set(trimmed_title.to_owned()),
            year: Set(year),
            poster_path: Set(poster_path.map(str::to_owned)),
            status: Set(ImportListItemStatus::Pending.as_str().to_owned()),
            skip_reason: Set(None),
            discovered_at: Set(UtcSeconds::new(discovered_at)),
            media_item_id: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
        };

        let saved = import_list_items::Entity::insert(model)
            .on_conflict(
                OnConflict::columns([
                    import_list_items::Column::ImportListId,
                    import_list_items::Column::TmdbId,
                ])
                .update_columns([
                    import_list_items::Column::Title,
                    import_list_items::Column::Year,
                    import_list_items::Column::PosterPath,
                    import_list_items::Column::UpdatedAt,
                ])
                .to_owned(),
            )
            .exec_with_returning(self.db.conn())
            .await?;

        let outcome = if saved.id.0 == candidate_id {
            UpsertOutcome::Created
        } else {
            UpsertOutcome::Updated
        };

        let list_media_types = self.load_list_media_types(&[saved.import_list_id]).await?;
        let mut views = self.enrich_items(vec![saved], &list_media_types).await?;
        let view = views.pop().ok_or(ImportListsError::ItemNotFound)?;
        Ok((view, outcome))
    }

    /// Marks an item as `added` linked to `media_item_id`.
    pub async fn mark_item_added(
        &self,
        item_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<ImportListItemView, ImportListsError> {
        self.update_item_state(
            item_id,
            ImportListItemStatus::Added,
            None,
            Some(media_item_id),
        )
        .await
    }

    /// Marks an item as `failed` with `reason`.
    pub async fn mark_item_failed(
        &self,
        item_id: Uuid,
        reason: &str,
    ) -> Result<ImportListItemView, ImportListsError> {
        self.update_item_state(
            item_id,
            ImportListItemStatus::Failed,
            Some(reason.to_owned()),
            None,
        )
        .await
    }

    /// Marks an item as ignored (`status = "failed"`, `skip_reason = "Ignored by admin"`).
    pub async fn ignore_item(&self, item_id: Uuid) -> Result<ImportListItemView, ImportListsError> {
        self.mark_item_failed(item_id, "Ignored by admin").await
    }

    /// Fetches an item, requiring that it belongs to `import_list_id`.
    pub async fn get_list_item(
        &self,
        import_list_id: Uuid,
        item_id: Uuid,
    ) -> Result<ImportListItemView, ImportListsError> {
        self.ensure_item_in_list(import_list_id, item_id).await?;
        self.get_import_list_item(item_id).await
    }

    /// Ignores an item that belongs to `import_list_id`.
    pub async fn ignore_list_item(
        &self,
        import_list_id: Uuid,
        item_id: Uuid,
    ) -> Result<ImportListItemView, ImportListsError> {
        self.ensure_item_in_list(import_list_id, item_id).await?;
        self.ignore_item(item_id).await
    }

    /// Resets an item back to `pending` (`skip_reason = None`, `media_item_id = None`).
    pub async fn reset_item(&self, item_id: Uuid) -> Result<ImportListItemView, ImportListsError> {
        self.update_item_state(item_id, ImportListItemStatus::Pending, None, None)
            .await
    }

    /// Resets an item that belongs to `import_list_id`.
    pub async fn reset_list_item(
        &self,
        import_list_id: Uuid,
        item_id: Uuid,
    ) -> Result<ImportListItemView, ImportListsError> {
        self.ensure_item_in_list(import_list_id, item_id).await?;
        self.reset_item(item_id).await
    }

    async fn ensure_item_in_list(
        &self,
        import_list_id: Uuid,
        item_id: Uuid,
    ) -> Result<(), ImportListsError> {
        let row: Option<DbUuid> = import_list_items::Entity::find_by_id(DbUuid(item_id))
            .select_only()
            .column(import_list_items::Column::ImportListId)
            .into_tuple()
            .one(self.db.conn())
            .await?;
        match row {
            Some(owner) if owner.0 == import_list_id => Ok(()),
            _ => Err(ImportListsError::ItemNotFound),
        }
    }

    async fn update_item_state(
        &self,
        item_id: Uuid,
        status: ImportListItemStatus,
        skip_reason: Option<String>,
        media_item_id: Option<Uuid>,
    ) -> Result<ImportListItemView, ImportListsError> {
        let existing = import_list_items::Entity::find_by_id(DbUuid(item_id))
            .one(self.db.conn())
            .await?
            .ok_or(ImportListsError::ItemNotFound)?;
        let now = UtcSeconds::new(self.clock.now());
        let mut active: import_list_items::ActiveModel = existing.into();
        active.status = Set(status.as_str().to_owned());
        active.skip_reason = Set(skip_reason);
        if status == ImportListItemStatus::Pending {
            active.media_item_id = Set(None);
        } else if let Some(mid) = media_item_id {
            active.media_item_id = Set(Some(DbUuid(mid)));
        }
        active.updated_at = Set(now);

        let updated = active.update(self.db.conn()).await?;
        let list_media_types = self
            .load_list_media_types(&[updated.import_list_id])
            .await?;
        let mut views = self.enrich_items(vec![updated], &list_media_types).await?;
        views.pop().ok_or(ImportListsError::ItemNotFound)
    }

    /// Lists all enabled import lists that are due for sync at `self.clock.now()`.
    pub async fn list_sync_due_lists(&self) -> Result<Vec<ImportListView>, ImportListsError> {
        let enabled = self.list_import_lists(Some(true), None).await?;
        let now = self.clock.now();
        Ok(enabled
            .into_iter()
            .filter(|list| {
                sync_due(
                    list.enabled,
                    list.sync_interval,
                    list.last_synced_at,
                    Some(&list.config),
                    now,
                )
            })
            .collect())
    }

    /// Marks a list sync as successful, clearing `sync_error` and backoff state.
    pub async fn mark_sync_success(
        &self,
        import_list_id: Uuid,
    ) -> Result<ImportListView, ImportListsError> {
        let existing = import_lists::Entity::find_by_id(DbUuid(import_list_id))
            .one(self.db.conn())
            .await?
            .ok_or(ImportListsError::NotFound)?;
        let now = self.clock.now();
        let next_config = clear_backoff_state(existing.config.as_ref().map(|c| &c.0));
        let mut active: import_lists::ActiveModel = existing.into();
        active.last_synced_at = Set(Some(UtcSeconds::new(now)));
        active.sync_error = Set(None);
        active.config = Set(Some(JsonMap(next_config)));
        active.updated_at = Set(UtcSeconds::new(now));
        let updated = active.update(self.db.conn()).await?;
        let mut views = self.build_list_views(vec![updated]).await?;
        views.pop().ok_or(ImportListsError::NotFound)
    }

    /// Records a sync failure and increments exponential backoff state in `config`.
    pub async fn mark_sync_error(
        &self,
        import_list_id: Uuid,
        error_message: &str,
    ) -> Result<ImportListView, ImportListsError> {
        let existing = import_lists::Entity::find_by_id(DbUuid(import_list_id))
            .one(self.db.conn())
            .await?
            .ok_or(ImportListsError::NotFound)?;
        let now = self.clock.now();
        let next_config = record_backoff_failure(existing.config.as_ref().map(|c| &c.0), now);
        let mut active: import_lists::ActiveModel = existing.into();
        active.sync_error = Set(Some(error_message.to_owned()));
        active.config = Set(Some(JsonMap(next_config)));
        active.updated_at = Set(UtcSeconds::new(now));
        let updated = active.update(self.db.conn()).await?;
        let mut views = self.build_list_views(vec![updated]).await?;
        views.pop().ok_or(ImportListsError::NotFound)
    }

    /// Tests fetching items from a saved import list without writing to the DB.
    pub async fn test_list(&self, id: Uuid) -> Result<TestConnectionResult, ImportListsError> {
        let list = self.get_import_list(id).await?;
        Ok(self
            .run_test_connection(&list.list_type, list.media_type, Some(&list.config))
            .await)
    }

    /// Tests fetching items from an ad-hoc import list configuration without persisting.
    pub async fn test_connection(&self, input: TestConnectionInput) -> TestConnectionResult {
        if !is_valid_type(&input.list_type) {
            return TestConnectionResult {
                ok: false,
                item_count: 0,
                sample_items: Vec::new(),
                error: Some(format!("Invalid list type: {}", input.list_type)),
            };
        }
        if !supports_media_type(&input.list_type, input.media_type.as_str()) {
            return TestConnectionResult {
                ok: false,
                item_count: 0,
                sample_items: Vec::new(),
                error: Some(format!(
                    "{} only supports {}",
                    domain::type_label(&input.list_type),
                    compatible_media_types_label(&input.list_type)
                )),
            };
        }
        let mut map = match input.config {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        if let Some(url) = input
            .list_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Err(err) = validate_list_url_format(&input.list_type, url) {
                return TestConnectionResult {
                    ok: false,
                    item_count: 0,
                    sample_items: Vec::new(),
                    error: Some(err),
                };
            }
            map.insert("list_url".to_owned(), Value::String(url.to_owned()));
        } else if requires_config(&input.list_type) && !map.contains_key("list_url") {
            return TestConnectionResult {
                ok: false,
                item_count: 0,
                sample_items: Vec::new(),
                error: Some("list_url is required for this list type".to_owned()),
            };
        }
        let cfg = Value::Object(map);
        self.run_test_connection(&input.list_type, input.media_type, Some(&cfg))
            .await
    }

    async fn run_test_connection(
        &self,
        list_type: &str,
        media_type: ImportListMediaType,
        list_config: Option<&Value>,
    ) -> TestConnectionResult {
        let cfg = self.config.current();
        match provider::fetch_items(&self.net, &cfg, list_type, media_type.as_str(), list_config)
            .await
        {
            Ok(items) => {
                let item_count = items.len();
                let sample_items = items.into_iter().take(5).collect();
                TestConnectionResult {
                    ok: true,
                    item_count,
                    sample_items,
                    error: None,
                }
            }
            Err(err) => TestConnectionResult {
                ok: false,
                item_count: 0,
                sample_items: Vec::new(),
                error: Some(err),
            },
        }
    }

    /// Syncs a single enabled import list directly: fetches provider items,
    /// upserts `import_list_items`, links existing library matches, updates
    /// `last_synced_at` / backoff state, and emits [`ImportListSyncCompleted`].
    pub async fn sync_list(&self, import_list_id: Uuid) -> Result<SyncStats, ImportListsError> {
        let list = self.get_import_list(import_list_id).await?;
        if !list.enabled {
            return Ok(SyncStats::default());
        }

        let cfg = self.config.current();
        let fetched = match provider::fetch_items(
            &self.net,
            &cfg,
            &list.list_type,
            list.media_type.as_str(),
            Some(&list.config),
        )
        .await
        {
            Ok(items) => items,
            Err(reason) => {
                let _ = self.mark_sync_error(import_list_id, &reason).await;
                self.events.publish(ImportListSyncCompleted {
                    import_list_id,
                    ok: false,
                    new_items: 0,
                    updated_items: 0,
                    total_items: 0,
                    error: Some(reason.clone()),
                });
                return Err(ImportListsError::Provider(reason));
            }
        };

        let now = self.clock.now();
        let mut stats = SyncStats::default();
        for item in fetched {
            match self
                .upsert_import_list_item(
                    import_list_id,
                    item.tmdb_id,
                    &item.title,
                    item.year,
                    item.poster_path.as_deref(),
                    now,
                )
                .await
            {
                Ok((_, UpsertOutcome::Created)) => {
                    stats.total_items += 1;
                    stats.new_items += 1;
                }
                Ok((_, UpsertOutcome::Updated)) => {
                    stats.total_items += 1;
                    stats.updated_items += 1;
                }
                Err(err) => {
                    tracing::warn!(
                        import_list_id = %import_list_id,
                        tmdb_id = item.tmdb_id,
                        %err,
                        "Failed to upsert import list item"
                    );
                }
            }
        }

        match self.link_existing_library_items(import_list_id).await {
            Ok(linked) => stats.linked_items = linked,
            Err(err) => {
                tracing::warn!(
                    import_list_id = %import_list_id,
                    %err,
                    "Linking existing library items failed"
                );
            }
        }

        self.mark_sync_success(import_list_id).await?;
        self.events.publish(ImportListSyncCompleted {
            import_list_id,
            ok: true,
            new_items: stats.new_items,
            updated_items: stats.updated_items,
            total_items: stats.total_items,
            error: None,
        });

        Ok(stats)
    }

    /// Checks whether a title already exists in `media_items` by `(type, tmdb_id)`,
    /// falling back to case-insensitive trimmed `title` + `year` for rows with
    /// `tmdb_id IS NULL`.
    pub async fn check_duplicate(
        &self,
        media_type: ImportListMediaType,
        tmdb_id: i32,
        title: Option<&str>,
        year: Option<i32>,
    ) -> Result<Option<Uuid>, ImportListsError> {
        let by_tmdb: Option<DbUuid> = media_items::Entity::find()
            .select_only()
            .column(media_items::Column::Id)
            .filter(media_items::Column::Type.eq(media_type.as_str()))
            .filter(media_items::Column::TmdbId.eq(tmdb_id))
            .into_tuple()
            .one(self.db.conn())
            .await?;

        if let Some(id) = by_tmdb {
            return Ok(Some(id.0));
        }

        let Some(title) = title.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let Some(year) = year else {
            return Ok(None);
        };

        let normalized = title.to_lowercase();
        let candidates: Vec<(DbUuid, String)> = media_items::Entity::find()
            .select_only()
            .column(media_items::Column::Id)
            .column(media_items::Column::Title)
            .filter(media_items::Column::Type.eq(media_type.as_str()))
            .filter(media_items::Column::TmdbId.is_null())
            .filter(media_items::Column::Year.eq(year))
            .order_by_asc(media_items::Column::Id)
            .into_tuple()
            .all(self.db.conn())
            .await?;

        Ok(candidates
            .into_iter()
            .find(|(_, candidate_title)| candidate_title.trim().to_lowercase() == normalized)
            .map(|(id, _)| id.0))
    }

    /// Links pending items in `import_list_id` that match existing `media_items` rows.
    pub async fn link_existing_library_items(
        &self,
        import_list_id: Uuid,
    ) -> Result<usize, ImportListsError> {
        let list = self.get_import_list(import_list_id).await?;
        let pending = self.get_pending_items(import_list_id).await?;
        let mut linked = 0;
        for item in pending {
            if let Some(media_id) = self
                .check_duplicate(list.media_type, item.tmdb_id, Some(&item.title), item.year)
                .await?
            {
                self.mark_item_added(item.id, media_id).await?;
                linked += 1;
            }
        }
        Ok(linked)
    }

    /// Adds a single import list item to the library (linking an existing duplicate
    /// or invoking [`ImportListAddHook`] if registered).
    pub async fn add_item_to_library(
        &self,
        import_list_id: Uuid,
        item_id: Uuid,
    ) -> Result<Uuid, ImportListsError> {
        let list = self.get_import_list(import_list_id).await?;
        let item = self.get_import_list_item(item_id).await?;
        if item.import_list_id != import_list_id {
            return Err(ImportListsError::ItemNotFound);
        }

        if let Some(existing_id) = self
            .check_duplicate(list.media_type, item.tmdb_id, Some(&item.title), item.year)
            .await?
        {
            self.mark_item_added(item.id, existing_id).await?;
            return Ok(existing_id);
        }

        if let Some(hook) = &self.add_hook {
            let ctx = ImportListAddContext {
                import_list_id: list.id,
                tmdb_id: item.tmdb_id,
                media_type: list.media_type,
                title: item.title.clone(),
                year: item.year,
                monitored: list.monitored,
                quality_profile_id: list.quality_profile_id,
                library_path_id: list.library_path_id,
                target_collection_id: list.target_collection_id,
            };
            match hook.add_from_tmdb(&ctx).await {
                Ok(outcome) => {
                    self.mark_item_added(item.id, outcome.media_item_id).await?;
                    return Ok(outcome.media_item_id);
                }
                Err(reason) => {
                    let _ = self.mark_item_failed(item.id, &reason).await;
                    return Err(ImportListsError::AddItem(reason));
                }
            }
        }

        // SIMPLIFIED(table:import_lists): Library Add.from_provider is not yet ported in mydia-library (Wave 3/4); when no ImportListAddHook is registered in Services (a test service built without the feature), add_item_to_library links duplicates already in media_items and marks non-duplicate items as failed instead of fetching TMDB metadata.
        let reason = "Library item creation not yet implemented";
        let _ = self.mark_item_failed(item.id, reason).await;
        Err(ImportListsError::AddItem(reason.to_owned()))
    }

    /// Processes all pending items in `import_list_id` (`auto_add_items` / `add_all_pending_to_library`).
    pub async fn auto_add_items(
        &self,
        import_list_id: Uuid,
    ) -> Result<AddPendingStats, ImportListsError> {
        let pending = self.get_pending_items(import_list_id).await?;
        let mut stats = AddPendingStats::default();
        for item in pending {
            match self.add_item_to_library(import_list_id, item.id).await {
                Ok(_) => stats.added += 1,
                Err(_) => stats.failed += 1,
            }
        }
        Ok(stats)
    }

    async fn validate_references(
        &self,
        media_type: ImportListMediaType,
        library_path_id: Option<Uuid>,
        quality_profile_id: Option<Uuid>,
    ) -> Result<(), ImportListsError> {
        self.validate_library_path(media_type, library_path_id)
            .await?;
        self.validate_quality_profile(quality_profile_id).await
    }

    async fn validate_library_path(
        &self,
        media_type: ImportListMediaType,
        library_path_id: Option<Uuid>,
    ) -> Result<(), ImportListsError> {
        let (Some(id), Some(paths)) = (library_path_id, &self.library_paths) else {
            return Ok(());
        };
        let path = paths
            .get(&id.to_string())
            .await
            .map_err(|e| ImportListsError::Invalid(format!("library_path_id: {e}")))?
            .ok_or_else(|| {
                ImportListsError::Invalid("library_path_id: does not exist".to_owned())
            })?;

        let ok = match media_type {
            ImportListMediaType::Movie => matches!(path.r#type.as_str(), "movies" | "mixed"),
            ImportListMediaType::TvShow => matches!(path.r#type.as_str(), "series" | "mixed"),
        };
        if !ok {
            let msg = match media_type {
                ImportListMediaType::Movie => "library_path_id: is not a movies library",
                ImportListMediaType::TvShow => "library_path_id: is not a TV library",
            };
            return Err(ImportListsError::Invalid(msg.to_owned()));
        }
        Ok(())
    }

    async fn validate_quality_profile(
        &self,
        quality_profile_id: Option<Uuid>,
    ) -> Result<(), ImportListsError> {
        let (Some(id), Some(quality)) = (quality_profile_id, &self.quality) else {
            return Ok(());
        };
        if quality.get_profile(id).await?.is_none() {
            return Err(ImportListsError::Invalid(
                "quality_profile_id: does not exist".to_owned(),
            ));
        }
        Ok(())
    }

    async fn load_list_media_types(
        &self,
        list_ids: &[DbUuid],
    ) -> Result<HashMap<Uuid, String>, ImportListsError> {
        if list_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(DbUuid, String)> = import_lists::Entity::find()
            .select_only()
            .column(import_lists::Column::Id)
            .column(import_lists::Column::MediaType)
            .filter(import_lists::Column::Id.is_in(list_ids.iter().copied()))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(rows.into_iter().map(|(id, mt)| (id.0, mt)).collect())
    }

    async fn build_list_views(
        &self,
        rows: Vec<import_lists::Model>,
    ) -> Result<Vec<ImportListView>, ImportListsError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let list_ids: Vec<DbUuid> = rows.iter().map(|r| r.id).collect();
        let all_items = import_list_items::Entity::find()
            .filter(import_list_items::Column::ImportListId.is_in(list_ids))
            .all(self.db.conn())
            .await?;
        let mut list_media_types = HashMap::with_capacity(rows.len());
        for row in &rows {
            list_media_types.insert(row.id.0, row.media_type.clone());
        }
        let enriched = self.enrich_items(all_items, &list_media_types).await?;
        let mut counts_by_list: HashMap<Uuid, ImportListItemCounts> = HashMap::new();
        for item in enriched {
            let counts = counts_by_list.entry(item.import_list_id).or_default();
            counts.total += 1;
            match item.effective_status {
                EffectiveItemStatus::Pending => counts.pending += 1,
                EffectiveItemStatus::InLibrary => counts.in_library += 1,
                EffectiveItemStatus::Failed => counts.failed += 1,
            }
        }

        rows.into_iter()
            .map(|row| {
                let media_type = ImportListMediaType::parse(&row.media_type).ok_or_else(|| {
                    ImportListsError::Invalid(format!("invalid media_type: {}", row.media_type))
                })?;
                let config = row
                    .config
                    .map_or_else(|| Value::Object(Map::new()), |c| c.0);
                let list_url = config_list_url(Some(&config));
                let item_counts = counts_by_list.remove(&row.id.0).unwrap_or_default();
                Ok(ImportListView {
                    id: row.id.0,
                    name: row.name,
                    list_type: row.r#type,
                    media_type,
                    enabled: row.enabled,
                    sync_interval: row.sync_interval,
                    auto_add: row.auto_add,
                    monitored: row.monitored,
                    list_url,
                    config,
                    last_synced_at: row.last_synced_at.map(UtcSeconds::get),
                    sync_error: row.sync_error,
                    quality_profile_id: row.quality_profile_id.map(|u| u.0),
                    library_path_id: row.library_path_id.map(|u| u.0),
                    target_collection_id: row.target_collection_id.map(|u| u.0),
                    item_counts,
                    inserted_at: row.inserted_at.get(),
                    updated_at: row.updated_at.get(),
                })
            })
            .collect()
    }

    async fn enrich_items(
        &self,
        rows: Vec<import_list_items::Model>,
        list_media_types: &HashMap<Uuid, String>,
    ) -> Result<Vec<ImportListItemView>, ImportListsError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }

        let media_ids: Vec<DbUuid> = rows
            .iter()
            .filter_map(|r| r.media_item_id)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let mut existing_media_ids: HashSet<Uuid> = HashSet::new();
        for chunk in media_ids.chunks(MEDIA_LOOKUP_CHUNK) {
            let found: Vec<DbUuid> = media_items::Entity::find()
                .select_only()
                .column(media_items::Column::Id)
                .filter(media_items::Column::Id.is_in(chunk.iter().copied()))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            existing_media_ids.extend(found.into_iter().map(|id| id.0));
        }

        let tmdb_ids: Vec<i32> = rows
            .iter()
            .map(|r| r.tmdb_id)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let mut tmdb_matches: HashSet<(String, i32)> = HashSet::new();
        for chunk in tmdb_ids.chunks(MEDIA_LOOKUP_CHUNK) {
            let found: Vec<(String, Option<i32>)> = media_items::Entity::find()
                .select_only()
                .column(media_items::Column::Type)
                .column(media_items::Column::TmdbId)
                .filter(media_items::Column::TmdbId.is_in(chunk.iter().copied()))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            for (mt, tid) in found {
                if let Some(tid) = tid {
                    tmdb_matches.insert((mt, tid));
                }
            }
        }

        rows.into_iter()
            .map(|row| {
                let status = ImportListItemStatus::parse(&row.status).ok_or_else(|| {
                    ImportListsError::Invalid(format!("invalid item status: {}", row.status))
                })?;
                let list_mt = list_media_types
                    .get(&row.import_list_id.0)
                    .map_or("", String::as_str);
                let linked_exists = row
                    .media_item_id
                    .is_some_and(|mid| existing_media_ids.contains(&mid.0));
                let tmdb_exists = tmdb_matches.contains(&(list_mt.to_owned(), row.tmdb_id));
                let in_library = linked_exists || tmdb_exists;
                let effective_status = EffectiveItemStatus::compute(in_library, status.as_str());
                let poster_url = row
                    .poster_path
                    .as_deref()
                    .and_then(|p| image_url(Some(p), "w185"));
                Ok(ImportListItemView {
                    id: row.id.0,
                    import_list_id: row.import_list_id.0,
                    tmdb_id: row.tmdb_id,
                    title: row.title,
                    year: row.year,
                    poster_path: row.poster_path,
                    poster_url,
                    status,
                    effective_status,
                    in_library,
                    skip_reason: row.skip_reason,
                    discovered_at: row.discovered_at.get(),
                    media_item_id: row.media_item_id.map(|u| u.0),
                    inserted_at: row.inserted_at.get(),
                    updated_at: row.updated_at.get(),
                })
            })
            .collect()
    }
}

fn filter_and_paginate_items(
    items: Vec<ImportListItemView>,
    filter: ItemStatusFilter,
    limit: Option<usize>,
    offset: usize,
) -> Vec<ImportListItemView> {
    let filtered = items.into_iter().filter(|item| match filter {
        ItemStatusFilter::All => true,
        ItemStatusFilter::ToAdd => !item.in_library,
        ItemStatusFilter::Pending => {
            !item.in_library && item.status != ImportListItemStatus::Failed
        }
        ItemStatusFilter::InLibrary => item.in_library,
        ItemStatusFilter::Failed => !item.in_library && item.status == ImportListItemStatus::Failed,
    });
    let skipped = filtered.skip(offset);
    match limit {
        Some(n) => skipped.take(n).collect(),
        None => skipped.collect(),
    }
}

fn map_list_write_err(err: sea_orm::DbErr) -> ImportListsError {
    if matches!(err.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) {
        ImportListsError::Conflict("already exists for this media type".to_owned())
    } else if is_foreign_key_violation(&err) {
        ImportListsError::Invalid(
            "referenced profile, library path, or collection does not exist".to_owned(),
        )
    } else {
        err.into()
    }
}
