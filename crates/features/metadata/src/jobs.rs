//! Oban workers and cron schedules owned by the `metadata` slice:
//! - `Mydia.Jobs.MetadataRefresh` (`cron: 0 5 * * 0` with `{"refresh_all": true}`)
//! - `Mydia.Jobs.MetadataBackfill` (`cron: 15 5 * * *`)
//! - `Mydia.Jobs.AiringEpisodeRefresh` (`cron: 30 0 * * *` `{"scope":"all"}` & `30 6,12,18 * * *` `{"scope":"hot"}`)
//! - `Mydia.Jobs.ContentRatingFetch` (enqueued once at boot)
//! - `Mydia.Jobs.ContentRatingAgeBackfill` (enqueued once at boot)
//! - `Mydia.Jobs.EpisodeFetch`

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, LazyLock};

use chrono::{Duration, NaiveDate};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_core::error_report::{ErrorReport, ErrorReporter, StackFrame, catch_panic};
use mydia_db::{Db, DbError};
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_http::AppState;
use mydia_jobs::{
    CronEntry, HistoryFilter, Job, JobState, Jobs, JobsError, NewJob, Outcome, PENDING_STATES,
    Unique, UniqueField, UniqueStates, Worker, WorkerDef,
};
use mydia_library::Library;
use mydia_library::add::{EpisodeTitleChange, RefreshedMetadata};
use mydia_library::entities::{episodes, media_items};
use mydia_library::filter::{CmpOp, FilterValue, ItemField, ItemPredicate, ItemQuery, ItemSort};
use mydia_library::hooks::ProviderEpisode;
use mydia_library::show_files::ShowFilter;
use rand::Rng as _;
use regex::Regex;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::content_rating;
use crate::error::MetadataError;
use crate::options::{FetchOptions, SeasonOptions, SeasonOrder};
use crate::service::{Metadata, default_append_to_response};
use crate::title_match;
use crate::types::{MediaKind, Provider, Ref};

/// `use Oban.Worker, queue: :media, max_attempts: 3`.
pub const METADATA_REFRESH: WorkerDef = WorkerDef::new("Mydia.Jobs.MetadataRefresh")
    .queue("media")
    .max_attempts(3);

/// `use Oban.Worker, queue: :media, max_attempts: 3, unique: [period: 86_400, states: [:suspended, :available, :scheduled, :executing, :retryable]]`.
pub const METADATA_BACKFILL: WorkerDef = WorkerDef::new("Mydia.Jobs.MetadataBackfill")
    .queue("media")
    .max_attempts(3)
    .unique(Unique::new().period(86_400).states(UniqueStates::List(&[
        JobState::Suspended,
        JobState::Available,
        JobState::Scheduled,
        JobState::Executing,
        JobState::Retryable,
    ])));

/// `use Oban.Worker, queue: :media, max_attempts: 3`.
pub const AIRING_EPISODE_REFRESH: WorkerDef = WorkerDef::new("Mydia.Jobs.AiringEpisodeRefresh")
    .queue("media")
    .max_attempts(3);

/// `use Oban.Worker, queue: :media, max_attempts: 3, unique: [period: :infinity, keys: [:version], states: :all]`.
pub const CONTENT_RATING_FETCH: WorkerDef = WorkerDef::new("Mydia.Jobs.ContentRatingFetch")
    .queue("media")
    .max_attempts(3)
    .unique(
        Unique::new()
            .infinity()
            .keys(&["version"])
            .states(UniqueStates::All),
    );

/// `use Oban.Worker, queue: :media, max_attempts: 3, unique: [period: 3_600, states: [:suspended, :available, :scheduled, :executing, :retryable]]`.
pub const CONTENT_RATING_AGE_BACKFILL: WorkerDef =
    WorkerDef::new("Mydia.Jobs.ContentRatingAgeBackfill")
        .queue("media")
        .max_attempts(3)
        .unique(Unique::new().period(3_600).states(UniqueStates::List(&[
            JobState::Suspended,
            JobState::Available,
            JobState::Scheduled,
            JobState::Executing,
            JobState::Retryable,
        ])));

/// `use Oban.Worker, queue: :media, max_attempts: 3, unique: [period: :infinity, keys: [:media_item_id], states: [:available, :scheduled, :executing, :retryable]]`.
pub const EPISODE_FETCH: WorkerDef = WorkerDef::new("Mydia.Jobs.EpisodeFetch")
    .queue("media")
    .max_attempts(3)
    .unique(
        Unique::new()
            .infinity()
            .keys(&["media_item_id"])
            .states(UniqueStates::List(&[
                JobState::Available,
                JobState::Scheduled,
                JobState::Executing,
                JobState::Retryable,
            ])),
    );

/// Unique constraint applied by [`MetadataBackfillWorker`] when staggering
/// individual `MetadataRefresh` jobs.
const ITEM_REFRESH_UNIQUE: Unique =
    Unique::new()
        .infinity()
        .keys(&["media_item_id"])
        .states(UniqueStates::List(&[
            JobState::Available,
            JobState::Scheduled,
            JobState::Executing,
            JobState::Retryable,
        ]));

/// Unique constraint of a refresh someone asked for. Only another forced one
/// stands for it: a pending backfill job may skip the seasons.
const REQUESTED_REFRESH_UNIQUE: Unique = ITEM_REFRESH_UNIQUE.keys(&["media_item_id", "force"]);

const REFRESH_ALL_MAX_STARTUP_DELAY_SECS: u64 = 30 * 60;
const AIRING_MAX_STARTUP_DELAY_SECS: u64 = 15 * 60;
const BACKFILL_STAGGER_SECS: i64 = 15;
/// Below the queue's other jobs, so refreshing a whole library does not hold
/// up the episodes of a show added meanwhile.
const REQUESTED_REFRESH_PRIORITY: i32 = 5;
const CONTENT_RATING_FETCH_VERSION: i64 = 1;
const CONTENT_RATING_DEFAULT_DELAY_MS: u64 = 500;
const CONTENT_RATING_JITTER_MS: u64 = 250;
const CONTENT_RATING_DEFAULT_BATCH: usize = 100;
const AGE_BACKFILL_DEFAULT_BATCH: usize = 500;
const PASS_FAILURE_SAMPLE_LIMIT: usize = 10;
const MAX_TITLE_CHANGE_SAMPLES: usize = 10;

const AIRING_DAYS_AFTER: i64 = 14;
const AIRING_DAYS_BEFORE: i64 = 7;
const AIRING_HOT_MARGIN_DAYS: i64 = 1;

#[expect(clippy::expect_used, reason = "valid static regex literal")]
static NUMBERED_EPISODE_TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^episode\s*#?\d+$").expect("numbered episode regex"));

pub(crate) fn system_admin() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::LibraryEnvKey,
    )
}

/// `Mydia.Jobs.StartupJitter.delay/2`: snoozes on the first run (`meta.snoozed`
/// absent or `0`) and runs once snoozed.
pub fn startup_jitter(job: &Job, max_seconds: u64) -> Option<u64> {
    let already_snoozed = job
        .meta
        .get("snoozed")
        .and_then(Value::as_i64)
        .is_some_and(|count| count > 0);
    if already_snoozed || max_seconds == 0 {
        None
    } else {
        Some(rand::rng().random_range(1..=max_seconds))
    }
}

/// The per-item `rescue` of `MetadataRefresh.safe_refresh/2` and
/// `AiringEpisodeRefresh.safe_refresh/3`: runs one item's refresh so that a
/// panic fails only that item. The panic is reported to the error tracker
/// (`ErrorTracker.report/3` with `media_item_id`; that report is what keeps
/// the crash visible while the pass carries on) and becomes the item's
/// `{:exception, message}` failure.
async fn isolated<T>(
    reporter: Option<&Arc<dyn ErrorReporter>>,
    worker: &str,
    media_item_id: Uuid,
    refresh: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    match catch_panic(refresh).await {
        Ok(result) => result,
        Err(message) => {
            tracing::warn!(
                %media_item_id,
                error = %message,
                "Exception refreshing, continuing pass"
            );
            if let Some(reporter) = reporter {
                reporter.report(
                    ErrorReport::panic(message.clone())
                        .frame(StackFrame::new(worker, "safe_refresh", 2))
                        .context("media_item_id", media_item_id.to_string()),
                );
            }
            Err(format!("{{:exception, {message:?}}}"))
        }
    }
}

/// `Mydia.Jobs.PassFailures.report/4`: emits one `job.failed` [`ActivityRecord`]
/// summarizing pass failures when any item failed.
pub fn report_pass_failures(
    events: &EventBus,
    job_name: &str,
    noun: &str,
    failures: &[(Uuid, String, String)],
    total: usize,
) {
    if failures.is_empty() {
        return;
    }
    let failed = failures.len();
    let succeeded = total.saturating_sub(failed);
    let samples: Vec<Value> = failures
        .iter()
        .take(PASS_FAILURE_SAMPLE_LIMIT)
        .map(|(id, title, reason)| {
            json!({
                "media_item_id": id.to_string(),
                "title": title,
                "reason": reason,
            })
        })
        .collect();
    let message = format!(
        "{failed} of {total} {noun} failed to refresh (showing {} of {failed})",
        samples.len()
    );
    events.publish(ActivityRecord {
        category: "system".to_owned(),
        kind: "job.failed".to_owned(),
        actor_type: Some("job".to_owned()),
        actor_id: Some(job_name.to_owned()),
        resource_type: None,
        resource_id: None,
        severity: Severity::Error,
        metadata: json!({
            "job_name": job_name,
            "error_message": message,
            "total": total,
            "succeeded": succeeded,
            "failed": failed,
            "sample_failures": samples,
        }),
    });
}

