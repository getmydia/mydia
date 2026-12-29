//! Indexer configuration and tracker rule CRUD/validation
//! (`Mydia.Settings.IndexerConfig`, `Mydia.Settings.ServiceConfigs`,
//! `Mydia.Settings.TrackerRuleConfig` / `TrackerRuleConfigs`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, SubsecRound as _, Utc};
use mydia_config::ConfigHandle;
use mydia_db::Db;
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::{indexer_configs, tracker_rule_configs};
use crate::error::IndexerError;

pub const INDEXER_TYPES: &[&str] = &["prowlarr", "jackett", "newznab", "public"];

/// A normalized indexer configuration record (database row or env-declared).
#[derive(Debug, Clone)]
pub struct IndexerConfigRecord {
    pub id: String,
    pub runtime: bool,
    pub name: String,
    pub kind: String,
    pub enabled: bool,
    pub priority: i32,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub indexer_ids: Vec<String>,
    pub categories: Vec<String>,
    pub rate_limit: Option<i32>,
    pub connection_settings: Value,
    pub env_name: Option<String>,
    pub min_post_age_minutes: Option<i32>,
    pub timeout_ms: Option<i64>,
    pub inserted_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl IndexerConfigRecord {
    pub fn from_model(m: indexer_configs::Model) -> Self {
        let settings = parse_json_value(m.connection_settings.as_deref());
        let timeout_ms = settings.get("timeout").and_then(Value::as_i64);
        Self {
            id: m.id.0.to_string(),
            runtime: false,
            name: m.name,
            kind: m.r#type,
            enabled: m.enabled.unwrap_or(true),
            priority: m.priority.unwrap_or(1),
            base_url: m.base_url,
            api_key: m.api_key,
            indexer_ids: m.indexer_ids.map(|a| a.into_items()).unwrap_or_default(),
            categories: m.categories.map(|a| a.into_items()).unwrap_or_default(),
            rate_limit: m.rate_limit,
            connection_settings: settings,
            env_name: m.env_name,
            min_post_age_minutes: m.min_post_age_minutes,
            timeout_ms,
            inserted_at: Some(m.inserted_at.get()),
            updated_at: Some(m.updated_at.get()),
        }
    }

    /// Resolve `<ENV_NAME>_BASE_URL`, `_API_KEY`, `_API_PATH` inheritance
    /// (`ServiceConfigs.resolve_env_inheritance/1`).
    #[must_use]
    pub fn resolved(&self) -> Self {
        let Some(env_name) = self.env_name.as_deref().filter(|n| !n.is_empty()) else {
            return self.clone();
        };
        let mut out = self.clone();
        if let Ok(value) = std::env::var(format!("{env_name}_BASE_URL"))
            && !value.is_empty()
        {
            out.base_url = Some(value);
        }
        if let Ok(value) = std::env::var(format!("{env_name}_API_KEY"))
            && !value.is_empty()
        {
            out.api_key = Some(value);
        }
        if let Ok(value) = std::env::var(format!("{env_name}_API_PATH"))
            && !value.trim().is_empty()
        {
            if let Ok(normalized) = normalize_newznab_api_path(Some(Value::String(value))) {
                let mut map = as_object(&out.connection_settings);
                map.insert("api_path".to_owned(), Value::String(normalized));
                out.connection_settings = Value::Object(map);
            }
        }
        out
    }

    pub fn api_path(&self) -> String {
        self.connection_settings
            .get("api_path")
            .and_then(Value::as_str)
            .unwrap_or("/api")
            .to_owned()
    }
}

/// API-visible indexer configuration, without the API key unless explicitly
/// masked (Elixir's `show` returns `"***"` when an API key is set).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = IndexerConfig)]
pub struct IndexerConfigView {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub enabled: bool,
    pub priority: i32,
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexer_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub categories: Option<Vec<String>>,
    pub rate_limit: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_settings: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_post_age_minutes: Option<i32>,
    pub runtime: bool,
    pub inserted_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl IndexerConfigView {
    /// List shape (`IndexerController.index/2`): no api key or settings.
    pub fn list(record: &IndexerConfigRecord) -> Self {
        Self {
            id: record.id.clone(),
            name: record.name.clone(),
            kind: record.kind.clone(),
            enabled: record.enabled,
            priority: record.priority,
            base_url: record.base_url.clone(),
            api_key: None,
            indexer_ids: None,
            categories: None,
            rate_limit: record.rate_limit,
            connection_settings: None,
            env_name: None,
            min_post_age_minutes: None,
            runtime: record.runtime,
            inserted_at: record.inserted_at,
            updated_at: record.updated_at,
        }
    }

    /// Full shape (`IndexerController.indexer_with_health/3`): api key masked.
    pub fn detailed(record: &IndexerConfigRecord) -> Self {
        Self {
            id: record.id.clone(),
            name: record.name.clone(),
            kind: record.kind.clone(),
            enabled: record.enabled,
            priority: record.priority,
            base_url: record.base_url.clone(),
            api_key: record
                .api_key
                .as_ref()
                .filter(|k| !k.is_empty())
                .map(|_| "***".to_owned()),
            indexer_ids: Some(record.indexer_ids.clone()),
            categories: Some(record.categories.clone()),
            rate_limit: record.rate_limit,
            connection_settings: Some(record.connection_settings.clone()),
            env_name: record.env_name.clone(),
            min_post_age_minutes: record.min_post_age_minutes,
            runtime: record.runtime,
            inserted_at: record.inserted_at,
            updated_at: record.updated_at,
        }
    }
}

/// Create/update body for an indexer configuration.
/// Deserializes `null` as `Some(None)` and an omitted field as `None`.
#[expect(
    clippy::option_option,
    reason = "tri-state field: omitted, null, value"
)]
fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[schema(as = IndexerConfigInput)]
pub struct IndexerConfigInput {
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub enabled: Option<bool>,
    pub priority: Option<i32>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub indexer_ids: Option<Vec<String>>,
    pub categories: Option<Vec<String>>,
    /// Omitted keeps the stored limit; `null` clears it.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    #[schema(value_type = Option<i32>)]
    pub rate_limit: Option<Option<i32>>,
    pub connection_settings: Option<Value>,
    pub env_name: Option<String>,
    /// Omitted keeps the stored age; `null` clears it.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    #[schema(value_type = Option<i32>)]
    pub min_post_age_minutes: Option<Option<i32>>,
}

