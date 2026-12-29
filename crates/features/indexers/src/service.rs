//! The `IndexersService`: CRUD, health checks, fan-out search, Cardigann
//! definitions/sync and search stats.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_events::EventBus;
use mydia_http::AppState;
use mydia_http::services::Services;
use mydia_net::{Client, Egress};
use mydia_settings::{Settings, SettingsError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::adapters::{self, AdapterConfig, SearchOptions};
use crate::admin::CardigannEngineStatus;
use crate::cardigann::engine::{BuiltinEngine, CALL_TIMEOUT, CardigannEngines};
use crate::cardigann::prowlarr::{Artifact, EngineKind, EngineRequest, ProwlarrSource};
use crate::configs::{ConfigStore, TrackerRuleRecord};
use crate::definitions::{
    CardigannTestResult, DefinitionFilter, DefinitionView, Definitions, GITHUB_API_BASE, SyncStats,
    cardigann_enabled,
};
use crate::error::{IndexerError, RateLimitSource};
use crate::health::{HealthResult, RateLimitStats, RuntimeState, health_details};
use crate::hooks::{TrackerGrabCounts, TrackerGrabRecency};
use crate::login_flow::PendingLogins;
use crate::model::{
    IndexerSearchError, PausedIndexer, PausedIndexerOutcome, PausedIndexerRetest, ProwlarrIndexer,
    SearchResult,
};
use crate::ranking;
use crate::settings::CARDIGANN_ENGINE;
use crate::sightings::TrackerRow;
use crate::stats::{self, SearchEventInput, SearchStatsSummary};

/// Options for `search_all` (`Indexers.search_all/2` opts).
#[derive(Debug, Clone)]
pub struct SearchAllOptions {
    pub min_seeders: i64,
    pub max_results: usize,
    pub deduplicate: bool,
    pub categories: Vec<i32>,
    pub indexer_ids: Option<Vec<String>>,
    pub deadline_ms: u64,
    pub max_concurrency: usize,
    pub skip_capped_trackers: bool,
    /// A user's manual search; Cardigann keeps releases Prowlarr's validity
    /// rule would drop (see `AdapterSupport.drop_invalid_releases/3`).
    pub interactive: bool,
    /// Fill [`IndexerProgress::paused`] for Prowlarr connections.
    pub report_paused: bool,
}

impl Default for SearchAllOptions {
    fn default() -> Self {
        Self {
            min_seeders: 0,
            max_results: 100,
            deduplicate: true,
            categories: Vec::new(),
            indexer_ids: None,
            deadline_ms: 120_000,
            max_concurrency: 16,
            skip_capped_trackers: false,
            interactive: false,
            report_paused: false,
        }
    }
}

impl SearchAllOptions {
    /// `Indexers.background_search_opts/0`.
    pub fn background() -> Self {
        Self {
            max_concurrency: 2,
            deadline_ms: 60_000,
            skip_capped_trackers: true,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerSearchAllResponse)]
pub struct SearchAllResult {
    pub results: Vec<SearchResult>,
    pub indexer_errors: Vec<IndexerSearchError>,
    pub indexers_searched: usize,
}

/// One indexer's state within a `search_all` fan-out
/// (`Mydia.Indexers.Structs.IndexerProgress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum IndexerProgressStatus {
    Pending,
    Ok,
    Error,
    Timeout,
}

/// One indexer's progress within a `search_all` fan-out, emitted through the
/// `on_start` (`pending`) and `on_indexer_result` (settled) callbacks.
#[derive(Debug, Clone)]
pub struct IndexerProgress {
    pub indexer: String,
    pub indexer_id: String,
    pub status: IndexerProgressStatus,
    /// The releases this indexer returned (empty unless `ok`).
    pub results: Vec<SearchResult>,
    pub result_count: usize,
    pub error: Option<String>,
    pub error_type: Option<String>,
    pub duration_ms: u64,
    /// The indexers Prowlarr skipped because it paused them after failures;
    /// read only with [`SearchAllOptions::report_paused`].
    pub paused: Vec<PausedIndexer>,
    /// 1-based count of settled indexers when this entry was emitted.
    pub completed: usize,
    pub total: usize,
}

impl SearchAllResult {
    pub fn deferred_by_rate_limits(&self) -> bool {
        self.results.is_empty()
            && self.indexers_searched > 0
            && self.indexer_errors.len() == self.indexers_searched
            && self
                .indexer_errors
                .iter()
                .all(|e| e.error_type == "rate_limited")
    }
}

/// A search target: a configured indexer or an enabled Cardigann definition.
enum Target {
    Config(crate::configs::IndexerConfigRecord),
    Cardigann(crate::entities::cardigann_definitions::Model),
}

impl Target {
    fn id_string(&self) -> String {
        match self {
            Self::Config(c) => c.id.clone(),
            Self::Cardigann(d) => d.id.0.to_string(),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Config(c) => &c.name,
            Self::Cardigann(d) => &d.name,
        }
    }
}

/// One search target's settled outcome in the fan-out.
/// How long a Cardigann search waits for the database once the engine is done.
/// The search has a turn that others wait for until then.
const BOOKKEEPING_TIMEOUT: Duration = Duration::from_secs(10);

/// Waits for a write of what a search learned, but not longer than `until`. What
/// the tracker answered is worth more, so a write that takes longer is dropped.
async fn write_by<T>(until: tokio::time::Instant, indexer: &str, write: impl Future<Output = T>) {
    if tokio::time::timeout_at(until, write).await.is_err() {
        tracing::warn!(
            indexer,
            "The database did not take what a search learned in time"
        );
    }
}

/// How long a settled Prowlarr search waits for the list of paused indexers.
const PAUSED_READ_TIMEOUT: Duration = Duration::from_secs(10);

struct TargetOutcome {
    name: String,
    indexer_id: String,
    results: Vec<SearchResult>,
    error: Option<IndexerError>,
    timed_out: bool,
    duration_ms: u64,
    paused: Vec<PausedIndexer>,
}

/// What a Cardigann search event says the engine did.
#[derive(Clone, Copy)]
struct Effort {
    engine: EngineKind,
    http_requests: Option<i32>,
    network_ms: Option<i64>,
}

impl Effort {
    /// For a search refused before it reached the engine. The built-in one
    /// counts a request for every search, whatever became of it.
    fn none(engine: EngineKind) -> Self {
        Self {
            engine,
            http_requests: Some(i32::from(engine == EngineKind::Builtin)),
            network_ms: None,
        }
    }
}

/// Cheap-to-clone service over the shared state.
#[derive(Clone)]
pub struct IndexersService {
    db: Db,
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    events: EventBus,
    runtime: RuntimeState,
    services: Option<Services>,
    pub(crate) health_scheduler: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    pub(crate) pending_logins: PendingLogins,
    cardigann: CardigannEngines,
}

impl IndexersService {
    pub fn new(db: Db, config: ConfigHandle, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        let runtime = RuntimeState::new(clock.clone());
        let cardigann = CardigannEngines::new(
            Arc::new(ProwlarrSource::new(
                Artifact::pinned(),
                db.clone(),
                config.clone(),
                clock.clone(),
            )),
            BuiltinEngine::new(db.clone(), config.clone()),
            config.clone(),
            events.clone(),
            clock.clone(),
        );
        Self {
            db,
            config,
            clock,
            events,
            runtime,
            services: None,
            health_scheduler: Arc::default(),
            pending_logins: PendingLogins::default(),
            cardigann,
        }
    }

    /// Replaces the engines, for tests that bring their own.
    #[doc(hidden)]
    #[must_use]
    pub fn with_cardigann_engines(mut self, engines: CardigannEngines) -> Self {
        self.cardigann = engines;
        self
    }

    /// The engines that serve library indexers. The built-in one serves until
    /// someone starts them.
    pub fn cardigann_engines(&self) -> &CardigannEngines {
        &self.cardigann
    }

    #[must_use]
    pub fn with_services(mut self, services: Services) -> Self {
        self.services = Some(services);
        self
    }

    pub fn from_state(state: &AppState) -> Self {
        if let Some(service) = state.services.get::<IndexersService>() {
            let mut service = (*service).clone();
            service.services = Some(state.services.clone());
            return service;
        }
        Self::new(
            state.db.clone(),
            state.config.clone(),
            state.clock.clone(),
            state.events.clone(),
        )
        .with_services(state.services.clone())
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    pub fn config(&self) -> &ConfigHandle {
        &self.config
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }

    pub fn events(&self) -> &EventBus {
        &self.events
    }

    pub fn runtime(&self) -> &RuntimeState {
        &self.runtime
    }

    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    pub fn configs(&self) -> ConfigStore {
        ConfigStore::new(self.db.clone(), self.config.clone())
    }

    pub fn definitions(&self) -> Definitions {
        Definitions::new(self.db.clone()).with_engines(self.cardigann.clone())
    }

    pub(crate) fn net(&self) -> Client {
        Client::for_category(Egress::Indexers, &self.config.current())
    }

    // ---- Indexer configs ----

    pub async fn list_indexers(
        &self,
    ) -> Result<Vec<crate::configs::IndexerConfigRecord>, IndexerError> {
        self.configs().list_indexers().await
    }

    pub async fn get_indexer(
        &self,
        id: &str,
    ) -> Result<crate::configs::IndexerConfigRecord, IndexerError> {
        self.configs().get_indexer(id).await
    }

    pub async fn create_indexer(
        &self,
        input: IndexerConfigInput,
    ) -> Result<crate::configs::IndexerConfigRecord, IndexerError> {
        self.configs().create_indexer(input).await
    }

    pub async fn update_indexer(
        &self,
        id: &str,
        input: IndexerConfigInput,
    ) -> Result<crate::configs::IndexerConfigRecord, IndexerError> {
        self.configs().update_indexer(id, input).await
    }

    pub async fn delete_indexer(&self, id: &str) -> Result<(), IndexerError> {
        self.configs().delete_indexer(id).await
    }

    /// `IndexerController.index/2` row: config, health, stats, failures.
    pub async fn list_indexers_with_status(
        &self,
    ) -> Result<
        Vec<(
            crate::configs::IndexerConfigRecord,
            HealthResult,
            RateLimitStats,
            i32,
        )>,
        IndexerError,
    > {
        let mut out = Vec::new();
        for record in self.list_indexers().await? {
            let health = self
                .check_health(&record.id, false)
                .await
                .unwrap_or_else(|_| self.runtime.display_health(&record.id, record.enabled));
            let stats = self.runtime.rate_limit_stats(&record.id);
            let failures = self.runtime.failure_count(&record.id);
            out.push((record, health, stats, failures));
        }
        Ok(out)
    }

    /// While Mydia holds off after an HTTP 429, when it resumes.
    pub fn cooldown_until(&self, id: &str) -> Option<DateTime<Utc>> {
        self.runtime.cooldown_until(id)
    }

    /// The saved FlareSolverr config, without probing it.
    pub fn flaresolverr_summary(&self) -> crate::admin::FlareSolverrSummary {
        crate::admin::flaresolverr_summary(&self.config.current())
    }

    /// `Indexers.get_cardigann_download_config/1`: the definition's stored
    /// session cookies and FlareSolverr flag.
    pub async fn cardigann_download_config(
        &self,
        indexer_name: &str,
    ) -> Result<Option<crate::download::CardigannDownloadConfig>, IndexerError> {
        crate::download::download_config(&self.db, indexer_name, self.now()).await
    }

    /// `Indexers.cardigann_download_credential_allowed?/2`.
    pub async fn cardigann_download_credential_allowed(
        &self,
        indexer_name: &str,
        download_url: &str,
    ) -> Result<bool, IndexerError> {
        crate::download::credential_allowed_for(&self.db, indexer_name, download_url).await
    }

    /// `Indexers.resolve_cardigann_download/2`, with the active engine.
    pub async fn resolve_cardigann_download(
        &self,
        indexer_name: &str,
        download_url: &str,
    ) -> Result<crate::download::CardigannDownloadResolution, IndexerError> {
        self.cardigann
            .resolve_download(indexer_name, download_url)
            .await
    }

    /// `Mydia.Indexers.FlareSolverr.get/2`, returning the solved body.
    pub async fn flaresolverr_get(&self, url: &str, cookies: &[String]) -> Result<String, String> {
        crate::download::flaresolverr_get(&self.net(), &self.config, url, cookies).await
    }

    /// `FlareSolverr.status/0`: the summary with a live probe when FlareSolverr
    /// is enabled and has a URL.
    pub async fn flaresolverr_status(&self) -> crate::admin::FlareSolverrSummary {
        let mut summary = self.flaresolverr_summary();
        let Some(url) = summary.url.clone().filter(|_| summary.enabled) else {
            return summary;
        };
        match crate::admin::flaresolverr_probe(&self.net(), &url).await {
            Ok(version) => {
                "healthy".clone_into(&mut summary.status);
                summary.version = version;
            }
            Err(error) => {
                "unhealthy".clone_into(&mut summary.status);
                summary.error = Some(error);
            }
        }
        summary
    }

    /// Probes `url`, saved or not, whatever `flaresolverr.enabled` says.
    pub async fn flaresolverr_test(&self, url: &str) -> crate::admin::FlareSolverrTestResult {
        match crate::admin::flaresolverr_probe(&self.net(), url.trim()).await {
            Ok(version) => crate::admin::FlareSolverrTestResult {
                status: "healthy".to_owned(),
                version,
                error: None,
            },
            Err(error) => crate::admin::FlareSolverrTestResult {
                status: "unhealthy".to_owned(),
                version: None,
                error: Some(error),
            },
        }
    }

    /// The Cardigann engine picker's status.
    pub async fn cardigann_engine(&self) -> CardigannEngineStatus {
        self.cardigann.measured_snapshot().await
    }

    /// Saves the choice and applies it. The answer already has the transition
    /// that starts. Choosing the same engine again restarts nothing. Does not
    /// wait for the disk: the cached engine's size is the last one measured.
    pub async fn choose_cardigann_engine(
        &self,
        settings: &Settings,
        engine: &str,
        actor: Uuid,
    ) -> Result<CardigannEngineStatus, SettingsError> {
        let key = CARDIGANN_ENGINE.key;
        settings.upsert(key, engine, Some(actor)).await?;
        // The watcher of the configuration does this too, but at some point.
        self.cardigann.reconcile();
        Ok(self.cardigann.snapshot())
    }

    /// Repeats a failed switch now. Does nothing when none failed.
    pub fn retry_cardigann_engine(&self) -> CardigannEngineStatus {
        self.cardigann.retry_now();
        self.cardigann.snapshot()
    }

    pub async fn remove_cardigann_engine_cache(
        &self,
    ) -> Result<CardigannEngineStatus, IndexerError> {
        self.cardigann.remove_cache().await?;
        Ok(self.cardigann.snapshot())
    }

    // ---- Health ----

    /// `Health.check_health/2`.
    pub async fn check_health(&self, id: &str, force: bool) -> Result<HealthResult, IndexerError> {
        let record = self.get_indexer(id).await?;
        if !force {
            if let Some(until) = self.runtime.cooldown_until(&record.id) {
                return Ok(self
                    .runtime
                    .last_health(&record.id)
                    .unwrap_or_else(|| self.runtime.cooling_result(until)));
            }
            if let Some(cached) = self.runtime.cached_health(&record.id) {
                return Ok(cached);
            }
        }
        Ok(self.perform_health_check(&record).await)
    }

    /// `Indexers.test_connection/1` for an unsaved admin-modal form: probes the
    /// validated input exactly as a save would, without storing it.
    pub async fn test_unsaved_indexer(
        &self,
        input: IndexerConfigInput,
    ) -> Result<HealthResult, IndexerError> {
        let record = self.configs().build_indexer(&input)?;
        let net = self.net();
        let config = AdapterConfig::from_record(&record)?;
        match adapters::test_connection(&net, &config).await {
            Ok(info) => {
                let capabilities = adapters::get_capabilities(&net, &config).await.ok();
                let paused: Vec<PausedIndexer> = if config.kind == "prowlarr" {
                    adapters::list_paused_indexers(&net, &config)
                        .await
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let details = health_details(&info, capabilities.as_ref(), &paused);
                Ok(HealthResult::healthy(details, self.now()))
            }
            Err(error) => Ok(HealthResult::unhealthy(error.to_string(), self.now())),
        }
    }

    async fn perform_health_check(
        &self,
        record: &crate::configs::IndexerConfigRecord,
    ) -> HealthResult {
        let net = self.net();
        let result = match AdapterConfig::from_record(record) {
            Err(error) => {
                self.runtime.track_failure(&record.id, &record.name);
                HealthResult::unhealthy(error.to_string(), self.now())
            }
            Ok(config) => match adapters::test_connection(&net, &config).await {
                Ok(info) => {
                    let capabilities = adapters::get_capabilities(&net, &config).await.ok();
                    let paused: Vec<PausedIndexer> = if config.kind == "prowlarr" {
                        adapters::list_paused_indexers(&net, &config)
                            .await
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let details = health_details(&info, capabilities.as_ref(), &paused);
                    self.runtime.reset_on_success(&record.id);
                    HealthResult::healthy(details, self.now())
                }
                Err(error) => {
                    self.runtime.track_failure(&record.id, &record.name);
                    HealthResult::unhealthy(error.to_string(), self.now())
                }
            },
        };
        self.runtime.cache_health(&record.id, &result);
        result
    }

    /// `Health.refresh_all_indexers/0`: kick off fresh checks in background.
    pub async fn refresh_all_indexers(&self) -> Result<(), IndexerError> {
        let configs = self.list_indexers().await?;
        for record in configs {
            if !record.enabled || self.runtime.cooldown_until(&record.id).is_some() {
                continue;
            }
            let service = self.clone();
            let id = record.id.clone();
            tokio::spawn(async move {
                if let Ok(config) = service.get_indexer(&id).await {
                    let _ = service.perform_health_check(&config).await;
                }
            });
        }
        Ok(())
    }

    pub async fn reset_failures(&self, id: &str) -> Result<(), IndexerError> {
        let record = self.get_indexer(id).await?;
        self.runtime.reset_failures(&record.id);
        Ok(())
    }

    pub async fn list_prowlarr_indexers(
        &self,
        id: &str,
    ) -> Result<Vec<ProwlarrIndexer>, IndexerError> {
        let record = self.get_indexer(id).await?;
        if record.kind != "prowlarr" {
            return Err(IndexerError::InvalidConfig(format!(
                "Cannot list indexers for type {} - only supported for Prowlarr",
                record.kind
            )));
        }
        let config = AdapterConfig::from_record(&record)?;
        adapters::list_prowlarr_indexers(&self.net(), &config).await
    }

    // ---- Tracker rules / sightings / stats ----

    pub async fn list_tracker_rules(&self) -> Result<Vec<TrackerRuleRecord>, IndexerError> {
        self.configs().list_tracker_rules().await
    }

    pub async fn list_trackers(&self) -> Result<Vec<TrackerRow>, IndexerError> {
        let now = self.now();
        let cutoff = crate::sightings::window_cutoff(now);
        let grabbed = self.recent_grabs(cutoff).await;
        crate::sightings::list_trackers(&self.db, &self.configs(), now, &grabbed).await
    }

    /// `TrackerSightings.recently_grabbed_keys/1` through the
    /// `TrackerGrabRecency` hook `downloads` registers. A missing hook or a
    /// failed lookup treats no tracker as recently grabbed.
    async fn recent_grabs(&self, cutoff: DateTime<Utc>) -> HashMap<String, DateTime<Utc>> {
        let Some(hook) = self
            .services
            .as_ref()
            .and_then(|services| services.get::<dyn TrackerGrabRecency>())
        else {
            tracing::debug!("TrackerGrabRecency hook is not registered; grab recency ignored");
            return HashMap::new();
        };
        match hook.last_grabs_since(cutoff).await {
            Ok(grabs) => grabs,
            Err(error) => {
                tracing::warn!(%error, "TrackerGrabRecency lookup failed; grab recency ignored");
                HashMap::new()
            }
        }
    }

    pub async fn search_stats_summary(
        &self,
        window: &str,
    ) -> Result<HashMap<String, Vec<SearchStatsSummary>>, IndexerError> {
        stats::summary(&self.db, window, "search", self.now()).await
    }

    pub async fn prune_search_stats(&self) -> Result<u64, IndexerError> {
        stats::prune(&self.db, self.now()).await
    }

    // ---- Cardigann definitions ----

    pub async fn list_definitions(
        &self,
        filter: DefinitionFilter,
    ) -> Result<Vec<DefinitionView>, IndexerError> {
        self.definitions().list(filter).await
    }

    pub async fn get_definition(&self, id: &str) -> Result<DefinitionView, IndexerError> {
        self.definitions().get(id).await
    }

    pub async fn definition_settings(
        &self,
        id: &str,
    ) -> Result<Vec<crate::definitions::DefinitionSetting>, IndexerError> {
        self.definitions().settings(id).await
    }

    pub async fn add_definition(&self, id: &str) -> Result<DefinitionView, IndexerError> {
        self.definitions().add(id, self.now()).await
    }

    pub async fn remove_definition(&self, id: &str) -> Result<DefinitionView, IndexerError> {
        self.definitions().remove(id, self.now()).await
    }

    pub async fn enable_definition(&self, id: &str) -> Result<DefinitionView, IndexerError> {
        self.definitions().enable(id, self.now()).await
    }

    pub async fn disable_definition(&self, id: &str) -> Result<DefinitionView, IndexerError> {
        self.definitions().disable(id, self.now()).await
    }

    pub async fn configure_definition(
        &self,
        id: &str,
        config: Value,
    ) -> Result<DefinitionView, IndexerError> {
        self.definitions().configure(id, config, self.now()).await
    }

    pub async fn update_definition_flaresolverr(
        &self,
        id: &str,
        required: Option<bool>,
        enabled: Option<bool>,
    ) -> Result<DefinitionView, IndexerError> {
        self.definitions()
            .update_flaresolverr(id, required, enabled, self.now())
            .await
    }

    pub async fn definition_counts(&self) -> Result<Value, IndexerError> {
        self.definitions().count().await
    }

    /// The library trackers for the health tile; `None` while Cardigann is
    /// off (`CardigannSummary.build/0` and `status_map/0`).
    pub async fn cardigann_health(
        &self,
    ) -> Result<Option<crate::admin::CardigannHealth>, IndexerError> {
        if !self.cardigann_enabled() {
            return Ok(None);
        }
        let engine = self.cardigann.active();
        self.definitions().health(engine).await.map(Some)
    }

    pub fn cardigann_enabled(&self) -> bool {
        cardigann_enabled(&self.config)
    }

    pub async fn test_cardigann_definition(
        &self,
        id: &str,
    ) -> Result<CardigannTestResult, IndexerError> {
        let net = self.net();
        self.definitions()
            .check_definition(&net, &self.config, &self.runtime, id, self.now())
            .await
    }

    pub async fn check_all_cardigann_definitions(
        &self,
    ) -> Result<std::collections::BTreeMap<String, CardigannTestResult>, IndexerError> {
        let net = self.net();
        self.definitions()
            .check_all_enabled(&net, &self.config, &self.runtime, self.now())
            .await
    }

    pub async fn sync_definitions(&self, limit: Option<usize>) -> Result<SyncStats, IndexerError> {
        let net = self.net();
        crate::definitions::sync_from(&net, &self.db, GITHUB_API_BASE, limit, self.now()).await
    }

    // ---- Search ----

    async fn targets(&self, indexer_ids: Option<&[String]>) -> Result<Vec<Target>, IndexerError> {
        let mut targets = Vec::new();
        for record in self.list_indexers().await? {
            if record.enabled {
                targets.push(Target::Config(record));
            }
        }
        if cardigann_enabled(&self.config) {
            for definition in self.definitions().enabled_definitions().await? {
                targets.push(Target::Cardigann(definition));
            }
        }
        if let Some(ids) = indexer_ids {
            let set: HashSet<&str> = ids.iter().map(String::as_str).collect();
            targets.retain(|target| {
                let id = target.id_string();
                set.contains(id.as_str())
            });
        }
        Ok(targets)
    }

    /// `Indexers.search_all/2`: bounded concurrent fan-out with a per-indexer
    /// deadline, then sightings, optional capped-tracker dropping and ranking.
    pub async fn search_all(
        &self,
        query: &str,
        opts: &SearchAllOptions,
    ) -> Result<SearchAllResult, IndexerError> {
        self.search_all_with_progress(query, opts, |_| {}, |_| {})
            .await
    }

    /// `Indexers.search_all/2` with its `on_start` and `on_indexer_result`
    /// callbacks: `on_start` receives one `pending` entry per target before
    /// any request is made, and `on_indexer_result` one settled entry per
    /// target in completion order.
    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    pub async fn search_all_with_progress<FStart, FResult>(
        &self,
        query: &str,
        opts: &SearchAllOptions,
        on_start: FStart,
        mut on_indexer_result: FResult,
    ) -> Result<SearchAllResult, IndexerError>
    where
        FStart: FnOnce(&[IndexerProgress]),
        FResult: FnMut(&IndexerProgress),
    {
        let targets = self.targets(opts.indexer_ids.as_deref()).await?;
        if targets.is_empty() {
            return Ok(SearchAllResult {
                results: Vec::new(),
                indexer_errors: Vec::new(),
                indexers_searched: 0,
            });
        }
        let total = targets.len();
        let pending: Vec<IndexerProgress> = targets
            .iter()
            .map(|target| IndexerProgress {
                indexer: target.name().to_owned(),
                indexer_id: target.id_string(),
                status: IndexerProgressStatus::Pending,
                results: Vec::new(),
                result_count: 0,
                error: None,
                error_type: None,
                duration_ms: 0,
                paused: Vec::new(),
                completed: 0,
                total,
            })
            .collect();
        on_start(&pending);
        let rules = Arc::new(
            self.configs()
                .list_tracker_rules()
                .await
                .unwrap_or_default(),
        );
        let concurrency = opts.max_concurrency.max(1);
        let semaphore = Arc::new(Semaphore::new(concurrency));
        let mut join_set = JoinSet::new();
        for (index, target) in targets.into_iter().enumerate() {
            let service = self.clone();
            let rules = Arc::clone(&rules);
            let query = query.to_owned();
            let opts = opts.clone();
            let semaphore = Arc::clone(&semaphore);
            join_set.spawn(async move {
                let permit = semaphore.acquire_owned().await;
                let outcome = match permit {
                    Ok(_permit) => service.run_target(&target, &query, &opts, &rules).await,
                    Err(_) => TargetOutcome {
                        name: target.name().to_owned(),
                        indexer_id: target.id_string(),
                        results: Vec::new(),
                        error: Some(IndexerError::Internal("Search cancelled".to_owned())),
                        timed_out: false,
                        duration_ms: 0,
                        paused: Vec::new(),
                    },
                };
                (index, outcome)
            });
        }
        let mut outcomes: Vec<Option<TargetOutcome>> = (0..total).map(|_| None).collect();
        let mut crashed = Vec::new();
        let mut completed = 0usize;
        while let Some(joined) = join_set.join_next().await {
            match joined {
                Ok((index, outcome)) => {
                    completed += 1;
                    let (status, error, error_type) = match &outcome.error {
                        Some(error) if outcome.timed_out => (
                            IndexerProgressStatus::Timeout,
                            Some(error.message()),
                            Some("deadline".to_owned()),
                        ),
                        Some(error) => (
                            IndexerProgressStatus::Error,
                            Some(error.message()),
                            Some(error.kind_name().to_owned()),
                        ),
                        None => (IndexerProgressStatus::Ok, None, None),
                    };
                    on_indexer_result(&IndexerProgress {
                        indexer: outcome.name.clone(),
                        indexer_id: outcome.indexer_id.clone(),
                        status,
                        result_count: outcome.results.len(),
                        results: outcome.results.clone(),
                        error,
                        error_type,
                        duration_ms: outcome.duration_ms,
                        paused: outcome.paused.clone(),
                        completed,
                        total,
                    });
                    outcomes[index] = Some(outcome);
                }
                Err(error) => {
                    completed += 1;
                    let message = format!("Task crashed: {error}");
                    on_indexer_result(&IndexerProgress {
                        indexer: "unknown".to_owned(),
                        indexer_id: String::new(),
                        status: IndexerProgressStatus::Error,
                        results: Vec::new(),
                        result_count: 0,
                        error: Some(message),
                        error_type: Some("crashed".to_owned()),
                        duration_ms: 0,
                        paused: Vec::new(),
                        completed,
                        total,
                    });
                    crashed.push(error);
                }
            }
        }
        let mut all_results = Vec::new();
        let mut errors = Vec::new();
        for outcome in outcomes.into_iter().flatten() {
            if let Some(error) = outcome.error {
                errors.push(IndexerSearchError {
                    indexer: outcome.name,
                    error: error.message(),
                    error_type: if outcome.timed_out {
                        "deadline".to_owned()
                    } else {
                        error.kind_name().to_owned()
                    },
                });
            } else {
                all_results.extend(outcome.results);
            }
        }
        for error in crashed {
            errors.push(IndexerSearchError {
                indexer: "unknown".to_owned(),
                error: format!("Task crashed: {error}"),
                error_type: "crashed".to_owned(),
            });
        }
        let _ =
            crate::sightings::record_sightings(&self.db, &self.configs(), &all_results, self.now())
                .await;
        let all_results = self.drop_capped_trackers(all_results, &rules, opts).await;
        let results = ranking::rank_and_dedupe(
            all_results,
            query,
            opts.min_seeders,
            opts.max_results,
            opts.deduplicate,
        );
        Ok(SearchAllResult {
            results,
            indexer_errors: errors,
            indexers_searched: total,
        })
    }

    /// Runs one target under the per-indexer deadline (`Task.async_stream`
    /// `timeout: search_deadline_ms(opts)`, `on_timeout: :kill_task`).
    async fn run_target(
        &self,
        target: &Target,
        query: &str,
        opts: &SearchAllOptions,
        rules: &[TrackerRuleRecord],
    ) -> TargetOutcome {
        let name = target.name().to_owned();
        let indexer_id = target.id_string();
        let start = Instant::now();
        let timeout = Duration::from_millis(opts.deadline_ms.max(1));
        let now = tokio::time::Instant::now();
        let deadline = now.checked_add(timeout).unwrap_or(now + CALL_TIMEOUT);
        let settled = match target {
            Target::Config(record) => {
                let run = self.search_config(record, query, opts, rules);
                match tokio::time::timeout_at(deadline, run).await {
                    Ok(result) => {
                        // Outside the deadline: a slow write must neither cost
                        // the results nor count the search twice.
                        let event = self.record_search_event(
                            record,
                            None,
                            "search",
                            result.as_ref().map(|_| ()),
                            result.as_ref().map_or(0, Vec::len),
                            start.elapsed(),
                        );
                        let until = tokio::time::Instant::now() + BOOKKEEPING_TIMEOUT;
                        write_by(until, &name, event).await;
                        Ok(match result {
                            Ok(results) => (name.clone(), results, None),
                            Err(error) => (name.clone(), Vec::new(), Some(error)),
                        })
                    }
                    Err(_) => Err(None),
                }
            }
            // The engines keep the deadline themselves: one that fails right at
            // it can still say what the tracker answered.
            Target::Cardigann(definition) => self
                .search_cardigann(definition, query, opts, rules, deadline)
                .await
                .map_err(Some),
        };
        let (name, results, error) = match settled {
            Ok(settled) => settled,
            Err(engine) => {
                let event = self.record_timeout_event(target, engine, start.elapsed());
                let until = tokio::time::Instant::now() + BOOKKEEPING_TIMEOUT;
                write_by(until, &name, event).await;
                return TargetOutcome {
                    name,
                    indexer_id,
                    results: Vec::new(),
                    error: Some(IndexerError::Timeout("Timed out".to_owned())),
                    timed_out: true,
                    duration_ms: start.elapsed().as_millis() as u64,
                    paused: Vec::new(),
                };
            }
        };
        let duration_ms = start.elapsed().as_millis() as u64;
        // After the search, not before: an indexer that failed during this
        // very search has just been paused. Outside the deadline and with
        // a bound of its own, so a slow status read never costs results.
        let paused = match target {
            Target::Config(record) if opts.report_paused && record.kind == "prowlarr" => {
                tokio::time::timeout(PAUSED_READ_TIMEOUT, self.paused_indexer_list(&record.id))
                    .await
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        };
        TargetOutcome {
            name,
            indexer_id,
            results,
            error,
            timed_out: false,
            duration_ms,
            paused,
        }
    }

    /// `TrackerLimits.drop_capped/2`: with `skip_capped_trackers` (background
    /// searches), drop results from trackers at their daily `grab_limit`.
    async fn drop_capped_trackers(
        &self,
        results: Vec<SearchResult>,
        rules: &[TrackerRuleRecord],
        opts: &SearchAllOptions,
    ) -> Vec<SearchResult> {
        if !opts.skip_capped_trackers {
            return results;
        }
        let limits: HashMap<String, i64> = rules
            .iter()
            .filter_map(|rule| {
                rule.grab_limit
                    .map(|limit| (rule.tracker_key.clone(), i64::from(limit)))
            })
            .collect();
        if limits.is_empty() {
            return results;
        }
        let Some(hook) = self
            .services
            .as_ref()
            .and_then(|services| services.get::<dyn TrackerGrabCounts>())
        else {
            // `downloads` registers the production `TrackerGrabCounts` hook;
            // a missing hook (partial app or test) skips capped-tracker
            // filtering rather than failing the search.
            tracing::debug!(
                "TrackerGrabCounts hook is not registered; capped tracker filtering skipped"
            );
            return results;
        };
        let counts = match hook.grab_counts().await {
            Ok(counts) => counts,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "TrackerGrabCounts lookup failed; capped tracker filtering skipped"
                );
                return results;
            }
        };
        let caps: HashMap<String, (i64, i64)> = limits
            .into_iter()
            .filter_map(|(key, limit)| {
                let count = counts.get(&key).copied().unwrap_or(0);
                (count >= limit).then_some((key, (count, limit)))
            })
            .collect();
        if caps.is_empty() {
            return results;
        }
        let mut kept = Vec::with_capacity(results.len());
        let mut logged: HashSet<String> = HashSet::new();
        for result in results {
            let key = crate::configs::tracker_key(&result.indexer);
            if let Some((count, limit)) = caps.get(&key) {
                if logged.insert(key.clone()) {
                    tracing::info!(
                        tracker = %key,
                        "Skipping tracker results: daily grab limit reached ({count}/{limit})"
                    );
                }
                continue;
            }
            kept.push(result);
        }
        kept
    }

    async fn search_config(
        &self,
        record: &crate::configs::IndexerConfigRecord,
        query: &str,
        opts: &SearchAllOptions,
        rules: &[TrackerRuleRecord],
    ) -> Result<Vec<SearchResult>, IndexerError> {
        let name = record.name.clone();
        let id = record.id.clone();
        let config = AdapterConfig::from_record(record)?;
        let resolved = AdapterConfig {
            categories: if opts.categories.is_empty() {
                config.categories.clone()
            } else {
                opts.categories.clone()
            },
            ..config.clone()
        };
        let search_opts = SearchOptions {
            categories: resolved.categories.clone(),
            min_seeders: Some(opts.min_seeders),
            interactive: opts.interactive,
            ..SearchOptions::default()
        };
        let net = self.net();
        let query_guard = || async { self.guard_tracker_query(&resolved.name, rules) };
        let result = if resolved.kind == "prowlarr" {
            match query_guard().await {
                Ok(()) => {
                    let result = adapters::search(&net, &resolved, query, &search_opts).await;
                    RuntimeState::tag_tracker_rate_limit(result)
                }
                Err(error) => Err(error),
            }
        } else {
            match self.runtime.gate(&id, &name, record.rate_limit) {
                Ok(()) => {
                    let result = match query_guard().await {
                        Ok(()) => adapters::search(&net, &resolved, query, &search_opts).await,
                        Err(error) => Err(error),
                    };
                    self.runtime.record_outcome(&id, &name, result)
                }
                Err(error) => Err(error),
            }
        };
        result
            .map(|results| reject_too_fresh_nzbs(results, record.min_post_age_minutes, self.now()))
    }

    /// Fails with the engine that was still searching at `deadline`.
    async fn search_cardigann(
        &self,
        definition: &crate::entities::cardigann_definitions::Model,
        query: &str,
        opts: &SearchAllOptions,
        rules: &[TrackerRuleRecord],
        deadline: tokio::time::Instant,
    ) -> Result<(String, Vec<SearchResult>, Option<IndexerError>), EngineKind> {
        let start = Instant::now();
        let name = definition.name.clone();
        let id = definition.id.0.to_string();
        let mut effort = Effort::none(self.cardigann.active());
        let parsed = match crate::cardigann::parse_definition(&definition.definition) {
            Ok(parsed) => parsed,
            Err(error) => {
                let elapsed = start.elapsed();
                let event =
                    self.record_cardigann_event(definition, effort, Err(&error), 0, elapsed);
                let until = tokio::time::Instant::now() + BOOKKEEPING_TIMEOUT;
                write_by(until, &name, event).await;
                return Ok((name, Vec::new(), Some(error)));
            }
        };
        let search_opts = SearchOptions {
            categories: opts.categories.clone(),
            min_seeders: Some(opts.min_seeders),
            interactive: opts.interactive,
            ..SearchOptions::default()
        };
        let rate_limit = Some(crate::definitions::DEFAULT_CARDIGANN_RATE_LIMIT);
        let mut until = None;
        let result = match self.runtime.gate(&id, &name, rate_limit) {
            Ok(()) => {
                let result = match self.guard_tracker_query(&name, rules) {
                    Ok(()) => {
                        let request = EngineRequest {
                            model: definition,
                            parsed: &parsed,
                            deadline,
                        };
                        let run = self.cardigann.search(request, query, &search_opts).await;
                        if matches!(run.result, Err(IndexerError::Timeout(_)))
                            && tokio::time::Instant::now() >= deadline
                        {
                            return Err(run.engine);
                        }
                        let until =
                            *until.insert(tokio::time::Instant::now() + BOOKKEEPING_TIMEOUT);
                        effort = Effort {
                            engine: run.engine,
                            http_requests: run
                                .http_requests
                                .map(|count| i32::try_from(count).unwrap_or(i32::MAX)),
                            network_ms: run.network_ms,
                        };
                        if let Some(wait) = run.retry_after_ms {
                            self.runtime.note_retry_after(&id, wait);
                        }
                        if let Some(link) = run.promoted_link {
                            let definitions = self.definitions();
                            let write =
                                definitions.set_active_link(definition.id, Some(link), self.now());
                            write_by(until, &name, write).await;
                        }
                        if run.flaresolverr_required {
                            let definitions = self.definitions();
                            let write =
                                definitions.mark_flaresolverr_required(definition, self.now());
                            write_by(until, &name, write).await;
                        }
                        run.result
                    }
                    Err(error) => Err(error),
                };
                self.runtime.record_outcome(&id, &name, result)
            }
            Err(error) => Err(error),
        };
        let event = self.record_cardigann_event(
            definition,
            effort,
            result.as_ref().map(|_| ()),
            result.as_ref().map_or(0, Vec::len),
            start.elapsed(),
        );
        // One limit for all of them, not one each.
        let until = until.unwrap_or_else(|| tokio::time::Instant::now() + BOOKKEEPING_TIMEOUT);
        write_by(until, &name, event).await;
        Ok(match result {
            Ok(results) => (name, results, None),
            Err(error) => (name, Vec::new(), Some(error)),
        })
    }

    fn guard_tracker_query(
        &self,
        name: &str,
        rules: &[TrackerRuleRecord],
    ) -> Result<(), IndexerError> {
        let key = crate::configs::tracker_key(name);
        let Some(rule) = rules.iter().find(|rule| rule.tracker_key == key) else {
            return Ok(());
        };
        let Some(limit) = rule.query_limit else {
            return Ok(());
        };
        match self.runtime.reserve_tracker_query(&key, limit) {
            Ok(()) => Ok(()),
            Err(count) => Err(IndexerError::rate_limited(
                format!("daily query limit reached ({count}/{limit})"),
                None,
                Some(RateLimitSource::DailyCap),
                None,
            )),
        }
    }

    /// Counts one settled search for the metrics and stores its row.
    async fn record_event(&self, event: SearchEventInput<'_>) {
        self.runtime.calls.record(
            event.indexer_name,
            event.engine,
            event.kind,
            event.outcome,
            Duration::from_millis(event.duration_ms.max(0) as u64),
        );
        let (kind, indexer) = (event.indexer_type, event.indexer_name);
        if let Err(error) = stats::record_event(&self.db, event, self.now()).await {
            tracing::debug!(%error, kind, indexer, "Failed to record indexer search event");
        }
    }

    async fn record_search_event(
        &self,
        record: &crate::configs::IndexerConfigRecord,
        engine: Option<&str>,
        kind: &str,
        result: Result<(), &IndexerError>,
        result_count: usize,
        elapsed: Duration,
    ) {
        let (outcome, error_message) = match result {
            Ok(()) => ("ok", None),
            Err(error) => (error.outcome(), Some(error.to_string())),
        };
        let event = SearchEventInput {
            indexer_id: &record.id,
            indexer_name: &record.name,
            indexer_type: &record.kind,
            engine,
            kind,
            outcome,
            error_message: error_message.as_deref(),
            duration_ms: elapsed.as_millis() as i64,
            network_ms: None,
            http_requests: Some(1),
            result_count: result_count as i64,
        };
        self.record_event(event).await;
    }

    async fn record_cardigann_event(
        &self,
        definition: &crate::entities::cardigann_definitions::Model,
        effort: Effort,
        result: Result<(), &IndexerError>,
        result_count: usize,
        elapsed: Duration,
    ) {
        let id = definition.id.0.to_string();
        let (outcome, error_message) = match result {
            Ok(()) => ("ok", None),
            Err(error) => (error.outcome(), Some(error.to_string())),
        };
        let event = SearchEventInput {
            indexer_id: &id,
            indexer_name: &definition.name,
            indexer_type: "cardigann",
            engine: Some(effort.engine.as_str()),
            kind: "search",
            outcome,
            error_message: error_message.as_deref(),
            duration_ms: elapsed.as_millis() as i64,
            network_ms: effort.network_ms,
            http_requests: effort.http_requests,
            result_count: result_count as i64,
        };
        self.record_event(event).await;
    }

    /// The search event of a target killed at the deadline (`outcome: :deadline`,
    /// no `http_requests`, like Elixir's `Task.async_stream` exit branch).
    async fn record_timeout_event(
        &self,
        target: &Target,
        engine: Option<EngineKind>,
        elapsed: Duration,
    ) {
        let duration_ms = elapsed.as_millis() as i64;
        let id;
        let (indexer_id, indexer_name, indexer_type): (&str, &str, &str) = match target {
            Target::Config(record) => (&record.id, &record.name, &record.kind),
            Target::Cardigann(definition) => {
                id = definition.id.0.to_string();
                (&id, &definition.name, "cardigann")
            }
        };
        let event = SearchEventInput {
            indexer_id,
            indexer_name,
            indexer_type,
            engine: engine.map(EngineKind::as_str),
            kind: "search",
            outcome: "deadline",
            error_message: Some("Timed out"),
            duration_ms,
            network_ms: None,
            http_requests: None,
            result_count: 0,
        };
        self.record_event(event).await;
    }

    // ---- Search filters helpers ----

    /// `Indexers.paused_indexer_list/1`.
    pub async fn paused_indexer_list(&self, id: &str) -> Vec<PausedIndexer> {
        let Ok(record) = self.get_indexer(id).await else {
            return Vec::new();
        };
        if record.kind != "prowlarr" {
            return Vec::new();
        }
        let Ok(config) = AdapterConfig::from_record(&record) else {
            return Vec::new();
        };
        adapters::list_paused_indexers(&self.net(), &config)
            .await
            .unwrap_or_default()
    }

    /// `Indexers.retest_paused_prowlarr_indexers/1`: ask Prowlarr to test each
    /// paused indexer in this config's scope, one at a time, then re-read what
    /// is still paused. Only user actions call this; Prowlarr owns the backoff.
    pub async fn retest_paused_prowlarr_indexers(
        &self,
        id: &str,
    ) -> Result<PausedIndexerRetest, IndexerError> {
        let record = self.get_indexer(id).await?;
        if record.kind != "prowlarr" {
            return Ok(PausedIndexerRetest {
                outcomes: Vec::new(),
                paused: Vec::new(),
            });
        }
        let config = AdapterConfig::from_record(&record)?;
        let net = self.net();
        let paused = adapters::list_paused_indexers(&net, &config).await?;
        let mut outcomes = Vec::with_capacity(paused.len());
        for indexer in &paused {
            let outcome = match adapters::retest_prowlarr_indexer(&net, &config, indexer.id).await {
                Ok(()) => PausedIndexerOutcome::ok(indexer.clone()),
                Err(error) => PausedIndexerOutcome::error(indexer.clone(), error.to_string()),
            };
            outcomes.push(outcome);
        }
        // Not `paused_indexer_list`: its `[]` on error would look like every
        // indexer recovered when Prowlarr could not be read.
        let still_paused = adapters::list_paused_indexers(&net, &config)
            .await
            .map_err(|error| {
                IndexerError::ConnectionFailed(format!(
                    "tests ran, but re-reading Prowlarr's status failed: {error}"
                ))
            })?;
        Ok(PausedIndexerRetest {
            outcomes,
            paused: still_paused,
        })
    }
}

fn reject_too_fresh_nzbs(
    results: Vec<SearchResult>,
    min_post_age_minutes: Option<i32>,
    now: DateTime<Utc>,
) -> Vec<SearchResult> {
    let Some(minutes) = min_post_age_minutes.filter(|m| *m > 0) else {
        return results;
    };
    let cutoff = i64::from(minutes) * 60;
    results
        .into_iter()
        .filter(|result| {
            let is_fresh = result.download_protocol.as_deref() == Some("nzb")
                && result
                    .usenet_date
                    .is_some_and(|posted| (now - posted).num_seconds() < cutoff);
            !is_fresh
        })
        .collect()
}

/// Re-export the config input types for API use.
pub use crate::configs::{
    IndexerConfigInput, IndexerConfigView, TrackerRuleInput, TrackerRuleView,
};