/// `Mydia.Events.episode_titles_updated/4`: one `media_item.episode_titles_updated`
/// [`ActivityRecord`] per refresh, only when at least one episode title
/// really changed. `count` carries the full number of changes and `changes`
/// keeps the first ten samples.
fn publish_episode_titles_updated(
    events: &EventBus,
    media_item_id: Uuid,
    title: &str,
    media_type: &str,
    changes: &[EpisodeTitleChange],
    actor_type: &str,
    actor_id: &str,
) {
    if changes.is_empty() {
        return;
    }
    let samples: Vec<Value> = changes
        .iter()
        .take(MAX_TITLE_CHANGE_SAMPLES)
        .map(|change| {
            json!({
                "season": change.season,
                "episode": change.episode,
                "old": change.old,
                "new": change.new,
            })
        })
        .collect();
    events.publish(ActivityRecord {
        category: "media".to_owned(),
        kind: "media_item.episode_titles_updated".to_owned(),
        actor_type: Some(actor_type.to_owned()),
        actor_id: Some(actor_id.to_owned()),
        resource_type: Some("media_item".to_owned()),
        resource_id: Some(media_item_id),
        severity: Severity::Info,
        metadata: json!({
            "title": title,
            "media_type": media_type,
            "count": changes.len(),
            "changes": samples,
        }),
    });
}

fn show_status_completed(metadata_json: Option<&str>) -> bool {
    let Some(raw) = metadata_json else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    value
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "ended" | "canceled" | "cancelled"
            )
        })
}

/// `EpisodeSync.should_skip_season_refresh?/1`: a show refreshed inside its
/// threshold window (24 h while airing, 168 h once ended) skips the episode
/// re-read. The thresholds are the library slice's `media.*` settings, read
/// through the shared config handle.
fn should_skip_season_refresh(
    metadata: &Metadata,
    item: &media_items::Model,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let Some(stamped) = item.seasons_refreshed_at else {
        return false;
    };
    let completed = show_status_completed(item.metadata.as_deref());
    let hours = if completed {
        metadata
            .setting_i64(&mydia_library::settings::COMPLETED_SHOW_REFRESH_THRESHOLD_HOURS)
            .unwrap_or(168)
    } else {
        metadata
            .setting_i64(&mydia_library::settings::SEASON_REFRESH_THRESHOLD_HOURS)
            .unwrap_or(24)
    };
    let diff = (now.timestamp() - stamped.get().timestamp()).max(0);
    diff < hours * 3600
}

/// The skipping branch of `EpisodeSync.refresh_episodes_for_tv_show/2`: a show
/// inside its season-refresh threshold is not re-read, and the count it reports
/// is the number of episodes it already has.
async fn existing_episode_count(
    library: &Library,
    item: &media_items::Model,
) -> Result<usize, String> {
    tracing::info!(
        "Skipping season refresh for {} - recently refreshed at {}",
        item.title,
        item.seasons_refreshed_at
            .map(|at| at.get().to_rfc3339())
            .unwrap_or_default()
    );
    library
        .episodes_of(&system_admin(), item.id.0)
        .await
        .map(|episodes| episodes.len())
        .map_err(|e| e.to_string())
}

/// `Mydia.Media.Refresh.resolve_provider/1`: resolves `(id, provider)` for a library item.
pub fn resolve_provider(item: &media_items::Model) -> Option<(i64, Provider)> {
    match item.metadata_source.as_deref() {
        Some("tmdb") if item.tmdb_id.is_some() => {
            return item.tmdb_id.map(|id| (i64::from(id), Provider::Tmdb));
        }
        Some("tvdb") if item.tvdb_id.is_some() => {
            return item.tvdb_id.map(|id| (i64::from(id), Provider::Tvdb));
        }
        _ => {}
    }
    if let Some(id) = item.tvdb_id {
        return Some((i64::from(id), Provider::Tvdb));
    }
    if let Some(id) = item.tmdb_id {
        return Some((i64::from(id), Provider::Tmdb));
    }
    let raw = item.metadata.as_deref()?;
    let Value::Object(map) = serde_json::from_str::<Value>(raw).ok()? else {
        return None;
    };
    let id =
        parse_json_int_id(map.get("id")).or_else(|| parse_json_int_id(map.get("provider_id")))?;
    let provider = match item.metadata_source.as_deref() {
        Some("tvdb") => Provider::Tvdb,
        Some("tmdb") => Provider::Tmdb,
        _ => match map.get("provider").and_then(Value::as_str) {
            Some("tvdb") => Provider::Tvdb,
            _ => Provider::Tmdb,
        },
    };
    Some((id, provider))
}

fn parse_json_int_id(val: Option<&Value>) -> Option<i64> {
    match val? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse::<i64>().ok(),
        _ => None,
    }
}

/// `TitleMatch.do_recover_provider_id_by_title/3` +
/// `select_and_update_provider_id/3` and `Refresh.recover/3`: searches by
/// title with Elixir's scored match (retrying without the year when an
/// empty result came back), persists the recovered id in the column its
/// provider owns (`tvdb_id` for a TV show's TVDB match, `tmdb_id`
/// otherwise) and returns the resolved pair.
#[expect(clippy::similar_names, reason = "TMDB and TVDB ids")]
async fn recover_provider_id_by_title(
    metadata: &Metadata,
    library: &Library,
    item: &media_items::Model,
    kind: MediaKind,
) -> Option<(i64, Provider)> {
    let (matched_id, provider) =
        match title_match::recover_provider_id_by_title(metadata, &item.title, item.year, kind)
            .await
        {
            Ok(Some(matched)) => matched,
            Ok(None) => {
                tracing::info!(
                    media_item_id = %item.id.0,
                    title = %item.title,
                    "Title search found no confident provider match"
                );
                return None;
            }
            Err(error) => {
                tracing::warn!(
                    media_item_id = %item.id.0,
                    title = %item.title,
                    %error,
                    "Title search for a provider id failed"
                );
                return None;
            }
        };
    let Ok(id_value) = i32::try_from(matched_id) else {
        tracing::warn!(
            media_item_id = %item.id.0,
            title = %item.title,
            provider_id = matched_id,
            "Recovered provider id does not fit the column"
        );
        return None;
    };
    let tvdb_slot = kind == MediaKind::TvShow && provider == Provider::Tvdb;
    let (tmdb_id, tvdb_id) = if tvdb_slot {
        (None, Some(id_value))
    } else {
        (Some(id_value), None)
    };
    match library
        .apply_recovered_provider_id(item.id.0, tmdb_id, tvdb_id, "Provider ID recovered")
        .await
    {
        Ok(()) => {
            tracing::info!(
                media_item_id = %item.id.0,
                title = %item.title,
                id_field = if tvdb_slot { "tvdb_id" } else { "tmdb_id" },
                provider_id = matched_id,
                "Recovered provider ID via title search"
            );
            Some((matched_id, provider))
        }
        Err(error) => {
            // Elixir swallows the update failure and returns the unchanged
            // item, which then resolves to no provider id.
            tracing::warn!(
                media_item_id = %item.id.0,
                title = %item.title,
                %error,
                "Recovered provider ID could not be persisted"
            );
            None
        }
    }
}

/// `EpisodeSync.maybe_discover_tvdb_id/3`: a TV show that resolves to TMDB,
/// has no `tvdb_id` and no explicit `metadata_source` title-searches TVDB and,
/// on a confident match, persists the TVDB id, switches the show's metadata
/// source to TVDB and returns `(tvdb_id, Provider::Tvdb)` for this refresh.
///
/// A failed search, no match, or a persistence failure leaves the show on
/// TMDB and returns `None`.
async fn maybe_discover_tvdb_id(
    metadata: &Metadata,
    library: &Library,
    item: &media_items::Model,
) -> Option<(i64, Provider)> {
    if item.r#type != "tv_show" || item.tvdb_id.is_some() || item.metadata_source.is_some() {
        return None;
    }
    if !matches!(resolve_provider(item), Some((_, Provider::Tmdb))) {
        return None;
    }
    let matched = recover_provider_id_by_title(metadata, library, item, MediaKind::TvShow).await?;
    // TVDB discovery only adopts a TVDB match; anything else leaves the show
    // on TMDB.
    if matched.1 != Provider::Tvdb {
        return None;
    }
    tracing::info!(
        media_item_id = %item.id.0,
        title = %item.title,
        tvdb_id = matched.0,
        "Discovered TVDB ID for TV show"
    );
    Some(matched)
}

/// `Mydia.Media.EpisodePlaceholder`: detects placeholder episode titles, overviews, and stills.
pub mod placeholder {
    use super::NUMBERED_EPISODE_TITLE;

    fn is_word_placeholder(normalized: &str) -> bool {
        normalized.is_empty() || matches!(normalized, "tba" | "tbd" | "tbc")
    }

    /// True when an episode title is missing or a provider placeholder (`TBA`, `Episode 8`, ...).
    pub fn is_title(title: Option<&str>) -> bool {
        match title {
            None => true,
            Some(raw) => {
                let norm = raw.trim().to_ascii_lowercase();
                is_word_placeholder(&norm) || NUMBERED_EPISODE_TITLE.is_match(&norm)
            }
        }
    }

