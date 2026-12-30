//! Indexers slice workers and cron entries
//! (`Mydia.Jobs.DefinitionSync`, `CardigannHealthCheck`,
//! `IndexerStatsCleanup`, `MovieSearch`, `TVShowSearch`, `UpgradeSweep`,
//! `UpgradeFinalize`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Utc};
use mydia_events::EventBus;
use mydia_http::AppState;
use mydia_jobs::{
    CronEntry, Job, JobState, NewJob, Outcome, Unique, UniqueField, UniqueStates, Worker, WorkerDef,
};
use mydia_library::Library;
use mydia_library::api_items::{ApiEpisode, ApiItem};
use mydia_library::filter::{CmpOp, FilterValue, ItemField, ItemPredicate, ItemQuery};
use mydia_library::hooks::{EpisodeSeasonKey, UpgradeDownloads};
use mydia_library::listing::Status;
use mydia_library::upgrades::{self, ReasonKind, UpgradeCandidate};
use mydia_quality::MediaType;
use mydia_quality::{
    AudioLanguagePolicy, ComparatorProfile, MediaFileInput, ReleaseLanguages, UpgradeOptions,
    UpgradeReason, UpgradeVerdict, check_upgrade,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::backoff::{BackoffInfo, SearchBackoffs};
use crate::grab_delay::GrabDecision;
use crate::hooks::{
    AutoGrabError, DownloadGrab, GrabTarget, ReleaseBlacklist, UpgradeFinalize, UpgradeGrabTarget,
};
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

/// Elixir compares only the args, which are the same for the movie and TV
/// sweeps: at the top of the hour the sweep queued second was dropped as a
/// duplicate of the other. Comparing the worker too lets both run on schedule.
const SEARCH_UNIQUE: Unique = Unique::new()
    .period(60)
    .fields(&[UniqueField::Worker, UniqueField::Args]);

pub const MOVIE_SEARCH: WorkerDef = WorkerDef::new("Mydia.Jobs.MovieSearch")
    .queue("search")
    .max_attempts(3)
    .unique(SEARCH_UNIQUE);

pub const TV_SHOW_SEARCH: WorkerDef = WorkerDef::new("Mydia.Jobs.TVShowSearch")
    .queue("search")
    .max_attempts(3)
    .unique(SEARCH_UNIQUE);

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
    .unique(Unique::new().period(3600).keys(&["media_file_id"]));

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
    reasons: Vec<UpgradeReason>,
    tally: Arc<SearchTally>,
}

/// What a job's searches came to, for [`search_events::ItemSearchFinished`].
#[derive(Debug, Default)]
struct SearchTally {
    searches: AtomicUsize,
    indexers: AtomicUsize,
    results: AtomicUsize,
    grabbed: AtomicUsize,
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
            reasons: upgrades::reasons::decode(get("reasons")),
            tally: Arc::default(),
        }
    }

    /// Tells the item's page how a search of one title, season or episode
    /// ended (`broadcast_search_completed/2`).
    fn announce(&self, events: &EventBus, job: &Job, item: Option<Uuid>, outcome: &Outcome) {
        let Some(media_item_id) = item else {
            return;
        };
        let count = |n: &AtomicUsize| n.load(Ordering::Relaxed);
        let error = match outcome {
            Outcome::Error(reason) => Some(reason.clone()),
            _ => None,
        };
        events.publish(search_events::ItemSearchFinished {
            media_item_id,
            season_number: job
                .arg("season_number")
                .and_then(Value::as_i64)
                .filter(|_| self.mode == "season"),
            episode_id: job
                .arg("episode_id")
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok()),
            indexers_searched: count(&self.tally.indexers),
            results_found: count(&self.tally.results),
            downloads_started: count(&self.tally.grabbed),
            error,
        });
    }
}

/// The upgrade candidate filter (`Upgrades.filter_candidates/5`): keeps
/// only releases `Comparator.upgrade?/6` accepts as a replacement for the
/// target file, under the item's upgrade policy and search reasons. A season
/// pack's size is divided by the aired episode count before judging.
struct UpgradeFilter {
    file: MediaFileInput,
    profile: ComparatorProfile,
    media_type: MediaType,
    audio_policy: AudioLanguagePolicy,
    reasons: Vec<UpgradeReason>,
    episode_count: Option<usize>,
}

impl UpgradeFilter {
    fn normalized_size(&self, result: &crate::model::SearchResult) -> Option<u64> {
        let size = match self.episode_count.filter(|count| *count > 0) {
            Some(count) => result.size / i64::try_from(count).unwrap_or(1),
            None => result.size,
        };
        u64::try_from(size).ok()
    }

    fn verdict(&self, result: &crate::model::SearchResult) -> Option<UpgradeVerdict> {
        let quality = result.quality.as_ref()?;
        let candidate_languages = ReleaseLanguages::detect(
            Some(&result.title),
            self.audio_policy.original_language.as_deref(),
        );
        let options = UpgradeOptions {
            audio_policy: Some(self.audio_policy.clone()),
            candidate_languages: Some(candidate_languages),
            reasons: self.reasons.clone(),
        };
        Some(check_upgrade(
            &self.file,
            quality,
            self.normalized_size(result),
            &self.profile,
            self.media_type,
            &options,
        ))
    }

    fn accepts(&self, result: &crate::model::SearchResult) -> bool {
        matches!(
            self.verdict(result),
            Some(UpgradeVerdict::Upgrade { .. } | UpgradeVerdict::LanguageUpgrade)
        )
    }

    fn filter(&self, results: Vec<crate::model::SearchResult>) -> Vec<crate::model::SearchResult> {
        results
            .into_iter()
            .filter(|result| self.accepts(result))
            .collect()
    }

    /// `Upgrades.upgrade_reason/5`: `language` when the language wins,
    /// `quality` otherwise.
    fn reason(&self, result: &crate::model::SearchResult) -> String {
        match self.verdict(result) {
            Some(UpgradeVerdict::LanguageUpgrade) => "language".to_owned(),
            _ => "quality".to_owned(),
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
    /// The backoff buckets this search records against and resets
    /// (`Reasons.buckets/2` on upgrade searches; one bucket otherwise).
    backoff_resource_types: Vec<&'a str>,
    upgrade_filter: Option<UpgradeFilter>,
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
    events: &EventBus,
    backoffs: &SearchBackoffs,
    target: &EventTarget<'_>,
    ctx: &SearchContext<'_>,
    reason: &str,
    now: DateTime<Utc>,
) {
    let (_, resource_id, season_number) = ctx.backoff_resource;
    for resource_type in ctx
        .backoff_resource_types
        .iter()
        .copied()
        .chain(std::iter::empty())
    {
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
            }
            Err(error) => {
                tracing::error!(%error, resource_type, "Failed to record search backoff");
            }
        }
    }
    let primary = ctx
        .backoff_resource_types
        .first()
        .copied()
        .unwrap_or(ctx.backoff_resource.0);
    match backoffs.info(primary, resource_id, season_number).await {
        Ok(Some(info)) => search_events::search_backoff_applied(events, target, reason, &info),
        Ok(None) => {}
        Err(error) => {
            tracing::error!(%error, resource_type = primary, "Failed to read search backoff");
        }
    }
}

