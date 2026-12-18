//! Indexers slice workers and cron entries
//! (`Mydia.Jobs.DefinitionSync`, `CardigannHealthCheck`,
//! `IndexerStatsCleanup`, `MovieSearch`, `TVShowSearch`, `UpgradeSweep`,
//! `UpgradeFinalize`).

use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Utc};
use mydia_http::AppState;
use mydia_jobs::{
    CronEntry, Job, JobState, NewJob, Outcome, Unique, UniqueField, UniqueStates, Worker, WorkerDef,
};
use mydia_library::Library;
use mydia_library::api_items::{ApiEpisode, ApiItem};
use mydia_library::filter::{CmpOp, FilterValue, ItemField, ItemPredicate, ItemQuery};
use mydia_library::hooks::DownloadActivity;
use mydia_library::listing::Status;
use mydia_quality::MediaType;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::backoff::{BackoffInfo, SearchBackoffs};
use crate::grab_delay::GrabDecision;
use crate::hooks::{DownloadGrab, GrabTarget, ReleaseBlacklist, UpgradeFinalize};
use crate::ranking::{self, RankedResult, RankingOptions};
use crate::search_events::{self, EventTarget};
use crate::selection::{self, ItemRankingInput};
use crate::service::{IndexersService, SearchAllOptions};

pub const DEFINITION_SYNC: WorkerDef = WorkerDef::new("Mydia.Jobs.DefinitionSync")
    .queue("maintenance")
    .max_attempts(3)
    .unique(Unique::new().infinity().states(UniqueStates::Incomplete));

pub const CARDIGANN_HEALTH_CHECK: WorkerDef = WorkerDef::new("Mydia.Jobs.CardigannHealthCheck")
    .queue("maintenance")
    .max_attempts(3);

pub const INDEXER_STATS_CLEANUP: WorkerDef = WorkerDef::new("Mydia.Jobs.IndexerStatsCleanup")
    .queue("maintenance")
    .max_attempts(3);

pub const MOVIE_SEARCH: WorkerDef = WorkerDef::new("Mydia.Jobs.MovieSearch")
    .queue("search")
    .max_attempts(3)
    .unique(Unique::new().period(60).fields(&[UniqueField::Args]));

pub const TV_SHOW_SEARCH: WorkerDef = WorkerDef::new("Mydia.Jobs.TVShowSearch")
    .queue("search")
    .max_attempts(3)
    .unique(Unique::new().period(60).fields(&[UniqueField::Args]));

pub const UPGRADE_SWEEP: WorkerDef = WorkerDef::new("Mydia.Jobs.UpgradeSweep")
    .queue("search")
    .max_attempts(3)
    .unique(
        Unique::new()
            .period(3600)
            .fields(&[UniqueField::Worker, UniqueField::Args])
            .states(UniqueStates::Incomplete),
    );

pub const UPGRADE_FINALIZE: WorkerDef = WorkerDef::new("Mydia.Jobs.UpgradeFinalize")
    .queue("media")
    .max_attempts(5)
    .unique(Unique::new().period(3600).keys(&["media_file_id"]))
    .not_enqueued("Mydia.Upgrades is not ported, so no upgrade grab enqueues the finalize step");

/// States a grab-delay re-check remains unique over (`SearchDeferral.defer/6`).
const RECHECK_UNIQUE_STATES: &[JobState] = &[JobState::Scheduled, JobState::Available];
/// `SearchDeferral`'s slack: run just after the delay ends.
const RECHECK_SLACK_SECONDS: i64 = 60;

// ---- DefinitionSync ----

pub struct DefinitionSyncWorker {
    state: AppState,
}

impl DefinitionSyncWorker {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[mydia_jobs::async_trait]
impl Worker for DefinitionSyncWorker {
    fn def(&self) -> &WorkerDef {
        &DEFINITION_SYNC
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let service = IndexersService::from_state(&self.state);
        if !service.cardigann_enabled() {
            tracing::debug!("[DefinitionSyncJob] Skipping sync - Cardigann feature disabled");
            return Outcome::Ok;
        }
        let limit = job
            .arg("limit")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok());
        match service.sync_definitions(limit).await {
            Ok(stats) => {
                tracing::info!(?stats, "[DefinitionSyncJob] Sync completed successfully");
                Outcome::Ok
            }
            Err(error) => {
                tracing::error!(%error, "[DefinitionSyncJob] Sync failed");
                Outcome::Error(error.to_string())
            }
        }
    }
}

// ---- CardigannHealthCheck ----

pub struct CardigannHealthCheckWorker {
    state: AppState,
}