    /// True when an episode overview is missing or a placeholder (`TBA`, `TBD`, `TBC`).
    pub fn is_overview(overview: Option<&str>) -> bool {
        match overview {
            None => true,
            Some(raw) => is_word_placeholder(&raw.trim().to_ascii_lowercase()),
        }
    }

    /// True when an episode still path is missing or blank.
    pub fn is_still(still_path: Option<&str>) -> bool {
        match still_path {
            None => true,
            Some(raw) => raw.trim().is_empty(),
        }
    }
}

/// Scope of [`AiringEpisodeRefreshWorker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiringScope {
    Hot,
    All,
}

impl AiringScope {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "hot" => Some(Self::Hot),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// `Mydia.Media.AiringRefresh.due_seasons/2`: returns `(show, sorted_season_numbers)`
/// for monitored TV shows with placeholder/missing-detail episodes in `[today - 14, today + 7]`.
pub async fn due_airing_seasons(
    library: &Library,
    today: NaiveDate,
    scope: AiringScope,
) -> Result<Vec<(media_items::Model, Vec<i32>)>, String> {
    let from_date = today - Duration::days(AIRING_DAYS_AFTER);
    let to_date = today + Duration::days(AIRING_DAYS_BEFORE);

    let show_ids: Vec<Uuid> = library
        .tv_shows(&ShowFilter::All)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    if show_ids.is_empty() {
        return Ok(Vec::new());
    }

    let items = library
        .visible_items(&system_admin(), &show_ids)
        .await
        .map_err(|e| e.to_string())?;
    let monitored: HashMap<Uuid, media_items::Model> = items
        .into_iter()
        .filter(|m| m.r#type == "tv_show" && m.monitored == Some(true))
        .map(|m| (m.id.0, m))
        .collect();
    if monitored.is_empty() {
        return Ok(Vec::new());
    }

    let monitored_ids: Vec<Uuid> = monitored.keys().copied().collect();
    let episodes_by_show = library
        .show_episodes(&monitored_ids)
        .await
        .map_err(|e| e.to_string())?;

    let mut out = Vec::new();
    for (show_id, show) in monitored {
        let Some(eps) = episodes_by_show.get(&show_id) else {
            continue;
        };
        let mut seasons: Vec<i32> = eps
            .iter()
            .filter(|ep| {
                let Some(air_date) = ep.air_date.map(|d| d.0) else {
                    return false;
                };
                if air_date < from_date || air_date > to_date {
                    return false;
                }
                episode_needs_refresh(ep, today) && episode_in_scope(air_date, today, scope)
            })
            .map(|ep| ep.season_number)
            .collect();
        if seasons.is_empty() {
            continue;
        }
        seasons.sort_unstable();
        seasons.dedup();
        out.push((show, seasons));
    }

    out.sort_by(|(a, _), (b, _)| (a.title.as_str(), a.id.0).cmp(&(b.title.as_str(), b.id.0)));
    Ok(out)
}

fn episode_needs_refresh(ep: &episodes::Model, today: NaiveDate) -> bool {
    if placeholder::is_title(ep.title.as_deref()) {
        return true;
    }
    let aired_on_or_before_today = ep.air_date.is_some_and(|d| d.0 <= today);
    aired_on_or_before_today && missing_aired_details(ep.metadata.as_deref())
}

fn missing_aired_details(metadata: Option<&str>) -> bool {
    let Some(raw) = metadata else {
        return true;
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
        return true;
    };
    let overview = map.get("overview").and_then(Value::as_str);
    let still = map.get("still_path").and_then(Value::as_str);
    placeholder::is_overview(overview) || placeholder::is_still(still)
}

fn episode_in_scope(air_date: NaiveDate, today: NaiveDate, scope: AiringScope) -> bool {
    match scope {
        AiringScope::All => true,
        AiringScope::Hot => (air_date - today).num_days().abs() <= AIRING_HOT_MARGIN_DAYS,
    }
}

fn season_to_episodes(
    season: &crate::types::SeasonData,
    season_number: i64,
) -> Vec<ProviderEpisode> {
    season
        .episodes
        .iter()
        .filter_map(|episode| {
            let season = episode
                .season_number
                .or(Some(season_number))
                .and_then(|n| i32::try_from(n).ok())?;
            let number = episode.episode_number.and_then(|n| i32::try_from(n).ok())?;
            let air_date = episode
                .air_date
                .as_deref()
                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
            let metadata_json = serde_json::to_string(episode).ok();
            Some(ProviderEpisode {
                season_number: season,
                episode_number: number,
                title: episode.name.clone(),
                air_date,
                absolute_number: episode.absolute_number.and_then(|n| i32::try_from(n).ok()),
                provider_episode_id: episode.provider_episode_id.clone(),
                metadata_json,
            })
        })
        .collect()
}

/// The episodes a show's seasons yielded and how many seasons failed to fetch
/// (`EpisodeSync.refresh_episodes_for_tv_show/2`'s `failed_seasons`, and the
/// count behind `refresh_seasons/3`'s `{:error, {:failed_seasons, count}}`).
struct FetchedEpisodes {
    episodes: Vec<ProviderEpisode>,
    failed_seasons: usize,
}

/// Fetches season payloads from the relay for a TV show. A season that fails
/// is counted and left out, so the other seasons' episodes still come back.
async fn fetch_show_episodes(
    metadata: &Metadata,
    provider: Provider,
    provider_id: i64,
    season_numbers: &[i32],
    season_order: Option<SeasonOrder>,
    stored_seasons: Option<&[crate::types::SeasonInfo]>,
    original_language: Option<&str>,
) -> Result<FetchedEpisodes, String> {
    let series_ref = Ref {
        provider,
        id: provider_id,
    };
    let mut fetched = FetchedEpisodes {
        episodes: Vec::new(),
        failed_seasons: 0,
    };
    match provider {
        Provider::Tmdb => {
            for &season_num in season_numbers {
                match fetch_season_episodes(
                    metadata,
                    series_ref,
                    provider_id,
                    season_num,
                    None,
                    original_language,
                )
                .await
                {
                    Ok(episodes) => fetched.episodes.extend(episodes),
                    Err(error) => {
                        tracing::error!(
                            provider_id,
                            season_number = season_num,
                            %error,
                            "Failed to create episodes for season"
                        );
                        fetched.failed_seasons += 1;
                    }
                }
            }
        }
        Provider::Tvdb => {
            let (listed_seasons, tvdb_season_ids) = tvdb_listed_seasons(
                metadata,
                provider_id,
                season_numbers,
                season_order,
                stored_seasons,
            )
            .await?;
            for &season_num in season_numbers {
                // `EpisodeSync.refresh_seasons/3` skips a season its show does
                // not list.
                if !listed_seasons.contains(&i64::from(season_num)) {
                    tracing::warn!(
                        provider_id,
                        season_number = season_num,
                        "Season missing from stored metadata, skipping refresh"
                    );
                    continue;
                }
                // A listed season without a TVDB season id is still fetched:
                // `fetch_season` refuses it (`fetch_season_by_ref_cached/4`'s
                // `validate_tvdb_season_opts/2`), so it counts as a failed
                // season and `seasons_refreshed_at` stays unstamped, as in
                // `EpisodeSync.create_episodes_for_season/3`.
                match fetch_season_episodes(
                    metadata,
                    series_ref,
                    provider_id,
                    season_num,
                    tvdb_season_ids.get(&i64::from(season_num)).copied(),
                    original_language,
                )
                .await
                {
                    Ok(episodes) => fetched.episodes.extend(episodes),
                    Err(error) => {
                        tracing::error!(
                            provider_id,
                            season_number = season_num,
                            %error,
                            "Failed to create episodes for season"
                        );
                        fetched.failed_seasons += 1;
                    }
                }
            }
        }
    }
    Ok(fetched)
}

/// The seasons a TVDB show lists in its ordering (with or without a TVDB
/// season id) and the TVDB season id of each that has one: the stored
/// seasons first, then the series' raw seasons when a wanted season has no id.
async fn tvdb_listed_seasons(
    metadata: &Metadata,
    provider_id: i64,
    season_numbers: &[i32],
    season_order: Option<SeasonOrder>,
    stored_seasons: Option<&[crate::types::SeasonInfo]>,
) -> Result<(HashSet<i64>, HashMap<i64, i64>), String> {
    let mut listed_seasons: HashSet<i64> = stored_seasons
        .into_iter()
        .flatten()
        .filter_map(|s| s.season_number)
        .collect();
    let mut tvdb_season_ids: HashMap<i64, i64> = stored_seasons
        .into_iter()
        .flatten()
        .filter_map(|s| Some((s.season_number?, s.tvdb_season_id?)))
        .collect();
    if season_numbers
        .iter()
        .any(|n| !tvdb_season_ids.contains_key(&i64::from(*n)))
    {
        let order_type = season_order.unwrap_or_default().tvdb_type();
        let raw = metadata
            .tvdb_raw_seasons(provider_id)
            .await
            .map_err(|e| e.to_string())?;
        for entry in raw {
            let matches_order = entry
                .get("type")
                .and_then(|t| t.get("type"))
                .and_then(Value::as_str)
                == Some(order_type);
            let Some(num) = entry.get("number").and_then(Value::as_i64) else {
                continue;
            };
            if !matches_order {
                continue;
            }
            listed_seasons.insert(num);
            if let Some(sid) = entry.get("id").and_then(Value::as_i64) {
                tvdb_season_ids.insert(num, sid);
            }
        }
    }
    Ok((listed_seasons, tvdb_season_ids))
}

/// One season's episodes. `EpisodeSync.refresh_episodes_for_tv_show/2` and
/// `refresh_seasons/3` drop the season's cached entry before the refresh
/// fetch, so a warm 24 h entry never hides a provider-side change.
async fn fetch_season_episodes(
    metadata: &Metadata,
    series_ref: Ref,
    provider_id: i64,
    season_number: i32,
    tvdb_season_id: Option<i64>,
    original_language: Option<&str>,
) -> Result<Vec<ProviderEpisode>, MetadataError> {
    metadata.invalidate_season(provider_id, i64::from(season_number), None, tvdb_season_id);
    let season = metadata
        .fetch_season(
            series_ref,
            i64::from(season_number),
            &SeasonOptions {
                tvdb_season_id,
                original_language: original_language.map(str::to_owned),
                ..SeasonOptions::default()
            },
        )
        .await?;
    Ok(season_to_episodes(&season, i64::from(season_number)))
}

/// Why one item's refresh failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RefreshError {
    /// The provider answered that it has no such title, which asking again
    /// does not change.
    #[error("{0}")]
    TitleGone(String),
    #[error("{0}")]
    Failed(String),
}

impl Classify for RefreshError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::TitleGone(_) => ErrorKind::NotFound,
            Self::Failed(_) => ErrorKind::Internal,
        }
    }
}