async fn reset_backoff(
    events: &EventBus,
    backoffs: &SearchBackoffs,
    target: &EventTarget<'_>,
    ctx: &SearchContext<'_>,
) {
    let (_, resource_id, season_number) = ctx.backoff_resource;
    let mut previous_counts: Vec<i32> = Vec::new();
    for resource_type in ctx
        .backoff_resource_types
        .iter()
        .copied()
        .chain(std::iter::empty())
    {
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
            tracing::warn!(%error, resource_type, "Could not reset search backoff");
            continue;
        }
        if let Some(previous) = previous {
            tracing::info!(
                resource_type,
                %resource_id,
                previous_failure_count = previous.failure_count,
                "Reset search backoff"
            );
            previous_counts.push(previous.failure_count);
        }
    }
    if let Some(previous_count) = previous_counts.into_iter().max() {
        search_events::search_backoff_reset(events, target, previous_count);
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

fn state_events(state: &AppState) -> &EventBus {
    &state.events
}

/// How many releases one search tries to grab. Each can cost about 90 seconds
/// when nobody shares its torrent: the client looks for the file list, tries
/// the add, and is then asked whether it still answers.
const MAX_GRAB_ATTEMPTS: usize = 3;

/// Search one target and apply blacklist, ranking, grab delay and backoff.
#[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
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
    let tally = &ctx.args.tally;
    tally.searches.fetch_add(1, Ordering::Relaxed);
    tally
        .indexers
        .fetch_max(response.indexers_searched, Ordering::Relaxed);
    tally
        .results
        .fetch_add(response.results.len(), Ordering::Relaxed);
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
            if ctx.record_backoff && ctx.search_type == Some("season_pack_upgrade") {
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
            metadata.insert("results_count".to_owned(), json!(all_results.len()));
            metadata.insert("season_number".to_owned(), json!(season));
            metadata.insert(
                "search_type".to_owned(),
                json!(ctx.search_type.unwrap_or("season_pack")),
            );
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
    // The user asked for one episode of the show, not for a season.
    if ctx.media.first_episode_only && ctx.episode.is_some() {
        results.retain(|result| !crate::release_identity::is_season_pack(&result.title));
    }
    let results = reject_blacklisted(state, results).await?;
    let results_count = results.len();
    let mut grab_failed = false;
    let mut passed_over = false;

    // The upgrade path's candidate filter runs here, after blacklist
    // rejection and before ranking (`process_search_results/5`).
    let mut candidates = match &ctx.upgrade_filter {
        Some(filter) => filter.filter(results),
        None => results,
    };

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

    // Elixir tried the best release only, so one that could not be grabbed
    // was chosen again by every search.
    for _ in 0..MAX_GRAB_ATTEMPTS {
        let (decision, _ranked) = selection::select_release(
            candidates.clone(),
            &ranking_opts,
            now,
            ctx.args.bypass_delay,
        );
        let best = match decision {
            GrabDecision::None => break,
            GrabDecision::Wait { until, best } => {
                defer_grab(state, ctx, &target, until, &best, results_count).await;
                return Ok(SearchAttempt::Deferred);
            }
            GrabDecision::Grab(best) => best,
        };
        announce_selected(
            state,
            ctx,
            &target,
            &best,
            results_count,
            &candidates,
            &ranking_opts,
        );
        match grab_release(state, ctx, &target, &best, results_count).await? {
            Ok(()) => {
                if ctx.record_backoff {
                    reset_backoff(state_events(state), &backoffs, &target, ctx).await;
                }
                tally.grabbed.fetch_add(1, Ordering::Relaxed);
                return Ok(SearchAttempt::Grabbed);
            }
            // Only a season under way covers its episodes; for the other
            // reasons they are searched one by one.
            Err(AutoGrabError::NotNeeded(reason)) => {
                return Ok(if reason == "duplicate_download" {
                    SearchAttempt::Duplicate
                } else {
                    SearchAttempt::NoResults
                });
            }
            // Another release would fail the same way, and backing off would
            // keep the item waiting long after the client is back.
            Err(AutoGrabError::Unavailable(_)) => return Ok(SearchAttempt::NoResults),
            Err(error @ (AutoGrabError::InUse(_) | AutoGrabError::Release(_))) => {
                passed_over = true;
                grab_failed |= matches!(error, AutoGrabError::Release(_));
                candidates.retain(|result| !same_release(result, &best.result));
                // Drops the failed release's copies on other indexers too.
                candidates = reject_blacklisted(state, candidates).await?;
            }
        }
    }

    if grab_failed {
        if ctx.record_backoff {
            record_failure(
                state_events(state),
                &backoffs,
                &target,
                ctx,
                "grab_failed",
                now,
            )
            .await;
        }
        return Ok(SearchAttempt::NoResults);
    }
    // The releases in use were suitable, so nothing is reported as filtered.
    if passed_over {
        return Ok(SearchAttempt::NoResults);
    }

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
    search_events::search_filtered_out(state_events(state), &target, Value::Object(metadata));
    Ok(SearchAttempt::NoResults)
}

/// Drops blacklisted releases (`reject_blacklisted/2`).
async fn reject_blacklisted(
    state: &AppState,
    results: Vec<crate::model::SearchResult>,
) -> Result<Vec<crate::model::SearchResult>, String> {
    let Some(blacklist) = state.services.get::<dyn ReleaseBlacklist>() else {
        tracing::debug!("ReleaseBlacklist hook is not registered; blacklist filtering skipped");
        return Ok(results);
    };
    blacklist
        .reject(results)
        .await
        .map_err(|e| format!("release blacklist filtering failed: {e}"))
}

/// Whether two results are the same listing of one indexer.
fn same_release(a: &crate::model::SearchResult, b: &crate::model::SearchResult) -> bool {
    a.download_url == b.download_url
        || (a.indexer == b.indexer && a.guid.is_some() && a.guid == b.guid)
}

/// Logs the chosen release and publishes `search.completed`.
fn announce_selected(
    state: &AppState,
    ctx: &SearchContext<'_>,
    target: &EventTarget<'_>,
    best: &RankedResult,
    results_count: usize,
    candidates: &[crate::model::SearchResult],
    ranking_opts: &RankingOptions,
) {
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
    metadata.extend(selection::audio_event_fields(ranking_opts));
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
            ranking::build_filter_stats(candidates, ranking_opts),
        );
    }
    search_events::search_completed(state_events(state), target, Value::Object(metadata));
}

