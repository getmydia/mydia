//! Media server configs: the stored rows (`media_server_configs`), the
//! read-only entries declared in the environment/YAML, and the changeset
//! rules of `Mydia.Settings.MediaServerConfig`.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, Set,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::media_server_configs;
use crate::error::MediaServersError;
use crate::service::MediaServers;
use crate::settings;

/// A canonical media server configuration, stored or declared.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// A UUID, or `runtime::media_server::<name>`.
    pub id: String,
    pub name: String,
    /// `jellyfin` is the only native provider.
    pub server_type: String,
    pub enabled: bool,
    pub url: Option<String>,
    pub token: Option<String>,
    /// JSON object (empty when unset).
    pub connection_settings: Value,
    pub machine_identifier: Option<String>,
    /// JSON array (empty when unset).
    pub connections: Vec<Value>,
    pub server_access_token: Option<String>,
    pub last_auth_error: Option<String>,
    pub last_auth_error_at: Option<DateTime<Utc>>,
    pub connections_refreshed_at: Option<DateTime<Utc>>,
    pub updated_by_id: Option<Uuid>,
    pub inserted_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    /// Declared in the environment or YAML: cannot be changed here.
    pub read_only: bool,
}

impl ServerConfig {
    fn from_model(m: media_server_configs::Model) -> Self {
        Self {
            id: m.id.0.to_string(),
            name: m.name,
            server_type: m.r#type,
            enabled: m.enabled.unwrap_or(true),
            url: m.url,
            token: m.token,
            connection_settings: parse_object(m.connection_settings.as_deref()),
            machine_identifier: m.machine_identifier,
            connections: parse_array(m.connections.as_deref()),
            server_access_token: m.server_access_token,
            last_auth_error: m.last_auth_error,
            last_auth_error_at: m.last_auth_error_at.map(UtcSeconds::get),
            connections_refreshed_at: m.connections_refreshed_at.map(UtcSeconds::get),
            updated_by_id: m.updated_by_id.map(|u| u.0),
            inserted_at: Some(m.inserted_at.get()),
            updated_at: Some(m.updated_at.get()),
            read_only: false,
        }
    }

    /// A string setting inside `connection_settings`.
    pub fn connection_setting(&self, key: &str) -> Option<&str> {
        self.connection_settings
            .as_object()
            .and_then(|m| m.get(key))
            .and_then(Value::as_str)
    }

    /// `watched_sync_enabled?/1`: `sync_watched` is true or `"true"`.
    pub fn watched_sync_enabled(&self) -> bool {
        match self
            .connection_settings
            .as_object()
            .and_then(|m| m.get("sync_watched"))
        {
            Some(Value::Bool(true)) => true,
            Some(Value::String(s)) => s == "true",
            _ => false,
        }
    }

    /// Whether a seeding pass already completed on this config.
    pub fn seeded_before(&self) -> bool {
        self.connection_setting("plex_links_seeded_at").is_some()
    }

    /// The configured url, non-empty.
    pub fn addressable_url(&self) -> Option<&str> {
        self.url.as_deref().filter(|u| !u.trim().is_empty())
    }
}

fn parse_object(raw: Option<&str>) -> Value {
    match raw.and_then(|s| serde_json::from_str::<Value>(s).ok()) {
        Some(Value::Object(map)) => Value::Object(map),
        _ => Value::Object(Map::new()),
    }
}

fn parse_array(raw: Option<&str>) -> Vec<Value> {
    match raw.and_then(|s| serde_json::from_str::<Value>(s).ok()) {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

/// A present JSON field, `null` included.
#[allow(
    clippy::option_option,
    reason = "a PATCH body tells an absent field from a null one"
)]
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// A media server config as the admin API shows it.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct MediaServerConfigView {
    /// A UUID, or `runtime::media_server::<name>` for a declared server.
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub server_type: String,
    pub enabled: bool,
    pub url: Option<String>,
    pub token: Option<String>,
    pub connection_settings: Value,
    pub machine_identifier: Option<String>,
    pub connections: Vec<Value>,
    pub server_access_token: Option<String>,
    pub last_auth_error: Option<String>,
    pub last_auth_error_at: Option<DateTime<Utc>>,
    pub connections_refreshed_at: Option<DateTime<Utc>>,
    pub updated_by_id: Option<Uuid>,
    pub inserted_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    /// Declared in the environment or YAML (or synced from it): read-only.
    pub read_only: bool,
}