/// Accepted mutation fields in the Elixir `IndexerConfig.changeset/2`.
#[derive(Debug, Clone, Default)]
pub struct IndexerConfigChanges {
    pub name: Option<String>,
    pub kind: Option<String>,
    pub enabled: Option<bool>,
    pub priority: Option<i32>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub indexer_ids: Option<Vec<String>>,
    pub categories: Option<Vec<String>>,
    pub rate_limit: Option<i32>,
    pub connection_settings: Option<Value>,
    pub env_name: Option<String>,
    pub min_post_age_minutes: Option<i32>,
}

impl From<IndexerConfigInput> for IndexerConfigChanges {
    fn from(input: IndexerConfigInput) -> Self {
        Self {
            name: input.name,
            kind: input.kind,
            enabled: input.enabled,
            priority: input.priority,
            base_url: input.base_url,
            api_key: input.api_key,
            indexer_ids: input.indexer_ids,
            categories: input.categories,
            rate_limit: input.rate_limit.flatten(),
            connection_settings: input.connection_settings,
            env_name: input.env_name,
            min_post_age_minutes: input.min_post_age_minutes.flatten(),
        }
    }
}

/// Normalize an indexer base URL (`IndexerConfig.normalize_url/1`).
pub fn normalize_url(url: &str) -> String {
    let trimmed = url.trim();
    let with_scheme = {
        let parsed = url::Url::parse(trimmed);
        let has_scheme = parsed.is_ok()
            && match parsed {
                Ok(u) => u.scheme() == "http" || u.scheme() == "https" || u.host_str().is_some(),
                Err(_) => false,
            };
        if has_scheme {
            trimmed.to_owned()
        } else {
            format!("http://{trimmed}")
        }
    };
    with_scheme.trim_end_matches('/').to_owned()
}

fn validate_base_url(url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|_| "must include a valid host".to_owned())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("must use http or https scheme".to_owned());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("must include a valid host".to_owned());
    }
    if let Some(port) = parsed.port()
        && !(1..=65535).contains(&port)
    {
        return Err("port must be between 1 and 65535".to_owned());
    }
    Ok(())
}

/// `NewznabEndpoint.normalize_api_path/1`.
pub fn normalize_newznab_api_path(path: Option<Value>) -> Result<String, String> {
    match path {
        None | Some(Value::Null) => Ok("/api".to_owned()),
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok("/api".to_owned());
            }
            if trimmed.contains("://") {
                return Err("must be a path, not a complete URL".to_owned());
            }
            if trimmed.contains('?') {
                return Err("must not include a query string".to_owned());
            }
            if trimmed.contains('#') {
                return Err("must not include a fragment".to_owned());
            }
            Ok(format!("/{}", trimmed.trim_start_matches('/')))
        }
        Some(_) => Err("must be a path".to_owned()),
    }
}

fn parse_json_value(raw: Option<&str>) -> Value {
    raw.and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| Value::Object(Map::new()))
}

fn as_object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn validate_changes(
    base: Option<&IndexerConfigChanges>,
    changes: &IndexerConfigChanges,
    creating: bool,
) -> Result<IndexerConfigChanges, IndexerError> {
    let old = base.cloned().unwrap_or_default();

    let name = pick_option(&changes.name, &old.name);
    let kind = pick_option(&changes.kind, &old.kind);
    let enabled = changes.enabled.or(old.enabled).unwrap_or(true);
    let priority = changes.priority.or(old.priority).unwrap_or(1);
    let base_url = pick_option(&changes.base_url, &old.base_url);
    let api_key = pick_option(&changes.api_key, &old.api_key);
    let indexer_ids = changes.indexer_ids.clone().or(old.indexer_ids);
    let categories = changes.categories.clone().or(old.categories);
    let rate_limit = changes.rate_limit.or(old.rate_limit);
    let settings = changes
        .connection_settings
        .clone()
        .or(old.connection_settings)
        .unwrap_or_else(|| Value::Object(Map::new()));
    let env_name = pick_option(&changes.env_name, &old.env_name);
    let min_post_age_minutes = changes.min_post_age_minutes.or(old.min_post_age_minutes);

    let name = name
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| IndexerError::InvalidConfig("name can't be blank".to_owned()))?;
    let kind = kind
        .map(|k| k.trim().to_owned())
        .filter(|k| INDEXER_TYPES.contains(&k.as_str()))
        .ok_or_else(|| {
            IndexerError::InvalidConfig(format!(
                "type must be one of: {}",
                INDEXER_TYPES.join(", ")
            ))
        })?;
    if env_name.as_deref().is_none_or(|n| n.trim().is_empty())
        && base_url.as_deref().is_none_or(|b| b.trim().is_empty())
    {
        return Err(IndexerError::InvalidConfig(
            "base_url is required unless env_name is set".to_owned(),
        ));
    }
    if priority <= 0 {
        return Err(IndexerError::InvalidConfig(
            "priority must be greater than 0".to_owned(),
        ));
    }
    if let Some(rate) = rate_limit
        && rate <= 0
    {
        return Err(IndexerError::InvalidConfig(
            "rate_limit must be greater than 0".to_owned(),
        ));
    }
    if let Some(minutes) = min_post_age_minutes
        && minutes < 0
    {
        return Err(IndexerError::InvalidConfig(
            "min_post_age_minutes must be greater than or equal to 0".to_owned(),
        ));
    }
    if !settings.is_object() {
        return Err(IndexerError::InvalidConfig(
            "connection_settings must be a map".to_owned(),
        ));
    }
    let settings = if kind == "newznab" {
        let mut map = as_object(&settings);
        let api_path = normalize_newznab_api_path(map.get("api_path").cloned())
            .map_err(IndexerError::InvalidConfig)?;
        map.insert("api_path".to_owned(), Value::String(api_path));
        Value::Object(map)
    } else {
        settings
    };
    let base_url = base_url
        .filter(|b| !b.trim().is_empty())
        .map(|b| normalize_url(&b));
    if let Some(url) = base_url.as_deref() {
        validate_base_url(url).map_err(IndexerError::InvalidConfig)?;
    }

    let _ = creating;
    Ok(IndexerConfigChanges {
        name: Some(name),
        kind: Some(kind),
        enabled: Some(enabled),
        priority: Some(priority),
        base_url,
        api_key,
        indexer_ids: Some(indexer_ids.unwrap_or_default()),
        categories: Some(categories.unwrap_or_default()),
        rate_limit,
        connection_settings: Some(settings),
        env_name,
        min_post_age_minutes,
    })
}