/// Hands the chosen release to `downloads`, logging and publishing
/// `download.failed` when it could not be grabbed. The outer error is a
/// missing hook.
async fn grab_release(
    state: &AppState,
    ctx: &SearchContext<'_>,
    target: &EventTarget<'_>,
    best: &RankedResult,
    results_count: usize,
) -> Result<Result<(), AutoGrabError>, String> {
    let grab = state
        .services
        .get::<dyn DownloadGrab>()
        .ok_or_else(|| "DownloadGrab hook is not registered".to_owned())?;
    let mut grab_target = ctx.grab_target.clone();
    if let Some(filter) = &ctx.upgrade_filter
        && let Some(upgrade) = grab_target.upgrade_target.as_mut()
    {
        upgrade.reason = filter.reason(&best.result);
    }
    let outcome = grab.initiate(&best.result, &grab_target).await;
    let reason = match &outcome {
        Ok(()) => return Ok(outcome),
        Err(AutoGrabError::NotNeeded(reason)) => {
            tracing::info!(
                media_item_id = %ctx.media.id,
                title = %ctx.media.title,
                result_title = %best.result.title,
                %reason,
                "Nothing to grab"
            );
            return Ok(outcome);
        }
        Err(AutoGrabError::InUse(reason)) => {
            tracing::info!(
                media_item_id = %ctx.media.id,
                title = %ctx.media.title,
                result_title = %best.result.title,
                %reason,
                "Release is in use, trying the next one"
            );
            return Ok(outcome);
        }
        Err(AutoGrabError::Release(reason)) => {
            tracing::warn!(
                media_item_id = %ctx.media.id,
                title = %ctx.media.title,
                result_title = %best.result.title,
                %reason,
                "Release could not be grabbed, trying the next one"
            );
            reason
        }
        Err(AutoGrabError::Unavailable(reason)) => {
            tracing::error!(
                media_item_id = %ctx.media.id,
                title = %ctx.media.title,
                result_title = %best.result.title,
                %reason,
                "Failed to initiate download"
            );
            reason
        }
    };
    let mut metadata = Map::new();
    metadata.insert("query".to_owned(), json!(ctx.query));
    metadata.insert("results_count".to_owned(), json!(results_count));
    metadata.insert("selected_release".to_owned(), json!(best.result.title));
    metadata.insert("score".to_owned(), json!(best.score));
    if let Some(season_number) = ctx.season_number {
        metadata.insert("season_number".to_owned(), json!(season_number));
    }
    if let Some(search_type) = ctx.search_type {
        metadata.insert("search_type".to_owned(), json!(search_type));
    }
    search_events::download_initiation_failed(
        state_events(state),
        target,
        reason,
        Value::Object(metadata),
    );
    Ok(outcome)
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

// ---- Search limits ----

/// `config :mydia, :episode_monitor`: how many searches one run makes and how
/// far apart, so a large backlog does not exhaust the indexers' quotas or get
/// the user banned. What a limit leaves out is picked up by a later run. Tests
/// provide their own as a service.
#[derive(Debug, Clone, Copy)]
pub struct SearchLimits {
    /// `:max_searches_per_run`, over all shows of one sweep.
    pub per_run: usize,
    /// `:max_searches_per_show`; checked before each season, so a season
    /// that has started is finished.
    pub per_show: usize,
    /// `:max_searches_per_season`, the episodes searched one by one.
    pub per_season: usize,
    /// `:search_delay_ms`, the pause after each automatic search.
    pub delay: std::time::Duration,
}

impl Default for SearchLimits {
    fn default() -> Self {
        Self {
            per_run: 200,
            per_show: 10,
            per_season: 5,
            delay: std::time::Duration::from_secs(3),
        }
    }
}

impl SearchLimits {
    fn from_state(state: &AppState) -> Self {
        state
            .services
            .get::<Self>()
            .map_or_else(Self::default, |limits| *limits)
    }

    async fn pause(&self) {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
    }
}

fn uuid_arg(args: &Value, key: &str) -> Option<Uuid> {
    args.get(key)
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
}

/// `SearchDeferral.pending_rechecks/1`: the args of the worker's scheduled
/// grab-delay re-checks.
async fn pending_rechecks(state: &AppState, worker: &WorkerDef) -> Vec<Value> {
    let mut rechecks = Vec::new();
    let Some(jobs) = state.services.get::<mydia_jobs::Jobs>() else {
        return rechecks;
    };
    let mut offset = 0;
    loop {
        let page = match jobs
            .history(&mydia_jobs::HistoryFilter {
                worker: Some(worker.name.to_owned()),
                state: Some(JobState::Scheduled),
                limit: 1000,
                offset,
            })
            .await
        {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(%error, worker = worker.name, "Could not read pending re-checks");
                return rechecks;
            }
        };
        let count = page.len() as u64;
        rechecks.extend(
            page.into_iter()
                .map(|job| job.args)
                .filter(|args| args.get("recheck").and_then(Value::as_bool) == Some(true)),
        );
        if count < 1000 {
            return rechecks;
        }
        offset += count;
    }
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
            backoff_resource_types: vec![resource.0],
            upgrade_filter: None,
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

    /// The movie and the file to upgrade, or the outcome that ends the job when
    /// either is gone.
    async fn load_upgrade_target(
        library: &Library,
        movie_id: Uuid,
        media_file_id: Uuid,
    ) -> Result<(ApiItem, MediaFileInput), Outcome> {
        let items = match library.api_items(&[movie_id]).await {
            Ok(items) => items,
            Err(error) => return Err(Outcome::Error(error.to_string())),
        };
        let Some(movie) = items.into_iter().next() else {
            tracing::info!(
                media_item_id = %movie_id,
                media_file_id = %media_file_id,
                "Skipping upgrade search - media item or file no longer exists"
            );
            return Err(Outcome::Ok);
        };
        match library.upgrade_media_file(media_file_id).await {
            Ok(Some(file)) if !file.trashed => Ok((movie, file.input)),
            Ok(_) => {
                tracing::info!(
                    media_item_id = %movie_id,
                    media_file_id = %media_file_id,
                    "Skipping upgrade search - media item or file no longer exists"
                );
                Err(Outcome::Ok)
            }
            Err(error) => Err(Outcome::Error(error.to_string())),
        }
    }

    async fn run_upgrade(&self, movie_id: Uuid, media_file_id: Uuid, args: &SearchArgs) -> Outcome {
        let (service, library) = service_and_library(&self.state);
        let (movie, file) = match Self::load_upgrade_target(&library, movie_id, media_file_id).await
        {
            Ok(target) => target,
            Err(outcome) => return outcome,
        };
        if args.recheck && !movie.monitored {
            tracing::info!(
                media_item_id = %movie_id,
                media_file_id = %media_file_id,
                "Skipping grab-delay re-check - movie is no longer monitored"
            );
            return Outcome::Ok;
        }
        let profile = match library.resolve_upgrade_profile(movie_id).await {
            Ok(Some(profile)) => profile,
            Ok(None) => {
                tracing::warn!(
                    media_item_id = %movie_id,
                    "No quality profile resolved for upgrade search, skipping"
                );
                return Outcome::Ok;
            }
            Err(error) => return Outcome::Error(error.to_string()),
        };
        let policy = match library.upgrade_policy_for(movie_id).await {
            Ok(Some(policy)) => policy,
            Ok(None) => {
                tracing::info!(
                    media_item_id = %movie_id,
                    media_file_id = %media_file_id,
                    "Skipping upgrade search - media item or file no longer exists"
                );
                return Outcome::Ok;
            }
            Err(error) => return Outcome::Error(error.to_string()),
        };
        let reasons = args.reasons.clone();
        let resource_types = upgrades::reasons::buckets(ReasonKind::Movie, &reasons);
        let primary = resource_types.first().copied().unwrap_or("movie_upgrade");
        let recheck_args = json!({
            "mode": "upgrade",
            "media_item_id": movie.id,
            "media_file_id": media_file_id,
            "reasons": upgrades::reasons::encode(&reasons),
            "recheck": true,
        });
        let filter = UpgradeFilter {
            file,
            profile: profile.as_comparator(),
            media_type: MediaType::Movie,
            audio_policy: policy,
            reasons: reasons.clone(),
            episode_count: None,
        };
        let query = movie_query(&movie);
        let ctx = SearchContext {
            media: &movie,
            episode: None,
            media_type: MediaType::Movie,
            query,
            grab_target: GrabTarget {
                media_item_id: Some(movie.id),
                episode_id: None,
                season_number: None,
                episode_ids: Vec::new(),
                manual: true,
                upgrade_target: Some(UpgradeGrabTarget {
                    media_file_id,
                    reason: String::new(),
                }),
            },
            backoff_resource: (primary, movie.id, None),
            backoff_resource_types: resource_types,
            upgrade_filter: Some(filter),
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
            record_backoff: true,
        };
        match search_and_grab(&self.state, &service, &ctx).await {
            Ok(_) => Outcome::Ok,
            Err(error) if is_download_grab_wiring_error(&error) => Outcome::Error(error),
            Err(error) => {
                tracing::warn!(media_item_id = %movie.id, %error, "Movie upgrade search failed");
                Outcome::Ok
            }
        }
    }
}

