//! Subtitle provider configuration (`Mydia.Settings.SubtitleProviderConfig`
//! and its `ServiceConfigs` functions): `subtitle_provider_configs` rows,
//! layered over the YAML file's `subtitle_providers` list (merged by name)
//! and the built-in registry's defaults (merged by type).

use std::collections::HashSet;

use mydia_config::Config;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, Set};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::subtitle_provider_configs as rows;
use crate::error::SubtitlesError;
use crate::providers::{BUILTINS, ProviderType};

/// Where a configuration comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = SubtitleProviderSource)]
pub enum ConfigSource {
    /// A `subtitle_provider_configs` row.
    Database,
    /// The YAML file (`runtime::subtitle_provider::<name>`), read-only.
    Runtime,
    /// A built-in default with no row yet (`registry::<type>`).
    Registry,
}

/// One provider configuration, whatever its source.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub kind: ProviderType,
    pub enabled: bool,
    pub priority: i32,
    pub username: Option<String>,
    pub password: Option<String>,
    pub api_key: Option<String>,
    pub connection_settings: Map<String, Value>,
    pub quota_remaining: Option<i32>,
    pub quota_total: Option<i32>,
    pub source: ConfigSource,
}

impl ProviderConfig {
    /// The per-search deadline: `connection_settings["timeout"]` (positive
    /// milliseconds), else 8 seconds.
    pub fn timeout(&self) -> std::time::Duration {
        let ms = self
            .connection_settings
            .get("timeout")
            .and_then(Value::as_u64)
            .filter(|ms| *ms > 0)
            .unwrap_or(8_000);
        std::time::Duration::from_millis(ms)
    }

    /// `ProviderRegistry.default_configs/0`'s entry for a type, enabled or
    /// not (the downloader's fallback for a deleted config).
    pub fn registry(kind: ProviderType) -> ProviderConfig {
        let b = kind.builtin();
        ProviderConfig {
            id: format!("registry::{kind}"),
            name: b.name.to_owned(),
            kind,
            enabled: true,
            priority: b.default_priority,
            username: None,
            password: None,
            api_key: None,
            connection_settings: Map::new(),
            quota_remaining: None,
            quota_total: None,
            source: ConfigSource::Registry,
        }
    }
}

/// Fields of a create or update. Absent fields keep their value; on create
/// they take the schema defaults. An empty secret clears it.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[schema(as = SubtitleProviderInput)]
pub struct ProviderInput {
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub enabled: Option<bool>,
    pub priority: Option<i32>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub api_key: Option<String>,
}

fn blank(v: Option<&str>) -> bool {
    v.is_none_or(|s| s.trim().is_empty())
}

/// Ecto casts an empty string to nil.
fn cast(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.is_empty())
}

fn row_config(row: rows::Model) -> Option<ProviderConfig> {
    let Some(kind) = ProviderType::parse(&row.r#type) else {
        tracing::warn!(id = %row.id.0, kind = row.r#type, "Ignoring subtitle provider row of unknown type");
        return None;
    };
    let settings = row
        .connection_settings
        .as_deref()
        .and_then(|t| serde_json::from_str::<Value>(t).ok())
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();
    Some(ProviderConfig {
        id: row.id.0.to_string(),
        name: row.name,
        kind,
        enabled: row.enabled,
        priority: row.priority,
        username: row.username,
        password: row.password,
        api_key: row.api_key,
        connection_settings: settings,
        quota_remaining: row.quota_remaining,
        quota_total: row.quota_total,
        source: ConfigSource::Database,
    })
}

/// The YAML file's `subtitle_providers` entries
/// (`RuntimeConfig.get_runtime_subtitle_providers/0`). An entry that fails
/// the schema's validation is skipped with a warning (Elixir refuses to
/// boot).
pub fn runtime_configs(config: &Config) -> Vec<ProviderConfig> {
    let Some(Value::Array(items)) = config.yaml_raw("subtitle_providers") else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let parsed = runtime_entry(item);
            if parsed.is_none() {
                tracing::warn!("Ignoring invalid subtitle_providers entry in the YAML file");
            }
            parsed
        })
        .collect()
}

fn runtime_entry(item: &Value) -> Option<ProviderConfig> {
    let map = item.as_object()?;
    let text = |k: &str| map.get(k).and_then(Value::as_str).map(str::to_owned);
    let name = text("name").filter(|s| !s.is_empty())?;
    let kind = ProviderType::parse(&text("type")?)?;
    let priority = match map.get("priority") {
        None | Some(Value::Null) => 0,
        Some(v) => i32::try_from(v.as_i64()?).ok().filter(|p| *p >= 0)?,
    };
    let enabled = match map.get("enabled") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_bool()?,
    };
    Some(ProviderConfig {
        id: format!("runtime::subtitle_provider::{name}"),
        name,
        kind,
        enabled,
        priority,
        username: text("username"),
        password: text("password"),
        api_key: text("api_key"),
        connection_settings: Map::new(),
        quota_remaining: None,
        quota_total: None,
        source: ConfigSource::Runtime,
    })
}