impl RefreshError {
    fn fetching(item: &media_items::Model, title: Ref, error: &MetadataError) -> Self {
        if matches!(error, MetadataError::NotFound(_)) {
            warn_title_gone(item, title);
            Self::TitleGone(error.to_string())
        } else {
            Self::Failed(error.to_string())
        }
    }
}

/// Deviation from Elixir, which retries a deleted title like an outage: a job
/// whose title is gone is cancelled, not failed. A cancelled job is not tried
/// again and not reported as an application error, and `/admin/jobs` keeps
/// the reason.
impl From<RefreshError> for Outcome {
    fn from(error: RefreshError) -> Self {
        match error {
            RefreshError::TitleGone(reason) => Self::Cancel(reason),
            RefreshError::Failed(reason) => Self::Error(reason),
        }
    }
}

fn warn_title_gone(item: &media_items::Model, title: Ref) {
    tracing::warn!(
        media_item_id = %item.id.0,
        title = %item.title,
        provider = ?title.provider,
        provider_id = title.id,
        "The metadata provider has no such title any more; keeping the stored metadata"
    );
}

/// `Mydia.Jobs.MetadataRefresh`.
pub struct MetadataRefreshWorker {
    metadata: Metadata,
    library: Library,
    events: EventBus,
    reporter: Option<Arc<dyn ErrorReporter>>,
}

impl MetadataRefreshWorker {
    pub fn new(metadata: Metadata, library: Library, events: EventBus) -> Self {
        Self {
            metadata,
            library,
            events,
            reporter: None,
        }
    }

    /// Reports a panic while refreshing one item to the error tracker.
    #[must_use]
    pub fn with_error_reporter(mut self, reporter: Option<Arc<dyn ErrorReporter>>) -> Self {
        self.reporter = reporter;
        self
    }

    #[expect(
        clippy::similar_names,
        clippy::too_many_lines,
        reason = "refresh resolution, persistence and episode pass port of Refresh.run/2"
    )]
    pub(crate) async fn refresh_one(
        &self,
        item: &media_items::Model,
        fetch_episodes: bool,
        recover_by_title: bool,
        force: bool,
    ) -> Result<usize, RefreshError> {
        let Some(kind) = MediaKind::parse(&item.r#type) else {
            return Err(RefreshError::Failed(format!(
                "unsupported media type {}",
                item.r#type
            )));
        };

        let resolved = match resolve_provider(item) {
            Some(pair) => Some(pair),
            None if recover_by_title => {
                recover_provider_id_by_title(&self.metadata, &self.library, item, kind).await
            }
            None => None,
        };

        let Some((provider_id, provider)) = resolved else {
            return Err(RefreshError::Failed("missing_provider_id".to_owned()));
        };

        let season_order = item.season_order.as_deref().and_then(SeasonOrder::parse);
        let title = Ref {
            provider,
            id: provider_id,
        };
        // `Refresh.fetch/5` calls uncached `Metadata.fetch_by_ref/3`, so a
        // manual or scheduled refresh inside the hour never reads a warm
        // details cache.
        let fetched = self
            .metadata
            .fetch_by_ref(
                title,
                &FetchOptions {
                    media_type: Some(kind),
                    append_to_response: Some(default_append_to_response(kind)),
                    season_order,
                    ..FetchOptions::default()
                },
            )
            .await
            .map_err(|e| RefreshError::fetching(item, title, &e))?;

        let content_rating_age = content_rating::min_age(fetched.content_rating.as_deref());
        let year = fetched.year.or_else(|| {
            [
                fetched.release_date.as_deref(),
                fetched.first_air_date.as_deref(),
            ]
            .into_iter()
            .flatten()
            .find_map(|date| date.get(..4)?.parse::<i32>().ok())
        });
        let imdb_id = fetched
            .imdb_id
            .clone()
            .or_else(|| {
                fetched
                    .external_ids
                    .as_ref()
                    .and_then(|ids| ids.imdb.clone())
            })
            .filter(|s| !s.is_empty());
        let metadata_json = serde_json::to_string(&fetched).ok();
        let (tmdb_id, tvdb_id) = if let Ok(id) = i32::try_from(provider_id) {
            match provider {
                Provider::Tmdb => (Some(id), None),
                Provider::Tvdb => (None, Some(id)),
            }
        } else {
            (None, None)
        };
        self.library
            .apply_refreshed_metadata(
                item.id.0,
                RefreshedMetadata {
                    title: fetched.title.clone().unwrap_or_default(),
                    original_title: fetched.original_title.clone(),
                    year,
                    imdb_id,
                    metadata_json,
                    tmdb_id,
                    tvdb_id,
                    metadata_source: None,
                    content_rating_age,
                    reason: "Metadata refreshed".to_owned(),
                    actor_type: "system".to_owned(),
                    actor_id: "media_context".to_owned(),
                },
            )
            .await
            .map_err(|e| RefreshError::Failed(e.to_string()))?;

        let mut episode_count = 0usize;
        if fetch_episodes && kind == MediaKind::TvShow {
            // Elixir runs `EpisodeSync` on the item `Refresh.apply_metadata/3`
            // just updated, so the discovery search sees the refreshed title
            // and year.
            let refreshed_item = self
                .library
                .item_for(&system_admin(), item.id.0)
                .await
                .unwrap_or_else(|_| item.clone());
            // `EpisodeSync.refresh_episodes_for_tv_show/2` runs TVDB discovery
            // before its season-refresh throttle check.
            let discovery =
                maybe_discover_tvdb_id(&self.metadata, &self.library, &refreshed_item).await;
            let switched = discovery.is_some();
            let tvdb_show = match discovery {
                Some((tvdb_id, Provider::Tvdb)) => {
                    let opts = FetchOptions {
                        media_type: Some(MediaKind::TvShow),
                        append_to_response: Some(default_append_to_response(MediaKind::TvShow)),
                        season_order,
                        ..FetchOptions::default()
                    };
                    match self.metadata.fetch_by_ref(Ref::tvdb(tvdb_id), &opts).await {
                        Ok(metadata) => Some((tvdb_id, metadata)),
                        Err(error) => {
                            // EpisodeSync's refresh fails when the switched
                            // provider's show cannot be fetched.
                            tracing::warn!(
                                media_item_id = %item.id.0,
                                %error,
                                "MetadataRefresh could not fetch the discovered TVDB show"
                            );
                            None
                        }
                    }
                }
                _ => None,
            };
            let skip_episodes = !force
                && should_skip_season_refresh(&self.metadata, &refreshed_item, self.metadata.now());
            if !(skip_episodes || (switched && tvdb_show.is_none())) {
                let (episode_provider, episode_provider_id, episode_metadata) = match &tvdb_show {
                    Some((tvdb_id, metadata)) => (Provider::Tvdb, *tvdb_id, metadata),
                    None => (provider, provider_id, &fetched),
                };
                let season_nums: Vec<i32> = episode_metadata
                    .seasons
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|s| s.season_number.and_then(|n| i32::try_from(n).ok()))
                    .collect();
                if !season_nums.is_empty() {
                    match fetch_show_episodes(
                        &self.metadata,
                        episode_provider,
                        episode_provider_id,
                        &season_nums,
                        season_order,
                        episode_metadata.seasons.as_deref(),
                        episode_metadata.original_language.as_deref(),
                    )
                    .await
                    {
                        Ok(fetched_episodes) => {
                            episode_count = fetched_episodes.episodes.len();
                            match self
                                .library
                                .upsert_episodes_with_title_changes(
                                    item.id.0,
                                    &fetched_episodes.episodes,
                                )
                                .await
                            {
                                Ok((_count, changes)) => {
                                    publish_episode_titles_updated(
                                        &self.events,
                                        item.id.0,
                                        &refreshed_item.title,
                                        &refreshed_item.r#type,
                                        &changes,
                                        "system",
                                        "media_context",
                                    );
                                    if fetched_episodes.failed_seasons > 0 {
                                        tracing::warn!(
                                            media_item_id = %item.id.0,
                                            failed_seasons = fetched_episodes.failed_seasons,
                                            "Not stamping seasons_refreshed_at: failed seasons"
                                        );
                                    } else if let Err(error) =
                                        self.library.mark_seasons_refreshed(item.id.0).await
                                    {
                                        tracing::warn!(
                                            media_item_id = %item.id.0,
                                            %error,
                                            "MetadataRefresh could not stamp seasons_refreshed_at"
                                        );
                                    }
                                }
                                Err(error) => tracing::warn!(
                                    media_item_id = %item.id.0,
                                    %error,
                                    "MetadataRefresh could not persist refreshed episodes"
                                ),
                            }
                        }
                        Err(error) => tracing::warn!(
                            media_item_id = %item.id.0,
                            %error,
                            "MetadataRefresh episode refresh failed"
                        ),
                    }
                }
            }
        }
        // `Refresh.post_update/5` in both branches: rewrite the item's `.nfo`
        // sidecars after the metadata (and TV episodes) were refreshed.
        self.library.write_media_nfos(item.id.0).await;
        Ok(episode_count)
    }

    async fn run_one(&self, id_str: &str, fetch_episodes: bool, force: bool) -> Outcome {
        let Ok(id) = Uuid::parse_str(id_str) else {
            return Outcome::Error("not_found".to_owned());
        };
        let Ok(item) = self.library.item_for(&system_admin(), id).await else {
            return Outcome::Error("not_found".to_owned());
        };
        match self.refresh_one(&item, fetch_episodes, true, force).await {
            Ok(_) => Outcome::Ok,
            Err(error) => error.into(),
        }
    }

    async fn run_all(&self) -> Outcome {
        let q = ItemQuery::new(ItemPredicate::Cmp(
            ItemField::Monitored,
            CmpOp::Eq,
            FilterValue::Bool(true),
        ));
        let ids = match self.library.filter_item_ids(None, &q).await {
            Ok(ids) => ids,
            Err(e) => return Outcome::Error(e.to_string()),
        };
        let items = if ids.is_empty() {
            Vec::new()
        } else {
            match self.library.visible_items(&system_admin(), &ids).await {
                Ok(items) => items,
                Err(e) => return Outcome::Error(e.to_string()),
            }
        };
        let total = items.len();
        let mut failures = Vec::new();
        for item in &items {
            if let Err(reason) = isolated(
                self.reporter.as_ref(),
                METADATA_REFRESH.name,
                item.id.0,
                async {
                    self.refresh_one(item, true, true, false)
                        .await
                        .map_err(|error| error.to_string())
                },
            )
            .await
            {
                failures.push((item.id.0, item.title.clone(), reason));
            }
        }
        report_pass_failures(
            &self.events,
            "metadata_refresh",
            "media items",
            &failures,
            total,
        );
        Outcome::Ok
    }
}