impl From<ServerConfig> for MediaServerConfigView {
    fn from(c: ServerConfig) -> Self {
        Self {
            id: c.id,
            name: c.name,
            server_type: c.server_type,
            enabled: c.enabled,
            url: c.url,
            token: c.token,
            connection_settings: c.connection_settings,
            machine_identifier: c.machine_identifier,
            connections: c.connections,
            server_access_token: c.server_access_token,
            last_auth_error: c.last_auth_error,
            last_auth_error_at: c.last_auth_error_at,
            connections_refreshed_at: c.connections_refreshed_at,
            updated_by_id: c.updated_by_id,
            inserted_at: c.inserted_at,
            updated_at: c.updated_at,
            read_only: c.read_only,
        }
    }
}

/// A create or PATCH body for a media server config. Absent fields stay.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[allow(
    clippy::option_option,
    reason = "a PATCH body tells an absent field from a null one"
)]
pub struct MediaServerConfigInput {
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable)]
    pub name: Option<Option<String>>,
    #[serde(rename = "type", default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable)]
    pub server_type: Option<Option<String>>,
    pub enabled: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable)]
    pub url: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable)]
    pub token: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<Object>, nullable)]
    pub connection_settings: Option<Option<Value>>,
}

/// What a config save would store.
struct Draft {
    name: Option<String>,
    server_type: Option<String>,
    enabled: Option<bool>,
    url: Option<String>,
    token: Option<String>,
    connection_settings: Option<Map<String, Value>>,
}

impl Draft {
    fn new() -> Self {
        Self {
            name: None,
            server_type: None,
            enabled: Some(true),
            url: None,
            token: None,
            connection_settings: None,
        }
    }