/// `ServiceConfigs.list_subtitle_provider_configs/1`: rows, then YAML
/// entries no row names, then enabled-by-default built-ins no earlier entry
/// has the type of; highest priority first, then by name.
pub async fn list(
    db: &Db,
    config: &Config,
    enabled_only: bool,
) -> Result<Vec<ProviderConfig>, SubtitlesError> {
    let mut out: Vec<ProviderConfig> = rows::Entity::find()
        .all(db.conn())
        .await?
        .into_iter()
        .filter_map(row_config)
        .collect();
    let names: HashSet<String> = out.iter().map(|c| c.name.clone()).collect();
    out.extend(
        runtime_configs(config)
            .into_iter()
            .filter(|c| !names.contains(&c.name)),
    );
    let kinds: HashSet<ProviderType> = out.iter().map(|c| c.kind).collect();
    out.extend(
        BUILTINS
            .iter()
            .filter(|b| b.default_enabled && !kinds.contains(&b.kind))
            .map(|b| ProviderConfig::registry(b.kind)),
    );
    if enabled_only {
        out.retain(|c| c.enabled);
    }
    out.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

/// The changeset's validations over the merged values.
fn validate(
    name: &str,
    kind: Option<ProviderType>,
    kind_given: bool,
    priority: i32,
    username: Option<&str>,
    password: Option<&str>,
    api_key: Option<&str>,
) -> Result<ProviderType, SubtitlesError> {
    let mut errors = Vec::new();
    if name.trim().is_empty() {
        errors.push("name can't be blank".to_owned());
    }
    match kind {
        None if kind_given => errors.push("type is invalid".to_owned()),
        None => errors.push("type can't be blank".to_owned()),
        Some(_) => {}
    }
    if priority < 0 {
        errors.push("priority must be greater than or equal to 0".to_owned());
    }
    match kind {
        Some(ProviderType::Opensubtitles)
            if blank(api_key) || blank(username) || blank(password) =>
        {
            errors.push("OpenSubtitles requires an API key, a username and a password".to_owned());
        }
        Some(ProviderType::Subdl) if blank(api_key) => {
            errors.push("SubDL requires an API key".to_owned());
        }
        _ => {}
    }
    match (errors.is_empty(), kind) {
        (true, Some(kind)) => Ok(kind),
        _ => Err(SubtitlesError::Invalid(errors.join("; "))),
    }
}

fn parse_kind(text: Option<&str>) -> (Option<ProviderType>, bool) {
    match text.filter(|s| !s.is_empty()) {
        None => (None, false),
        Some(t) => (ProviderType::parse(t), true),
    }
}

fn unique_error(err: sea_orm::DbErr) -> SubtitlesError {
    if matches!(
        err.sql_err(),
        Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
    ) {
        SubtitlesError::Invalid("name has already been taken".into())
    } else {
        err.into()
    }
}

/// `create_subtitle_provider_config/1`.
pub async fn create(
    db: &Db,
    now: chrono::DateTime<chrono::Utc>,
    input: ProviderInput,
    updated_by: Option<Uuid>,
) -> Result<ProviderConfig, SubtitlesError> {
    let name = input.name.clone().unwrap_or_default();
    let (kind, given) = parse_kind(input.kind.as_deref());
    let priority = input.priority.unwrap_or(0);
    let (username, password, api_key) = (
        cast(input.username),
        cast(input.password),
        cast(input.api_key),
    );
    let kind = validate(
        &name,
        kind,
        given,
        priority,
        username.as_deref(),
        password.as_deref(),
        api_key.as_deref(),
    )?;
    let now = UtcSeconds::new(now);
    let row = rows::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        name: Set(name),
        r#type: Set(kind.as_str().to_owned()),
        enabled: Set(input.enabled.unwrap_or(true)),
        priority: Set(priority),
        username: Set(username),
        password: Set(password),
        api_key: Set(api_key),
        env_name: Set(None),
        connection_settings: Set(None),
        quota_remaining: Set(None),
        quota_total: Set(None),
        quota_reset_at: Set(None),
        vip_status: Set(false),
        updated_by_id: Set(updated_by.map(DbUuid)),
        inserted_at: Set(now),
        updated_at: Set(now),
    };
    let row = row.insert(db.conn()).await.map_err(unique_error)?;
    row_config(row).ok_or(SubtitlesError::SubtitleNotFound)
}