impl CardigannHealthCheckWorker {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[mydia_jobs::async_trait]
impl Worker for CardigannHealthCheckWorker {
    fn def(&self) -> &WorkerDef {
        &CARDIGANN_HEALTH_CHECK
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let service = IndexersService::from_state(&self.state);
        if !service.cardigann_enabled() {
            tracing::debug!("[CardigannHealthCheckJob] Skipping - Cardigann feature disabled");
            return Outcome::Ok;
        }
        if let Some(definition_id) = job.arg("definition_id").and_then(Value::as_str) {
            tracing::info!(
                definition_id,
                "[CardigannHealthCheckJob] Checking health for indexer"
            );
            return match service.test_cardigann_definition(definition_id).await {
                Ok(result) => {
                    if result.success {
                        tracing::info!(
                            definition_id,
                            status = %result.status,
                            "[CardigannHealthCheckJob] Indexer healthy"
                        );
                    } else {
                        tracing::warn!(
                            definition_id,
                            status = %result.status,
                            error = ?result.error,
                            "[CardigannHealthCheckJob] Indexer unhealthy"
                        );
                    }
                    Outcome::Ok
                }
                Err(error) => Outcome::Error(error.to_string()),
            };
        }
        match service.check_all_cardigann_definitions().await {
            Ok(results) => {
                let total = results.len();
                let successful = results.values().filter(|r| r.success).count();
                tracing::info!(
                    total,
                    successful,
                    failed = total - successful,
                    "[CardigannHealthCheckJob] Health checks completed"
                );
                for (id, result) in results {
                    if !result.success {
                        tracing::warn!(
                            definition_id = id,
                            status = %result.status,
                            error = ?result.error,
                            "[CardigannHealthCheckJob] Indexer unhealthy"
                        );
                    }
                }
                Outcome::Ok
            }
            Err(error) => Outcome::Error(error.to_string()),
        }
    }
}

// ---- IndexerStatsCleanup ----

pub struct IndexerStatsCleanupWorker {
    state: AppState,
}

impl IndexerStatsCleanupWorker {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[mydia_jobs::async_trait]
impl Worker for IndexerStatsCleanupWorker {
    fn def(&self) -> &WorkerDef {
        &INDEXER_STATS_CLEANUP
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        match IndexersService::from_state(&self.state)
            .prune_search_stats()
            .await
        {
            Ok(deleted) => {
                tracing::info!(
                    deleted_count = deleted,
                    "Indexer search stats cleanup completed"
                );
                Outcome::Ok
            }
            Err(error) => Outcome::Error(error.to_string()),
        }
    }
}

// ---- Shared search-job helpers ----

fn service_and_library(state: &AppState) -> (IndexersService, Library) {
    (
        IndexersService::from_state(state),
        Library::from_state(state),
    )
}

fn configured_min_seeders(state: &AppState) -> i64 {
    let config = state.config.current();
    config
        .resolve(
            "downloads.min_seeders",
            &mydia_config::SettingKind::Int,
            &["AUTO_SEARCH_MIN_SEEDERS"],
        )
        .value
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
}

/// `MinimumAvailability.global_level/0`: `media.minimum_availability`,
/// defaulting to `released`.
fn configured_minimum_availability(state: &AppState) -> String {
    match state
        .config
        .current()
        .typed(&mydia_library::settings::MINIMUM_AVAILABILITY)
    {
        Some(Value::String(level)) => level,
        _ => "released".to_owned(),
    }
}

fn background_options(min_seeders: i64) -> SearchAllOptions {
    SearchAllOptions {
        min_seeders,
        ..SearchAllOptions::background()
    }
}

fn monitored_kind_predicate(kind: &str) -> ItemPredicate {
    ItemPredicate::And(vec![
        ItemPredicate::Cmp(
            ItemField::Type,
            CmpOp::Eq,
            FilterValue::Text(kind.to_owned()),
        ),
        ItemPredicate::Cmp(ItemField::Monitored, CmpOp::Eq, FilterValue::Bool(true)),
    ])
}

async fn load_items(library: &Library, kind: &str) -> Result<Vec<ApiItem>, String> {
    let query = ItemQuery::new(monitored_kind_predicate(kind));
    let ids = library
        .filter_item_ids(None, &query)
        .await
        .map_err(|e| e.to_string())?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    library.api_items(&ids).await.map_err(|e| e.to_string())
}

/// Job arguments shared by `MovieSearch` and `TVShowSearch`
/// (`Args.parse/1`).
#[derive(Debug, Clone, Default)]
struct SearchArgs {
    mode: String,
    min_seeders: Option<i64>,
    size_range: Option<(Option<i64>, Option<i64>)>,
    blocked_tags: Vec<String>,
    preferred_tags: Vec<String>,
    bypass_delay: bool,
    recheck: bool,
    ignore_availability: bool,
}

impl SearchArgs {
    fn parse(job: &Job) -> Self {
        let raw = job.args.as_object();
        let get = |key: &str| raw.and_then(|map| map.get(key));
        let list = |key: &str| -> Vec<String> {
            get(key)
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        let size_range = get("size_range").and_then(|value| {
            let pair = value.as_array()?;
            if pair.len() != 2 {
                return None;
            }
            Some((pair[0].as_i64(), pair[1].as_i64()))
        });
        Self {
            mode: get("mode").and_then(Value::as_str).unwrap_or("").to_owned(),
            min_seeders: get("min_seeders").and_then(Value::as_i64),
            size_range,
            blocked_tags: list("blocked_tags"),
            preferred_tags: list("preferred_tags"),
            bypass_delay: get("bypass_delay").and_then(Value::as_bool) == Some(true),
            recheck: get("recheck").and_then(Value::as_bool) == Some(true),
            ignore_availability: get("ignore_availability").and_then(Value::as_bool) == Some(true),
        }
    }
}

/// One automatic search unit (a movie, an episode or a season pack) and its
/// ranking/selection inputs.
struct SearchContext<'a> {
    media: &'a ApiItem,
    episode: Option<&'a ApiEpisode>,
    media_type: MediaType,
    query: String,
    grab_target: GrabTarget,
    backoff_resource: (&'a str, Uuid, Option<i32>),
    expected_season: Option<u32>,
    expected_episode: Option<u32>,
    episode_count: Option<u32>,
    season_number: Option<i32>,
    search_type: Option<&'a str>,
    include_all_results: bool,
    episodes_included: Option<usize>,
    recheck_worker: &'static WorkerDef,
    recheck_args: Value,
    args: &'a SearchArgs,
    /// Backoff applies only to `all_monitored` sweeps; a search the user
    /// starts is neither skipped by backoff nor records one.
    record_backoff: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchAttempt {
    Grabbed,
    Deferred,
    NoResults,
    NoPacks,
    RateLimited,
    Duplicate,
}

/// Search one target, apply blacklist/profile ranking/grab delay and grab.
fn event_target<'a>(ctx: &'a SearchContext<'a>) -> EventTarget<'a> {
    EventTarget {
        media: ctx.media,
        episode: ctx.episode,
        season_number: ctx.season_number,
    }
}

async fn record_failure(
    events: &mydia_events::EventBus,
    backoffs: &SearchBackoffs,
    target: &EventTarget<'_>,
    ctx: &SearchContext<'_>,
    reason: &str,
    now: DateTime<Utc>,
) {
    let (resource_type, resource_id, season_number) = ctx.backoff_resource;
    match backoffs
        .record_failure(resource_type, resource_id, reason, season_number, now)
        .await
    {
        Ok(model) => {
            let info = BackoffInfo::from(model);
            tracing::info!(
                resource_type,
                %resource_id,
                failure_count = info.failure_count,
                reason,
                "Applied search backoff"
            );
            search_events::search_backoff_applied(events, target, reason, &info);
        }
        Err(error) => {
            tracing::error!(%error, resource_type, "Failed to record search backoff");
        }
    }
}

async fn reset_backoff(
    events: &mydia_events::EventBus,
    backoffs: &SearchBackoffs,
    target: &EventTarget<'_>,
    ctx: &SearchContext<'_>,
) {
    let (resource_type, resource_id, season_number) = ctx.backoff_resource;
    let previous = match backoffs
        .info(resource_type, resource_id, season_number)
        .await
    {
        Ok(info) => info,
        Err(error) => {
            tracing::warn!(%error, "Could not read search backoff before reset");
            None
        }
    };
    if let Err(error) = backoffs
        .reset(resource_type, resource_id, season_number)
        .await
    {
        tracing::warn!(%error, "Could not reset search backoff");
        return;
    }
    if let Some(previous) = previous {
        tracing::info!(
            resource_type,
            %resource_id,
            previous_failure_count = previous.failure_count,
            "Reset search backoff"
        );
        search_events::search_backoff_reset(events, target, previous.failure_count);
    }
}

fn iso_time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}

async fn defer_grab(
    state: &AppState,
    ctx: &SearchContext<'_>,
    target: &EventTarget<'_>,
    until: DateTime<Utc>,
    best: &RankedResult,
    results_count: usize,
) {
    let schedule_at = until + chrono::Duration::seconds(RECHECK_SLACK_SECONDS);
    let mut emit_event = true;

    if let Some(jobs) = state.services.get::<mydia_jobs::Jobs>() {
        let job: NewJob = ctx
            .recheck_worker
            .new_job(ctx.recheck_args.clone())
            .scheduled_at(schedule_at)
            .unique(
                Unique::new()
                    .infinity()
                    .fields(&[UniqueField::Worker, UniqueField::Args])
                    .states(UniqueStates::List(RECHECK_UNIQUE_STATES)),
            );
        match jobs.insert(job).await {
            Ok(inserted) => emit_event = !inserted.conflict,
            Err(error) => {
                tracing::warn!(%error, "Failed to schedule grab-delay re-check");
            }
        }
    } else {
        tracing::debug!("Jobs service unavailable; grab-delay re-check not scheduled");
    }

    tracing::info!(
        media_item_id = %ctx.media.id,
        title = %ctx.media.title,
        result_title = %best.result.title,
        grab_after = %iso_time(until),
        "Holding automatic grab until the grab delay passes"
    );

    if !emit_event {
        tracing::debug!("Grab-delay re-check already scheduled");
        return;
    }

    let mut metadata = Map::new();
    metadata.insert("query".to_owned(), json!(ctx.query));
    metadata.insert("results_count".to_owned(), json!(results_count));
    metadata.insert("selected_release".to_owned(), json!(best.result.title));
    metadata.insert("score".to_owned(), json!(best.score));
    metadata.insert("grab_after".to_owned(), json!(iso_time(until)));
    if let Some(season_number) = ctx.season_number {
        metadata.insert("season_number".to_owned(), json!(season_number));
    }
    search_events::search_deferred(state_events(state), target, Value::Object(metadata));
}

fn state_events(state: &AppState) -> &mydia_events::EventBus {
    &state.events
}

/// Search one target and apply blacklist, ranking, grab delay and backoff.
async fn search_and_grab(
    state: &AppState,
    service: &IndexersService,
    ctx: &SearchContext<'_>,
) -> Result<SearchAttempt, String> {
    let now = service.now();
    let backoffs = SearchBackoffs::new(service.db().clone());
    let min_seeders = ctx
        .args
        .min_seeders
        .unwrap_or_else(|| configured_min_seeders(state));
    let opts = background_options(min_seeders);
    let response = service
        .search_all(&ctx.query, &opts)
        .await
        .map_err(|e| e.to_string())?;
    let target = event_target(ctx);

    if response.results.is_empty() {
        let rate_limited = response.deferred_by_rate_limits();
        if !rate_limited {
            if ctx.record_backoff {
                record_failure(
                    state_events(state),
                    &backoffs,
                    &target,
                    ctx,
                    "no_results",
                    now,
                )
                .await;
            }
            let mut metadata = Map::new();
            metadata.insert("query".to_owned(), json!(ctx.query));
            metadata.insert(
                "indexers_searched".to_owned(),
                json!(response.indexers_searched),
            );
            if let Some(season_number) = ctx.season_number {
                metadata.insert("season_number".to_owned(), json!(season_number));
            }
            if let Some(search_type) = ctx.search_type {
                metadata.insert("search_type".to_owned(), json!(search_type));
            }
            search_events::search_no_results(state_events(state), &target, Value::Object(metadata));
        }
        return Ok(if rate_limited {
            SearchAttempt::RateLimited
        } else {
            SearchAttempt::NoResults
        });
    }

    let mut results = response.results;
    if let Some(season) = season_pack_season(ctx) {
        let all_results = std::mem::take(&mut results);
        let filtered: Vec<_> = all_results
            .iter()
            .filter(|result| season_pack_title(&result.title, season))
            .cloned()
            .collect();
        if filtered.is_empty() {
            let mut metadata = Map::new();
            metadata.insert("query".to_owned(), json!(ctx.query));
            metadata.insert("results_count".to_owned(), json!(all_results.len()));
            metadata.insert("season_number".to_owned(), json!(season));
            metadata.insert("search_type".to_owned(), json!("season_pack"));
            metadata.insert(
                "filter_stats".to_owned(),
                season_pack_filter_stats(&all_results, season),
            );
            search_events::search_filtered_out(
                state_events(state),
                &target,
                Value::Object(metadata),
            );
            return Ok(SearchAttempt::NoPacks);
        }
        results = filtered;
    }
    if let Some(blacklist) = state.services.get::<dyn ReleaseBlacklist>() {
        results = blacklist
            .reject(results)
            .await
            .map_err(|e| format!("release blacklist filtering failed: {e}"))?;
    } else {
        tracing::debug!("ReleaseBlacklist hook is not registered; blacklist filtering skipped");
    }
    let results_count = results.len();

    let ranking_opts: RankingOptions = selection::build_ranking_options(ItemRankingInput {
        state,
        media_item: ctx.media,
        media_type: ctx.media_type,
        search_query: ctx.query.clone(),
        min_seeders,
        size_range: ctx.args.size_range,
        expected_season: ctx.expected_season,
        expected_episode: ctx.expected_episode,
        episode_count: ctx.episode_count,
        blocked_tags: ctx.args.blocked_tags.clone(),
        preferred_tags: ctx.args.preferred_tags.clone(),
    })
    .await;

    let candidates = results;
    let (decision, _ranked) = selection::select_release(
        candidates.clone(),
        &ranking_opts,
        now,
        ctx.args.bypass_delay,
    );

    match decision {
        GrabDecision::None => {
            tracing::warn!(
                media_item_id = %ctx.media.id,
                title = %ctx.media.title,
                total_results = results_count,
                "No suitable results after ranking"
            );
            if ctx.record_backoff {
                record_failure(
                    state_events(state),
                    &backoffs,
                    &target,
                    ctx,
                    "all_filtered",
                    now,
                )
                .await;
            }
            let mut metadata = Map::new();
            metadata.insert("query".to_owned(), json!(ctx.query));
            metadata.insert("results_count".to_owned(), json!(results_count));
            metadata.insert(
                "filter_stats".to_owned(),
                ranking::build_filter_stats(&candidates, &ranking_opts),
            );
            if let Some(season_number) = ctx.season_number {
                metadata.insert("season_number".to_owned(), json!(season_number));
            }
            if let Some(search_type) = ctx.search_type {
                metadata.insert("search_type".to_owned(), json!(search_type));
            }
            search_events::search_filtered_out(
                state_events(state),
                &target,
                Value::Object(metadata),
            );
            Ok(SearchAttempt::NoResults)
        }
        GrabDecision::Wait { until, best } => {
            defer_grab(state, ctx, &target, until, &best, results_count).await;
            Ok(SearchAttempt::Deferred)
        }
        GrabDecision::Grab(best) => {
            tracing::info!(
                media_item_id = %ctx.media.id,
                title = %ctx.media.title,
                result_title = %best.result.title,
                score = best.score,
                breakdown = ?best.breakdown,
                "Selected best result"
            );
            let mut metadata = Map::new();
            metadata.insert("query".to_owned(), json!(ctx.query));
            metadata.insert("results_count".to_owned(), json!(results_count));
            metadata.insert("selected_release".to_owned(), json!(best.result.title));
            metadata.insert("score".to_owned(), json!(best.score));
            metadata.insert(
                "breakdown".to_owned(),
                serde_json::to_value(&best.breakdown).unwrap_or(Value::Null),
            );
            metadata.extend(selection::audio_event_fields(&ranking_opts));
            if let Some(search_type) = ctx.search_type {
                metadata.insert("search_type".to_owned(), json!(search_type));
            }
            if let Some(season_number) = ctx.season_number {
                metadata.insert("season_number".to_owned(), json!(season_number));
            }
            if let Some(count) = ctx.episodes_included {
                metadata.insert("episodes_included".to_owned(), json!(count));
            }
            if ctx.include_all_results {
                metadata.insert(
                    "all_results".to_owned(),
                    ranking::build_filter_stats(&candidates, &ranking_opts),
                );
            }
            search_events::search_completed(state_events(state), &target, Value::Object(metadata));

            let grab = state
                .services
                .get::<dyn DownloadGrab>()
                .ok_or_else(|| "DownloadGrab hook is not registered".to_owned())?;
            match grab.initiate(&best.result, &ctx.grab_target).await {
                Ok(()) => {
                    if ctx.record_backoff {
                        reset_backoff(state_events(state), &backoffs, &target, ctx).await;
                    }
                    Ok(SearchAttempt::Grabbed)
                }
                Err(reason) => {
                    tracing::error!(
                        media_item_id = %ctx.media.id,
                        title = %ctx.media.title,
                        result_title = %best.result.title,
                        %reason,
                        "Failed to initiate download"
                    );
                    let mut failure_metadata = Map::new();
                    failure_metadata.insert("query".to_owned(), json!(ctx.query));
                    failure_metadata.insert("results_count".to_owned(), json!(results_count));
                    failure_metadata
                        .insert("selected_release".to_owned(), json!(best.result.title));
                    failure_metadata.insert("score".to_owned(), json!(best.score));
                    if let Some(season_number) = ctx.season_number {
                        failure_metadata.insert("season_number".to_owned(), json!(season_number));
                    }
                    if let Some(search_type) = ctx.search_type {
                        failure_metadata.insert("search_type".to_owned(), json!(search_type));
                    }
                    search_events::download_initiation_failed(
                        state_events(state),
                        &target,
                        &reason,
                        Value::Object(failure_metadata),
                    );
                    Ok(if reason.contains("duplicate_download") {
                        SearchAttempt::Duplicate
                    } else {
                        SearchAttempt::NoResults
                    })
                }
            }
        }
    }
}

fn movie_query(item: &ApiItem) -> String {
    match item.year {
        Some(year) => format!("{} {year}", item.title),
        None => item.title.clone(),
    }
}

fn season_query(title: &str, season: u32) -> String {
    format!("{title} S{season:02}")
}

fn episode_query(title: &str, season: u32, episode: u32) -> String {
    format!("{title} S{season:02}E{episode:02}")
}

fn recheck_args_episode(episode_id: Uuid) -> Value {
    json!({"mode": "specific", "episode_id": episode_id, "recheck": true})
}

fn recheck_args_season(show_id: Uuid, season_number: i32) -> Value {
    json!({
        "mode": "season",
        "media_item_id": show_id,
        "season_number": season_number,
        "recheck": true,
    })
}

fn is_download_grab_wiring_error(error: &str) -> bool {
    error.contains("DownloadGrab hook is not registered")
}

// ---- MovieSearch ----

pub struct MovieSearchWorker {
    state: AppState,
}

impl MovieSearchWorker {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    async fn search_movie(
        &self,
        movie: &ApiItem,
        service: &IndexersService,
        target: GrabTarget,
        resource: (&'static str, Uuid, Option<i32>),
        args: &SearchArgs,
        record_backoff: bool,
    ) -> Result<SearchAttempt, String> {
        let query = movie_query(movie);
        tracing::info!(
            media_item_id = %movie.id,
            title = %movie.title,
            query = %query,
            "Searching for movie"
        );
        let recheck_args = json!({
            "mode": "specific",
            "media_item_id": movie.id,
            "recheck": true,
        });
        let ctx = SearchContext {
            media: movie,
            episode: None,
            media_type: MediaType::Movie,
            query,
            grab_target: target,
            backoff_resource: resource,
            expected_season: None,
            expected_episode: None,
            episode_count: None,
            season_number: None,
            search_type: None,
            include_all_results: false,
            episodes_included: None,
            recheck_worker: &MOVIE_SEARCH,
            recheck_args,
            args,
            record_backoff,
        };
        search_and_grab(&self.state, service, &ctx).await
    }
}

#[mydia_jobs::async_trait]
impl Worker for MovieSearchWorker {
    fn def(&self) -> &WorkerDef {
        &MOVIE_SEARCH
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let (service, library) = service_and_library(&self.state);
        let args = SearchArgs::parse(job);
        match args.mode.as_str() {
            "all_monitored" => {
                let movies = match load_items(&library, "movie").await {
                    Ok(items) => items,
                    Err(error) => return Outcome::Error(error),
                };
                let now = service.now();
                let global = configured_minimum_availability(&self.state);
                let ids: Vec<Uuid> = movies.iter().map(|item| item.id).collect();
                let availability = match library
                    .availability_statuses(&ids, &global, now.date_naive())
                    .await
                {
                    Ok(map) => map,
                    Err(error) => return Outcome::Error(error.to_string()),
                };
                let backoffs = SearchBackoffs::new(service.db().clone());
                let mut candidates = Vec::new();
                for item in movies {
                    if !(item.monitored
                        && item.status.file_count.unwrap_or(0) == 0
                        && !matches!(item.status.state, Status::Downloaded | Status::Downloading))
                    {
                        continue;
                    }
                    if !availability
                        .get(&item.id)
                        .is_some_and(|status| status.available)
                    {
                        continue;
                    }
                    match backoffs.eligible("movie", item.id, None, now).await {
                        Ok(true) => candidates.push(item),
                        Ok(false) => {
                            tracing::info!(media_item_id = %item.id, "Skipping movie in backoff");
                        }
                        Err(error) => return Outcome::Error(error.to_string()),
                    }
                }
                tracing::info!(
                    total_count = candidates.len(),
                    "Starting automatic search for all monitored movies"
                );
                for movie in candidates {
                    let target = GrabTarget {
                        media_item_id: Some(movie.id),
                        episode_id: None,
                        season_number: None,
                        episode_ids: Vec::new(),
                    };
                    match self
                        .search_movie(
                            &movie,
                            &service,
                            target,
                            ("movie", movie.id, None),
                            &args,
                            true,
                        )
                        .await
                    {
                        Ok(_) => {}
                        Err(error) if is_download_grab_wiring_error(&error) => {
                            return Outcome::Error(error);
                        }
                        Err(error) => {
                            tracing::warn!(media_item_id = %movie.id, %error, "Movie search failed");
                        }
                    }
                }
                Outcome::Ok
            }
            "specific" => {
                let Some(id) = job
                    .arg("media_item_id")
                    .and_then(Value::as_str)
                    .and_then(|v| Uuid::parse_str(v).ok())
                else {
                    return Outcome::Error("Invalid media_item_id".to_owned());
                };
                let items = match library.api_items(&[id]).await {
                    Ok(items) => items,
                    Err(error) => return Outcome::Error(error.to_string()),
                };
                let Some(movie) = items.into_iter().next() else {
                    return Outcome::Error("Media item not found".to_owned());
                };
                if movie.kind != "movie" {
                    return Outcome::Error("Invalid media type for movie search".to_owned());
                }
                if args.recheck && !movie.monitored {
                    tracing::info!(media_item_id = %id, "Skipping grab-delay re-check - movie is no longer monitored");
                    return Outcome::Ok;
                }
                if !args.ignore_availability {
                    let global = configured_minimum_availability(&self.state);
                    let today = service.now().date_naive();
                    let status = match library.availability_status(movie.id, &global, today).await {
                        Ok(status) => status,
                        Err(error) => return Outcome::Error(error.to_string()),
                    };
                    if let Some(status) = status
                        && !status.available
                    {
                        tracing::info!(
                            media_item_id = %movie.id,
                            level = %status.level,
                            eligible_on = ?status.eligible_on,
                            "Skipping search - movie is not available yet"
                        );
                        search_events::skipped_unavailable(
                            &self.state.events,
                            &movie,
                            &status.level,
                            status.eligible_on,
                        );
                        return Outcome::Ok;
                    }
                }
                let target = GrabTarget {
                    media_item_id: Some(movie.id),
                    episode_id: None,
                    season_number: None,
                    episode_ids: Vec::new(),
                };
                match self
                    .search_movie(
                        &movie,
                        &service,
                        target,
                        ("movie", movie.id, None),
                        &args,
                        false,
                    )
                    .await
                {
                    Ok(_) => Outcome::Ok,
                    Err(error) => Outcome::Error(error),
                }
            }
            "upgrade" => {
                // SIMPLIFIED(job:Mydia.Jobs.MovieSearch): upgrade mode needs Mydia.Upgrades
                // candidate filtering and grab metadata (Phase 4 library/quality wiring).
                Outcome::Error(
                    "MovieSearch upgrade mode requires Mydia.Upgrades, which is not ported in this wave"
                        .to_owned(),
                )
            }
            other => Outcome::Error(format!("Unsupported mode: {other}")),
        }
    }
}

// ---- TVShowSearch ----

pub struct TVShowSearchWorker {
    state: AppState,
}

impl TVShowSearchWorker {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    async fn search_episode(
        &self,
        show: &ApiItem,
        episode: &ApiEpisode,
        service: &IndexersService,
        args: &SearchArgs,
        include_all_results: bool,
        record_backoff: bool,
    ) -> Result<SearchAttempt, String> {
        let query = episode_query(
            &show.title,
            episode.season_number.max(0) as u32,
            episode.episode_number.max(0) as u32,
        );
        tracing::info!(
            episode_id = %episode.id,
            show = %show.title,
            season = episode.season_number,
            episode = episode.episode_number,
            query = %query,
            "Searching for episode"
        );
        let ctx = SearchContext {
            media: show,
            episode: Some(episode),
            media_type: MediaType::Episode,
            query,
            grab_target: GrabTarget {
                media_item_id: Some(show.id),
                episode_id: Some(episode.id),
                season_number: Some(episode.season_number),
                episode_ids: Vec::new(),
            },
            backoff_resource: ("episode", episode.id, None),
            expected_season: Some(episode.season_number.max(0) as u32),
            expected_episode: Some(episode.episode_number.max(0) as u32),
            episode_count: None,
            season_number: Some(episode.season_number),
            search_type: None,
            include_all_results,
            episodes_included: None,
            recheck_worker: &TV_SHOW_SEARCH,
            recheck_args: recheck_args_episode(episode.id),
            args,
            record_backoff,
        };
        search_and_grab(&self.state, service, &ctx).await
    }

