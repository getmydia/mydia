//! Cardigann definition management, GitHub sync and health checks
//! (`Mydia.Indexers.DefinitionSync`, `CardigannLibrary`,
//! `CardigannHealthCheck`).

use std::collections::BTreeMap;
use std::time::Instant;

use chrono::{DateTime, Duration, SubsecRound as _, Utc};
use mydia_config::ConfigHandle;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_net::{Client, RawRequest};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _,
    QueryOrder as _, QuerySelect as _, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::admin::{CardigannHealth, tracker_rollup};
use crate::cardigann;
use crate::cardigann::engine::{BuiltinEngine, CALL_TIMEOUT, CardigannEngines};
use crate::cardigann::prowlarr::{EngineKind, EngineRequest};
use crate::cardigann::support::EngineSupport;
use crate::entities::{cardigann_definitions, cardigann_search_sessions};
use crate::error::IndexerError;
use crate::health::RuntimeState;

/// Elixir's `:default_cardigann_rate_limit` searches per minute.
pub const DEFAULT_CARDIGANN_RATE_LIMIT: i32 = 3;

/// The sweep runs hourly, so a real search inside the last hour stands in for
/// this round's probe (`Sweep.@recent_success_seconds`).
const RECENT_SUCCESS_WINDOW_SECONDS: i64 = 3_600;

/// A success slower than this is degraded rather than healthy
/// (`Status.determine_health_status/3`).
const HEALTHY_RESPONSE_MS: u64 = 5_000;

/// Failures this many in a row before a probe reports unhealthy
/// (`Status.determine_health_status/3`).
const UNHEALTHY_CONSECUTIVE_FAILURES: i32 = 3;

pub const GITHUB_API_BASE: &str = "https://api.github.com";
pub const GITHUB_REPO: &str = "Prowlarr/Indexers";
pub const DEFINITIONS_PATH: &str = "definitions/v11";
pub const USER_AGENT: &str = "Mydia/1.0";

/// Stats returned by `DefinitionSync.sync_from_github/1`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerDefinitionSyncStats)]
pub struct SyncStats {
    pub fetched: i64,
    pub created: i64,
    pub updated: i64,
    pub failed: i64,
    pub skipped: i64,
}

/// API view of a Cardigann definition.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = IndexerCardigannDefinition)]
pub struct DefinitionView {
    pub id: String,
    pub indexer_id: String,
    pub name: String,
    pub description: Option<String>,
    pub language: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub encoding: Option<String>,
    pub links: Value,
    pub active_link: Option<String>,
    pub link_status: Value,
    pub capabilities: Value,
    pub schema_version: String,
    pub enabled: bool,
    pub in_library: bool,
    pub config: Value,
    pub health_status: String,
    pub last_health_check_at: Option<DateTime<Utc>>,
    pub last_successful_query_at: Option<DateTime<Utc>>,
    pub consecutive_failures: i32,
    pub flaresolverr_required: bool,
    pub flaresolverr_enabled: bool,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The engines whose results matched Prowlarr's on this tracker. Empty
    /// when neither was verified, which does not mean that it is broken.
    pub verified_engines: Vec<EngineKind>,
}

impl From<cardigann_definitions::Model> for DefinitionView {
    fn from(m: cardigann_definitions::Model) -> Self {
        let parse = |raw: &str| serde_json::from_str::<Value>(raw).unwrap_or(Value::Null);
        Self {
            verified_engines: EngineSupport::bundled()
                .verified_engines(&m.indexer_id)
                .to_vec(),
            id: m.id.0.to_string(),
            indexer_id: m.indexer_id,
            name: m.name,
            description: m.description,
            language: m.language,
            kind: m.r#type,
            encoding: m.encoding,
            links: parse(&m.links),
            active_link: m.active_link,
            link_status: m.link_status.as_deref().map_or(Value::Null, parse),
            capabilities: parse(&m.capabilities),
            schema_version: m.schema_version,
            enabled: m.enabled,
            in_library: m.in_library,
            config: m.config.as_deref().map_or(Value::Null, parse),
            health_status: m.health_status.unwrap_or_else(|| "unknown".to_owned()),
            last_health_check_at: m.last_health_check_at.map(UtcSeconds::get),
            last_successful_query_at: m.last_successful_query_at.map(UtcSeconds::get),
            consecutive_failures: m.consecutive_failures.unwrap_or(0),
            flaresolverr_required: m.flaresolverr_required.unwrap_or(false),
            flaresolverr_enabled: m.flaresolverr_enabled.unwrap_or(false),
            last_synced_at: m.last_synced_at.map(UtcSeconds::get),
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }
}

/// One setting a definition declares, as the configure dialog renders it.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = IndexerDefinitionSetting)]
pub struct DefinitionSetting {
    pub name: String,
    /// `text`, `password`, `checkbox`, `select`, `info` or another type the
    /// definition names.
    #[serde(rename = "type")]
    pub kind: String,
    pub label: Option<String>,
    /// The declared default, as text (`true`/`false` for a checkbox).
    pub default: Option<String>,
    pub options: Vec<DefinitionSettingOption>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = IndexerDefinitionSettingOption)]
