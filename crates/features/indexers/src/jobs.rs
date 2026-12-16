//! Indexers slice workers and cron entries
//! (`Mydia.Jobs.DefinitionSync`, `CardigannHealthCheck`,
//! `IndexerStatsCleanup`, `MovieSearch`, `TVShowSearch`, `UpgradeSweep`,
//! `UpgradeFinalize`).

use std::sync::Arc;

use chrono::Utc;
use mydia_http::AppState;
use mydia_jobs::{
    CronEntry, Job, JobState, Outcome, Unique, UniqueField, UniqueStates, Worker, WorkerDef,
};
use mydia_library::Library;
use mydia_library::api_items::ApiItem;
use mydia_library::filter::{CmpOp, FilterValue, ItemField, ItemPredicate, ItemQuery};
use mydia_library::listing::Status;
use serde_json::Value;
use uuid::Uuid;

use crate::hooks::{DownloadGrab, GrabTarget, UpgradeFinalize};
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
    .unique(Unique::new().period(3600).keys(&["media_file_id"]));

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

fn background_options(state: &AppState) -> SearchAllOptions {
    let config = state.config.current();
    let min_seeders = config
        .resolve(
            "downloads.min_seeders",
            &mydia_config::SettingKind::Int,
            &["AUTO_SEARCH_MIN_SEEDERS"],
        )
        .value
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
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

/// Search one target and apply backoff. Returns:
/// - `Ok(true)` when a result was selected and passed to the grab hook,
/// - `Ok(false)` when there were no results (backoff recorded),
/// - `Err(message)` when the search itself or the grab failed.
async fn search_and_grab(
    state: &AppState,
    service: &IndexersService,
    query: &str,
    target: GrabTarget,
    backoff_resource: (&str, Uuid, Option<i32>),
) -> Result<SearchAttempt, String> {
    let library = Library::from_state(state);
    let now = Utc::now();
    let backoffs = crate::backoff::SearchBackoffs::new(service.db().clone());
    if !backoffs
        .eligible(
            backoff_resource.0,
            backoff_resource.1,
            backoff_resource.2,
            now,
        )
        .await
        .map_err(|e| e.to_string())?
    {
        return Ok(SearchAttempt::SkippedBackoff);
    }
    let opts = background_options(state);
    let response = service
        .search_all(query, &opts)
        .await
        .map_err(|e| e.to_string())?;
    if response.results.is_empty() {
        if !response.deferred_by_rate_limits() {
            let _ = backoffs
                .record_failure(
                    backoff_resource.0,
                    backoff_resource.1,
                    "no_results",
                    backoff_resource.2,
                    now,
                )
                .await;
        }
        let _ = &library;
        return Ok(SearchAttempt::NoResults);
    }
    let best = &response.results[0];
    if let Some(grab) = state.services.get::<dyn DownloadGrab>() {
        match grab.initiate(best, &target).await {
            Ok(()) => {
                let _ = backoffs
                    .reset(backoff_resource.0, backoff_resource.1, backoff_resource.2)
                    .await;
                Ok(SearchAttempt::Grabbed)
            }
            Err(reason) => {
                let _ = backoffs
                    .record_failure(
                        backoff_resource.0,
                        backoff_resource.1,
                        "grab_failed",
                        backoff_resource.2,
                        now,
                    )
                    .await;
                Err(format!("grab failed for {}: {reason}", best.title))
            }
        }
    } else {
        Ok(SearchAttempt::GrabUnavailable)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchAttempt {
    Grabbed,
    NoResults,
    SkippedBackoff,
    GrabUnavailable,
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
        resource: (&str, Uuid, Option<i32>),
    ) -> Result<SearchAttempt, String> {
        let query = movie_query(movie);
        tracing::info!(
            media_item_id = %movie.id,
            title = %movie.title,
            query = %query,
            "Searching for movie"
        );
        search_and_grab(&self.state, service, &query, target, resource).await
    }
}

#[mydia_jobs::async_trait]
impl Worker for MovieSearchWorker {
    fn def(&self) -> &WorkerDef {
        &MOVIE_SEARCH
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let (service, library) = service_and_library(&self.state);
        let mode = job.arg("mode").and_then(Value::as_str).unwrap_or("");
        match mode {
            "all_monitored" => {
                let movies = match load_items(&library, "movie").await {
                    Ok(items) => items,
                    Err(error) => return Outcome::Error(error),
                };
                let candidates: Vec<ApiItem> = movies
                    .into_iter()
                    .filter(|item| {
                        item.monitored
                            && item.status.state == Status::Missing
                            && item.status.file_count.unwrap_or(0) == 0
                    })
                    .collect();
                tracing::info!(
                    total_count = candidates.len(),
                    "Starting automatic search for all monitored movies"
                );
                let mut grab_unavailable = false;
                let mut errors = Vec::new();
                for movie in candidates {
                    let target = GrabTarget {
                        media_item_id: Some(movie.id),
                        episode_id: None,
                        season_number: None,
                    };
                    match self
                        .search_movie(&movie, &service, target, ("movie", movie.id, None))
                        .await
                    {
                        Ok(SearchAttempt::GrabUnavailable) => grab_unavailable = true,
                        Ok(_) => {}
                        Err(error) => errors.push(error),
                    }
                }
                if grab_unavailable {
                    Outcome::Error(
                        "downloads grab API is unavailable: no DownloadGrab hook is registered"
                            .to_owned(),
                    )
                } else if !errors.is_empty() {
                    Outcome::Error(errors.join("; "))
                } else {
                    Outcome::Ok
                }
            }
            "specific" => {
                let Some(id) = job
                    .arg("media_item_id")
                    .and_then(Value::as_str)
                    .and_then(|v| Uuid::parse_str(v).ok())
                else {
                    return Outcome::Error("Invalid media_item_id".to_owned());
                };
                let recheck = job.arg("recheck").and_then(Value::as_bool).unwrap_or(false);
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
                if recheck && !movie.monitored {
                    tracing::info!(media_item_id = %id, "Skipping grab-delay re-check - movie is no longer monitored");
                    return Outcome::Ok;
                }
                let target = GrabTarget {
                    media_item_id: Some(movie.id),
                    episode_id: None,
                    season_number: None,
                };
                match self
                    .search_movie(&movie, &service, target, ("movie", movie.id, None))
                    .await
                {
                    Ok(SearchAttempt::GrabUnavailable) => Outcome::Error(
                        "downloads grab API is unavailable: no DownloadGrab hook is registered"
                            .to_owned(),
                    ),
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

    async fn search_show(
        &self,
        show: &ApiItem,
        service: &IndexersService,
        season_filter: Option<i32>,
    ) -> Result<ShowOutcome, String> {
        let today = Utc::now().date_naive();
        let mut outcome = ShowOutcome::default();
        let mut seasons: std::collections::BTreeMap<
            i32,
            Vec<&mydia_library::api_items::ApiEpisode>,
        > = std::collections::BTreeMap::new();
        for episode in &show.episodes {
            if !episode.monitored || episode.has_file {
                continue;
            }
            if episode.air_date.is_some_and(|date| date > today) {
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
                .filter(|e| e.season_number == season_number)
                .count()
                .max(missing.len());
            let prefer_pack = (missing.len() as f64 / total.max(1) as f64) * 100.0 >= 70.0;
            if prefer_pack {
                let query = season_query(&show.title, season_number.max(0) as u32);
                let target = GrabTarget {
                    media_item_id: Some(show.id),
                    episode_id: None,
                    season_number: Some(season_number),
                };
                match search_and_grab(
                    &self.state,
                    service,
                    &query,
                    target,
                    ("season", show.id, Some(season_number)),
                )
                .await
                {
                    Ok(SearchAttempt::GrabUnavailable) => outcome.grab_unavailable = true,
                    Ok(_) => outcome.searches += 1,
                    Err(error) => outcome.errors.push(error),
                }
            } else {
                for episode in missing {
                    let query = episode_query(
                        &show.title,
                        season_number.max(0) as u32,
                        episode.episode_number.max(0) as u32,
                    );
                    let target = GrabTarget {
                        media_item_id: Some(show.id),
                        episode_id: Some(episode.id),
                        season_number: Some(season_number),
                    };
                    match search_and_grab(
                        &self.state,
                        service,
                        &query,
                        target,
                        ("episode", episode.id, None),
                    )
                    .await
                    {
                        Ok(SearchAttempt::GrabUnavailable) => outcome.grab_unavailable = true,
                        Ok(_) => outcome.searches += 1,
                        Err(error) => outcome.errors.push(error),
                    }
                }
            }
        }
        Ok(outcome)
    }
}

#[derive(Debug, Default)]
struct ShowOutcome {
    searches: usize,
    errors: Vec<String>,
    grab_unavailable: bool,
}

#[mydia_jobs::async_trait]
impl Worker for TVShowSearchWorker {
    fn def(&self) -> &WorkerDef {
        &TV_SHOW_SEARCH
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let (service, library) = service_and_library(&self.state);
        let mode = job.arg("mode").and_then(Value::as_str).unwrap_or("");
        match mode {
            "all_monitored" => {
                let shows = match load_items(&library, "tv_show").await {
                    Ok(items) => items,
                    Err(error) => return Outcome::Error(error),
                };
                let mut grab_unavailable = false;
                let mut errors = Vec::new();
                for show in shows {
                    match self.search_show(&show, &service, None).await {
                        Ok(outcome) => {
                            grab_unavailable |= outcome.grab_unavailable;
                            errors.extend(outcome.errors);
                        }
                        Err(error) => errors.push(error),
                    }
                }
                if grab_unavailable {
                    Outcome::Error(
                        "downloads grab API is unavailable: no DownloadGrab hook is registered"
                            .to_owned(),
                    )
                } else if !errors.is_empty() {
                    Outcome::Error(errors.join("; "))
                } else {
                    Outcome::Ok
                }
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
                let Some(episode) = show.episodes.iter().find(|e| e.id == episode_id) else {
                    return Outcome::Error("Episode not found".to_owned());
                };
                if job.arg("recheck").and_then(Value::as_bool).unwrap_or(false)
                    && (!episode.monitored || !show.monitored)
                {
                    return Outcome::Ok;
                }
                let query = episode_query(
                    &show.title,
                    episode.season_number.max(0) as u32,
                    episode.episode_number.max(0) as u32,
                );
                let target = GrabTarget {
                    media_item_id: Some(show.id),
                    episode_id: Some(episode.id),
                    season_number: Some(episode.season_number),
                };
                match search_and_grab(
                    &self.state,
                    &service,
                    &query,
                    target,
                    ("episode", episode.id, None),
                )
                .await
                {
                    Ok(SearchAttempt::GrabUnavailable) => Outcome::Error(
                        "downloads grab API is unavailable: no DownloadGrab hook is registered"
                            .to_owned(),
                    ),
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
                let season_filter = if mode == "season" { season } else { None };
                match self.search_show(&show, &service, season_filter).await {
                    Ok(outcome) if outcome.grab_unavailable => Outcome::Error(
                        "downloads grab API is unavailable: no DownloadGrab hook is registered"
                            .to_owned(),
                    ),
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