/// The raw fields of one YAML/env indexer before the config-schema cast
/// (`Mydia.Config.Schema.indexer_changeset/2`).
struct RawIndexer {
    name: Option<String>,
    kind: Option<String>,
    enabled: Option<bool>,
    priority: Option<i64>,
    base_url: Option<String>,
    api_key: Option<String>,
    indexer_ids: Option<Vec<String>>,
    categories: Option<Vec<String>>,
    rate_limit: Option<i64>,
    timeout: Option<i64>,
    connection_settings: Value,
}

/// One schema field and the changeset message it failed with.
type IndexerFieldError = (&'static str, String);

fn cast_indexer_type(raw_kind: Option<String>, errors: &mut Vec<IndexerFieldError>) -> String {
    if let Some(raw_kind) = raw_kind
        .map(|k| k.trim().to_ascii_lowercase())
        .filter(|k| !k.is_empty())
    {
        let kind = if raw_kind == "nzbhydra2" {
            "newznab".to_owned()
        } else {
            raw_kind
        };
        if INDEXER_TYPES.contains(&kind.as_str()) {
            kind
        } else {
            errors.push((
                "type",
                format!("must be one of: {}", INDEXER_TYPES.join(", ")),
            ));
            String::new()
        }
    } else {
        errors.push(("type", "can't be blank".to_owned()));
        String::new()
    }
}

fn cast_connection_settings(
    settings: Value,
    kind: &str,
    errors: &mut Vec<IndexerFieldError>,
) -> Option<Value> {
    if !settings.is_object() {
        errors.push(("connection_settings", "must be a map".to_owned()));
        return None;
    }
    if kind != "newznab" {
        return Some(settings);
    }
    let mut map = as_object(&settings);
    match normalize_newznab_api_path(map.get("api_path").cloned()) {
        Ok(api_path) => {
            map.insert("api_path".to_owned(), Value::String(api_path));
            Some(Value::Object(map))
        }
        Err(message) => {
            errors.push(("connection_settings", message));
            None
        }
    }
}

/// Casts and validates one indexer entry like
/// `Mydia.Config.Schema.indexer_changeset/2`. Collects every field error.
fn cast_runtime_indexer(raw: RawIndexer) -> Result<IndexerConfigRecord, Vec<IndexerFieldError>> {
    let mut errors: Vec<IndexerFieldError> = Vec::new();

    let name = if let Some(name) = raw
        .name
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
    {
        name
    } else {
        errors.push(("name", "can't be blank".to_owned()));
        String::new()
    };
    let kind = cast_indexer_type(raw.kind, &mut errors);
    // Kept as declared, as Elixir lists it; the adapters normalize it.
    let base_url = if let Some(url) = raw.base_url.filter(|b| !b.trim().is_empty()) {
        match validate_base_url(&normalize_url(&url)) {
            Ok(()) => Some(url),
            Err(message) => {
                errors.push(("base_url", message));
                None
            }
        }
    } else {
        errors.push(("base_url", "can't be blank".to_owned()));
        None
    };
    let priority = raw.priority.unwrap_or(1);
    if priority <= 0 {
        errors.push(("priority", "must be greater than 0".to_owned()));
    }
    let rate_limit = match raw.rate_limit {
        None => None,
        Some(value) => match i32::try_from(value) {
            Ok(rate) if rate > 0 => Some(rate),
            Ok(_) => {
                errors.push(("rate_limit", "must be greater than 0".to_owned()));
                None
            }
            Err(_) => {
                errors.push(("rate_limit", "is invalid".to_owned()));
                None
            }
        },
    };
    let timeout = raw.timeout.unwrap_or(30_000);
    if timeout <= 0 {
        errors.push(("timeout", "must be greater than 0".to_owned()));
    }
    let settings = cast_connection_settings(raw.connection_settings, &kind, &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(IndexerConfigRecord {
        id: format!("runtime::indexer::{name}"),
        runtime: true,
        name,
        kind,
        enabled: raw.enabled.unwrap_or(true),
        priority: i32::try_from(priority).unwrap_or(i32::MAX),
        base_url,
        api_key: raw.api_key.filter(|v| !v.trim().is_empty()),
        indexer_ids: raw.indexer_ids.unwrap_or_default(),
        categories: raw.categories.unwrap_or_default(),
        rate_limit,
        connection_settings: settings.unwrap_or_else(|| Value::Object(Map::new())),
        env_name: None,
        min_post_age_minutes: None,
        timeout_ms: Some(timeout),
        inserted_at: None,
        updated_at: None,
    })
}

fn yaml_map_value<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn yaml_string(map: &Map<String, Value>, key: &str) -> Option<String> {
    match yaml_map_value(map, key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn yaml_bool_value(map: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match yaml_map_value(map, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(Value::String(s)) => match s.trim() {
            "true" | "1" => Ok(Some(true)),
            "false" | "0" => Ok(Some(false)),
            _ => Err("is invalid".to_owned()),
        },
        Some(_) => Err("is invalid".to_owned()),
    }
}

fn yaml_int_value(map: &Map<String, Value>, key: &str) -> Result<Option<i64>, String> {
    match yaml_map_value(map, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_i64().map(Some).ok_or_else(|| "is invalid".to_owned()),
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| "is invalid".to_owned()),
        Some(_) => Err("is invalid".to_owned()),
    }
}

fn yaml_string_list(map: &Map<String, Value>, key: &str) -> Result<Vec<String>, String> {
    match yaml_map_value(map, key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "must be a list of strings".to_owned())
            })
            .collect(),
        Some(_) => Err("must be a list of strings".to_owned()),
    }
}

