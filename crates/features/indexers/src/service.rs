//! The `IndexersService`: CRUD, health checks, fan-out search, Cardigann
//! definitions/sync and search stats.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_events::EventBus;
use mydia_http::AppState;
use mydia_net::{Client, Egress};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::adapters::{self, AdapterConfig, SearchOptions};
use crate::configs::{ConfigStore, TrackerRuleRecord};
use crate::definitions::{
    CardigannTestResult, DefinitionFilter, DefinitionView, Definitions, GITHUB_API_BASE, SyncStats,
    cardigann_enabled,
};
use crate::error::{IndexerError, RateLimitSource};
use crate::health::{HealthResult, RateLimitStats, RuntimeState, health_details};
use crate::model::{IndexerSearchError, PausedIndexer, ProwlarrIndexer, SearchResult};
use crate::ranking;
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
}

/// Cheap-to-clone service over the shared state.
#[derive(Clone)]
pub struct IndexersService {
    db: Db,
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    events: EventBus,
    runtime: RuntimeState,
}

impl IndexersService {
    pub fn new(db: Db, config: ConfigHandle, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        let runtime = RuntimeState::new(clock.clone());
        Self {
            db,
            config,
            clock,
            events,
            runtime,
        }
    }

    pub fn from_state(state: &AppState) -> Self {
        if let Some(service) = state.services.get::<IndexersService>() {
            return (*service).clone();
        }
        Self::new(
            state.db.clone(),
            state.config.clone(),
            state.clock.clone(),
            state.events.clone(),
        )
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
        Definitions::new(self.db.clone())
    }