    async fn search_season_pack(
        &self,
        show: &ApiItem,
        season_number: i32,
        episodes: &[&ApiEpisode],
        service: &IndexersService,
        args: &SearchArgs,
        record_backoff: bool,
    ) -> Result<SearchAttempt, String> {
        let query = season_query(&show.title, season_number.max(0) as u32);
        let episodes_included = episodes.len();
        let episode_ids: Vec<Uuid> = episodes.iter().map(|episode| episode.id).collect();
        let today = service.now().date_naive();
        let episode_count = aired_season_pack_episode_count(show, season_number, today);
        tracing::info!(
            media_item_id = %show.id,
            title = %show.title,
            season_number,
            query = %query,
            "Searching for season pack"
        );
        let ctx = SearchContext {
            media: show,
            episode: None,
            media_type: MediaType::Episode,
            query,
            grab_target: GrabTarget {
                media_item_id: Some(show.id),
                episode_id: None,
                season_number: Some(season_number),
                episode_ids,
            },
            backoff_resource: ("season", show.id, Some(season_number)),
            expected_season: Some(season_number.max(0) as u32),
            expected_episode: None,
            episode_count: (episode_count > 0).then_some(episode_count as u32),
            season_number: Some(season_number),
            search_type: Some("season_pack"),
            include_all_results: true,
            episodes_included: Some(episodes_included),
            recheck_worker: &TV_SHOW_SEARCH,
            recheck_args: recheck_args_season(show.id, season_number),
            args,
            record_backoff,
        };
        search_and_grab(&self.state, service, &ctx).await
    }