    fn from_model(m: &media_server_configs::Model) -> Self {
        let settings = parse_object(m.connection_settings.as_deref());
        Self {
            name: Some(m.name.clone()),
            server_type: Some(m.r#type.clone()),
            enabled: Some(m.enabled.unwrap_or(true)),
            url: m.url.clone(),
            token: m.token.clone(),
            connection_settings: settings.as_object().cloned(),
        }
    }

    fn apply(&mut self, input: &MediaServerConfigInput) -> Result<(), MediaServersError> {
        let blank_to_none = |s: &String| (!s.trim().is_empty()).then(|| s.clone());
        if let Some(name) = &input.name {
            self.name = name.as_ref().and_then(blank_to_none);
        }
        if let Some(server_type) = &input.server_type {
            self.server_type = server_type.as_ref().and_then(blank_to_none);
        }
        if let Some(url) = &input.url {
            self.url = url.as_ref().and_then(blank_to_none);
        }
        if let Some(token) = &input.token {
            self.token = token.as_ref().filter(|v| !v.is_empty()).cloned();
        }
        if let Some(enabled) = input.enabled {
            self.enabled = Some(enabled);
        }
        if let Some(settings) = &input.connection_settings {
            match settings {
                None | Some(Value::Null) => self.connection_settings = None,
                Some(Value::Object(map)) => self.connection_settings = Some(map.clone()),
                Some(_) => {
                    return Err(MediaServersError::Invalid(
                        "connection_settings is invalid".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// `MediaServerConfig.changeset/2` validations, in Ecto's field order.
    fn validate(&self) -> Result<(), MediaServersError> {
        let mut errors = Vec::new();
        if self.name.is_none() {
            errors.push("name can't be blank");
        }
        if self.server_type.is_none() {
            errors.push("type can't be blank");
        }
        if let Some(server_type) = &self.server_type
            && !settings::SERVER_TYPES.contains(&server_type.as_str())
        {
            errors.push("type is invalid");
        }
        if self.url.as_deref().is_none_or(|u| u.trim().is_empty()) {
            errors.push("url can't be blank");
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(MediaServersError::Invalid(errors.join("; ")))
        }
    }
}

/// Unique index violations as `unique_constraint(:name)` errors.
fn unique_violation(err: sea_orm::DbErr) -> MediaServersError {
    if let Some(sea_orm::SqlErr::UniqueConstraintViolation(message)) = err.sql_err()
        && message.contains("name")
    {
        return MediaServersError::Invalid("name has already been taken".into());
    }
    MediaServersError::from(err)
}

impl MediaServers {
    /// Every config: database rows by `enabled` descending then `name`,
    /// then runtime entries whose name no row has (`list_media_server_configs`).
    pub async fn list_configs(&self) -> Result<Vec<ServerConfig>, MediaServersError> {
        let mut rows = media_server_configs::Entity::find()
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(ServerConfig::from_model)
            .collect::<Vec<_>>();
        rows.sort_by(|a, b| b.enabled.cmp(&a.enabled).then_with(|| a.name.cmp(&b.name)));
        let stored: HashSet<String> = rows.iter().map(|c| c.name.clone()).collect();
        let runtime = settings::runtime_servers(&self.config.current())
            .map_err(|error| MediaServersError::Invalid(error.to_string()))?
            .into_iter()
            .filter(|c| !stored.contains(&c.name));
        rows.extend(runtime);
        Ok(rows)
    }

    /// One config by id, stored or runtime (`get_media_server_config!/1`).
    pub async fn find_config(&self, id: &str) -> Result<Option<ServerConfig>, MediaServersError> {
        if let Some(name) = settings::runtime_name(id) {
            return Ok(settings::runtime_servers(&self.config.current())
                .map_err(|error| MediaServersError::Invalid(error.to_string()))?
                .into_iter()
                .find(|c| c.name == name));
        }
        let Ok(uuid) = Uuid::parse_str(id) else {
            return Ok(None);
        };
        Ok(media_server_configs::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .map(ServerConfig::from_model))
    }

    /// One config by id, `NotFound` when none.
    pub async fn get_config(&self, id: &str) -> Result<ServerConfig, MediaServersError> {
        self.find_config(id)
            .await?
            .ok_or_else(|| MediaServersError::NotFound("Media server not found".into()))
    }

    /// Creates a config, then enqueues account seeding when the save path
    /// does (`AdminMediaServersLive.Index.save_media_server`).
    pub async fn create_config(
        &self,
        input: MediaServerConfigInput,
        actor: Option<Uuid>,
    ) -> Result<ServerConfig, MediaServersError> {
        let mut draft = Draft::new();
        draft.apply(&input)?;
        draft.validate()?;
        let config = self.insert_draft(draft, actor).await?;
        self.maybe_seed_user_links(&config).await?;
        Ok(config)
    }

    /// Changes a stored config; runtime entries are read-only.
    pub async fn update_config(
        &self,
        id: &str,
        input: MediaServerConfigInput,
        actor: Option<Uuid>,
    ) -> Result<ServerConfig, MediaServersError> {
        if settings::runtime_name(id).is_some() {
            return Err(MediaServersError::ReadOnly(
                "Cannot edit runtime-configured media server. This server is configured via \
                 environment variables and is read-only in the UI."
                    .into(),
            ));
        }
        let Ok(uuid) = Uuid::parse_str(id) else {
            return Err(MediaServersError::NotFound("Media server not found".into()));
        };
        let model = media_server_configs::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| MediaServersError::NotFound("Media server not found".into()))?;
        let mut draft = Draft::from_model(&model);
        draft.apply(&input)?;
        draft.validate()?;
        let config = self.update_draft(&model, draft, actor).await?;
        self.maybe_seed_user_links(&config).await?;
        Ok(config)
    }

    /// Deletes a stored config; runtime entries are read-only.
    pub async fn delete_config(&self, id: &str) -> Result<(), MediaServersError> {
        if settings::runtime_name(id).is_some() {
            return Err(MediaServersError::ReadOnly(
                "Cannot delete runtime-configured media server. This server is configured via \
                 environment variables and is read-only in the UI."
                    .into(),
            ));
        }
        let Ok(uuid) = Uuid::parse_str(id) else {
            return Err(MediaServersError::NotFound("Media server not found".into()));
        };
        let deleted = media_server_configs::Entity::delete_by_id(DbUuid(uuid))
            .exec(self.db.conn())
            .await?;
        if deleted.rows_affected == 0 {
            return Err(MediaServersError::NotFound("Media server not found".into()));
        }
        Ok(())
    }

    async fn insert_draft(
        &self,
        draft: Draft,
        actor: Option<Uuid>,
    ) -> Result<ServerConfig, MediaServersError> {
        let name = draft
            .name
            .clone()
            .ok_or_else(|| MediaServersError::Invalid("name can't be blank".into()))?;
        if let Some(_existing) = media_server_configs::Entity::find()
            .filter(media_server_configs::Column::Name.eq(&name))
            .one(self.db.conn())
            .await?
        {
            return Err(MediaServersError::Invalid(
                "name has already been taken".into(),
            ));
        }
        let now = UtcSeconds::new(self.clock.now());
        let settings_json = draft
            .connection_settings
            .map(|m| Value::Object(m).to_string());
        let active = media_server_configs::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            name: Set(name),
            r#type: Set(draft.server_type.unwrap_or_else(|| "jellyfin".to_owned())),
            enabled: Set(draft.enabled),
            url: Set(draft.url),
            token: Set(draft.token),
            connection_settings: Set(settings_json),
            updated_by_id: Set(actor.map(DbUuid)),
            inserted_at: Set(now),
            updated_at: Set(now),
            machine_identifier: Set(None),
            connections: Set(Some("[]".to_owned())),
            server_access_token: Set(None),
            last_auth_error: Set(None),
            last_auth_error_at: Set(None),
            connections_refreshed_at: Set(None),
        };
        let model = active
            .insert(self.db.conn())
            .await
            .map_err(unique_violation)?;
        Ok(ServerConfig::from_model(model))
    }

    async fn update_draft(
        &self,
        existing: &media_server_configs::Model,
        draft: Draft,
        actor: Option<Uuid>,
    ) -> Result<ServerConfig, MediaServersError> {
        let name = draft
            .name
            .clone()
            .ok_or_else(|| MediaServersError::Invalid("name can't be blank".into()))?;
        let taken = media_server_configs::Entity::find()
            .filter(media_server_configs::Column::Name.eq(&name))
            .filter(media_server_configs::Column::Id.ne(existing.id))
            .one(self.db.conn())
            .await?;
        if taken.is_some() {
            return Err(MediaServersError::Invalid(
                "name has already been taken".into(),
            ));
        }
        let now = UtcSeconds::new(self.clock.now());
        let mut active = existing.clone().into_active_model();
        active.name = Set(name);
        active.r#type = Set(draft.server_type.unwrap_or_else(|| "jellyfin".to_owned()));
        active.enabled = Set(draft.enabled);
        active.url = Set(draft.url);
        active.token = Set(draft.token);
        active.connection_settings = Set(draft
            .connection_settings
            .map(|m| Value::Object(m).to_string()));
        if let Some(actor) = actor {
            active.updated_by_id = Set(Some(DbUuid(actor)));
        }
        active.updated_at = Set(now);
        let model = active
            .update(self.db.conn())
            .await
            .map_err(unique_violation)?;
        Ok(ServerConfig::from_model(model))
    }

    /// Updates `connection_settings` for bookkeeping (seed stamp, mapping
    /// refresh claim, last sync timestamp) without the save-path seed job.
    pub async fn update_connection_settings(
        &self,
        config: &ServerConfig,
        update: impl FnOnce(&mut Map<String, Value>),
    ) -> Result<ServerConfig, MediaServersError> {
        if config.read_only {
            return Err(MediaServersError::ReadOnly(
                "Cannot edit runtime-configured media server.".into(),
            ));
        }
        let Ok(uuid) = Uuid::parse_str(&config.id) else {
            return Err(MediaServersError::NotFound("Media server not found".into()));
        };
        let model = media_server_configs::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| MediaServersError::NotFound("Media server not found".into()))?;
        let mut settings = parse_object(model.connection_settings.as_deref())
            .as_object()
            .cloned()
            .unwrap_or_default();
        update(&mut settings);
        let mut active = model.into_active_model();
        active.connection_settings = Set(Some(Value::Object(settings).to_string()));
        active.updated_at = Set(UtcSeconds::new(self.clock.now()));
        let updated = active.update(self.db.conn()).await?;
        Ok(ServerConfig::from_model(updated))
    }

    /// `AdminMediaServersLive.Index.maybe_seed_user_links/1`.
    pub(crate) async fn maybe_seed_user_links(
        &self,
        config: &ServerConfig,
    ) -> Result<(), MediaServersError> {
        if config.read_only || config.server_type != "jellyfin" {
            return Ok(());
        }
        let deliberately_cleared =
            config.seeded_before() && self.list_links(&config.id).await?.is_empty();
        if !deliberately_cleared {
            self.enqueue_link_seed(&config.id).await?;
        }
        Ok(())
    }

    /// Whether a config is a runtime (env/YAML) entry.
    pub fn is_runtime(config: &ServerConfig) -> bool {
        config.read_only || settings::is_runtime_id(&config.id)
    }

    /// A config's JSON shape as used by the API.
    pub fn view(config: ServerConfig) -> MediaServerConfigView {
        MediaServerConfigView::from(config)
    }

    /// A config for a sender's connection test that has not been saved.
    pub fn test_config(
        name: Option<&str>,
        server_type: &str,
        url: &str,
        token: Option<&str>,
    ) -> ServerConfig {
        ServerConfig {
            id: String::new(),
            name: name.unwrap_or("Test").to_owned(),
            server_type: server_type.to_owned(),
            enabled: true,
            url: Some(url.to_owned()),
            token: token.map(str::to_owned),
            connection_settings: json!({}),
            machine_identifier: None,
            connections: Vec::new(),
            server_access_token: None,
            last_auth_error: None,
            last_auth_error_at: None,
            connections_refreshed_at: None,
            updated_by_id: None,
            inserted_at: None,
            updated_at: None,
            read_only: true,
        }
    }
}