/// `update_subtitle_provider_config/2` on a stored row.
pub async fn update(
    db: &Db,
    now: chrono::DateTime<chrono::Utc>,
    id: Uuid,
    input: ProviderInput,
    updated_by: Option<Uuid>,
) -> Result<ProviderConfig, SubtitlesError> {
    let row = rows::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await?
        .ok_or_else(|| SubtitlesError::NotFound("Provider not found".into()))?;
    let name = input.name.clone().unwrap_or_else(|| row.name.clone());
    let (kind, given) = match input.kind.as_deref() {
        Some(t) => parse_kind(Some(t)),
        None => (ProviderType::parse(&row.r#type), true),
    };
    let priority = input.priority.unwrap_or(row.priority);
    let pick = |new: Option<String>, old: &Option<String>| match new {
        Some(v) => cast(Some(v)),
        None => old.clone(),
    };
    let username = pick(input.username, &row.username);
    let password = pick(input.password, &row.password);
    let api_key = pick(input.api_key, &row.api_key);
    let kind = validate(
        &name,
        kind,
        given,
        priority,
        username.as_deref(),
        password.as_deref(),
        api_key.as_deref(),
    )?;
    let enabled = input.enabled.unwrap_or(row.enabled);
    let mut active: rows::ActiveModel = row.into();
    active.name = Set(name);
    active.r#type = Set(kind.as_str().to_owned());
    active.enabled = Set(enabled);
    active.priority = Set(priority);
    active.username = Set(username);
    active.password = Set(password);
    active.api_key = Set(api_key);
    active.updated_by_id = Set(updated_by.map(DbUuid));
    active.updated_at = Set(UtcSeconds::new(now));
    let row = active.update(db.conn()).await.map_err(unique_error)?;
    row_config(row).ok_or(SubtitlesError::SubtitleNotFound)
}

/// `delete_subtitle_provider_config/1`.
pub async fn delete(db: &Db, id: Uuid) -> Result<(), SubtitlesError> {
    let result = rows::Entity::delete_by_id(DbUuid(id))
        .exec(db.conn())
        .await?;
    if result.rows_affected == 0 {
        return Err(SubtitlesError::NotFound("Provider not found".into()));
    }
    Ok(())
}

/// The provider admin operations (`AdminSubtitleProvidersLive`'s events).
impl crate::search::SubtitleSearch {
    /// A configuration by id among the merged list.
    pub async fn provider(&self, id: &str) -> Result<ProviderConfig, SubtitlesError> {
        self.providers(false)
            .await?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| SubtitlesError::NotFound("Provider not found".into()))
    }

    /// Creates a stored configuration.
    pub async fn create_provider(
        &self,
        input: ProviderInput,
        by: Option<Uuid>,
    ) -> Result<ProviderConfig, SubtitlesError> {
        create(self.db(), self.now(), input, by).await
    }

    /// Saves an edit: a stored row is updated; a built-in default becomes a
    /// stored row (its values, overridden by `input`); a YAML entry is
    /// refused.
    pub async fn update_provider(
        &self,
        id: &str,
        input: ProviderInput,
        by: Option<Uuid>,
    ) -> Result<ProviderConfig, SubtitlesError> {
        let config = self.provider(id).await?;
        match config.source {
            ConfigSource::Runtime => Err(SubtitlesError::Invalid(
                "Cannot edit a runtime-configured provider. Configure it in the database instead."
                    .into(),
            )),
            ConfigSource::Registry => {
                let merged = ProviderInput {
                    name: input.name.or(Some(config.name)),
                    kind: input.kind.or_else(|| Some(config.kind.as_str().to_owned())),
                    enabled: input.enabled.or(Some(config.enabled)),
                    priority: input.priority.or(Some(config.priority)),
                    username: input.username,
                    password: input.password,
                    api_key: input.api_key,
                };
                create(self.db(), self.now(), merged, by).await
            }
            ConfigSource::Database => {
                let id = Uuid::parse_str(&config.id)
                    .map_err(|_| SubtitlesError::NotFound("Provider not found".into()))?;
                update(self.db(), self.now(), id, input, by).await
            }
        }
    }

    /// Flips `enabled`; a built-in default gets a stored row.
    pub async fn toggle_provider(
        &self,
        id: &str,
        by: Option<Uuid>,
    ) -> Result<ProviderConfig, SubtitlesError> {
        let config = self.provider(id).await?;
        if config.source == ConfigSource::Runtime {
            return Err(SubtitlesError::Invalid(
                "Cannot toggle a runtime-configured provider from the UI".into(),
            ));
        }
        self.update_provider(
            id,
            ProviderInput {
                enabled: Some(!config.enabled),
                ..ProviderInput::default()
            },
            by,
        )
        .await
    }

    /// Deletes a stored configuration.
    pub async fn delete_provider(&self, id: &str) -> Result<(), SubtitlesError> {
        let config = self.provider(id).await?;
        if config.source != ConfigSource::Database {
            return Err(SubtitlesError::Invalid(
                "Cannot delete a built-in or runtime provider".into(),
            ));
        }
        let id = Uuid::parse_str(&config.id)
            .map_err(|_| SubtitlesError::NotFound("Provider not found".into()))?;
        delete(self.db(), id).await
    }

    /// `validate_config/1` of the provider's adapter: `Ok` with the flash
    /// text, or the refusal.
    pub async fn test_provider(&self, id: &str) -> Result<Result<String, String>, SubtitlesError> {
        let config = self.provider(id).await?;
        Ok(crate::providers::validate_config(&config)
            .map(|()| "Provider configuration is valid".to_owned()))
    }
}