#[mydia_jobs::async_trait]
impl Worker for MetadataRefreshWorker {
    fn def(&self) -> &WorkerDef {
        &METADATA_REFRESH
    }

    async fn perform(&self, job: &Job) -> Outcome {
        if let Some(id) = job.args.get("media_item_id").and_then(Value::as_str) {
            let fetch_episodes = job
                .args
                .get("fetch_episodes")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let force = job
                .args
                .get("force")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            return self.run_one(id, fetch_episodes, force).await;
        }
        if job.args.get("refresh_all").and_then(Value::as_bool) == Some(true) {
            let skip_delay = job
                .args
                .get("skip_delay")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !skip_delay
                && let Some(secs) = startup_jitter(job, REFRESH_ALL_MAX_STARTUP_DELAY_SECS)
            {
                return Outcome::Snooze(secs);
            }
            return self.run_all().await;
        }
        if job.args.as_object().is_some_and(Map::is_empty) {
            return self.run_all().await;
        }
        Outcome::Cancel("invalid metadata_refresh args".to_owned())
    }
}

/// Repair mode chosen by [`MetadataBackfillWorker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairMode {
    Full,
    MetadataOnly,
}

fn required_schema_version(provider: Provider, media_type: &str) -> u64 {
    match (provider, media_type) {
        // 4 added the TMDB score.
        (Provider::Tvdb, "tv_show") => 4,
        (Provider::Tmdb, "tv_show") => 2,
        (Provider::Tmdb, "movie") => 3,
        _ => 0,
    }
}

/// Evaluates whether `item` needs a repair refresh (`MetadataBackfill.repair/1`).
pub fn classify_backfill_repair(item: &media_items::Model) -> Option<RepairMode> {
    let Some(raw_meta) = item.metadata.as_deref() else {
        return Some(RepairMode::Full);
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw_meta) else {
        return Some(RepairMode::Full);
    };

    if item.r#type == "tv_show" {
        let has_external_ids_map = map.get("external_ids").is_some_and(Value::is_object);
        if !has_external_ids_map && (item.tmdb_id.is_none() || item.tvdb_id.is_none()) {
            return Some(RepairMode::Full);
        }
    }

    if let Some((_id, provider)) = resolve_provider(item) {
        let required = required_schema_version(provider, &item.r#type);
        let version = map
            .get("schema_version")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if version < required {
            return Some(RepairMode::MetadataOnly);
        }
    }

    None
}

/// `Mydia.Jobs.MetadataBackfill`.
pub struct MetadataBackfillWorker {
    library: Library,
    jobs: Option<Arc<Jobs>>,
}

impl MetadataBackfillWorker {
    pub fn new(library: Library, jobs: Option<Arc<Jobs>>) -> Self {
        Self { library, jobs }
    }
}

#[mydia_jobs::async_trait]
impl Worker for MetadataBackfillWorker {
    fn def(&self) -> &WorkerDef {
        &METADATA_BACKFILL
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        let Some(jobs) = &self.jobs else {
            return Outcome::Error("jobs service unavailable".to_owned());
        };
        let mut q = ItemQuery::new(ItemPredicate::True);
        q.sort = Some((ItemSort::Title, true));
        let ids = match self.library.filter_item_ids(None, &q).await {
            Ok(ids) => ids,
            Err(e) => return Outcome::Error(e.to_string()),
        };
        if ids.is_empty() {
            return Outcome::Ok;
        }
        let items = match self.library.visible_items(&system_admin(), &ids).await {
            Ok(items) => items,
            Err(e) => return Outcome::Error(e.to_string()),
        };

        let repairs: Vec<(Uuid, RepairMode)> = items
            .iter()
            .filter(|item| {
                item.metadata.is_none() || matches!(item.r#type.as_str(), "tv_show" | "movie")
            })
            .filter_map(|item| classify_backfill_repair(item).map(|mode| (item.id.0, mode)))
            .collect();

        if !repairs.is_empty() {
            tracing::info!(
                count = repairs.len(),
                "[MetadataBackfill] Found media items needing repair"
            );
            for (index, (id, mode)) in repairs.into_iter().enumerate() {
                let args = match mode {
                    RepairMode::Full => json!({ "media_item_id": id.to_string() }),
                    RepairMode::MetadataOnly => {
                        json!({ "media_item_id": id.to_string(), "fetch_episodes": false })
                    }
                };
                let delay = i64::try_from(index)
                    .unwrap_or(i64::MAX)
                    .saturating_mul(BACKFILL_STAGGER_SECS);
                let job = METADATA_REFRESH
                    .new_job(args)
                    .schedule_in(delay)
                    .unique(ITEM_REFRESH_UNIQUE);
                if let Err(error) = jobs.insert(job).await {
                    tracing::warn!(
                        media_item_id = %id,
                        %error,
                        "[MetadataBackfill] Could not enqueue refresh"
                    );
                }
            }
        }

        Outcome::Ok
    }
}

/// `Mydia.Jobs.AiringEpisodeRefresh`.
pub struct AiringEpisodeRefreshWorker {
    metadata: Metadata,
    library: Library,
    events: EventBus,
    clock: Arc<dyn Clock>,
    reporter: Option<Arc<dyn ErrorReporter>>,
}

impl AiringEpisodeRefreshWorker {
    pub fn new(
        metadata: Metadata,
        library: Library,
        events: EventBus,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            metadata,
            library,
            events,
            clock,
            reporter: None,
        }
    }

    /// Reports a panic while refreshing one show to the error tracker.
    #[must_use]
    pub fn with_error_reporter(mut self, reporter: Option<Arc<dyn ErrorReporter>>) -> Self {
        self.reporter = reporter;
        self
    }

    /// One show's season fetch and episode upsert (`safe_refresh/3`'s
    /// `refresh_fun`).
    async fn refresh_show(&self, show: &media_items::Model, seasons: &[i32]) -> Result<(), String> {
        let Some((provider_id, provider)) = resolve_provider(show) else {
            return Err("missing_provider_id".to_owned());
        };
        let stored_meta = show
            .metadata
            .as_deref()
            .and_then(|s| serde_json::from_str::<crate::types::MediaMetadata>(s).ok());
        let season_order = show.season_order.as_deref().and_then(SeasonOrder::parse);
        let fetched_episodes = fetch_show_episodes(
            &self.metadata,
            provider,
            provider_id,
            seasons,
            season_order,
            stored_meta.as_ref().and_then(|m| m.seasons.as_deref()),
            stored_meta
                .as_ref()
                .and_then(|m| m.original_language.as_deref()),
        )
        .await?;
        let (_count, changes) = self
            .library
            .upsert_episodes_with_title_changes(show.id.0, &fetched_episodes.episodes)
            .await
            .map_err(|error| error.to_string())?;
        publish_episode_titles_updated(
            &self.events,
            show.id.0,
            &show.title,
            &show.r#type,
            &changes,
            "job",
            "airing_episode_refresh",
        );
        // `EpisodeSync.refresh_seasons/3`: when an episode title changed,
        // rewrite exported NFOs.
        if !changes.is_empty() {
            self.library.write_media_nfos(show.id.0).await;
        }
        // `EpisodeSync.refresh_seasons/3`: a failed season fails the show's
        // pass after the seasons that succeeded were recorded.
        if fetched_episodes.failed_seasons > 0 {
            return Err(format!(
                "{{:failed_seasons, {}}}",
                fetched_episodes.failed_seasons
            ));
        }
        Ok(())
    }