pub struct DefinitionSettingOption {
    pub value: String,
    pub label: String,
}

/// Result of a Cardigann health check (`CardigannHealthCheck.test_result`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerCardigannTestResult)]
pub struct CardigannTestResult {
    pub success: bool,
    pub status: String,
    pub message: String,
    pub response_time_ms: Option<u64>,
    pub error: Option<String>,
    pub network_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limited: Option<bool>,
}

/// Definition filters (`list_cardigann_definitions/1`).
#[derive(Debug, Clone, Default)]
pub struct DefinitionFilter {
    pub kind: Option<String>,
    pub language: Option<String>,
    pub enabled: Option<bool>,
    pub in_library: Option<bool>,
    pub search: Option<String>,
}

/// `CardigannFeatureFlags.enabled?/0`: `ENABLE_CARDIGANN` (`true`/`false`),
/// else the application default, which is on (`config :mydia, :features,
/// cardigann_enabled: true`).
pub fn cardigann_enabled(config: &ConfigHandle) -> bool {
    config
        .current()
        .env_with_prefix("ENABLE_CARDIGANN")
        .get("ENABLE_CARDIGANN")
        .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0" | "no"))
}

pub fn configured_cardigann_engine(config: &ConfigHandle) -> String {
    config
        .current()
        .typed(&crate::settings::CARDIGANN_ENGINE)
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "builtin".to_owned())
}

#[derive(Clone)]
pub struct Definitions {
    db: Db,
    engines: Option<CardigannEngines>,
}

impl Definitions {
    pub fn new(db: Db) -> Self {
        Self { db, engines: None }
    }

    /// Health checks probe with the active one of `engines`, and without them
    /// with the built-in engine.
    #[must_use]
    pub fn with_engines(mut self, engines: CardigannEngines) -> Self {
        self.engines = Some(engines);
        self
    }

    pub async fn list(
        &self,
        filter: DefinitionFilter,
    ) -> Result<Vec<DefinitionView>, IndexerError> {
        let mut query =
            cardigann_definitions::Entity::find().order_by_asc(cardigann_definitions::Column::Name);
        if let Some(kind) = filter.kind {
            query = query.filter(cardigann_definitions::Column::Type.eq(kind));
        }
        if let Some(language) = filter.language {
            query = query.filter(cardigann_definitions::Column::Language.eq(language));
        }
        if let Some(enabled) = filter.enabled {
            query = query.filter(cardigann_definitions::Column::Enabled.eq(enabled));
        }
        if let Some(in_library) = filter.in_library {
            query = query.filter(cardigann_definitions::Column::InLibrary.eq(in_library));
        }
        let rows = query.all(self.db.conn()).await?;
        let needle = filter.search.map(|s| s.trim().to_lowercase());
        Ok(rows
            .into_iter()
            .map(DefinitionView::from)
            .filter(|definition| match needle.as_deref() {
                Some(needle) if !needle.is_empty() => {
                    definition.name.to_lowercase().contains(needle)
                        || definition
                            .description
                            .as_deref()
                            .is_some_and(|d| d.to_lowercase().contains(needle))
                }
                _ => true,
            })
            .collect())
    }