fn take_yaml_field<T>(
    errors: &mut Vec<IndexerFieldError>,
    field: &'static str,
    parsed: Result<T, String>,
) -> Option<T> {
    match parsed {
        Ok(value) => Some(value),
        Err(message) => {
            errors.push((field, message));
            None
        }
    }
}

fn push_entry_errors(
    errors: &mut Vec<String>,
    entry_key: &str,
    source: &str,
    field_errors: Vec<IndexerFieldError>,
) {
    for (field, message) in field_errors {
        errors.push(format!("`{entry_key}.{field}` in {source}: {message}"));
    }
}

/// `indexers:` YAML entries, run through the same schema cast.
fn yaml_indexers(
    config: &mydia_config::Config,
    errors: &mut Vec<String>,
) -> Vec<IndexerConfigRecord> {
    let Some(Value::Array(items)) = config.yaml_raw("indexers") else {
        return Vec::new();
    };
    let source = format!("YAML file {}", config.config_file().display());
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let entry_key = format!("indexers[{index}]");
        let Value::Object(map) = item else {
            errors.push(format!("`{entry_key}` in {source}: must be a map"));
            continue;
        };
        let mut field_errors = Vec::new();
        let connection_settings = match yaml_map_value(map, "connection_settings") {
            None | Some(Value::Null) => Some(Value::Object(Map::new())),
            Some(Value::Object(obj)) => {
                let mut lowered = Map::new();
                for (k, v) in obj {
                    lowered.insert(k.to_ascii_lowercase(), v.clone());
                }
                Some(Value::Object(lowered))
            }
            Some(_) => {
                field_errors.push(("connection_settings", "must be a map".to_owned()));
                None
            }
        };
        let mapped = |result: Option<Vec<String>>| Some(result.unwrap_or_default());
        let raw = RawIndexer {
            name: yaml_string(map, "name"),
            kind: yaml_string(map, "type"),
            enabled: take_yaml_field(
                &mut field_errors,
                "enabled",
                yaml_bool_value(map, "enabled"),
            )
            .flatten(),
            priority: take_yaml_field(
                &mut field_errors,
                "priority",
                yaml_int_value(map, "priority"),
            )
            .flatten(),
            base_url: yaml_string(map, "base_url"),
            api_key: yaml_string(map, "api_key"),
            indexer_ids: mapped(take_yaml_field(
                &mut field_errors,
                "indexer_ids",
                yaml_string_list(map, "indexer_ids"),
            )),
            categories: mapped(take_yaml_field(
                &mut field_errors,
                "categories",
                yaml_string_list(map, "categories"),
            )),
            rate_limit: take_yaml_field(
                &mut field_errors,
                "rate_limit",
                yaml_int_value(map, "rate_limit"),
            )
            .flatten(),
            timeout: take_yaml_field(&mut field_errors, "timeout", yaml_int_value(map, "timeout"))
                .flatten(),
            connection_settings: connection_settings.unwrap_or_else(|| Value::Object(Map::new())),
        };
        match cast_runtime_indexer(raw) {
            Ok(record) if field_errors.is_empty() => out.push(record),
            Ok(_) => push_entry_errors(errors, &entry_key, &source, field_errors),
            Err(cast_errors) => {
                field_errors.extend(cast_errors);
                push_entry_errors(errors, &entry_key, &source, field_errors);
            }
        }
    }
    out
}

fn env_indexer_key(index: &str, field: &str) -> String {
    match field {
        "connection_settings" => format!("INDEXER_{index}_API_PATH"),
        other => format!("INDEXER_{index}_{}", other.to_ascii_uppercase()),
    }
}