    pub async fn run_scope(&self, scope: AiringScope, today: NaiveDate) -> Outcome {
        let due = match due_airing_seasons(&self.library, today, scope).await {
            Ok(due) => due,
            Err(e) => return Outcome::Error(e),
        };
        let total = due.len();
        let mut failures = Vec::new();
        for (show, seasons) in due {
            if let Err(reason) = isolated(
                self.reporter.as_ref(),
                AIRING_EPISODE_REFRESH.name,
                show.id.0,
                self.refresh_show(&show, &seasons),
            )
            .await
            {
                failures.push((show.id.0, show.title, reason));
            }
        }

        report_pass_failures(
            &self.events,
            "airing_episode_refresh",
            "airing shows",
            &failures,
            total,
        );
        Outcome::Ok
    }
}

#[mydia_jobs::async_trait]
impl Worker for AiringEpisodeRefreshWorker {
    fn def(&self) -> &WorkerDef {
        &AIRING_EPISODE_REFRESH
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(scope_str) = job.args.get("scope").and_then(Value::as_str) else {
            return Outcome::Cancel("unknown_scope".to_owned());
        };
        let Some(scope) = AiringScope::parse(scope_str) else {
            return Outcome::Cancel(format!("unknown_scope: {scope_str}"));
        };
        let skip_delay = job
            .args
            .get("skip_delay")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !skip_delay && let Some(secs) = startup_jitter(job, AIRING_MAX_STARTUP_DELAY_SECS) {
            return Outcome::Snooze(secs);
        }
        let today = self.clock.now().date_naive();
        self.run_scope(scope, today).await
    }
}

/// `Mydia.Jobs.ContentRatingFetch`.
pub struct ContentRatingFetchWorker {
    metadata: Metadata,
    library: Library,
}

impl ContentRatingFetchWorker {
    pub fn new(metadata: Metadata, library: Library) -> Self {
        Self { metadata, library }
    }

    /// The items still without a content rating, in id order.
    async fn unrated_items(&self) -> Result<Vec<media_items::Model>, Outcome> {
        let pred = ItemPredicate::In(
            ItemField::Type,
            vec![
                FilterValue::Text("movie".to_owned()),
                FilterValue::Text("tv_show".to_owned()),
            ],
        );
        let ids = match self
            .library
            .filter_item_ids(None, &ItemQuery::new(pred))
            .await
        {
            Ok(ids) => ids,
            Err(e) => return Err(Outcome::Error(e.to_string())),
        };
        let mut items = if ids.is_empty() {
            Vec::new()
        } else {
            match self.library.visible_items(&system_admin(), &ids).await {
                Ok(items) => items,
                Err(e) => return Err(Outcome::Error(e.to_string())),
            }
        };
        items.sort_by_key(|m| m.id.0);

        Ok(items
            .into_iter()
            .filter(|m| {
                m.content_rating_age.is_none()
                    && m.tmdb_id.is_some()
                    && m.metadata.is_some()
                    && !has_stored_rating(m.metadata.as_deref())
            })
            .collect())
    }
}

#[mydia_jobs::async_trait]
impl Worker for ContentRatingFetchWorker {
    fn def(&self) -> &WorkerDef {
        &CONTENT_RATING_FETCH
    }

    fn backoff(&self, job: &Job) -> u64 {
        300 * u64::try_from(job.attempt.max(1)).unwrap_or(1)
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let delay_ms = job
            .args
            .get("delay_ms")
            .and_then(Value::as_u64)
            .unwrap_or(CONTENT_RATING_DEFAULT_DELAY_MS);
        let batch_size = job
            .args
            .get("batch_size")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0)
            .unwrap_or(CONTENT_RATING_DEFAULT_BATCH);

        let pending = match self.unrated_items().await {
            Ok(items) => items,
            Err(outcome) => return outcome,
        };

        let mut filled = 0usize;
        let mut errors = 0usize;

        for chunk in pending.chunks(batch_size) {
            for item in chunk {
                if delay_ms > 0 {
                    let jitter = rand::rng().random_range(0..CONTENT_RATING_JITTER_MS);
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms + jitter)).await;
                }
                let Some(tmdb_id) = item.tmdb_id else {
                    continue;
                };
                let kind = if item.r#type == "tv_show" {
                    MediaKind::TvShow
                } else {
                    MediaKind::Movie
                };
                match self
                    .metadata
                    .fetch(
                        Ref::tmdb(i64::from(tmdb_id)),
                        &FetchOptions {
                            media_type: Some(kind),
                            append_to_response: Some(Vec::new()),
                            ..FetchOptions::default()
                        },
                    )
                    .await
                {
                    Ok(meta) => {
                        if let Some(rating) = meta.content_rating.filter(|r| !r.trim().is_empty()) {
                            let age = content_rating::min_age(Some(&rating));
                            match self
                                .library
                                .set_content_rating(item.id.0, &rating, age)
                                .await
                            {
                                Ok(()) => filled += 1,
                                Err(error) => {
                                    tracing::warn!(
                                        media_item_id = %item.id.0,
                                        %error,
                                        "ContentRatingFetch: could not store rating"
                                    );
                                    errors += 1;
                                }
                            }
                        }
                    }
                    // As final as an answer without a rating (Elixir counts
                    // it as a relay error, so one deleted title fails every
                    // pass).
                    Err(MetadataError::NotFound(_)) => {
                        warn_title_gone(item, Ref::tmdb(i64::from(tmdb_id)));
                    }
                    Err(reason) => {
                        tracing::warn!(
                            media_item_id = %item.id.0,
                            error = %reason,
                            "ContentRatingFetch: lookup failed"
                        );
                        errors += 1;
                    }
                }
            }
        }

        tracing::info!(filled, errors, "ContentRatingFetch finished pass");
        if errors > 0 {
            Outcome::Error(format!("relay_errors: {errors}"))
        } else {
            Outcome::Ok
        }
    }
}

fn has_stored_rating(metadata: Option<&str>) -> bool {
    let Some(raw) = metadata else {
        return false;
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    map.get("content_rating")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
}

/// `Mydia.Jobs.ContentRatingAgeBackfill`.
pub struct ContentRatingAgeBackfillWorker {
    library: Library,
}

impl ContentRatingAgeBackfillWorker {
    pub fn new(library: Library) -> Self {
        Self { library }
    }
}

#[mydia_jobs::async_trait]
impl Worker for ContentRatingAgeBackfillWorker {
    fn def(&self) -> &WorkerDef {
        &CONTENT_RATING_AGE_BACKFILL
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let batch_size = job
            .args
            .get("batch_size")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0)
            .unwrap_or(AGE_BACKFILL_DEFAULT_BATCH);

        let ids = match self
            .library
            .filter_item_ids(None, &ItemQuery::new(ItemPredicate::True))
            .await
        {
            Ok(ids) => ids,
            Err(e) => return Outcome::Error(e.to_string()),
        };
        let mut items = if ids.is_empty() {
            Vec::new()
        } else {
            match self.library.visible_items(&system_admin(), &ids).await {
                Ok(items) => items,
                Err(e) => return Outcome::Error(e.to_string()),
            }
        };
        items.sort_by_key(|m| m.id.0);

        let mut derived_count = 0usize;
        for chunk in items
            .into_iter()
            .filter(|m| m.content_rating_age.is_none() && m.metadata.is_some())
            .collect::<Vec<_>>()
            .chunks(batch_size)
        {
            for item in chunk {
                if let Some(age) = derive_content_rating_age(item.metadata.as_deref()) {
                    match self
                        .library
                        .set_content_rating_age_guarded(item.id.0, item.updated_at.get(), age)
                        .await
                    {
                        Ok(written) => {
                            derived_count += usize::try_from(written).unwrap_or(0);
                        }
                        Err(error) => tracing::warn!(
                            media_item_id = %item.id.0,
                            %error,
                            "ContentRatingAgeBackfill: could not store age"
                        ),
                    }
                }
            }
        }
        tracing::info!(
            derived = derived_count,
            "ContentRatingAgeBackfill finished pass"
        );
        Outcome::Ok
    }
}

fn derive_content_rating_age(metadata: Option<&str>) -> Option<i32> {
    let raw = metadata?;
    let Value::Object(map) = serde_json::from_str::<Value>(raw).ok()? else {
        return None;
    };
    content_rating::min_age(map.get("content_rating").and_then(Value::as_str))
}

/// `Mydia.Jobs.EpisodeFetch`.
pub struct EpisodeFetchWorker {
    metadata: Metadata,
    library: Library,
    events: EventBus,
    jobs: Option<Jobs>,
}