    pub async fn get(&self, id: &str) -> Result<DefinitionView, IndexerError> {
        let uuid = Uuid::parse_str(id)
            .map_err(|_| IndexerError::NotFound("Indexer definition not found".to_owned()))?;
        let row = cardigann_definitions::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| IndexerError::NotFound("Indexer definition not found".to_owned()))?;
        Ok(DefinitionView::from(row))
    }

    /// The settings the definition declares; none when its YAML does not parse
    /// (the `configure_library_indexer` event).
    pub async fn settings(&self, id: &str) -> Result<Vec<DefinitionSetting>, IndexerError> {
        let model = self.get_model(id).await?;
        let specs = cardigann::parse_definition(&model.definition)
            .map(|parsed| parsed.settings)
            .unwrap_or_default();
        Ok(specs
            .into_iter()
            .map(|spec| DefinitionSetting {
                name: spec.name,
                kind: spec.kind.unwrap_or_else(|| "text".to_owned()),
                label: spec.label,
                default: spec.default.map(|value| match value {
                    Value::String(text) => text,
                    other => other.to_string(),
                }),
                options: spec
                    .options
                    .into_iter()
                    .map(|(value, label)| DefinitionSettingOption { value, label })
                    .collect(),
            })
            .collect())
    }

    pub async fn get_model(&self, id: &str) -> Result<cardigann_definitions::Model, IndexerError> {
        let uuid = Uuid::parse_str(id)
            .map_err(|_| IndexerError::NotFound("Indexer definition not found".to_owned()))?;
        cardigann_definitions::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| IndexerError::NotFound("Indexer definition not found".to_owned()))
    }

    pub async fn get_by_indexer_id(
        &self,
        indexer_id: &str,
    ) -> Result<Option<cardigann_definitions::Model>, IndexerError> {
        Ok(cardigann_definitions::Entity::find()
            .filter(cardigann_definitions::Column::IndexerId.eq(indexer_id))
            .one(self.db.conn())
            .await?)
    }

    /// Stores one definition: `true` when there was none with its id. Whether
    /// it is enabled and how it is configured stay as they are.
    pub async fn store(
        &self,
        yaml: &str,
        filename: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, IndexerError> {
        let yaml = cardigann::without_bom(yaml);
        let attrs = parse_metadata(yaml, filename)?;
        let indexer_id = attrs.indexer_id.clone();
        let existing = self.get_by_indexer_id(&indexer_id).await?;
        match existing {
            None => {
                let active = cardigann_definitions::ActiveModel {
                    id: Set(DbUuid(Uuid::new_v4())),
                    indexer_id: Set(attrs.indexer_id),
                    name: Set(attrs.name),
                    description: Set(attrs.description),
                    language: Set(attrs.language),
                    r#type: Set(attrs.kind),
                    encoding: Set(attrs.encoding),
                    links: Set(attrs.links.to_string()),
                    capabilities: Set(attrs.capabilities.to_string()),
                    definition: Set(yaml.to_owned()),
                    schema_version: Set(attrs.schema_version),
                    enabled: Set(false),
                    config: Set(None),
                    last_synced_at: Set(Some(UtcSeconds::new(now))),
                    inserted_at: Set(UtcSeconds::new(now)),
                    updated_at: Set(UtcSeconds::new(now)),
                    health_status: Set(Some("unknown".to_owned())),
                    last_health_check_at: Set(None),
                    last_successful_query_at: Set(None),
                    consecutive_failures: Set(Some(0)),
                    flaresolverr_required: Set(Some(false)),
                    flaresolverr_enabled: Set(Some(false)),
                    active_link: Set(None),
                    link_status: Set(None),
                    in_library: Set(false),
                };
                active.insert(self.db.conn()).await?;
                Ok(true)
            }
            Some(existing) => {
                let mut active: cardigann_definitions::ActiveModel = existing.into();
                active.name = Set(attrs.name);
                active.description = Set(attrs.description);
                active.language = Set(attrs.language);
                active.r#type = Set(attrs.kind);
                active.encoding = Set(attrs.encoding);
                active.links = Set(attrs.links.to_string());
                active.capabilities = Set(attrs.capabilities.to_string());
                active.definition = Set(yaml.to_owned());
                active.schema_version = Set(attrs.schema_version);
                active.last_synced_at = Set(Some(UtcSeconds::new(now)));
                active.updated_at = Set(UtcSeconds::new(now));
                active.update(self.db.conn()).await?;
                Ok(false)
            }
        }
    }

    pub async fn enabled_definitions(
        &self,
    ) -> Result<Vec<cardigann_definitions::Model>, IndexerError> {
        Ok(cardigann_definitions::Entity::find()
            .filter(cardigann_definitions::Column::Enabled.eq(true))
            .order_by_asc(cardigann_definitions::Column::Name)
            .all(self.db.conn())
            .await?)
    }

    pub async fn count(&self) -> Result<Value, IndexerError> {
        let all = cardigann_definitions::Entity::find()
            .all(self.db.conn())
            .await?;
        let total = all.len() as i64;
        let enabled = all.iter().filter(|d| d.enabled).count() as i64;
        Ok(json!({
            "total": total,
            "enabled": enabled,
            "disabled": total - enabled,
        }))
    }

    /// The library trackers and the health of the enabled ones, which `engine` serves.
    pub async fn health(&self, engine: EngineKind) -> Result<CardigannHealth, IndexerError> {
        let rows: Vec<(bool, bool, Option<String>)> = cardigann_definitions::Entity::find()
            .select_only()
            .columns([
                cardigann_definitions::Column::InLibrary,
                cardigann_definitions::Column::Enabled,
                cardigann_definitions::Column::HealthStatus,
            ])
            .filter(
                Condition::any()
                    .add(cardigann_definitions::Column::InLibrary.eq(true))
                    .add(cardigann_definitions::Column::Enabled.eq(true)),
            )
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let library = || rows.iter().filter(|(in_library, ..)| *in_library);
        Ok(CardigannHealth {
            engine,
            enabled: library().filter(|(_, enabled, _)| *enabled).count() as u64,
            installed: library().count() as u64,
            trackers: rows
                .iter()
                .filter(|(_, enabled, _)| *enabled)
                .map(|(_, _, health)| tracker_rollup(health.as_deref()).to_owned())
                .collect(),
        })
    }

    pub async fn add(&self, id: &str, now: DateTime<Utc>) -> Result<DefinitionView, IndexerError> {
        self.set_membership(id, true, true, now).await
    }

    pub async fn remove(
        &self,
        id: &str,
        now: DateTime<Utc>,
    ) -> Result<DefinitionView, IndexerError> {
        let updated = self.set_membership(id, false, false, now).await?;
        self.invalidate_session(id).await?;
        Ok(updated)
    }

    pub async fn enable(
        &self,
        id: &str,
        now: DateTime<Utc>,
    ) -> Result<DefinitionView, IndexerError> {
        let model = self.get_model(id).await?;
        if !model.in_library {
            return Err(IndexerError::InvalidConfig(
                "add the indexer before enabling it".to_owned(),
            ));
        }
        let mut active: cardigann_definitions::ActiveModel = model.into();
        active.enabled = Set(true);
        active.updated_at = Set(UtcSeconds::new(now));
        Ok(DefinitionView::from(active.update(self.db.conn()).await?))
    }

    pub async fn disable(
        &self,
        id: &str,
        now: DateTime<Utc>,
    ) -> Result<DefinitionView, IndexerError> {
        let model = self.get_model(id).await?;
        let mut active: cardigann_definitions::ActiveModel = model.into();
        active.enabled = Set(false);
        active.updated_at = Set(UtcSeconds::new(now));
        Ok(DefinitionView::from(active.update(self.db.conn()).await?))
    }

    async fn set_membership(
        &self,
        id: &str,
        in_library: bool,
        enabled: bool,
        now: DateTime<Utc>,
    ) -> Result<DefinitionView, IndexerError> {
        let model = self.get_model(id).await?;
        let mut active: cardigann_definitions::ActiveModel = model.into();
        active.in_library = Set(in_library);
        active.enabled = Set(enabled);
        active.updated_at = Set(UtcSeconds::new(now));
        Ok(DefinitionView::from(active.update(self.db.conn()).await?))
    }

    pub async fn configure(
        &self,
        id: &str,
        config: Value,
        now: DateTime<Utc>,
    ) -> Result<DefinitionView, IndexerError> {
        if !config.is_object() {
            return Err(IndexerError::InvalidConfig(
                "config must be a map".to_owned(),
            ));
        }
        let model = self.get_model(id).await?;
        let changed = model.config.as_deref() != Some(config.to_string().as_str());
        let was_needs_login = model.health_status.as_deref() == Some("needs_login");
        let uuid = model.id.0;
        let mut active: cardigann_definitions::ActiveModel = model.into();
        active.config = Set(Some(config.to_string()));
        if changed && was_needs_login {
            active.health_status = Set(Some("unknown".to_owned()));
        }
        active.updated_at = Set(UtcSeconds::new(now));
        let saved = DefinitionView::from(active.update(self.db.conn()).await?);
        if changed {
            let _ = self.invalidate_session(&uuid.to_string()).await;
        }
        Ok(saved)
    }

    pub async fn update_flaresolverr(
        &self,
        id: &str,
        required: Option<bool>,
        enabled: Option<bool>,
        now: DateTime<Utc>,
    ) -> Result<DefinitionView, IndexerError> {
        let model = self.get_model(id).await?;
        let mut active: cardigann_definitions::ActiveModel = model.into();
        if let Some(required) = required {
            active.flaresolverr_required = Set(Some(required));
        }
        if let Some(enabled) = enabled {
            active.flaresolverr_enabled = Set(Some(enabled));
        }
        active.updated_at = Set(UtcSeconds::new(now));
        Ok(DefinitionView::from(active.update(self.db.conn()).await?))
    }

    async fn invalidate_session(&self, definition_id: &str) -> Result<(), IndexerError> {
        let Ok(uuid) = Uuid::parse_str(definition_id) else {
            return Ok(());
        };
        cardigann_search_sessions::Entity::delete_many()
            .filter(cardigann_search_sessions::Column::CardigannDefinitionId.eq(DbUuid(uuid)))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// Run a health check and persist its result (`execute_health_check/2`).
    /// One that never got to ask the tracker leaves the health as it is.
    pub async fn check_definition(
        &self,
        net: &Client,
        config: &ConfigHandle,
        runtime: &RuntimeState,
        id: &str,
        now: DateTime<Utc>,
    ) -> Result<CardigannTestResult, IndexerError> {
        let model = self.get_model(id).await?;
        let checked = self.probe_definition(net, config, runtime, &model, now);
        Ok(checked.await?.unwrap_or_else(|| not_tested_result(&model)))
    }

    /// [`Self::check_definition`], or `None` when other calls held the engine
    /// for too long to ask the tracker.
    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    async fn probe_definition(
        &self,
        net: &Client,
        config: &ConfigHandle,
        runtime: &RuntimeState,
        model: &cardigann_definitions::Model,
        now: DateTime<Utc>,
    ) -> Result<Option<CardigannTestResult>, IndexerError> {
        let id = &*model.id.0.to_string();
        let start = Instant::now();
        let failures = model.consecutive_failures.unwrap_or(0);
        let engine = self
            .engines
            .as_ref()
            .map_or(EngineKind::Builtin, CardigannEngines::active);
        let parsed = match cardigann::parse_definition(&model.definition) {
            Ok(parsed) => parsed,
            Err(error) => {
                let result = CardigannTestResult {
                    success: false,
                    status: "unhealthy".to_owned(),
                    message: "Failed to parse definition".to_owned(),
                    response_time_ms: None,
                    error: Some(error.to_string()),
                    network_ms: None,
                    rate_limited: None,
                };
                count_probe(runtime, model, engine, &result.status, start.elapsed());
                self.record_health(model, &result, now).await?;
                return Ok(Some(result));
            }
        };
        let probe_query = if cardigann::has_mode(&parsed, &["movie-search", "moviesearch"]) {
            "The Matrix"
        } else if cardigann::has_mode(&parsed, &["tv-search", "tvsearch"]) {
            "Breaking Bad"
        } else {
            "ubuntu"
        };
        let request = EngineRequest {
            model,
            parsed: &parsed,
            deadline: tokio::time::Instant::now() + CALL_TIMEOUT,
        };
        let run = match &self.engines {
            Some(engines) => engines.probe(request, probe_query).await,
            None => {
                BuiltinEngine::new(self.db.clone(), config.clone())
                    .probe(net, &request, probe_query, now)
                    .await
            }
        };
        if run.never_started {
            return Ok(None);
        }
        let took = start.elapsed();
        let elapsed = took.as_millis() as u64;
        // The built-in engine does not measure it apart.
        let network_ms = Some(run.network_ms.map_or(elapsed, |ms| ms.max(0) as u64));
        if let Some(wait) = run.retry_after_ms {
            runtime.note_retry_after(id, wait);
        }
        if run.flaresolverr_required {
            let _ = self.mark_flaresolverr_required(model, now).await;
        }
        if let Some(promoted) = run.promoted_link {
            let _ = self.update_active_link(model.id, Some(promoted), now).await;
        }
        let result = match run.result {
            Ok(results) => {
                runtime.record_success(id);
                let count = results.len();
                if count == 0 {
                    CardigannTestResult {
                        success: true,
                        status: "degraded".to_owned(),
                        message: "Search parsed no rows".to_owned(),
                        response_time_ms: Some(elapsed),
                        error: None,
                        network_ms,
                        rate_limited: None,
                    }
                } else {
                    CardigannTestResult {
                        success: true,
                        status: determine_health_status(true, elapsed, failures).to_owned(),
                        message: format!("Search returned {count} result(s)"),
                        response_time_ms: Some(elapsed),
                        error: None,
                        network_ms,
                        rate_limited: None,
                    }
                }
            }
            Err(IndexerError::RateLimited {
                message,
                retry_after,
                ..
            }) => {
                let until = runtime.record_rate_limited(id, retry_after);
                CardigannTestResult {
                    success: false,
                    status: "degraded".to_owned(),
                    message: format!(
                        "Tracker answered HTTP 429; paused until {}",
                        until.format("%H:%M")
                    ),
                    response_time_ms: Some(elapsed),
                    error: Some(message),
                    network_ms,
                    rate_limited: Some(true),
                }
            }
            // Already parked, so there is no health to record. Only the probe
            // that found the login needs a person asked the tracker.
            Err(IndexerError::LoginRequired(_)) => {
                let result = needs_login_result();
                if model.health_status.as_deref() != Some("needs_login") {
                    count_probe(runtime, model, run.engine, &result.status, took);
                }
                return Ok(Some(result));
            }
            Err(error @ IndexerError::AuthenticationFailed(_)) => CardigannTestResult {
                success: false,
                status: determine_health_status(false, 0, failures).to_owned(),
                message: "Login failed".to_owned(),
                response_time_ms: None,
                error: Some(error.to_string()),
                network_ms,
                rate_limited: None,
            },
            Err(error) => {
                let message = error.to_string();
                let is_cloudflare = message.to_ascii_lowercase().contains("cloudflare")
                    || message.starts_with("FlareSolverr:");
                CardigannTestResult {
                    success: is_cloudflare,
                    status: if is_cloudflare {
                        "degraded"
                    } else {
                        determine_health_status(false, elapsed, failures)
                    }
                    .to_owned(),
                    message: if is_cloudflare {
                        message.clone()
                    } else {
                        "Search failed".to_owned()
                    },
                    response_time_ms: Some(elapsed),
                    error: Some(message),
                    network_ms,
                    rate_limited: None,
                }
            }
        };
        count_probe(runtime, model, run.engine, &result.status, took);
        self.record_health(model, &result, now).await?;
        Ok(Some(result))
    }

    async fn record_health(
        &self,
        model: &cardigann_definitions::Model,
        result: &CardigannTestResult,
        now: DateTime<Utc>,
    ) -> Result<(), IndexerError> {
        let now = UtcSeconds::new(now);
        let mut update = cardigann_definitions::Entity::update_many()
            .col_expr(
                cardigann_definitions::Column::HealthStatus,
                Expr::value(Some(result.status.clone())),
            )
            .col_expr(
                cardigann_definitions::Column::LastHealthCheckAt,
                Expr::value(Some(now)),
            )
            .col_expr(cardigann_definitions::Column::UpdatedAt, Expr::value(now))
            .filter(cardigann_definitions::Column::Id.eq(model.id))
            .filter(cardigann_definitions::Column::HealthStatus.ne("needs_login"));
        if result.rate_limited.unwrap_or(false) {
            // A 429 leaves consecutive_failures alone: the tracker is
            // throttling Mydia, not broken.
        } else if result.success {
            update = update
                .col_expr(
                    cardigann_definitions::Column::ConsecutiveFailures,
                    Expr::value(Some(0)),
                )
                .col_expr(
                    cardigann_definitions::Column::LastSuccessfulQueryAt,
                    Expr::value(Some(now)),
                );
        } else {
            let failures = model.consecutive_failures.unwrap_or(0) + 1;
            update = update.col_expr(
                cardigann_definitions::Column::ConsecutiveFailures,
                Expr::value(Some(failures)),
            );
        }
        update.exec(self.db.conn()).await?;
        Ok(())
    }

    async fn update_active_link(
        &self,
        id: DbUuid,
        active_link: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<(), IndexerError> {
        let Some(model) = cardigann_definitions::Entity::find_by_id(id)
            .one(self.db.conn())
            .await?
        else {
            return Ok(());
        };
        let mut active: cardigann_definitions::ActiveModel = model.into();
        active.active_link = Set(active_link);
        active.updated_at = Set(UtcSeconds::new(now));
        active.update(self.db.conn()).await?;
        Ok(())
    }

    pub async fn set_active_link(
        &self,
        id: DbUuid,
        active_link: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<(), IndexerError> {
        self.update_active_link(id, active_link, now).await
    }

    /// Marks a definition as needing FlareSolverr after a challenge was solved
    /// (`AdapterSupport.mark_flaresolverr_required/1`).
    pub async fn mark_flaresolverr_required(
        &self,
        model: &cardigann_definitions::Model,
        now: DateTime<Utc>,
    ) -> Result<(), IndexerError> {
        if model.flaresolverr_required.unwrap_or(false) {
            return Ok(());
        }
        tracing::info!(
            indexer = %model.indexer_id,
            "Auto-detected FlareSolverr requirement for indexer"
        );
        let mut active: cardigann_definitions::ActiveModel = model.clone().into();
        active.flaresolverr_required = Set(Some(true));
        active.flaresolverr_enabled = Set(Some(true));
        active.updated_at = Set(UtcSeconds::new(now));
        active.update(self.db.conn()).await?;
        Ok(())
    }

    pub async fn check_all_enabled(
        &self,
        net: &Client,
        config: &ConfigHandle,
        runtime: &RuntimeState,
        now: DateTime<Utc>,
    ) -> Result<BTreeMap<String, CardigannTestResult>, IndexerError> {
        let mut out = BTreeMap::new();
        for definition in self.enabled_definitions().await? {
            let id = definition.id.0.to_string();
            if let Some(until) = runtime.cooldown_until(&id) {
                tracing::info!(
                    "[CardigannHealthCheck] {} skipped: cooling down until {}",
                    definition.name,
                    until.format("%H:%M")
                );
                continue;
            }
            if let Some(at) = recent_success_since_last_check(runtime, &id, &definition, now) {
                out.insert(id, self.trust_recent_success(&definition, at, now).await?);
                continue;
            }
            if runtime
                .take_search_slot(&id, Some(DEFAULT_CARDIGANN_RATE_LIMIT))
                .is_err()
            {
                tracing::info!(
                    "[CardigannHealthCheck] {} skipped: Mydia's per-minute limit reached",
                    definition.name
                );
                continue;
            }
            let checked = self.probe_definition(net, config, runtime, &definition, now);
            match checked.await {
                Ok(Some(result)) => {
                    out.insert(id, result);
                }
                Ok(None) => tracing::info!(
                    "[CardigannHealthCheck] {} skipped: the engine was busy with other searches",
                    definition.name
                ),
                Err(error) => {
                    out.insert(
                        id,
                        CardigannTestResult {
                            success: false,
                            status: "unhealthy".to_owned(),
                            message: "Health check failed".to_owned(),
                            response_time_ms: None,
                            error: Some(error.to_string()),
                            network_ms: None,
                            rate_limited: None,
                        },
                    );
                }
            }
        }
        Ok(out)
    }

    async fn trust_recent_success(
        &self,
        definition: &cardigann_definitions::Model,
        at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<CardigannTestResult, IndexerError> {
        let now_ts = UtcSeconds::new(now);
        cardigann_definitions::Entity::update_many()
            .col_expr(
                cardigann_definitions::Column::HealthStatus,
                Expr::value(Some("healthy".to_owned())),
            )
            .col_expr(
                cardigann_definitions::Column::LastHealthCheckAt,
                Expr::value(Some(now_ts)),
            )
            .col_expr(
                cardigann_definitions::Column::ConsecutiveFailures,
                Expr::value(Some(0)),
            )
            .col_expr(
                cardigann_definitions::Column::UpdatedAt,
                Expr::value(now_ts),
            )
            .filter(cardigann_definitions::Column::Id.eq(definition.id))
            .filter(cardigann_definitions::Column::HealthStatus.ne("needs_login"))
            .exec(self.db.conn())
            .await?;
        let stored = cardigann_definitions::Entity::find_by_id(definition.id)
            .one(self.db.conn())
            .await?;
        if stored.as_ref().and_then(|row| row.health_status.as_deref()) == Some("needs_login") {
            return Ok(needs_login_result());
        }
        Ok(CardigannTestResult {
            success: true,
            status: "healthy".to_owned(),
            message: format!("Healthy: a search succeeded at {}", at.format("%H:%M")),
            response_time_ms: None,
            error: None,
            network_ms: None,
            rate_limited: None,
        })
    }
}

/// Counts one health probe for the metrics
/// (`CardigannHealthCheck.record_health/3`).
fn count_probe(
    runtime: &RuntimeState,
    model: &cardigann_definitions::Model,
    engine: EngineKind,
    status: &str,
    took: std::time::Duration,
) {
    let outcome = match status {
        "healthy" => "ok",
        status => status,
    };
    runtime
        .calls
        .record(&model.name, Some(engine.as_str()), "health", outcome, took);
}

fn needs_login_result() -> CardigannTestResult {
    CardigannTestResult {
        success: false,
        status: "needs_login".to_owned(),
        message: "Needs login".to_owned(),
        response_time_ms: None,
        error: None,
        network_ms: None,
        rate_limited: None,
    }
}

/// For a tracker that was not asked, so nothing is recorded either.
fn not_tested_result(model: &cardigann_definitions::Model) -> CardigannTestResult {
    let status = model.health_status.as_deref().unwrap_or("unknown");
    CardigannTestResult {
        success: false,
        status: status.to_owned(),
        message: "Not tested".to_owned(),
        response_time_ms: None,
        error: Some(
            "Mydia was busy with other searches and did not ask the tracker. Try again.".to_owned(),
        ),
        network_ms: None,
        rate_limited: None,
    }
}

/// The status a probe earns (`Status.determine_health_status/3`): a success
/// under five seconds is healthy, a slower one degraded; a failure stays
/// degraded until the definition has already failed three times in a row.
fn determine_health_status(
    success: bool,
    response_time_ms: u64,
    consecutive_failures: i32,
) -> &'static str {
    match (success, consecutive_failures) {
        (true, _) if response_time_ms < HEALTHY_RESPONSE_MS => "healthy",
        (true, _) => "degraded",
        (false, failures) if failures >= UNHEALTHY_CONSECUTIVE_FAILURES => "unhealthy",
        (false, _) => "degraded",
    }
}

fn recent_success_since_last_check(
    runtime: &RuntimeState,
    id: &str,
    definition: &cardigann_definitions::Model,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let at = runtime.last_success_at(id)?;
    if now - at >= Duration::seconds(RECENT_SUCCESS_WINDOW_SECONDS) {
        return None;
    }
    match definition.last_health_check_at.map(UtcSeconds::get) {
        Some(checked_at) if at.trunc_subsecs(0) <= checked_at => None,
        _ => Some(at),
    }
}

/// Fetch and upsert definitions from a GitHub-compatible contents API.
/// `api_base` defaults to GitHub; tests point it at an in-process server.
#[expect(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "Elixir matches the literal `.yml` suffix; keep the same case rule"
)]
pub async fn sync_from(
    net: &Client,
    db: &Db,
    api_base: &str,
    limit: Option<usize>,
    now: DateTime<Utc>,
) -> Result<SyncStats, IndexerError> {
    let url = format!("{api_base}/repos/{GITHUB_REPO}/contents/{DEFINITIONS_PATH}");
    let req = RawRequest::get(url, std::time::Duration::from_secs(30))
        .header("accept", "application/vnd.github.v3+json")
        .header("user-agent", USER_AGENT);
    let reply = net.raw(req).await.map_err(net_error)?;
    let files = match reply.status {
        200 => reply
            .json()
            .and_then(|v| v.as_array().cloned())
            .ok_or_else(|| {
                IndexerError::ParseError("unexpected GitHub contents response".to_owned())
            })?,
        403 => {
            return Err(IndexerError::ConnectionFailed(
                "rate_limit_exceeded".to_owned(),
            ));
        }
        404 => return Err(IndexerError::NotFound("not_found".to_owned())),
        status => {
            return Err(IndexerError::ConnectionFailed(format!(
                "unexpected_status: {status}"
            )));
        }
    };
    let mut yaml_files: Vec<(String, String)> = files
        .iter()
        .filter_map(|file| {
            let kind = file.get("type")?.as_str()?;
            let name = file.get("name")?.as_str()?;
            let url = file.get("download_url")?.as_str()?;
            (kind == "file" && name.ends_with(".yml")).then(|| (name.to_owned(), url.to_owned()))
        })
        .collect();
    if let Some(limit) = limit {
        yaml_files.truncate(limit);
    }
    let mut stats = SyncStats::default();
    let definitions = Definitions::new(db.clone());
    for (filename, download_url) in yaml_files {
        let result = sync_one(net, &definitions, &filename, &download_url, now).await;
        match result {
            Ok(true) => {
                stats.fetched += 1;
                stats.created += 1;
            }
            Ok(false) => {
                stats.fetched += 1;
                stats.updated += 1;
            }
            Err(error) => {
                tracing::error!(%error, filename, "Failed to sync Cardigann definition");
                stats.failed += 1;
            }
        }
    }
    Ok(stats)
}

async fn sync_one(
    net: &Client,
    definitions: &Definitions,
    filename: &str,
    download_url: &str,
    now: DateTime<Utc>,
) -> Result<bool, IndexerError> {
    let req = RawRequest::get(download_url, std::time::Duration::from_secs(30))
        .header("user-agent", USER_AGENT);
    let reply = net.raw(req).await.map_err(net_error)?;
    if reply.status != 200 {
        return Err(IndexerError::ConnectionFailed(format!(
            "unexpected_status: {}",
            reply.status
        )));
    }
    let content = String::from_utf8_lossy(&reply.body).into_owned();
    definitions.store(&content, filename, now).await
}

struct DefinitionAttrs {
    indexer_id: String,
    name: String,
    description: Option<String>,
    language: Option<String>,
    kind: String,
    encoding: Option<String>,
    links: Value,
    capabilities: Value,
    schema_version: String,
}

fn parse_metadata(yaml: &str, filename: &str) -> Result<DefinitionAttrs, IndexerError> {
    let value: serde_yaml::Value = serde_yaml::from_str(yaml)
        .map_err(|e| IndexerError::ParseError(format!("yaml_parse_error: {e}")))?;
    let map = value
        .as_mapping()
        .ok_or_else(|| IndexerError::ParseError("invalid_format".to_owned()))?;
    let get = |key: &str| map.get(serde_yaml::Value::String(key.to_owned()));
    let string = |key: &str| get(key).map(cardigann::value_to_string);
    let indexer_id = string("id")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| filename.strip_suffix(".yml").unwrap_or(filename).to_owned());
    let name = string("name").unwrap_or_else(|| indexer_id.clone());
    let description = string("description");
    let language = string("language");
    let kind = string("type").unwrap_or_else(|| "public".to_owned());
    let encoding = string("encoding");
    let links = normalize_links(get("links"));
    let capabilities = get("caps")
        .and_then(|v| serde_json::to_value(v).ok())
        .unwrap_or_else(|| json!({}));
    Ok(DefinitionAttrs {
        indexer_id,
        name,
        description,
        language,
        kind,
        encoding,
        links,
        capabilities,
        schema_version: "v11".to_owned(),
    })
}

fn normalize_links(value: Option<&serde_yaml::Value>) -> Value {
    match value {
        Some(serde_yaml::Value::Sequence(items)) => {
            let mut map = serde_json::Map::new();
            for item in items {
                match item {
                    serde_yaml::Value::String(url) => {
                        map.insert("default".to_owned(), Value::String(url.clone()));
                    }
                    other => {
                        if let Some(obj) = serde_json::to_value(other)
                            .ok()
                            .and_then(|v| v.as_object().cloned())
                        {
                            map.extend(obj);
                        }
                    }
                }
            }
            Value::Object(map)
        }
        Some(serde_yaml::Value::Mapping(map)) => {
            serde_json::to_value(map).unwrap_or_else(|_| json!({}))
        }
        Some(serde_yaml::Value::String(url)) => json!({"default": url}),
        _ => json!({}),
    }
}

fn net_error(error: mydia_net::NetError) -> IndexerError {
    IndexerError::ConnectionFailed(error.to_string())
}