/// `INDEXER_<N>_*` declarations, run through the same schema cast.
fn env_indexers(
    config: &mydia_config::Config,
    errors: &mut Vec<String>,
) -> Vec<IndexerConfigRecord> {
    let env = config.env_with_prefix("INDEXER_");
    let mut indices = BTreeSet::<String>::new();
    for key in env.keys() {
        if let Some(rest) = key.strip_prefix("INDEXER_")
            && let Some(index) = rest.strip_suffix("_NAME")
        {
            indices.insert(index.to_owned());
        }
    }
    let source = "the environment";
    let mut out = Vec::new();
    for index in indices {
        let field = |suffix: &str| {
            env.get(&format!("INDEXER_{index}_{suffix}"))
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let split = |raw: Option<String>| {
            raw.map(|v| {
                v.split(',')
                    .map(|p| p.trim().to_owned())
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
        };
        let mut settings = Map::new();
        if let Some(api_path) = field("API_PATH") {
            settings.insert("api_path".to_owned(), Value::String(api_path));
        }
        let parsed = cast_runtime_indexer(RawIndexer {
            name: field("NAME"),
            kind: field("TYPE"),
            enabled: field("ENABLED").and_then(|v| match v.as_str() {
                "true" | "1" => Some(true),
                "false" | "0" => Some(false),
                _ => None,
            }),
            priority: field("PRIORITY").and_then(|v| v.parse().ok()),
            base_url: field("BASE_URL"),
            api_key: field("API_KEY"),
            indexer_ids: Some(split(field("INDEXER_IDS"))),
            categories: Some(split(field("CATEGORIES"))),
            rate_limit: field("RATE_LIMIT").and_then(|v| v.parse().ok()),
            timeout: field("TIMEOUT").and_then(|v| v.parse().ok()),
            connection_settings: Value::Object(settings),
        });
        match parsed {
            Ok(record) => out.push(record),
            Err(field_errors) => {
                for (field, message) in field_errors {
                    errors.push(format!(
                        "`{}` in {source}: {message}",
                        env_indexer_key(&index, field)
                    ));
                }
            }
        }
    }
    out
}

fn declared_indexer_error(errors: Vec<String>) -> mydia_config::ConfigError {
    mydia_config::ConfigError::Section {
        section: "indexers".to_owned(),
        message: errors.join("; "),
    }
}

fn declared_indexers(
    config: &mydia_config::Config,
) -> Result<Vec<IndexerConfigRecord>, mydia_config::ConfigError> {
    let mut errors = Vec::new();
    let mut out = yaml_indexers(config, &mut errors);
    out.extend(env_indexers(config, &mut errors));
    if errors.is_empty() {
        Ok(out)
    } else {
        Err(declared_indexer_error(errors))
    }
}

/// Validates the YAML `indexers:` list and `INDEXER_<N>_*` declarations like
/// `Mydia.Config.Schema.indexer_changeset/2`, refusing config load on the
/// changeset errors.
pub fn validate_declared_indexers(
    config: &mydia_config::Config,
) -> Result<(), mydia_config::ConfigError> {
    declared_indexers(config).map(|_| ())
}

/// The configuration validators this slice contributes to boot and config
/// reload.
pub fn config_validators() -> Vec<mydia_config::ConfigValidator> {
    vec![validate_declared_indexers]
}

/// Parse `indexers:` YAML entries and `INDEXER_<N>_*` environment declarations
/// (`Config.Loader.load_indexers_env/0`), YAML first as Elixir's list merge
/// appends env entries after YAML. Invalid entries are errors; config load
/// already validated them.
pub fn runtime_indexers(
    config: &ConfigHandle,
) -> Result<Vec<IndexerConfigRecord>, mydia_config::ConfigError> {
    declared_indexers(&config.current())
}

/// Parse `TRACKER_RULE_<N>_*` environment declarations
/// (`Config.Env.TrackerRulesEnv`).
pub fn runtime_tracker_rules(config: &ConfigHandle) -> Vec<TrackerRuleRecord> {
    let env = config.current().env_with_prefix("TRACKER_RULE_");
    const FIELDS: &[(&str, &str)] = &[
        ("TRACKER", "tracker"),
        ("SEED_RATIO", "seed_ratio"),
        ("SEED_TIME", "seed_time"),
        ("PRIVATE", "private"),
        ("GRAB_LIMIT", "grab_limit"),
        ("QUERY_LIMIT", "query_limit"),
    ];
    let mut by_index: BTreeMap<String, BTreeMap<&'static str, String>> = BTreeMap::new();
    for (key, value) in &env {
        let Some(rest) = key.strip_prefix("TRACKER_RULE_") else {
            continue;
        };
        for (suffix, field) in FIELDS {
            if let Some(index) = rest.strip_suffix(&format!("_{suffix}"))
                && !index.is_empty()
            {
                by_index
                    .entry(index.to_owned())
                    .or_default()
                    .insert(*field, value.clone());
            }
        }
    }
    by_index
        .into_values()
        .filter_map(|fields| {
            let tracker = fields.get("tracker")?.trim().to_owned();
            if tracker.is_empty() {
                return None;
            }
            Some(TrackerRuleRecord {
                id: format!("runtime::tracker_rule::{}", tracker_key(&tracker)),
                runtime: true,
                tracker: tracker.clone(),
                tracker_key: tracker_key(&tracker),
                seed_ratio: fields.get("seed_ratio").and_then(|v| v.parse().ok()),
                seed_time: fields.get("seed_time").and_then(|v| v.parse().ok()),
                private: fields
                    .get("private")
                    .map(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "1")),
                grab_limit: fields.get("grab_limit").and_then(|v| v.parse().ok()),
                query_limit: fields.get("query_limit").and_then(|v| v.parse().ok()),
                inserted_at: None,
                updated_at: None,
            })
        })
        .collect()
}

#[derive(Clone)]
pub struct ConfigStore {
    db: Db,
    config: ConfigHandle,
}

impl ConfigStore {
    pub fn new(db: Db, config: ConfigHandle) -> Self {
        Self { db, config }
    }

    // ---- Indexer configs ----

    /// `Settings.list_indexer_configs/1`: the stored rows in order, then the
    /// declared ones no row names, in declaration order.
    pub async fn list_indexers(&self) -> Result<Vec<IndexerConfigRecord>, IndexerError> {
        let db_rows = indexer_configs::Entity::find()
            .order_by_desc(indexer_configs::Column::Enabled)
            .order_by_asc(indexer_configs::Column::Priority)
            .order_by_asc(indexer_configs::Column::Name)
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(IndexerConfigRecord::from_model)
            .collect::<Vec<_>>();
        let names: Vec<String> = db_rows.iter().map(|r| r.name.clone()).collect();
        let mut merged: Vec<IndexerConfigRecord> = db_rows;
        let declared = runtime_indexers(&self.config)
            .map_err(|error| IndexerError::InvalidConfig(error.to_string()))?;
        for runtime in declared {
            if !names.contains(&runtime.name) {
                merged.push(runtime);
            }
        }
        Ok(merged)
    }

    pub async fn get_indexer(&self, id: &str) -> Result<IndexerConfigRecord, IndexerError> {
        if let Some(name) = id.strip_prefix("runtime::indexer::") {
            return runtime_indexers(&self.config)
                .map_err(|error| IndexerError::InvalidConfig(error.to_string()))?
                .into_iter()
                .find(|r| r.name == name)
                .ok_or_else(|| IndexerError::NotFound("Indexer not found".to_owned()));
        }
        let uuid = Uuid::parse_str(id)
            .map_err(|_| IndexerError::NotFound("Indexer not found".to_owned()))?;
        let row = indexer_configs::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| IndexerError::NotFound("Indexer not found".to_owned()))?;
        Ok(IndexerConfigRecord::from_model(row))
    }

    /// Validates an indexer input without storing it, for the admin modal's
    /// unsaved-connection test.
    pub fn build_indexer(
        &self,
        input: &IndexerConfigInput,
    ) -> Result<IndexerConfigRecord, IndexerError> {
        let changes = validate_changes(None, &input.clone().into(), true)?;
        let connection_settings = changes
            .connection_settings
            .clone()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let timeout_ms = connection_settings.get("timeout").and_then(Value::as_i64);
        Ok(IndexerConfigRecord {
            id: "unsaved".to_owned(),
            runtime: false,
            name: changes.name.unwrap_or_default(),
            kind: changes.kind.unwrap_or_default(),
            enabled: changes.enabled.unwrap_or(true),
            priority: changes.priority.unwrap_or(1),
            base_url: changes.base_url,
            api_key: changes.api_key,
            indexer_ids: changes.indexer_ids.unwrap_or_default(),
            categories: changes.categories.unwrap_or_default(),
            rate_limit: changes.rate_limit,
            connection_settings,
            env_name: changes.env_name,
            min_post_age_minutes: changes.min_post_age_minutes,
            timeout_ms,
            inserted_at: None,
            updated_at: None,
        })
    }

    pub async fn create_indexer(
        &self,
        input: IndexerConfigInput,
    ) -> Result<IndexerConfigRecord, IndexerError> {
        let changes = validate_changes(None, &input.into(), true)?;
        let name = changes.name.clone().unwrap_or_default();
        if self.indexer_name_taken(&name, None).await? {
            return Err(IndexerError::Conflict(
                "name has already been taken".to_owned(),
            ));
        }
        let id = Uuid::new_v4();
        let now = Self::clock_now();
        let active = indexer_configs::ActiveModel {
            id: Set(DbUuid(id)),
            name: Set(name),
            r#type: Set(changes.kind.clone().unwrap_or_default()),
            enabled: Set(changes.enabled),
            priority: Set(changes.priority),
            base_url: Set(changes.base_url.clone()),
            api_key: Set(changes.api_key.clone()),
            rate_limit: Set(changes.rate_limit),
            connection_settings: Set(Some(
                changes
                    .connection_settings
                    .clone()
                    .unwrap_or_else(|| Value::Object(Map::new()))
                    .to_string(),
            )),
            updated_by_id: Set(None),
            inserted_at: Set(UtcSeconds::new(now)),
            updated_at: Set(UtcSeconds::new(now)),
            env_name: Set(changes.env_name.clone()),
            indexer_ids: Set(Some(mydia_db::types::TextArray::new(
                changes.indexer_ids.clone().unwrap_or_default(),
            ))),
            categories: Set(Some(mydia_db::types::TextArray::new(
                changes.categories.clone().unwrap_or_default(),
            ))),
            min_post_age_minutes: Set(changes.min_post_age_minutes),
        };
        let model = active
            .insert(self.db.conn())
            .await
            .map_err(map_unique_name)?;
        Ok(IndexerConfigRecord::from_model(model))
    }

    pub async fn update_indexer(
        &self,
        id: &str,
        input: IndexerConfigInput,
    ) -> Result<IndexerConfigRecord, IndexerError> {
        if id.starts_with("runtime::") {
            return Err(IndexerError::Conflict(
                "Runtime indexer is read-only".to_owned(),
            ));
        }
        let uuid = Uuid::parse_str(id)
            .map_err(|_| IndexerError::NotFound("Indexer not found".to_owned()))?;
        let existing = indexer_configs::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| IndexerError::NotFound("Indexer not found".to_owned()))?;
        let base = IndexerConfigChanges {
            name: Some(existing.name.clone()),
            kind: Some(existing.r#type.clone()),
            enabled: existing.enabled,
            priority: existing.priority,
            base_url: existing.base_url.clone(),
            api_key: existing.api_key.clone(),
            indexer_ids: existing.indexer_ids.as_ref().map(|a| a.items().to_vec()),
            categories: existing.categories.as_ref().map(|a| a.items().to_vec()),
            rate_limit: match input.rate_limit {
                Some(None) => None,
                _ => existing.rate_limit,
            },
            connection_settings: Some(parse_json_value(existing.connection_settings.as_deref())),
            env_name: existing.env_name.clone(),
            min_post_age_minutes: match input.min_post_age_minutes {
                Some(None) => None,
                _ => existing.min_post_age_minutes,
            },
        };
        let changes = validate_changes(Some(&base), &input.into(), false)?;
        let name = changes.name.clone().unwrap_or_default();
        if self.indexer_name_taken(&name, Some(uuid)).await? {
            return Err(IndexerError::Conflict(
                "name has already been taken".to_owned(),
            ));
        }
        let now = Self::clock_now();
        let mut active: indexer_configs::ActiveModel = existing.into();
        active.name = Set(name);
        active.r#type = Set(changes.kind.unwrap_or_default());
        active.enabled = Set(changes.enabled);
        active.priority = Set(changes.priority);
        active.base_url = Set(changes.base_url);
        active.api_key = Set(changes.api_key);
        active.rate_limit = Set(changes.rate_limit);
        active.connection_settings = Set(Some(
            changes
                .connection_settings
                .unwrap_or_else(|| Value::Object(Map::new()))
                .to_string(),
        ));
        active.env_name = Set(changes.env_name);
        active.indexer_ids = Set(Some(mydia_db::types::TextArray::new(
            changes.indexer_ids.unwrap_or_default(),
        )));
        active.categories = Set(Some(mydia_db::types::TextArray::new(
            changes.categories.unwrap_or_default(),
        )));
        active.min_post_age_minutes = Set(changes.min_post_age_minutes);
        active.updated_at = Set(UtcSeconds::new(now));
        let model = active
            .update(self.db.conn())
            .await
            .map_err(map_unique_name)?;
        Ok(IndexerConfigRecord::from_model(model))
    }

    pub async fn delete_indexer(&self, id: &str) -> Result<(), IndexerError> {
        if id.starts_with("runtime::") {
            return Err(IndexerError::Conflict(
                "Runtime indexer is read-only".to_owned(),
            ));
        }
        let uuid = Uuid::parse_str(id)
            .map_err(|_| IndexerError::NotFound("Indexer not found".to_owned()))?;
        let result = indexer_configs::Entity::delete_by_id(DbUuid(uuid))
            .exec(self.db.conn())
            .await?;
        if result.rows_affected == 0 {
            return Err(IndexerError::NotFound("Indexer not found".to_owned()));
        }
        Ok(())
    }

    async fn indexer_name_taken(
        &self,
        name: &str,
        exclude: Option<Uuid>,
    ) -> Result<bool, IndexerError> {
        let existing = indexer_configs::Entity::find()
            .filter(indexer_configs::Column::Name.eq(name))
            .one(self.db.conn())
            .await?;
        Ok(existing.is_some_and(|row| Some(row.id.0) != exclude))
    }

    // ---- Tracker rules ----

    pub async fn list_tracker_rules(&self) -> Result<Vec<TrackerRuleRecord>, IndexerError> {
        let runtime = runtime_tracker_rules(&self.config);
        let runtime_by_key: HashMap<String, TrackerRuleRecord> = runtime
            .iter()
            .cloned()
            .map(|r| (r.tracker_key.clone(), r))
            .collect();
        let rows = tracker_rule_configs::Entity::find()
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(TrackerRuleRecord::from_model)
            .collect::<Vec<_>>();
        let mut merged: HashMap<String, TrackerRuleRecord> = HashMap::new();
        for mut row in rows {
            if let Some(rt) = runtime_by_key.get(&row.tracker_key) {
                row.inherit(rt);
            }
            row.runtime = false;
            merged.insert(row.tracker_key.clone(), row);
        }
        for (key, rt) in runtime_by_key {
            merged.entry(key).or_insert(rt);
        }
        let mut out: Vec<_> = merged.into_values().collect();
        out.sort_by(|a, b| a.tracker_key.cmp(&b.tracker_key));
        Ok(out)
    }

    pub async fn get_tracker_rule(&self, id: &str) -> Result<TrackerRuleRecord, IndexerError> {
        if id.starts_with("runtime::") {
            return runtime_tracker_rules(&self.config)
                .into_iter()
                .find(|r| r.id == id)
                .ok_or_else(|| IndexerError::NotFound("Tracker rule not found".to_owned()));
        }
        let uuid = Uuid::parse_str(id)
            .map_err(|_| IndexerError::NotFound("Tracker rule not found".to_owned()))?;
        let row = tracker_rule_configs::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| IndexerError::NotFound("Tracker rule not found".to_owned()))?;
        Ok(TrackerRuleRecord::from_model(row))
    }

    pub async fn create_tracker_rule(
        &self,
        input: TrackerRuleInput,
    ) -> Result<TrackerRuleRecord, IndexerError> {
        let changes = validate_tracker_rule(None, &input.into())?;
        let key = changes.tracker_key.clone();
        let existing = tracker_rule_configs::Entity::find()
            .filter(tracker_rule_configs::Column::TrackerKey.eq(&key))
            .one(self.db.conn())
            .await?;
        if existing.is_some() {
            return Err(IndexerError::Conflict("already has a rule".to_owned()));
        }
        let now = Self::clock_now();
        let id = Uuid::new_v4();
        let active = tracker_rule_configs::ActiveModel {
            id: Set(DbUuid(id)),
            tracker: Set(changes.tracker.clone()),
            tracker_key: Set(key),
            seed_ratio: Set(changes.seed_ratio.map(DbFloat)),
            seed_time: Set(changes.seed_time),
            private: Set(changes.private),
            updated_by_id: Set(None),
            inserted_at: Set(UtcSeconds::new(now)),
            updated_at: Set(UtcSeconds::new(now)),
            grab_limit: Set(changes.grab_limit),
            query_limit: Set(changes.query_limit),
        };
        let model = active
            .insert(self.db.conn())
            .await
            .map_err(map_unique_name)?;
        Ok(TrackerRuleRecord::from_model(model))
    }

    pub async fn update_tracker_rule(
        &self,
        id: &str,
        input: TrackerRuleInput,
    ) -> Result<TrackerRuleRecord, IndexerError> {
        if id.starts_with("runtime::") {
            return Err(IndexerError::Conflict(
                "Runtime tracker rule is read-only".to_owned(),
            ));
        }
        let uuid = Uuid::parse_str(id)
            .map_err(|_| IndexerError::NotFound("Tracker rule not found".to_owned()))?;
        let existing = tracker_rule_configs::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| IndexerError::NotFound("Tracker rule not found".to_owned()))?;
        let base = TrackerRuleRecord::from_model(existing.clone());
        let changes = validate_tracker_rule(Some(&base), &input.into())?;
        let other = tracker_rule_configs::Entity::find()
            .filter(tracker_rule_configs::Column::TrackerKey.eq(&changes.tracker_key))
            .one(self.db.conn())
            .await?;
        if other.is_some_and(|row| row.id.0 != uuid) {
            return Err(IndexerError::Conflict("already has a rule".to_owned()));
        }
        let now = Self::clock_now();
        let mut active: tracker_rule_configs::ActiveModel = existing.into();
        active.tracker = Set(changes.tracker);
        active.tracker_key = Set(changes.tracker_key);
        active.seed_ratio = Set(changes.seed_ratio.map(DbFloat));
        active.seed_time = Set(changes.seed_time);
        active.private = Set(changes.private);
        active.grab_limit = Set(changes.grab_limit);
        active.query_limit = Set(changes.query_limit);
        active.updated_at = Set(UtcSeconds::new(now));
        let model = active
            .update(self.db.conn())
            .await
            .map_err(map_unique_name)?;
        Ok(TrackerRuleRecord::from_model(model))
    }

    pub async fn delete_tracker_rule(&self, id: &str) -> Result<(), IndexerError> {
        if id.starts_with("runtime::") {
            return Err(IndexerError::Conflict(
                "Runtime tracker rule is read-only".to_owned(),
            ));
        }
        let uuid = Uuid::parse_str(id)
            .map_err(|_| IndexerError::NotFound("Tracker rule not found".to_owned()))?;
        let result = tracker_rule_configs::Entity::delete_by_id(DbUuid(uuid))
            .exec(self.db.conn())
            .await?;
        if result.rows_affected == 0 {
            return Err(IndexerError::NotFound("Tracker rule not found".to_owned()));
        }
        Ok(())
    }

    fn clock_now() -> DateTime<Utc> {
        Utc::now().trunc_subsecs(0)
    }
}