impl EpisodeFetchWorker {
    pub fn new(metadata: Metadata, library: Library, events: EventBus) -> Self {
        Self {
            metadata,
            library,
            events,
            jobs: None,
        }
    }

    /// The server's shared, waking `Jobs` handle, used to queue the show
    /// search when the add asked for `search_on_add`.
    #[must_use]
    pub fn with_jobs(mut self, jobs: Jobs) -> Self {
        self.jobs = Some(jobs);
        self
    }

    /// The fetching branch of `EpisodeSync.refresh_episodes_for_tv_show/2`:
    /// reads the show and every season it lists, upserts the episodes and
    /// stamps `seasons_refreshed_at` when no season failed. Returns the number
    /// of episodes fetched.
    async fn fetch_and_store(
        &self,
        item: &media_items::Model,
        provider: Provider,
        provider_id: i64,
    ) -> Result<usize, Outcome> {
        let season_order = item.season_order.as_deref().and_then(SeasonOrder::parse);
        let show = Ref {
            provider,
            id: provider_id,
        };
        // `EpisodeSync` fetches the show through uncached `Metadata.fetch_by_ref/3`.
        let fetched = match self
            .metadata
            .fetch_by_ref(
                show,
                &FetchOptions {
                    media_type: Some(MediaKind::TvShow),
                    append_to_response: Some(default_append_to_response(MediaKind::TvShow)),
                    season_order,
                    ..FetchOptions::default()
                },
            )
            .await
        {
            Ok(m) => m,
            Err(e) => return Err(RefreshError::fetching(item, show, &e).into()),
        };

        // Every season the show lists is fetched, specials (season 0) included.
        let season_nums: Vec<i32> = fetched
            .seasons
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter_map(|s| s.season_number.and_then(|n| i32::try_from(n).ok()))
            .collect();

        let fetched_episodes = if season_nums.is_empty() {
            FetchedEpisodes {
                episodes: Vec::new(),
                failed_seasons: 0,
            }
        } else {
            match fetch_show_episodes(
                &self.metadata,
                provider,
                provider_id,
                &season_nums,
                season_order,
                fetched.seasons.as_deref(),
                fetched.original_language.as_deref(),
            )
            .await
            {
                Ok(fetched) => fetched,
                Err(e) => return Err(Outcome::Error(e)),
            }
        };

        if let Err(error) = self
            .library
            .upsert_episodes(item.id.0, &fetched_episodes.episodes)
            .await
        {
            return Err(Outcome::Error(error.to_string()));
        }
        // `EpisodeSync.refresh_episodes_for_tv_show/2`: a partial pass leaves
        // `seasons_refreshed_at` unstamped so the next refresh re-fetches the
        // seasons that failed.
        if fetched_episodes.failed_seasons == 0 {
            if let Err(error) = self.library.mark_seasons_refreshed(item.id.0).await {
                return Err(Outcome::Error(error.to_string()));
            }
        } else {
            tracing::warn!(
                media_item_id = %item.id.0,
                failed_seasons = fetched_episodes.failed_seasons,
                "Not stamping seasons_refreshed_at: failed seasons"
            );
        }
        Ok(fetched_episodes.episodes.len())
    }
}

#[mydia_jobs::async_trait]
impl Worker for EpisodeFetchWorker {
    fn def(&self) -> &WorkerDef {
        &EPISODE_FETCH
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(raw_id) = job.args.get("media_item_id").and_then(Value::as_str) else {
            return Outcome::Discard("not_found".to_owned());
        };
        let Ok(id) = Uuid::parse_str(raw_id) else {
            return Outcome::Discard("not_found".to_owned());
        };
        let Ok(item) = self.library.item_for(&system_admin(), id).await else {
            return Outcome::Discard("not_found".to_owned());
        };
        if item.r#type != "tv_show" {
            return Outcome::Discard("not_found".to_owned());
        }

        let mut resolved = resolve_provider(&item);
        // `EpisodeSync.refresh_episodes_for_tv_show/2` recovers a missing
        // provider id by a scored title search (TVDB for a show).
        if resolved.is_none() {
            resolved = recover_provider_id_by_title(
                &self.metadata,
                &self.library,
                &item,
                MediaKind::TvShow,
            )
            .await;
        }
        let Some((mut provider_id, mut provider)) = resolved else {
            return Outcome::Error("missing_provider_id".to_owned());
        };
        // `EpisodeSync.refresh_episodes_for_tv_show/2` discovers a TVDB id for
        // a TMDB-only show before fetching its show metadata and seasons.
        if let Some((tvdb_id, Provider::Tvdb)) =
            maybe_discover_tvdb_id(&self.metadata, &self.library, &item).await
        {
            provider_id = tvdb_id;
            provider = Provider::Tvdb;
        }

        let count = if should_skip_season_refresh(&self.metadata, &item, self.metadata.now()) {
            match existing_episode_count(&self.library, &item).await {
                Ok(count) => count,
                Err(error) => return Outcome::Error(error),
            }
        } else {
            match self.fetch_and_store(&item, provider, provider_id).await {
                Ok(count) => count,
                Err(outcome) => return outcome,
            }
        };

        let season_monitoring = job
            .args
            .get("season_monitoring")
            .and_then(Value::as_str)
            .unwrap_or("all");
        if let Err(error) = self
            .library
            .apply_initial_season_monitoring(item.id.0, season_monitoring)
            .await
        {
            tracing::warn!(
                media_item_id = %item.id.0,
                %error,
                "EpisodeFetch failed to apply initial season monitoring"
            );
        }

        // `EpisodeFetch.check_complete/2`: retry a partial pass, and keep what
        // exists on the last attempt so the user still gets their episodes and
        // search.
        let partial = self
            .library
            .item_for(&system_admin(), item.id.0)
            .await
            .is_ok_and(|refreshed| refreshed.seasons_refreshed_at.is_none());
        if partial {
            if job.attempt < job.max_attempts {
                return Outcome::Error("partial_refresh".to_owned());
            }
            tracing::warn!(
                media_item_id = %item.id.0,
                title = %item.title,
                "Episode fetch finished with failed seasons, keeping the partial result"
            );
        }

        let search_on_add = job
            .args
            .get("search_on_add")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if search_on_add && let Some(jobs) = &self.jobs {
            queue_show_search(jobs, item.id.0).await;
        }

        self.events.publish(ActivityRecord {
            category: "media".to_owned(),
            kind: "media_item.episodes_refreshed".to_owned(),
            actor_type: Some("job".to_owned()),
            actor_id: Some("episode_fetch".to_owned()),
            resource_type: Some("media_item".to_owned()),
            resource_id: Some(item.id.0),
            severity: Severity::Info,
            metadata: json!({
                "title": item.title,
                "episode_count": count,
            }),
        });

        Outcome::Ok
    }
}

async fn queue_show_search(jobs: &Jobs, media_item_id: Uuid) {
    let search = NewJob::new(
        "Mydia.Jobs.TVShowSearch",
        json!({
            "mode": "show",
            "media_item_id": media_item_id.to_string(),
            "bypass_delay": true,
        }),
    )
    .queue("search")
    .max_attempts(3)
    .unique(Unique::new().period(60).fields(&[UniqueField::Args]));
    if let Err(error) = jobs.insert(search).await {
        tracing::warn!(
            media_item_id = %media_item_id,
            %error,
            "EpisodeFetch failed to queue the show search"
        );
    }
}

/// Queues a refresh of each item someone asked for, past the season throttle.
/// Returns how many jobs were inserted; the other items had a forced one pending.
pub(crate) async fn enqueue_requested_refreshes(
    db: &Db,
    jobs: Arc<Jobs>,
    ids: Vec<Uuid>,
) -> Result<u64, DbError> {
    db.write_txn(move |txn| {
        Box::pin(async move {
            let mut queued = 0;
            for id in ids {
                let job = METADATA_REFRESH
                    .new_job(json!({ "media_item_id": id.to_string(), "force": true }))
                    .priority(REQUESTED_REFRESH_PRIORITY)
                    .unique(REQUESTED_REFRESH_UNIQUE);
                let inserted = jobs.insert_in(txn, job).await.map_err(|e| match e {
                    JobsError::Db(db) => db,
                    other => DbError::Query(sea_orm::DbErr::Custom(other.to_string())),
                })?;
                queued += u64::from(!inserted.conflict);
            }
            Ok(queued)
        })
    })
    .await
}

/// `Mydia.Jobs.EpisodeFetch.enqueue/2`: inserts a unique episode fetch job for
/// `media_item_id`.
pub async fn enqueue_episode_fetch(
    jobs: &Jobs,
    media_item_id: Uuid,
    season_monitoring: Option<&str>,
    search_on_add: bool,
) -> Result<mydia_jobs::Inserted, JobsError> {
    jobs.insert(episode_fetch_job(
        media_item_id,
        season_monitoring,
        search_on_add,
    ))
    .await
}

/// [`enqueue_episode_fetch`] inside the caller's transaction.
pub async fn enqueue_episode_fetch_in(
    txn: &sea_orm::DatabaseTransaction,
    jobs: &Jobs,
    media_item_id: Uuid,
    season_monitoring: Option<&str>,
    search_on_add: bool,
) -> Result<mydia_jobs::Inserted, JobsError> {
    jobs.insert_in(
        txn,
        episode_fetch_job(media_item_id, season_monitoring, search_on_add),
    )
    .await
}