    fn net(&self) -> Client {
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
    pub fn cardigann_engine(&self) -> crate::admin::CardigannEngineStatus {
        crate::admin::cardigann_engine_status(&self.config.current(), self.cardigann_enabled())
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
        crate::sightings::list_trackers(&self.db, &self.configs(), self.now()).await
    }

    pub async fn search_stats_summary(
        &self,
        window: &str,
    ) -> Result<std::collections::HashMap<String, Vec<SearchStatsSummary>>, IndexerError> {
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

    pub fn cardigann_enabled(&self) -> bool {
        cardigann_enabled(&self.config)
    }

    pub async fn test_cardigann_definition(
        &self,
        id: &str,
    ) -> Result<CardigannTestResult, IndexerError> {
        let net = self.net();
        self.definitions()
            .check_definition(&net, id, self.now())
            .await
    }

    pub async fn check_all_cardigann_definitions(
        &self,
    ) -> Result<std::collections::BTreeMap<String, CardigannTestResult>, IndexerError> {
        let net = self.net();
        self.definitions().check_all_enabled(&net, self.now()).await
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
            let set: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
            targets.retain(|target| {
                let id = target.id_string();
                set.contains(id.as_str())
            });
        }
        Ok(targets)
    }

    /// `Indexers.search_all/2`.
    pub async fn search_all(
        &self,
        query: &str,
        opts: &SearchAllOptions,
    ) -> Result<SearchAllResult, IndexerError> {
        let targets = self.targets(opts.indexer_ids.as_deref()).await?;
        if targets.is_empty() {
            return Ok(SearchAllResult {
                results: Vec::new(),
                indexer_errors: Vec::new(),
                indexers_searched: 0,
            });
        }
        let total = targets.len();
        let rules = self
            .configs()
            .list_tracker_rules()
            .await
            .unwrap_or_default();
        let mut all_results = Vec::new();
        let mut errors = Vec::new();
        for target in targets {
            let (name, results, error) = match &target {
                Target::Config(record) => self.search_config(record, query, opts, &rules).await,
                Target::Cardigann(definition) => {
                    self.search_cardigann(definition, query, opts, &rules).await
                }
            };
            if let Some(error) = error {
                errors.push(IndexerSearchError {
                    indexer: name,
                    error: error.message(),
                    error_type: error.kind_name().to_owned(),
                });
            } else {
                all_results.extend(results);
            }
        }
        let _ =
            crate::sightings::record_sightings(&self.db, &self.configs(), &all_results, self.now())
                .await;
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

    async fn search_config(
        &self,
        record: &crate::configs::IndexerConfigRecord,
        query: &str,
        opts: &SearchAllOptions,
        rules: &[TrackerRuleRecord],
    ) -> (String, Vec<SearchResult>, Option<IndexerError>) {
        let start = Instant::now();
        let name = record.name.clone();
        let id = record.id.clone();
        let config = match AdapterConfig::from_record(record) {
            Ok(config) => config,
            Err(error) => {
                self.record_search_event(record, None, "search", Err(&error), 0, start.elapsed())
                    .await;
                return (name, Vec::new(), Some(error));
            }
        };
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
            limit: Some(i64::try_from(opts.max_results).unwrap_or(i64::MAX)),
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
                        Ok(()) => {
                            let timeout = Duration::from_millis(opts.deadline_ms.max(1));
                            match tokio::time::timeout(
                                timeout,
                                adapters::search(&net, &resolved, query, &search_opts),
                            )
                            .await
                            {
                                Ok(result) => result,
                                Err(_) => Err(IndexerError::Timeout(
                                    "Search deadline exceeded".to_owned(),
                                )),
                            }
                        }
                        Err(error) => Err(error),
                    };
                    self.runtime.record_outcome(&id, &name, result)
                }
                Err(error) => Err(error),
            }
        };
        let result = result
            .map(|results| reject_too_fresh_nzbs(results, record.min_post_age_minutes, self.now()));
        self.record_search_event(
            record,
            None,
            "search",
            result.as_ref().map(|_| ()),
            result.as_ref().map_or(0, Vec::len),
            start.elapsed(),
        )
        .await;
        match result {
            Ok(results) => (name, results, None),
            Err(error) => (name, Vec::new(), Some(error)),
        }
    }

    async fn search_cardigann(
        &self,
        definition: &crate::entities::cardigann_definitions::Model,
        query: &str,
        opts: &SearchAllOptions,
        rules: &[TrackerRuleRecord],
    ) -> (String, Vec<SearchResult>, Option<IndexerError>) {
        let start = Instant::now();
        let name = definition.name.clone();
        let id = definition.id.0.to_string();
        let parsed = match crate::cardigann::parse_definition(&definition.definition) {
            Ok(parsed) => parsed,
            Err(error) => {
                self.record_cardigann_event(definition, Err(&error), 0, start.elapsed())
                    .await;
                return (name, Vec::new(), Some(error));
            }
        };
        let config_json = definition
            .config
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .unwrap_or(Value::Null);
        let adapter_config = adapters::cardigann::CardigannConfig {
            name: name.clone(),
            config: config_json,
            active_link: definition.active_link.clone(),
            timeout_ms: adapters::DEFAULT_SEARCH_TIMEOUT_MS,
        };
        let search_opts = SearchOptions {
            categories: opts.categories.clone(),
            limit: Some(i64::try_from(opts.max_results).unwrap_or(i64::MAX)),
            min_seeders: Some(opts.min_seeders),
            interactive: opts.interactive,
            ..SearchOptions::default()
        };
        let result = match self.runtime.gate(&id, &name, Some(3)) {
            Ok(()) => {
                let result = match self.guard_tracker_query(&name, rules) {
                    Ok(()) => {
                        let net = self.net();
                        let timeout = Duration::from_millis(opts.deadline_ms.max(1));
                        match tokio::time::timeout(
                            timeout,
                            adapters::cardigann::search_defined(
                                &net,
                                &parsed,
                                &adapter_config,
                                query,
                                &search_opts,
                            ),
                        )
                        .await
                        {
                            Ok(Ok(outcome)) => {
                                if let Some(link) = outcome.promoted_link {
                                    let _ = self
                                        .definitions()
                                        .set_active_link(definition.id, Some(link), self.now())
                                        .await;
                                }
                                Ok(outcome.results)
                            }
                            Ok(Err(error)) => Err(error),
                            Err(_) => {
                                Err(IndexerError::Timeout("Search deadline exceeded".to_owned()))
                            }
                        }
                    }
                    Err(error) => Err(error),
                };
                self.runtime.record_outcome(&id, &name, result)
            }
            Err(error) => Err(error),
        };
        self.record_cardigann_event(
            definition,
            result.as_ref().map(|_| ()),
            result.as_ref().map_or(0, Vec::len),
            start.elapsed(),
        )
        .await;
        match result {
            Ok(results) => (name, results, None),
            Err(error) => (name, Vec::new(), Some(error)),
        }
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
        if let Err(error) = stats::record_event(&self.db, event, self.now()).await {
            tracing::debug!(%error, "Failed to record indexer search event");
        }
    }

    async fn record_cardigann_event(
        &self,
        definition: &crate::entities::cardigann_definitions::Model,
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
            engine: Some("builtin"),
            kind: "search",
            outcome,
            error_message: error_message.as_deref(),
            duration_ms: elapsed.as_millis() as i64,
            network_ms: None,
            http_requests: Some(1),
            result_count: result_count as i64,
        };
        if let Err(error) = stats::record_event(&self.db, event, self.now()).await {
            tracing::debug!(%error, "Failed to record Cardigann search event");
        }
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

/// Helper returning a cloneable service for workers/tests.
pub fn service_from_state(state: &AppState) -> IndexersService {
    IndexersService::from_state(state)
}

/// Re-export the config input types for API use.
pub use crate::configs::{
    IndexerConfigInput, IndexerConfigView, TrackerRuleInput, TrackerRuleView,
};