    async fn search_show(
        &self,
        show: &ApiItem,
        service: &IndexersService,
        season_filter: Option<i32>,
        args: &SearchArgs,
        all_monitored: bool,
        force_season_pack: bool,
    ) -> Result<ShowOutcome, String> {
        let mut outcome = ShowOutcome::default();
        if !show.monitored {
            return Ok(outcome);
        }
        let today = service.now().date_naive();
        let episode_ids: Vec<Uuid> = show.episodes.iter().map(|episode| episode.id).collect();
        let with_files = match Library::from_state(&self.state)
            .episodes_with_files(&episode_ids)
            .await
        {
            Ok(episodes) => episodes,
            Err(error) => {
                tracing::warn!(%error, "Could not read episode files for TV search");
                std::collections::HashSet::new()
            }
        };
        let active_episodes = match self.state.services.get::<dyn DownloadActivity>() {
            Some(hook) => match hook.in_flight_episodes(&episode_ids).await {
                Ok(episodes) => episodes,
                Err(error) => {
                    tracing::warn!(%error, "Could not read active downloads for TV search");
                    std::collections::HashSet::new()
                }
            },
            None => std::collections::HashSet::new(),
        };
        let in_backoff = if all_monitored {
            let backoffs = SearchBackoffs::new(service.db().clone());
            match backoffs.list_in_backoff("episode", service.now()).await {
                Ok(rows) => rows
                    .into_iter()
                    .map(|row| row.resource_id.0)
                    .collect::<std::collections::HashSet<_>>(),
                Err(error) => {
                    tracing::warn!(%error, "Could not read episode search backoffs");
                    std::collections::HashSet::new()
                }
            }
        } else {
            std::collections::HashSet::new()
        };
        let mut seasons: std::collections::BTreeMap<i32, Vec<&ApiEpisode>> =
            std::collections::BTreeMap::new();
        for episode in &show.episodes {
            if !episode.monitored || episode.has_file || with_files.contains(&episode.id) {
                continue;
            }
            if all_monitored && episode.season_number == 0 {
                continue;
            }
            if !episode.air_date.is_some_and(|date| date <= today) {
                continue;
            }
            if active_episodes.contains(&episode.id) || in_backoff.contains(&episode.id) {
                continue;
            }
            if let Some(filter) = season_filter
                && episode.season_number != filter
            {
                continue;
            }
            seasons
                .entry(episode.season_number)
                .or_default()
                .push(episode);
        }
        for (season_number, missing) in seasons {
            let total = show
                .episodes
                .iter()
                .filter(|episode| episode.season_number == season_number)
                .count()
                .max(missing.len());
            let prefer_pack =
                force_season_pack || (missing.len() as f64 / total.max(1) as f64) * 100.0 >= 70.0;
            let mut fallback = !prefer_pack;
            if prefer_pack {
                match self
                    .search_season_pack(show, season_number, &missing, service, args, all_monitored)
                    .await
                {
                    Ok(
                        SearchAttempt::Grabbed
                        | SearchAttempt::Deferred
                        | SearchAttempt::RateLimited
                        | SearchAttempt::Duplicate,
                    ) => {
                        outcome.searches += 1;
                    }
                    Ok(SearchAttempt::NoResults | SearchAttempt::NoPacks) => {
                        outcome.searches += 1;
                        fallback = true;
                    }
                    Err(error) => outcome.errors.push(error),
                }
            }
            if fallback {
                for episode in missing {
                    match self
                        .search_episode(show, episode, service, args, true, all_monitored)
                        .await
                    {
                        Ok(_) => outcome.searches += 1,
                        Err(error) => outcome.errors.push(error),
                    }
                }
            }
        }
        Ok(outcome)
    }
}

static EPISODE_MARKER_RE: LazyLock<Option<regex::Regex>> =
    LazyLock::new(|| regex::Regex::new(r"E\d{2}").ok());

/// `TVShowSearch.season_pack?/2`: the season marker, and no episode marker.
fn season_pack_title(title: &str, season_number: u32) -> bool {
    let marker = format!("S{season_number:02}");
    let upper = title.to_uppercase();
    upper.contains(marker.as_str())
        && !EPISODE_MARKER_RE
            .as_ref()
            .is_some_and(|regex| regex.is_match(&upper))
}

fn season_pack_season(ctx: &SearchContext<'_>) -> Option<u32> {
    if ctx.search_type != Some("season_pack") {
        return None;
    }
    ctx.season_number
        .and_then(|season| u32::try_from(season).ok())
}

/// `TVShowSearch.build_season_pack_filter_stats/2`.
fn season_pack_filter_stats(results: &[crate::model::SearchResult], season_number: u32) -> Value {
    let marker = format!("S{season_number:02}");
    let mut individual_episodes = 0_usize;
    let mut missing_season = 0_usize;
    let mut details = Vec::new();
    for result in results {
        let upper = result.title.to_uppercase();
        let has_season = upper.contains(marker.as_str());
        let has_episode = EPISODE_MARKER_RE
            .as_ref()
            .is_some_and(|regex| regex.is_match(&upper));
        if has_episode {
            individual_episodes += 1;
        }
        if !has_season {
            missing_season += 1;
        }
        if details.len() < 10 {
            let rejection_reason = if has_episode {
                Some("individual_episode")
            } else if !has_season {
                Some("missing_season_marker")
            } else {
                None
            };
            let size_mb = (result.size as f64 / 1_048_576.0 * 10.0).round() / 10.0;
            let resolution = result
                .quality
                .as_ref()
                .and_then(|quality| quality.resolution.clone());
            details.push(json!({
                "title": result.title,
                "score": 0.0,
                "seeders": result.seeders,
                "size_mb": size_mb,
                "resolution": resolution,
                "status": if rejection_reason.is_some() { "rejected" } else { "accepted" },
                "rejection_reason": rejection_reason,
            }));
        }
    }
    json!({
        "total_results": results.len(),
        "rejection_counts": {
            "individual_episode": individual_episodes,
            "missing_season_marker": missing_season,
        },
        "results": details,
    })
}

/// `Media.season_pack_episode_count/2`: aired episodes, or every episode in
/// the season when none have aired, never below 1.
fn aired_season_pack_episode_count(
    show: &ApiItem,
    season_number: i32,
    today: chrono::NaiveDate,
) -> usize {
    let season: Vec<&ApiEpisode> = show
        .episodes
        .iter()
        .filter(|episode| episode.season_number == season_number)
        .collect();
    let aired = season
        .iter()
        .filter(|episode| episode.air_date.is_some_and(|date| date <= today))
        .count();
    let total = if aired > 0 { aired } else { season.len() };
    total.max(1)
}

#[derive(Debug, Default)]
struct ShowOutcome {
    searches: usize,
    errors: Vec<String>,
}

#[mydia_jobs::async_trait]
impl Worker for TVShowSearchWorker {
    fn def(&self) -> &WorkerDef {
        &TV_SHOW_SEARCH
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let (service, library) = service_and_library(&self.state);
        let args = SearchArgs::parse(job);
        match args.mode.as_str() {
            "all_monitored" => {
                let shows = match load_items(&library, "tv_show").await {
                    Ok(items) => items,
                    Err(error) => return Outcome::Error(error),
                };
                let mut errors = Vec::new();
                for show in shows {
                    match self
                        .search_show(&show, &service, None, &args, true, false)
                        .await
                    {
                        Ok(outcome) => errors.extend(outcome.errors),
                        Err(error) => errors.push(error),
                    }
                }
                if let Some(error) = errors
                    .iter()
                    .find(|error| is_download_grab_wiring_error(error))
                {
                    return Outcome::Error(error.clone());
                }
                if !errors.is_empty() {
                    tracing::warn!(
                        failed_searches = errors.len(),
                        "TV search sweep completed with failures"
                    );
                }
                Outcome::Ok
            }
            "specific" => {
                let Some(episode_id) = job
                    .arg("episode_id")
                    .and_then(Value::as_str)
                    .and_then(|v| Uuid::parse_str(v).ok())
                else {
                    return Outcome::Error("Invalid episode_id".to_owned());
                };
                let Some(show_id) = (match library.episode_show(episode_id).await {
                    Ok(id) => id,
                    Err(error) => return Outcome::Error(error.to_string()),
                }) else {
                    return Outcome::Error("Episode not found".to_owned());
                };
                let items = match library.api_items(&[show_id]).await {
                    Ok(items) => items,
                    Err(error) => return Outcome::Error(error.to_string()),
                };
                let Some(show) = items.into_iter().next() else {
                    return Outcome::Error("Episode not found".to_owned());
                };
                let Some(episode) = show.episodes.iter().find(|e| e.id == episode_id).cloned()
                else {
                    return Outcome::Error("Episode not found".to_owned());
                };
                if args.recheck && (!episode.monitored || !show.monitored) {
                    return Outcome::Ok;
                }
                let has_file = episode.has_file
                    || match library.episodes_with_files(&[episode.id]).await {
                        Ok(files) => files.contains(&episode.id),
                        Err(error) => {
                            tracing::warn!(%error, "Could not read episode files");
                            false
                        }
                    };
                if has_file {
                    tracing::debug!(
                        episode_id = %episode.id,
                        "Episode already has files, skipping"
                    );
                    return Outcome::Ok;
                }
                let today = service.now().date_naive();
                if episode.air_date.is_some_and(|date| date > today) {
                    tracing::debug!(
                        episode_id = %episode.id,
                        "Episode has future air date, skipping"
                    );
                    return Outcome::Ok;
                }
                match self
                    .search_episode(&show, &episode, &service, &args, true, false)
                    .await
                {
                    Ok(_) => Outcome::Ok,
                    Err(error) => Outcome::Error(error),
                }
            }
            "season" | "show" => {
                let Some(show_id) = job
                    .arg("media_item_id")
                    .and_then(Value::as_str)
                    .and_then(|v| Uuid::parse_str(v).ok())
                else {
                    return Outcome::Error("Invalid media_item_id".to_owned());
                };
                let season = job
                    .arg("season_number")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok());
                let items = match library.api_items(&[show_id]).await {
                    Ok(items) => items,
                    Err(error) => return Outcome::Error(error.to_string()),
                };
                let Some(show) = items.into_iter().next() else {
                    return Outcome::Error("Media item not found".to_owned());
                };
                if show.kind != "tv_show" {
                    return Outcome::Error("Media item is not a TV show".to_owned());
                }
                let season_filter = if args.mode == "season" { season } else { None };
                let force_season_pack = args.mode == "season";
                match self
                    .search_show(
                        &show,
                        &service,
                        season_filter,
                        &args,
                        false,
                        force_season_pack,
                    )
                    .await
                {
                    Ok(outcome) if !outcome.errors.is_empty() => {
                        Outcome::Error(outcome.errors.join("; "))
                    }
                    Ok(_) => Outcome::Ok,
                    Err(error) => Outcome::Error(error),
                }
            }
            "upgrade_episode" | "upgrade_season" => {
                // SIMPLIFIED(job:Mydia.Jobs.TVShowSearch): upgrade modes need
                // Mydia.Upgrades candidate filtering (not ported in this wave).
                Outcome::Error(
                    "TVShowSearch upgrade modes require Mydia.Upgrades, which is not ported in this wave"
                        .to_owned(),
                )
            }
            other => Outcome::Error(format!("Unsupported mode: {other}")),
        }
    }
}

// ---- UpgradeSweep ----

pub struct UpgradeSweepWorker {
    state: AppState,
}

impl UpgradeSweepWorker {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[mydia_jobs::async_trait]
impl Worker for UpgradeSweepWorker {
    fn def(&self) -> &WorkerDef {
        &UPGRADE_SWEEP
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        let config = self.state.config.current();
        let enabled = config
            .typed(&crate::settings::UPGRADES_SWEEP_ENABLED)
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if !enabled {
            tracing::debug!("Upgrade sweep disabled, skipping");
            return Outcome::Ok;
        }
        let batch_size = config
            .typed(&crate::settings::UPGRADES_SWEEP_BATCH_SIZE)
            .and_then(|v| v.as_i64())
            .unwrap_or(50);
        // SIMPLIFIED(job:Mydia.Jobs.UpgradeSweep): Mydia.Upgrades candidate
        // selection (quality cutoff and audio-language eligibility) plus the
        // per-item upgrade enqueue is not ported in this wave.
        tracing::warn!(batch_size, "UpgradeSweep is not ported in this wave");
        Outcome::Error(
            "UpgradeSweep requires Mydia.Upgrades candidate selection, which is not ported in this wave"
                .to_owned(),
        )
    }
}

// ---- UpgradeFinalize ----

pub struct UpgradeFinalizeWorker {
    state: AppState,
}

impl UpgradeFinalizeWorker {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[mydia_jobs::async_trait]
impl Worker for UpgradeFinalizeWorker {
    fn def(&self) -> &WorkerDef {
        &UPGRADE_FINALIZE
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(media_file_id) = job
            .arg("media_file_id")
            .and_then(Value::as_str)
            .and_then(|v| Uuid::parse_str(v).ok())
        else {
            return Outcome::Error("Invalid media_file_id".to_owned());
        };
        if let Some(hook) = self.state.services.get::<dyn UpgradeFinalize>() {
            return match hook.finalize(media_file_id).await {
                Ok(()) => Outcome::Ok,
                Err(error) => Outcome::Error(error),
            };
        }
        // SIMPLIFIED(job:Mydia.Jobs.UpgradeFinalize): compare/trash/blacklist
        // lives in Mydia.Upgrades, not ported in this wave.
        Outcome::Error(
            "UpgradeFinalize requires the UpgradeFinalize hook (Mydia.Upgrades.finalize_upgrade is not ported)"
                .to_owned(),
        )
    }
}

pub fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    vec![
        Arc::new(DefinitionSyncWorker::new(state.clone())),
        Arc::new(CardigannHealthCheckWorker::new(state.clone())),
        Arc::new(IndexerStatsCleanupWorker::new(state.clone())),
        Arc::new(MovieSearchWorker::new(state.clone())),
        Arc::new(TVShowSearchWorker::new(state.clone())),
        Arc::new(UpgradeSweepWorker::new(state.clone())),
        Arc::new(UpgradeFinalizeWorker::new(state.clone())),
    ]
}

pub fn cron() -> Vec<CronEntry> {
    vec![
        CronEntry::new("*/30 * * * *", TV_SHOW_SEARCH)
            .args(serde_json::json!({"mode": "all_monitored"})),
        CronEntry::new("0 * * * *", MOVIE_SEARCH)
            .args(serde_json::json!({"mode": "all_monitored"})),
        CronEntry::new("0 1 * * *", UPGRADE_SWEEP),
        CronEntry::new("0 3 * * *", DEFINITION_SYNC),
        CronEntry::new("45 * * * *", CARDIGANN_HEALTH_CHECK),
        CronEntry::new("45 4 * * *", INDEXER_STATS_CLEANUP),
    ]
}

#[allow(dead_code, reason = "JobState referenced by Unique::states docs/tests")]
fn _job_state_used(_: JobState) {}