fn episode_fetch_job(
    media_item_id: Uuid,
    season_monitoring: Option<&str>,
    search_on_add: bool,
) -> NewJob {
    let mut args = Map::new();
    args.insert(
        "media_item_id".to_owned(),
        Value::String(media_item_id.to_string()),
    );
    if let Some(mode) = season_monitoring {
        args.insert(
            "season_monitoring".to_owned(),
            Value::String(mode.to_owned()),
        );
    }
    if search_on_add {
        args.insert("search_on_add".to_owned(), Value::Bool(true));
    }
    EPISODE_FETCH.new_job(Value::Object(args))
}

/// `Mydia.Jobs.EpisodeFetch.pending?/1`: true when an `EpisodeFetch` job for
/// `media_item_id` is in `available`, `scheduled`, `executing`, or `retryable`.
pub async fn episode_fetch_pending(jobs: &Jobs, media_item_id: Uuid) -> Result<bool, JobsError> {
    let target = media_item_id.to_string();
    for state in PENDING_STATES {
        let rows = jobs
            .history(&HistoryFilter {
                worker: Some(EPISODE_FETCH.name.to_owned()),
                state: Some(state),
                limit: 500,
                offset: 0,
            })
            .await?;
        if rows
            .iter()
            .any(|j| j.args.get("media_item_id").and_then(Value::as_str) == Some(target.as_str()))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `ContentRatingAgeBackfill.enqueue_once/0` + `ContentRatingFetch.enqueue_once/0`:
/// called at boot from `MetadataFeature::after_start`; logs and ignores errors.
pub async fn enqueue_boot_jobs(state: &AppState) {
    let Some(jobs) = state.services.get::<Jobs>() else {
        return;
    };
    if let Err(error) = jobs
        .insert(CONTENT_RATING_AGE_BACKFILL.new_job(json!({})))
        .await
    {
        tracing::warn!(%error, "ContentRatingAgeBackfill: failed to enqueue on boot");
    }
    if let Err(error) = jobs
        .insert(CONTENT_RATING_FETCH.new_job(json!({ "version": CONTENT_RATING_FETCH_VERSION })))
        .await
    {
        tracing::warn!(%error, "ContentRatingFetch: failed to enqueue on boot");
    }
}

/// Workers registered by `MetadataFeature::workers`.
pub fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    let metadata = Metadata::from_state(state);
    let library = Library::from_state(state);
    let events = state.events.clone();
    let clock = state.clock.clone();
    let reporter = state.services.get::<dyn ErrorReporter>();

    vec![
        Arc::new(
            MetadataRefreshWorker::new(metadata.clone(), library.clone(), events.clone())
                .with_error_reporter(reporter.clone()),
        ),
        Arc::new(MetadataBackfillWorker::new(
            library.clone(),
            state.services.get::<Jobs>(),
        )),
        Arc::new(
            AiringEpisodeRefreshWorker::new(
                metadata.clone(),
                library.clone(),
                events.clone(),
                clock,
            )
            .with_error_reporter(reporter),
        ),
        Arc::new(ContentRatingFetchWorker::new(
            metadata.clone(),
            library.clone(),
        )),
        Arc::new(ContentRatingAgeBackfillWorker::new(library)),
        Arc::new({
            let worker = EpisodeFetchWorker::new(metadata, Library::from_state(state), events);
            match state.services.get::<Jobs>() {
                Some(jobs) => worker.with_jobs((*jobs).clone()),
                None => worker,
            }
        }),
    ]
}

/// Cron entries registered by `MetadataFeature::cron`.
pub fn cron() -> Vec<CronEntry> {
    vec![
        CronEntry::new("0 5 * * 0", METADATA_REFRESH).args(json!({"refresh_all": true})),
        CronEntry::new("15 5 * * *", METADATA_BACKFILL),
        CronEntry::new("30 0 * * *", AIRING_EPISODE_REFRESH).args(json!({"scope": "all"})),
        CronEntry::new("30 6,12,18 * * *", AIRING_EPISODE_REFRESH).args(json!({"scope": "hot"})),
    ]
}

/// `Media.fetch_episodes_for_new_show/2`: the inline episode fetch `library_api`
/// runs when enqueueing `EpisodeFetch` fails. A show inside its season-refresh
/// threshold is not re-read: it reports its existing episode count, as
/// Elixir's unforced `EpisodeSync.refresh_episodes_for_tv_show/2`. Otherwise
/// fetches the show's seasons,
/// persists them, applies the initial season monitoring, stamps
/// `seasons_refreshed_at` and publishes no activity record, as Elixir's
/// inline path emits none.
pub async fn fetch_episodes_inline(
    metadata: &Metadata,
    library: &Library,
    item_id: Uuid,
    season_monitoring: &str,
) -> Result<usize, String> {
    let item = library
        .item_for(&system_admin(), item_id)
        .await
        .map_err(|e| e.to_string())?;
    if item.r#type != "tv_show" {
        return Err("not_found".to_owned());
    }
    let mut resolved = resolve_provider(&item);
    // `refresh_episodes_for_tv_show/2` recovers a missing provider id by a
    // scored title search before giving up.
    if resolved.is_none() {
        resolved = recover_provider_id_by_title(metadata, library, &item, MediaKind::TvShow).await;
    }
    let Some((provider_id, provider)) = resolved else {
        return Err("missing_provider_id".to_owned());
    };
    let (provider_id, provider) = match maybe_discover_tvdb_id(metadata, library, &item).await {
        Some((tvdb_id, Provider::Tvdb)) => (tvdb_id, Provider::Tvdb),
        _ => (provider_id, provider),
    };
    if should_skip_season_refresh(metadata, &item, metadata.now()) {
        let count = existing_episode_count(library, &item).await?;
        library
            .apply_initial_season_monitoring(item.id.0, season_monitoring)
            .await
            .map_err(|e| e.to_string())?;
        return Ok(count);
    }
    let season_order = item.season_order.as_deref().and_then(SeasonOrder::parse);
    // `Media.fetch_episodes_for_new_show/2` runs `EpisodeSync`, which uses
    // uncached `Metadata.fetch_by_ref/3`.
    let fetched = metadata
        .fetch_by_ref(
            Ref {
                provider,
                id: provider_id,
            },
            &FetchOptions {
                media_type: Some(MediaKind::TvShow),
                append_to_response: Some(default_append_to_response(MediaKind::TvShow)),
                season_order,
                ..FetchOptions::default()
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    let season_nums: Vec<i32> = fetched
        .seasons
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter_map(|s| s.season_number.and_then(|n| i32::try_from(n).ok()))
        .collect();
    let episodes = if season_nums.is_empty() {
        FetchedEpisodes {
            episodes: Vec::new(),
            failed_seasons: 0,
        }
    } else {
        fetch_show_episodes(
            metadata,
            provider,
            provider_id,
            &season_nums,
            season_order,
            fetched.seasons.as_deref(),
            fetched.original_language.as_deref(),
        )
        .await?
    };
    let count = episodes.episodes.len();
    library
        .upsert_episodes(item.id.0, &episodes.episodes)
        .await
        .map_err(|e| e.to_string())?;
    library
        .apply_initial_season_monitoring(item.id.0, season_monitoring)
        .await
        .map_err(|e| e.to_string())?;
    // `EpisodeSync.refresh_episodes_for_tv_show/2` leaves the timestamp
    // unstamped when a season failed; the inline path has no retry, so the
    // partial episodes it wrote are kept.
    if episodes.failed_seasons == 0 {
        library
            .mark_seasons_refreshed(item.id.0)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<ErrorReport>>);

    impl ErrorReporter for Recorder {
        fn report(&self, report: ErrorReport) {
            self.0.lock().unwrap().push(report);
        }
    }

    #[tokio::test]
    async fn a_panicking_item_is_reported_with_its_id_and_fails_only_that_item() {
        let recorder = Arc::new(Recorder::default());
        let reporter: Arc<dyn ErrorReporter> = recorder.clone();
        let id = Uuid::new_v4();

        let ok = isolated(Some(&reporter), METADATA_REFRESH.name, id, async {
            Ok::<_, String>(3)
        })
        .await;
        assert_eq!(ok, Ok(3));
        let returned = isolated(Some(&reporter), METADATA_REFRESH.name, id, async {
            Err::<usize, _>("missing_provider_id".to_owned())
        })
        .await;
        assert_eq!(returned, Err("missing_provider_id".to_owned()));
        assert!(
            recorder.0.lock().unwrap().is_empty(),
            "returned errors are not reported"
        );

        let crashed = isolated(Some(&reporter), METADATA_REFRESH.name, id, async {
            if id.is_nil() {
                return Ok(0);
            }
            panic!("bad row");
        })
        .await;
        // `{:error, {:exception, Exception.message(error)}}`, inspected.
        assert_eq!(crashed, Err("{:exception, \"bad row\"}".to_owned()));
        let reports = recorder.0.lock().unwrap().clone();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].kind, "RuntimeError");
        assert_eq!(reports[0].reason, "bad row");
        assert_eq!(reports[0].context["media_item_id"], id.to_string());
        assert_eq!(
            reports[0].stacktrace[0].module,
            "Mydia.Jobs.MetadataRefresh"
        );

        // Without a reporter the pass still carries on.
        let silent = isolated(None, AIRING_EPISODE_REFRESH.name, id, async {
            if id.is_nil() {
                return Ok(0);
            }
            panic!("again");
        })
        .await;
        assert_eq!(silent, Err("{:exception, \"again\"}".to_owned()));
    }
}