#[mydia_jobs::async_trait]
impl Worker for MovieSearchWorker {
    fn def(&self) -> &WorkerDef {
        &MOVIE_SEARCH
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let args = SearchArgs::parse(job);
        let outcome = self.run(job, &args).await;
        let searched = args.tally.searches.load(Ordering::Relaxed) > 0;
        if args.mode == "specific" && (searched || !matches!(outcome, Outcome::Ok)) {
            let movie = uuid_arg(&job.args, "media_item_id");
            args.announce(&self.state.events, job, movie, &outcome);
        }
        outcome
    }
}

impl MovieSearchWorker {
    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    async fn run(&self, job: &Job, args: &SearchArgs) -> Outcome {
        let (service, library) = service_and_library(&self.state);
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
                // `filter_movies_awaiting_recheck/1`: a movie the grab delay
                // holds cannot be grabbed before its re-check.
                let awaiting_recheck: std::collections::HashSet<Uuid> =
                    pending_rechecks(&self.state, &MOVIE_SEARCH)
                        .await
                        .iter()
                        .filter(|args| {
                            matches!(
                                args.get("mode").and_then(Value::as_str),
                                Some("specific" | "upgrade")
                            )
                        })
                        .filter_map(|args| uuid_arg(args, "media_item_id"))
                        .collect();
                let mut candidates = Vec::new();
                for item in movies {
                    if awaiting_recheck.contains(&item.id) {
                        tracing::info!(media_item_id = %item.id, "Skipping movie waiting on the grab delay");
                        continue;
                    }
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
                        manual: false,
                        upgrade_target: None,
                    };
                    match self
                        .search_movie(
                            &movie,
                            &service,
                            target,
                            ("movie", movie.id, None),
                            args,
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
                    SearchLimits::from_state(&self.state).pause().await;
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
                    manual: false,
                    upgrade_target: None,
                };
                match self
                    .search_movie(
                        &movie,
                        &service,
                        target,
                        ("movie", movie.id, None),
                        args,
                        false,
                    )
                    .await
                {
                    Ok(_) => Outcome::Ok,
                    Err(error) => Outcome::Error(error),
                }
            }
            "upgrade" => {
                let Some(movie_id) = job
                    .arg("media_item_id")
                    .and_then(Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                else {
                    return Outcome::Error("Invalid media_item_id".to_owned());
                };
                let Some(media_file_id) = job
                    .arg("media_file_id")
                    .and_then(Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                else {
                    return Outcome::Error("Invalid media_file_id".to_owned());
                };
                self.run_upgrade(movie_id, media_file_id, args).await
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
                manual: false,
                upgrade_target: None,
            },
            backoff_resource: ("episode", episode.id, None),
            backoff_resource_types: vec!["episode"],
            upgrade_filter: None,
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
                manual: false,
                upgrade_target: None,
            },
            backoff_resource: ("season", show.id, Some(season_number)),
            backoff_resource_types: vec!["season"],
            upgrade_filter: None,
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

    /// `Download.occupying/1` over `episode_ids` (the sweep's
    /// `active_episode_download_ids/0`): not the library's `in_flight`, which
    /// also drops rows queued for removal or gone from their client.
    async fn occupying_episodes(&self, episode_ids: &[Uuid]) -> std::collections::HashSet<Uuid> {
        let Some(hook) = self.state.services.get::<dyn UpgradeDownloads>() else {
            return std::collections::HashSet::new();
        };
        match hook.occupying_episode_ids().await {
            Ok(occupied) => episode_ids
                .iter()
                .copied()
                .filter(|id| occupied.contains(id))
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "Could not read active downloads for TV search");
                std::collections::HashSet::new()
            }
        }
    }

    /// `Queue.reject_episodes_in_active_season_packs/1`.
    async fn episodes_in_active_season_packs(
        &self,
        show: &ApiItem,
    ) -> std::collections::HashSet<Uuid> {
        let Some(hook) = self.state.services.get::<dyn UpgradeDownloads>() else {
            return std::collections::HashSet::new();
        };
        let keys: Vec<EpisodeSeasonKey> = show
            .episodes
            .iter()
            .map(|episode| EpisodeSeasonKey {
                episode_id: episode.id,
                media_item_id: show.id,
                season_number: episode.season_number,
            })
            .collect();
        match hook.episodes_in_active_season_packs(&keys).await {
            Ok(covered) => covered,
            Err(error) => {
                tracing::warn!(%error, "Could not read active season packs for TV search");
                std::collections::HashSet::new()
            }
        }
    }

    /// `filter_episodes_awaiting_recheck/1`: an episode held by the grab
    /// delay has a re-check scheduled (on its own or through its season), and
    /// searching it before then cannot grab anything.
    async fn episodes_awaiting_recheck(&self, show: &ApiItem) -> std::collections::HashSet<Uuid> {
        let mut episode_ids = std::collections::HashSet::new();
        let mut seasons = std::collections::HashSet::new();
        for args in pending_rechecks(&self.state, &TV_SHOW_SEARCH).await {
            match args.get("mode").and_then(Value::as_str) {
                Some("specific" | "upgrade_episode") => {
                    episode_ids.extend(uuid_arg(&args, "episode_id"));
                }
                Some("season" | "upgrade_season") => {
                    let number = args.get("season_number").and_then(Value::as_i64);
                    if let (Some(id), Some(number)) = (uuid_arg(&args, "media_item_id"), number) {
                        seasons.insert((id, number));
                    }
                }
                _ => {}
            }
        }
        show.episodes
            .iter()
            .filter(|episode| {
                episode_ids.contains(&episode.id)
                    || seasons.contains(&(show.id, i64::from(episode.season_number)))
            })
            .map(|episode| episode.id)
            .collect()
    }

    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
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
        // Only the cron sweep (`load_monitored_episodes_without_files/0`)
        // narrows the missing episodes: Elixir's show/season loaders
        // (`load_episodes_for_show/1`, `load_episodes_for_season/2`) leave
        // in-flight downloads, season-pack coverage, backoff and pending
        // re-checks to the search itself.
        let (active_episodes, pack_covered, awaiting_recheck) = if all_monitored {
            (
                self.occupying_episodes(&episode_ids).await,
                self.episodes_in_active_season_packs(show).await,
                self.episodes_awaiting_recheck(show).await,
            )
        } else {
            Default::default()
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
            // `filter_special_episodes/1`: the cron and show loaders drop S00
            // (monitor_special_episodes is off); the season loader does not.
            if !force_season_pack && episode.season_number == 0 {
                continue;
            }
            if !episode.air_date.is_some_and(|date| date <= today) {
                continue;
            }
            if active_episodes.contains(&episode.id)
                || pack_covered.contains(&episode.id)
                || in_backoff.contains(&episode.id)
                || awaiting_recheck.contains(&episode.id)
            {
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
        let limits = SearchLimits::from_state(&self.state);
        for (season_number, mut missing) in seasons {
            if !force_season_pack && outcome.searches >= limits.per_show {
                tracing::warn!(
                    media_item_id = %show.id,
                    searches_for_show = outcome.searches,
                    "Per-show search limit reached, skipping remaining seasons"
                );
                break;
            }
            let total = show
                .episodes
                .iter()
                .filter(|episode| episode.season_number == season_number)
                .count()
                .max(missing.len());
            // One episode of a season that lists no other yet is not the season
            // when the user asked for that episode alone.
            let single = show.first_episode_only && missing.len() == 1;
            let prefer_pack = force_season_pack
                || (!single && (missing.len() as f64 / total.max(1) as f64) * 100.0 >= 70.0);
            let mut fallback = !prefer_pack;
            if prefer_pack {
                match self
                    .search_season_pack(show, season_number, &missing, service, args, true)
                    .await
                {
                    Ok(
                        SearchAttempt::Grabbed
                        | SearchAttempt::Deferred
                        | SearchAttempt::RateLimited
                        | SearchAttempt::Duplicate,
                    ) => {}
                    Ok(SearchAttempt::NoResults | SearchAttempt::NoPacks) => fallback = true,
                    Err(error) => outcome.errors.push(error),
                }
                outcome.searches += 1;
            }
            if fallback {
                // `prioritize_episodes/1`: newest first, so the limit drops
                // the oldest.
                missing.sort_by_key(|episode| std::cmp::Reverse(episode.air_date));
                if missing.len() > limits.per_season {
                    tracing::warn!(
                        media_item_id = %show.id,
                        season_number,
                        episodes_skipped = missing.len() - limits.per_season,
                        "Per-season search limit reached, skipping remaining episodes"
                    );
                }
                for episode in missing.into_iter().take(limits.per_season) {
                    if let Err(error) = self
                        .search_episode(show, episode, service, args, true, true)
                        .await
                    {
                        outcome.errors.push(error);
                    }
                    outcome.searches += 1;
                    limits.pause().await;
                }
            }
            if !force_season_pack {
                limits.pause().await;
            }
        }
        Ok(outcome)
    }

    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    async fn run_upgrade_episode(
        &self,
        episode_id: Uuid,
        media_file_id: Uuid,
        args: &SearchArgs,
    ) -> Outcome {
        let (service, library) = service_and_library(&self.state);
        let show_id = match library.episode_show(episode_id).await {
            Ok(Some(id)) => id,
            Ok(None) => {
                tracing::info!(
                    episode_id = %episode_id,
                    media_file_id = %media_file_id,
                    "Skipping upgrade search - episode or file no longer exists"
                );
                return Outcome::Ok;
            }
            Err(error) => return Outcome::Error(error.to_string()),
        };
        let items = match library.api_items(&[show_id]).await {
            Ok(items) => items,
            Err(error) => return Outcome::Error(error.to_string()),
        };
        let Some(show) = items.into_iter().next() else {
            return Outcome::Ok;
        };
        let Some(episode) = show.episodes.iter().find(|e| e.id == episode_id).cloned() else {
            tracing::info!(
                episode_id = %episode_id,
                media_file_id = %media_file_id,
                "Skipping upgrade search - episode or file no longer exists"
            );
            return Outcome::Ok;
        };
        let file = match library.upgrade_media_file(media_file_id).await {
            Ok(Some(file)) if !file.trashed => file,
            Ok(_) => {
                tracing::info!(
                    episode_id = %episode_id,
                    media_file_id = %media_file_id,
                    "Skipping upgrade search - episode or file no longer exists"
                );
                return Outcome::Ok;
            }
            Err(error) => return Outcome::Error(error.to_string()),
        };
        if args.recheck && (!episode.monitored || !show.monitored) {
            tracing::info!(
                episode_id = %episode_id,
                media_file_id = %media_file_id,
                "Skipping grab-delay re-check - episode is no longer monitored"
            );
            return Outcome::Ok;
        }
        let profile = match library.resolve_upgrade_profile(show_id).await {
            Ok(Some(profile)) => profile,
            Ok(None) => {
                tracing::warn!(
                    episode_id = %episode.id,
                    "No quality profile resolved for upgrade search, skipping"
                );
                return Outcome::Ok;
            }
            Err(error) => return Outcome::Error(error.to_string()),
        };
        let policy = match library.upgrade_policy_for(show_id).await {
            Ok(Some(policy)) => policy,
            Ok(None) => return Outcome::Ok,
            Err(error) => return Outcome::Error(error.to_string()),
        };
        let reasons = args.reasons.clone();
        let resource_types = upgrades::reasons::buckets(ReasonKind::Episode, &reasons);
        let primary = resource_types.first().copied().unwrap_or("episode_upgrade");
        let recheck_args = json!({
            "mode": "upgrade_episode",
            "episode_id": episode.id,
            "media_file_id": media_file_id,
            "reasons": upgrades::reasons::encode(&reasons),
            "recheck": true,
        });
        let filter = UpgradeFilter {
            file: file.input,
            profile: profile.as_comparator(),
            media_type: MediaType::Episode,
            audio_policy: policy,
            reasons: reasons.clone(),
            episode_count: None,
        };
        let query = episode_query(
            &show.title,
            episode.season_number.max(0) as u32,
            episode.episode_number.max(0) as u32,
        );
        let ctx = SearchContext {
            media: &show,
            episode: Some(&episode),
            media_type: MediaType::Episode,
            query,
            grab_target: GrabTarget {
                media_item_id: Some(show.id),
                episode_id: Some(episode.id),
                season_number: Some(episode.season_number),
                episode_ids: Vec::new(),
                manual: true,
                upgrade_target: Some(UpgradeGrabTarget {
                    media_file_id,
                    reason: String::new(),
                }),
            },
            backoff_resource: (primary, episode.id, None),
            backoff_resource_types: resource_types,
            upgrade_filter: Some(filter),
            expected_season: Some(episode.season_number.max(0) as u32),
            expected_episode: Some(episode.episode_number.max(0) as u32),
            episode_count: None,
            season_number: Some(episode.season_number),
            search_type: None,
            include_all_results: true,
            episodes_included: None,
            recheck_worker: &TV_SHOW_SEARCH,
            recheck_args,
            args,
            record_backoff: true,
        };
        match search_and_grab(&self.state, &service, &ctx).await {
            Ok(_) => Outcome::Ok,
            Err(error) if is_download_grab_wiring_error(&error) => Outcome::Error(error),
            Err(error) => {
                tracing::warn!(episode_id = %episode.id, %error, "Episode upgrade search failed");
                Outcome::Ok
            }
        }
    }

    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    async fn run_upgrade_season(
        &self,
        media_item_id: Uuid,
        season_number: i32,
        media_file_id: Uuid,
        args: &SearchArgs,
    ) -> Outcome {
        let (service, library) = service_and_library(&self.state);
        let items = match library.api_items(&[media_item_id]).await {
            Ok(items) => items,
            Err(error) => return Outcome::Error(error.to_string()),
        };
        let Some(show) = items.into_iter().next() else {
            tracing::info!(
                media_item_id = %media_item_id,
                season_number,
                media_file_id = %media_file_id,
                "Skipping upgrade search - show or file no longer exists"
            );
            return Outcome::Ok;
        };
        if args.recheck && !show.monitored {
            tracing::info!(
                media_item_id = %media_item_id,
                season_number,
                "Skipping grab-delay re-check - show is no longer monitored"
            );
            return Outcome::Ok;
        }
        let file = match library.upgrade_media_file(media_file_id).await {
            Ok(Some(file)) if !file.trashed => file,
            Ok(_) => {
                tracing::info!(
                    media_item_id = %media_item_id,
                    season_number,
                    media_file_id = %media_file_id,
                    "Skipping upgrade search - show or file no longer exists"
                );
                return Outcome::Ok;
            }
            Err(error) => return Outcome::Error(error.to_string()),
        };
        let profile = match library.resolve_upgrade_profile(media_item_id).await {
            Ok(Some(profile)) => profile,
            Ok(None) => {
                tracing::warn!(
                    media_item_id = %media_item_id,
                    season_number,
                    "No quality profile resolved for upgrade search, skipping"
                );
                return Outcome::Ok;
            }
            Err(error) => return Outcome::Error(error.to_string()),
        };
        let policy = match library.upgrade_policy_for(media_item_id).await {
            Ok(Some(policy)) => policy,
            Ok(None) => return Outcome::Ok,
            Err(error) => return Outcome::Error(error.to_string()),
        };
        let reasons = args.reasons.clone();
        let resource_types = upgrades::reasons::buckets(ReasonKind::Season, &reasons);
        let primary = resource_types.first().copied().unwrap_or("season_upgrade");
        let today = service.now().date_naive();
        let season_episodes: Vec<&ApiEpisode> = show
            .episodes
            .iter()
            .filter(|episode| episode.season_number == season_number)
            .collect();
        let episode_ids: Vec<Uuid> = season_episodes.iter().map(|episode| episode.id).collect();
        let aired_count = aired_season_pack_episode_count(&show, season_number, today);
        let recheck_args = json!({
            "mode": "upgrade_season",
            "media_item_id": media_item_id,
            "season_number": season_number,
            "media_file_id": media_file_id,
            "reasons": upgrades::reasons::encode(&reasons),
            "recheck": true,
        });
        let filter = UpgradeFilter {
            file: file.input,
            profile: profile.as_comparator(),
            media_type: MediaType::Episode,
            audio_policy: policy,
            reasons: reasons.clone(),
            episode_count: Some(aired_count),
        };
        let query = season_query(&show.title, season_number.max(0) as u32);
        let ctx = SearchContext {
            media: &show,
            episode: None,
            media_type: MediaType::Episode,
            query,
            grab_target: GrabTarget {
                media_item_id: Some(show.id),
                episode_id: None,
                season_number: Some(season_number),
                episode_ids,
                manual: true,
                upgrade_target: Some(UpgradeGrabTarget {
                    media_file_id,
                    reason: String::new(),
                }),
            },
            backoff_resource: (primary, show.id, Some(season_number)),
            backoff_resource_types: resource_types,
            upgrade_filter: Some(filter),
            expected_season: Some(season_number.max(0) as u32),
            expected_episode: None,
            episode_count: Some(aired_count as u32),
            season_number: Some(season_number),
            search_type: Some("season_pack_upgrade"),
            include_all_results: true,
            episodes_included: Some(season_episodes.len()),
            recheck_worker: &TV_SHOW_SEARCH,
            recheck_args,
            args,
            record_backoff: true,
        };
        match search_and_grab(&self.state, &service, &ctx).await {
            Ok(_) => Outcome::Ok,
            Err(error) if is_download_grab_wiring_error(&error) => Outcome::Error(error),
            Err(error) => {
                tracing::warn!(media_item_id = %show.id, season_number, %error, "Season upgrade search failed");
                Outcome::Ok
            }
        }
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
    if !matches!(ctx.search_type, Some("season_pack" | "season_pack_upgrade")) {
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
        let args = SearchArgs::parse(job);
        let outcome = self.run(job, &args).await;
        let show = match args.mode.as_str() {
            "show" | "season" => uuid_arg(&job.args, "media_item_id"),
            "specific" => match uuid_arg(&job.args, "episode_id") {
                Some(episode) => {
                    let (_, library) = service_and_library(&self.state);
                    library.episode_show(episode).await.ok().flatten()
                }
                None => None,
            },
            _ => None,
        };
        args.announce(&self.state.events, job, show, &outcome);
        outcome
    }
}

impl TVShowSearchWorker {
    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    async fn run(&self, job: &Job, args: &SearchArgs) -> Outcome {
        let (service, library) = service_and_library(&self.state);
        match args.mode.as_str() {
            "all_monitored" => {
                let shows = match load_items(&library, "tv_show").await {
                    Ok(items) => items,
                    Err(error) => return Outcome::Error(error),
                };
                let mut errors = Vec::new();
                let mut searches = 0;
                let limits = SearchLimits::from_state(&self.state);
                for show in shows {
                    if searches >= limits.per_run {
                        tracing::warn!(
                            searches_performed = searches,
                            "Global search limit reached, stopping execution"
                        );
                        break;
                    }
                    match self
                        .search_show(&show, &service, None, args, true, false)
                        .await
                    {
                        Ok(outcome) => {
                            searches += outcome.searches;
                            errors.extend(outcome.errors);
                        }
                        Err(error) => errors.push(error),
                    }
                }
                tracing::info!(
                    searches_performed = searches,
                    "Automatic episode search completed"
                );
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
                    .search_episode(&show, &episode, &service, args, true, true)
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
                        args,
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
            "upgrade_episode" => {
                let Some(episode_id) = job
                    .arg("episode_id")
                    .and_then(Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                else {
                    return Outcome::Error("Invalid episode_id".to_owned());
                };
                let Some(media_file_id) = job
                    .arg("media_file_id")
                    .and_then(Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                else {
                    return Outcome::Error("Invalid media_file_id".to_owned());
                };
                self.run_upgrade_episode(episode_id, media_file_id, args)
                    .await
            }
            "upgrade_season" => {
                let Some(media_item_id) = job
                    .arg("media_item_id")
                    .and_then(Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                else {
                    return Outcome::Error("Invalid media_item_id".to_owned());
                };
                let Some(season_number) = job
                    .arg("season_number")
                    .and_then(Value::as_i64)
                    .and_then(|value| i32::try_from(value).ok())
                else {
                    return Outcome::Error("Invalid season_number".to_owned());
                };
                let Some(media_file_id) = job
                    .arg("media_file_id")
                    .and_then(Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                else {
                    return Outcome::Error("Invalid media_file_id".to_owned());
                };
                self.run_upgrade_season(media_item_id, season_number, media_file_id, args)
                    .await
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

    fn enabled(&self) -> bool {
        self.state
            .config
            .current()
            .typed(&crate::settings::UPGRADES_SWEEP_ENABLED)
            .and_then(|value| value.as_bool())
            .unwrap_or(true)
    }

    fn batch_size(&self) -> usize {
        self.state
            .config
            .current()
            .typed(&crate::settings::UPGRADES_SWEEP_BATCH_SIZE)
            .and_then(|value| value.as_i64())
            .filter(|size| *size > 0)
            .and_then(|size| usize::try_from(size).ok())
            .unwrap_or(50)
    }

    async fn insert_upgrade_job(
        &self,
        def: &WorkerDef,
        args: Value,
        media_item_id: Option<Uuid>,
    ) -> bool {
        let Some(jobs) = self.state.services.get::<mydia_jobs::Jobs>() else {
            tracing::warn!(
                ?media_item_id,
                ?args,
                "Failed to enqueue upgrade search: Jobs service unavailable"
            );
            return false;
        };
        match jobs.insert(def.new_job(args.clone())).await {
            Ok(_) => true,
            Err(error) => {
                tracing::warn!(
                    ?media_item_id,
                    ?args,
                    %error,
                    "Failed to enqueue upgrade search"
                );
                false
            }
        }
    }

    // Like `ids_for/3`, but reads the reasons actually searched for each
    // candidate (a season pack narrows its reasons to the ones the pack
    // itself carried).
    fn ids_for_searched(
        attempted: &[(UpgradeCandidate, Vec<UpgradeReason>)],
        reason: UpgradeReason,
    ) -> Vec<Uuid> {
        let mut ids = Vec::new();
        for (candidate, searched) in attempted {
            if searched.contains(&reason)
                && let Some(episode_id) = candidate.episode_id
                && !ids.contains(&episode_id)
            {
                ids.push(episode_id);
            }
        }
        ids
    }

    async fn sweep_movies(
        &self,
        library: &Library,
        budget: usize,
        scope: Option<Uuid>,
    ) -> Result<(usize, usize), String> {
        if budget == 0 {
            return Ok((0, 0));
        }
        let quality = if scope.is_none() {
            library
                .eligible_movies(budget as u64)
                .await
                .map_err(|error| error.to_string())?
        } else {
            Vec::new()
        };
        let language = library
            .language_eligible_movies(budget as u64, scope)
            .await
            .map_err(|error| error.to_string())?;
        let mut candidates =
            Library::merge_candidates(quality, language, |candidate| candidate.media_item_id);
        candidates.truncate(budget);
        let mut searches = 0_usize;
        for candidate in &candidates {
            let args = json!({
                "mode": "upgrade",
                "media_item_id": candidate.media_item_id,
                "media_file_id": candidate.media_file_id,
                "reasons": upgrades::reasons::encode(&candidate.reasons),
            });
            if self
                .insert_upgrade_job(&MOVIE_SEARCH, args, Some(candidate.media_item_id))
                .await
            {
                searches += 1;
            }
        }
        let checked: Vec<Uuid> = candidates
            .iter()
            .filter(|candidate| candidate.reasons.contains(&UpgradeReason::Quality))
            .map(|candidate| candidate.media_item_id)
            .collect();
        let language_checked: Vec<Uuid> = candidates
            .iter()
            .filter(|candidate| candidate.reasons.contains(&UpgradeReason::Language))
            .map(|candidate| candidate.media_item_id)
            .collect();
        library
            .stamp_checked(ReasonKind::Movie, &checked)
            .await
            .map_err(|error| error.to_string())?;
        library
            .stamp_language_checked(ReasonKind::Movie, &language_checked)
            .await
            .map_err(|error| error.to_string())?;
        Ok((searches, candidates.len()))
    }

    /// Decides pack-vs-individual and returns `(plan, searched)`, without
    /// enqueuing anything. A pack costs 1 regardless of how many episodes it
    /// covers; the individual plan costs one job per episode.
    async fn plan_group(
        &self,
        library: &Library,
        item_id: Uuid,
        season_number: i32,
        group: &[UpgradeCandidate],
    ) -> Result<(Vec<Value>, Vec<(UpgradeCandidate, Vec<UpgradeReason>)>), String> {
        let total = library
            .season_episode_total(item_id, season_number)
            .await
            .map_err(|error| error.to_string())?
            .unwrap_or(group.len())
            .max(1);
        let prefer_pack = (group.len() as f64 / total as f64) * 100.0 >= 70.0;
        let mut pack_reasons: Vec<UpgradeReason> = Vec::new();
        if prefer_pack {
            for candidate in group {
                for reason in &candidate.reasons {
                    if !pack_reasons.contains(reason) {
                        pack_reasons.push(*reason);
                    }
                }
            }
            let mut open = Vec::new();
            for reason in pack_reasons {
                if library
                    .bucket_open(ReasonKind::Season, reason, item_id, Some(season_number))
                    .await
                    .map_err(|error| error.to_string())?
                {
                    open.push(reason);
                }
            }
            pack_reasons = open;
        }
        if pack_reasons.is_empty() {
            let plan = group
                .iter()
                .map(|candidate| {
                    json!({
                        "mode": "upgrade_episode",
                        "episode_id": candidate.episode_id,
                        "media_file_id": candidate.media_file_id,
                        "reasons": upgrades::reasons::encode(&candidate.reasons),
                    })
                })
                .collect();
            let searched = group
                .iter()
                .map(|candidate| (candidate.clone(), candidate.reasons.clone()))
                .collect();
            return Ok((plan, searched));
        }
        let mut target = &group[0];
        for candidate in group.iter().skip(1) {
            if candidate.score > target.score {
                target = candidate;
            }
        }
        let plan = vec![json!({
            "mode": "upgrade_season",
            "media_item_id": item_id,
            "season_number": season_number,
            "media_file_id": target.media_file_id,
            "reasons": upgrades::reasons::encode(&pack_reasons),
        })];
        let searched = group
            .iter()
            .map(|candidate| {
                let reasons = candidate
                    .reasons
                    .iter()
                    .filter(|reason| pack_reasons.contains(reason))
                    .copied()
                    .collect();
                (candidate.clone(), reasons)
            })
            .collect();
        Ok((plan, searched))
    }

    async fn sweep_episodes(
        &self,
        library: &Library,
        budget: usize,
        scope: Option<Uuid>,
    ) -> Result<usize, String> {
        if budget == 0 {
            return Ok(0);
        }
        let quality = if scope.is_none() {
            library
                .eligible_episodes(budget as u64)
                .await
                .map_err(|error| error.to_string())?
        } else {
            Vec::new()
        };
        let language = library
            .language_eligible_episodes(budget as u64, scope)
            .await
            .map_err(|error| error.to_string())?;
        let candidates = Library::merge_candidates(quality, language, |candidate| {
            candidate.episode_id.unwrap_or(candidate.media_item_id)
        });
        let mut groups: std::collections::BTreeMap<(Uuid, i32), Vec<UpgradeCandidate>> =
            std::collections::BTreeMap::new();
        for candidate in candidates {
            let key = (
                candidate.media_item_id,
                candidate.season_number.unwrap_or(0),
            );
            groups.entry(key).or_default().push(candidate);
        }
        let mut planned = Vec::with_capacity(groups.len());
        for ((item_id, season_number), group) in groups {
            let (plan, searched) = self
                .plan_group(library, item_id, season_number, &group)
                .await?;
            planned.push((plan, searched));
        }
        let mut spent = 0_usize;
        let mut attempted: Vec<(UpgradeCandidate, Vec<UpgradeReason>)> = Vec::new();
        for (plan, searched) in planned {
            if budget <= spent {
                break;
            }
            let remaining = budget - spent;
            let cost = plan.len();
            if cost > remaining {
                continue;
            }
            let mut enqueued = 0_usize;
            for args in plan {
                if self.insert_upgrade_job(&TV_SHOW_SEARCH, args, None).await {
                    enqueued += 1;
                }
            }
            spent += enqueued;
            attempted.extend(searched);
        }
        let checked = Self::ids_for_searched(&attempted, UpgradeReason::Quality);
        library
            .stamp_checked(ReasonKind::Episode, &checked)
            .await
            .map_err(|error| error.to_string())?;
        let language_checked = Self::ids_for_searched(&attempted, UpgradeReason::Language);
        library
            .stamp_language_checked(ReasonKind::Episode, &language_checked)
            .await
            .map_err(|error| error.to_string())?;
        Ok(spent)
    }

    async fn run(
        &self,
        budget: usize,
        lead: &'static str,
        scope: Option<Uuid>,
    ) -> Result<(usize, usize), String> {
        let library = Library::from_state(&self.state);
        let (searches, movie_candidates) = if lead == "movies" {
            let (movie_searches, movie_candidates) =
                self.sweep_movies(&library, budget, scope).await?;
            let episode_searches = self
                .sweep_episodes(&library, budget.saturating_sub(movie_searches), scope)
                .await?;
            (movie_searches + episode_searches, movie_candidates)
        } else {
            let episode_searches = self.sweep_episodes(&library, budget, scope).await?;
            let (movie_searches, movie_candidates) = self
                .sweep_movies(&library, budget.saturating_sub(episode_searches), scope)
                .await?;
            (movie_searches + episode_searches, movie_candidates)
        };
        Ok((searches, movie_candidates))
    }
}

#[mydia_jobs::async_trait]
impl Worker for UpgradeSweepWorker {
    fn def(&self) -> &WorkerDef {
        &UPGRADE_SWEEP
    }

    async fn perform(&self, job: &Job) -> Outcome {
        if !self.enabled() {
            tracing::debug!("Upgrade sweep disabled, skipping");
            return Outcome::Ok;
        }
        let budget = self.batch_size();
        let scope = match job.arg("media_item_id") {
            None => None,
            Some(Value::String(raw)) => {
                if let Ok(id) = Uuid::parse_str(raw) {
                    Some(id)
                } else {
                    tracing::warn!(media_item_id = %raw, "Upgrade sweep scoped to an invalid media_item_id, skipping");
                    return Outcome::Ok;
                }
            }
            Some(_) => {
                tracing::warn!("Upgrade sweep scoped to a non-string media_item_id, skipping");
                return Outcome::Ok;
            }
        };
        let lead = match job.arg("lead").and_then(Value::as_str) {
            Some("movies") => "movies",
            Some("episodes") => "episodes",
            _ => {
                // `Date.to_gregorian_days/1` counts from 0000-01-01;
                // 1970-01-01 is day 719528 there.
                let days = i64::from(self.state.clock.now().date_naive().to_epoch_days()) + 719_528;
                if days.rem_euclid(2) == 0 {
                    "movies"
                } else {
                    "episodes"
                }
            }
        };
        match self.run(budget, lead, scope).await {
            Ok((searches, candidates)) => {
                tracing::info!(
                    candidates,
                    searches,
                    budget,
                    lead,
                    media_item_id = ?scope,
                    "Upgrade sweep complete"
                );
                Outcome::Ok
            }
            Err(error) => {
                tracing::error!(%error, "Upgrade sweep failed");
                Outcome::Error(error)
            }
        }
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
            .and_then(|value| Uuid::parse_str(value).ok())
        else {
            return Outcome::Error("Invalid media_file_id".to_owned());
        };
        let Some(hook) = self.state.services.get::<dyn UpgradeFinalize>() else {
            return Outcome::Error(
                "UpgradeFinalize hook is not registered (library_api provides it over Mydia.Upgrades)"
                    .to_owned(),
            );
        };
        match hook.finalize(media_file_id).await {
            Ok(()) => Outcome::Ok,
            Err(error) => Outcome::Error(error),
        }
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