fn pick_option<T: Clone>(new: &Option<T>, old: &Option<T>) -> Option<T> {
    new.clone().or_else(|| old.clone())
}

fn map_unique_name(err: sea_orm::DbErr) -> IndexerError {
    let text = err.to_string();
    if text.to_lowercase().contains("unique") || text.to_lowercase().contains("duplicate") {
        IndexerError::Conflict("already has a rule".to_owned())
    } else {
        IndexerError::Internal(text)
    }
}

/// `TrackerRuleConfig.key/1`.
pub fn tracker_key(tracker: &str) -> String {
    tracker.trim().to_lowercase()
}

#[derive(Debug, Clone)]
pub struct TrackerRuleRecord {
    pub id: String,
    pub runtime: bool,
    pub tracker: String,
    pub tracker_key: String,
    pub seed_ratio: Option<f64>,
    pub seed_time: Option<i32>,
    pub private: Option<bool>,
    pub grab_limit: Option<i32>,
    pub query_limit: Option<i32>,
    pub inserted_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl TrackerRuleRecord {
    pub fn from_model(m: tracker_rule_configs::Model) -> Self {
        Self {
            id: m.id.0.to_string(),
            runtime: false,
            tracker: m.tracker,
            tracker_key: m.tracker_key,
            seed_ratio: m.seed_ratio.map(|f| f.0),
            seed_time: m.seed_time,
            private: m.private,
            grab_limit: m.grab_limit,
            query_limit: m.query_limit,
            inserted_at: Some(m.inserted_at.get()),
            updated_at: Some(m.updated_at.get()),
        }
    }

    fn inherit(&mut self, runtime: &TrackerRuleRecord) {
        if self.seed_ratio.is_none() {
            self.seed_ratio = runtime.seed_ratio;
        }
        if self.seed_time.is_none() {
            self.seed_time = runtime.seed_time;
        }
        if self.private.is_none() {
            self.private = runtime.private;
        }
        if self.grab_limit.is_none() {
            self.grab_limit = runtime.grab_limit;
        }
        if self.query_limit.is_none() {
            self.query_limit = runtime.query_limit;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[schema(as = TrackerRuleConfig)]
pub struct TrackerRuleView {
    pub id: String,
    pub tracker: String,
    pub seed_ratio: Option<f64>,
    pub seed_time: Option<i32>,
    pub private: Option<bool>,
    pub grab_limit: Option<i32>,
    pub query_limit: Option<i32>,
    pub runtime: bool,
    pub inserted_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl From<TrackerRuleRecord> for TrackerRuleView {
    fn from(r: TrackerRuleRecord) -> Self {
        Self {
            id: r.id,
            tracker: r.tracker,
            seed_ratio: r.seed_ratio,
            seed_time: r.seed_time,
            private: r.private,
            grab_limit: r.grab_limit,
            query_limit: r.query_limit,
            runtime: r.runtime,
            inserted_at: r.inserted_at,
            updated_at: r.updated_at,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[schema(as = TrackerRuleInput)]
pub struct TrackerRuleInput {
    pub tracker: Option<String>,
    pub seed_ratio: Option<f64>,
    pub seed_time: Option<i32>,
    pub private: Option<bool>,
    pub grab_limit: Option<i32>,
    pub query_limit: Option<i32>,
}

#[derive(Debug, Clone, Default)]
pub struct TrackerRuleChanges {
    pub tracker: String,
    pub tracker_key: String,
    pub seed_ratio: Option<f64>,
    pub seed_time: Option<i32>,
    pub private: Option<bool>,
    pub grab_limit: Option<i32>,
    pub query_limit: Option<i32>,
}

impl From<TrackerRuleInput> for TrackerRuleChanges {
    fn from(input: TrackerRuleInput) -> Self {
        Self {
            tracker: input.tracker.clone().unwrap_or_default(),
            tracker_key: tracker_key(input.tracker.as_deref().unwrap_or("")),
            seed_ratio: input.seed_ratio,
            seed_time: input.seed_time,
            private: input.private,
            grab_limit: input.grab_limit,
            query_limit: input.query_limit,
        }
    }
}

fn validate_tracker_rule(
    base: Option<&TrackerRuleRecord>,
    changes: &TrackerRuleChanges,
) -> Result<TrackerRuleChanges, IndexerError> {
    let tracker = if changes.tracker.trim().is_empty() {
        base.map(|b| b.tracker.clone()).unwrap_or_default()
    } else {
        changes.tracker.trim().to_owned()
    };
    if tracker.is_empty() {
        return Err(IndexerError::InvalidConfig(
            "tracker can't be blank".to_owned(),
        ));
    }
    if tracker.chars().count() > 200 {
        return Err(IndexerError::InvalidConfig(
            "tracker should be at most 200 character(s)".to_owned(),
        ));
    }
    let changes = TrackerRuleChanges {
        tracker: tracker.clone(),
        tracker_key: tracker_key(&tracker),
        seed_ratio: changes.seed_ratio.or(base.and_then(|b| b.seed_ratio)),
        seed_time: changes.seed_time.or(base.and_then(|b| b.seed_time)),
        private: changes.private.or(base.and_then(|b| b.private)),
        grab_limit: changes.grab_limit.or(base.and_then(|b| b.grab_limit)),
        query_limit: changes.query_limit.or(base.and_then(|b| b.query_limit)),
    };
    if changes.seed_ratio.is_some_and(|v| v < 0.0) {
        return Err(IndexerError::InvalidConfig(
            "seed_ratio must be greater than or equal to 0".to_owned(),
        ));
    }
    for (name, value) in [
        ("seed_time", changes.seed_time),
        ("grab_limit", changes.grab_limit),
        ("query_limit", changes.query_limit),
    ] {
        if value.is_some_and(|v| v < 0) {
            return Err(IndexerError::InvalidConfig(format!(
                "{name} must be greater than or equal to 0"
            )));
        }
    }
    Ok(changes)
}

/// Merge env rule fields onto a tracker rule (used by comparisons).
pub fn effective_rule(rules: &[TrackerRuleRecord], tracker: &str) -> Option<TrackerRuleRecord> {
    let wanted = tracker_key(tracker);
    rules.iter().find(|r| r.tracker_key == wanted).cloned()
}
