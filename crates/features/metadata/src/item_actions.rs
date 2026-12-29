//! The detail page's actions on one library item that need a metadata
//! provider, under `/api/v1/metadata/items/{id}`: refresh its metadata,
//! re-scan its folder, and switch a show's TVDB episode ordering.
//!
//! A refresh or re-scan can take minutes, so it answers 202 and goes on
//! after the caller leaves; [`ItemActionFinished`] tells them how it ended.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mydia_core::auth::Role;
use mydia_core::error::ErrorKind;
use mydia_core::error_report::{ErrorReport, ErrorReporter, StackFrame, catch_panic};
use mydia_events::{Audience, Event};
use mydia_http::auth::EditorUser;
use mydia_http::{ApiError, AppState};
use mydia_jobs::Jobs;
use mydia_library::Library;
use mydia_library::entities::media_items;
use mydia_library::fix_match::RefreshDecision;
use mydia_library::season_order::{Coordinates, RemapRefusal};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::jobs::{
    MetadataRefreshWorker, enqueue_requested_refreshes, fetch_episodes_inline, resolve_provider,
    system_admin,
};
use crate::options::SeasonOrder;
use crate::service::{Metadata, OrderingEpisode};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/items/batch/refresh", post(refresh_items))
        .route("/items/{id}/refresh", post(refresh))
        .route("/items/{id}/rescan", post(rescan))
        .route(
            "/items/{id}/season-order",
            get(season_order).put(set_season_order),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(refresh, refresh_items, rescan, season_order, set_season_order),
    components(schemas(
        ItemActionFinished,
        ItemAction,
        ItemActionOutcome,
        BatchRefreshBody,
        BatchRefreshed,
        RescanBody,
        SeasonOrderInfo,
        SeasonOrderBody,
        SeasonOrderChange,
        SeasonOrderRefusal,
        SeasonOrder
    ))
)]
pub(crate) struct Doc;

/// What was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ItemAction {
    Refresh,
    Rescan,
}

/// How a refresh or re-scan ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum ItemActionOutcome {
    /// `ambiguous`: the show's files span libraries with different
    /// providers, so its provider was left as it is.
    Refreshed { ambiguous: bool },
    /// The item's library uses another provider, on which the item has to be
    /// picked first. Nothing was changed.
    Reidentify { provider: String },
    Rescanned {
        found: usize,
        trashed: usize,
        /// Sent to the review inbox.
        staged: usize,
        refreshed: usize,
        errors: usize,
    },
    /// `reason` is a stable word for the expected refusals
    /// (`missing_provider_id`, `no_media_files`, `no_files_on_disk`), else
    /// the error's text.
    Failed { reason: String },
}

/// Published when a refresh or re-scan ends, to whoever asked for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ItemActionFinished {
    pub media_item_id: Uuid,
    pub action: ItemAction,
    /// The season of a season re-scan.
    pub season: Option<i32>,
    pub outcome: ItemActionOutcome,
    #[serde(skip)]
    user_id: Uuid,
}

impl Event for ItemActionFinished {
    const TOPIC: &'static str = "metadata.item_action_finished";

    fn audience(&self) -> Audience {
        Audience::UserOrMinRole(self.user_id, Role::Admin)
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = MetadataBatchRefreshBody)]
pub struct BatchRefreshBody {
    pub ids: Vec<Uuid>,
}

/// What asking for a refresh of several items did. Items that are gone or
/// hidden from the caller are in no count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MetadataBatchRefreshed)]
pub struct BatchRefreshed {
    pub queued: u64,
    /// A refresh of the item was already waiting or running.
    pub already_queued: u64,
    /// Without a TMDB or TVDB id there is nothing to refresh from.
    pub skipped: u64,
}

#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct RescanBody {
    /// Only this season of a show.
    pub season: Option<i32>,
}

/// The orderings a show can be put in.
#[derive(Debug, Serialize, ToSchema)]
pub struct SeasonOrderInfo {
    pub current: SeasonOrder,
    /// `current` and whichever others TVDB publishes; empty for a show that
    /// is not from TVDB.
    pub available: Vec<SeasonOrder>,
    /// The episodes in each season of the DVD ordering, when one season is
    /// so long that it is worth suggesting and nobody has chosen yet.
    pub suggestion: Option<Vec<usize>>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SeasonOrderBody {
    pub order: SeasonOrder,
}

/// What asking for an ordering did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum SeasonOrderChange {
    /// The show already used it.
    Confirmed,
    Remapped {
        episodes: usize,
    },
    /// Nothing was changed.
    Refused {
        reason: SeasonOrderRefusal,
        /// How many of the show's episodes an `incomplete_ordering` lacks.
        missing: Option<usize>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SeasonOrderRefusal {
    MissingTvdbId,
    NoAlternativeOrdering,
    IncompleteOrdering,
    MissingProviderIds,
    ConflictingMapping,
}

/// A season above this many episodes suggests another ordering.
const SUGGEST_ABOVE: usize = 60;

/// The items being refreshed or re-scanned.
static RUNNING: LazyLock<Mutex<HashSet<Uuid>>> = LazyLock::new(Mutex::default);

struct Running(Uuid);

impl Running {
    fn start(id: Uuid) -> Option<Self> {
        RUNNING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id)
            .then_some(Self(id))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

fn failed(reason: &impl ToString) -> ItemActionOutcome {
    ItemActionOutcome::Failed {
        reason: reason.to_string(),
    }
}

pub(crate) async fn visible_item(
    state: &AppState,
    user: &EditorUser,
    id: &str,
) -> Result<media_items::Model, ApiError> {
    let id = Uuid::parse_str(id)
        .map_err(|_| ApiError::new(ErrorKind::NotFound, "not_found", "Media item not found"))?;
    Ok(Library::from_state(state).item_for(&user.0, id).await?)
}

/// Runs `work` on its own, and tells the user how it ended.
fn start<F>(
    state: &AppState,
    user_id: Uuid,
    item: Uuid,
    action: ItemAction,
    season: Option<i32>,
    work: F,
) -> Result<StatusCode, ApiError>
where
    F: Future<Output = ItemActionOutcome> + Send + 'static,
{
    let Some(running) = Running::start(item) else {
        return Err(ApiError::new(
            ErrorKind::Conflict,
            "already_running",
            "This item is already being refreshed",
        ));
    };
    let events = state.events.clone();
    let reporter = state.services.get::<dyn ErrorReporter>();
    tokio::spawn(async move {
        let outcome = match catch_panic(work).await {
            Ok(outcome) => outcome,
            Err(message) => {
                if let Some(reporter) = reporter {
                    reporter.report(
                        ErrorReport::panic(message.clone())
                            .frame(StackFrame::new("mydia_metadata::item_actions", "start", 6))
                            .context("media_item_id", item.to_string()),
                    );
                }
                failed(&message)
            }
        };
        drop(running);
        events.publish(ItemActionFinished {
            media_item_id: item,
            action,
            season,
            outcome,
            user_id,
        });
    });
    Ok(StatusCode::ACCEPTED)
}

/// Refresh an item's metadata, and a show's episodes, from its provider
///
/// The outcome arrives as the `metadata.item_action_finished` event.
#[utoipa::path(
    post,
    path = "/items/{id}/refresh",
    operation_id = "metadata_refresh_item",
    tag = "metadata",
    params(("id" = Uuid, Path)),
    responses(
        (status = 202, description = "Started"),
        (status = 404, description = "No such item"),
        (status = 409, description = "`already_running`")
    )
)]
async fn refresh(
    State(state): State<AppState>,
    user: EditorUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let item = visible_item(&state, &user, &id).await?;
    let library = Library::from_state(&state);
    let metadata = Metadata::from_state(&state);
    let worker = MetadataRefreshWorker::new(metadata, library.clone(), state.events.clone());
    start(
        &state,
        user.0.user_id,
        item.id.0,
        ItemAction::Refresh,
        None,
        async move {
            let ambiguous = match library.provider_refresh_decision(&item).await {
                Ok(RefreshDecision::Reidentify { provider }) => {
                    return ItemActionOutcome::Reidentify {
                        provider: provider.to_owned(),
                    };
                }
                Ok(RefreshDecision::Refetch { ambiguous }) => ambiguous,
                Err(error) => return failed(&error),
            };
            // Someone asked for it, so the season throttle does not apply.
            match worker.refresh_one(&item, true, false, true).await {
                Ok(_) => ItemActionOutcome::Refreshed { ambiguous },
                Err(reason) => failed(&reason),
            }
        },
    )
}

/// Queue a metadata refresh of several items
///
/// Each runs as a background job, so nothing reports how one ended.
#[utoipa::path(
    post,
    path = "/items/batch/refresh",
    operation_id = "metadata_refresh_items",
    tag = "metadata",
    request_body = BatchRefreshBody,
    responses(
        (status = 200, description = "What was queued", body = BatchRefreshed),
        (status = 403, description = "May not edit media")
    )
)]
async fn refresh_items(
    State(state): State<AppState>,
    user: EditorUser,
    Json(body): Json<BatchRefreshBody>,
) -> Result<Json<BatchRefreshed>, ApiError> {
    let mut seen = HashSet::new();
    let ids: Vec<Uuid> = body.ids.into_iter().filter(|id| seen.insert(*id)).collect();
    let items = Library::from_state(&state)
        .visible_items(&user.0, &ids)
        .await?;
    let found = items.len();
    let refreshable: Vec<Uuid> = items
        .iter()
        .filter(|item| resolve_provider(item).is_some())
        .map(|item| item.id.0)
        .collect();
    let asked = refreshable.len();
    let jobs = state
        .services
        .get::<Jobs>()
        .unwrap_or_else(|| Arc::new(Jobs::new(state.db.clone(), state.clock.clone())));
    let queued = enqueue_requested_refreshes(&state.db, jobs, refreshable).await?;
    Ok(Json(BatchRefreshed {
        queued,
        already_queued: (asked as u64).saturating_sub(queued),
        skipped: (found - asked) as u64,
    }))
}

/// Re-scan an item's folder: add new files, trash the rows of missing ones
///
/// The outcome arrives as the `metadata.item_action_finished` event.
#[utoipa::path(
    post,
    path = "/items/{id}/rescan",
    operation_id = "metadata_rescan_item",
    tag = "metadata",
    params(("id" = Uuid, Path)),
    request_body = RescanBody,
    responses(
        (status = 202, description = "Started"),
        (status = 404, description = "No such item"),
        (status = 409, description = "`already_running`"),
        (status = 422, description = "`not_a_tv_show`: only a show has seasons")
    )
)]
async fn rescan(
    State(state): State<AppState>,
    user: EditorUser,
    Path(id): Path<String>,
    Json(body): Json<RescanBody>,
) -> Result<StatusCode, ApiError> {
    let item = visible_item(&state, &user, &id).await?;
    let is_show = item.r#type == "tv_show";
    if body.season.is_some() && !is_show {
        return Err(ApiError::new(
            ErrorKind::Invalid,
            "not_a_tv_show",
            "Re-scan is only available for TV shows",
        ));
    }
    let library = Library::from_state(&state);
    let metadata = Metadata::from_state(&state);
    start(
        &state,
        user.0.user_id,
        item.id.0,
        ItemAction::Rescan,
        body.season,
        async move {
            let scan = match library.rescan_folder(&item, body.season).await {
                Ok(scan) => scan,
                Err(error) => return failed(&error),
            };
            if is_show
                && let Err(error) =
                    fetch_episodes_inline(&metadata, &library, item.id.0, "all").await
            {
                tracing::warn!(media_item_id = %item.id.0, %error,
                    "Could not refresh the episodes while re-scanning");
            }
            let added = library.rescan_add(&item, &scan).await;
            match library.rescan_analyze(item.id.0, body.season).await {
                Ok(refreshed) => ItemActionOutcome::Rescanned {
                    found: added.created,
                    trashed: scan.trashed,
                    staged: added.staged,
                    refreshed,
                    errors: added.errors,
                },
                Err(error) => failed(&error),
            }
        },
    )
}

fn current_order(item: &media_items::Model) -> SeasonOrder {
    item.season_order
        .as_deref()
        .and_then(SeasonOrder::parse)
        .unwrap_or_default()
}

/// The TVDB episode orderings a show can use
#[utoipa::path(
    get,
    path = "/items/{id}/season-order",
    operation_id = "metadata_get_season_order",
    tag = "metadata",
    params(("id" = Uuid, Path)),
    responses((status = 200, body = SeasonOrderInfo), (status = 404, description = "No such item"))
)]
async fn season_order(
    State(state): State<AppState>,
    user: EditorUser,
    Path(id): Path<String>,
) -> Result<Json<SeasonOrderInfo>, ApiError> {
    let item = visible_item(&state, &user, &id).await?;
    let current = current_order(&item);
    let mut info = SeasonOrderInfo {
        current,
        available: Vec::new(),
        suggestion: None,
    };
    let tvdb_id = item.tvdb_id.map(i64::from);
    let (Some(tvdb_id), "tv_show", Some("tvdb")) =
        (tvdb_id, &*item.r#type, item.metadata_source.as_deref())
    else {
        return Ok(Json(info));
    };
    let metadata = Metadata::from_state(&state);
    // No control is better than an error for a page that works without it.
    let Ok(raw) = metadata.tvdb_raw_seasons(tvdb_id).await else {
        return Ok(Json(info));
    };
    let published = Metadata::available_orderings(&raw);
    info.available = [
        SeasonOrder::Official,
        SeasonOrder::Dvd,
        SeasonOrder::Absolute,
    ]
    .into_iter()
    .filter(|order| *order == current || published.contains_key(order.tvdb_type()))
    .collect();
    if item.season_order.is_none()
        && published.contains_key(SeasonOrder::Dvd.tvdb_type())
        && has_oversized_season(&state, item.id.0).await?
        && let Ok(episodes) = metadata
            .tvdb_ordering_episodes(tvdb_id, SeasonOrder::Dvd, &raw)
            .await
    {
        info.suggestion = season_counts(&episodes);
    }
    Ok(Json(info))
}

async fn has_oversized_season(state: &AppState, item: Uuid) -> Result<bool, ApiError> {
    let episodes = Library::from_state(state)
        .episodes_of(&system_admin(), item)
        .await?;
    let mut seasons: HashMap<i32, usize> = HashMap::new();
    for episode in &episodes {
        *seasons.entry(episode.season_number).or_default() += 1;
    }
    Ok(seasons.values().any(|count| *count > SUGGEST_ABOVE))
}

/// Episodes per season, specials left out.
fn season_counts(episodes: &[OrderingEpisode]) -> Option<Vec<usize>> {
    let mut seasons = std::collections::BTreeMap::<i64, usize>::new();
    for season in episodes.iter().filter_map(|e| e.season_number) {
        if season != 0 {
            *seasons.entry(season).or_default() += 1;
        }
    }
    (!seasons.is_empty()).then(|| seasons.into_values().collect())
}

/// Put a show in another TVDB episode ordering
///
/// Episodes are renumbered in place, so files, watch history and monitoring
/// stay with them. Choosing the ordering in use only records the choice.
#[utoipa::path(
    put,
    path = "/items/{id}/season-order",
    operation_id = "metadata_set_season_order",
    tag = "metadata",
    params(("id" = Uuid, Path)),
    request_body = SeasonOrderBody,
    responses(
        (status = 200, body = SeasonOrderChange),
        (status = 404, description = "No such item"),
        (status = 503, description = "TVDB could not be read")
    )
)]
async fn set_season_order(
    State(state): State<AppState>,
    user: EditorUser,
    Path(id): Path<String>,
    Json(body): Json<SeasonOrderBody>,
) -> Result<Json<SeasonOrderChange>, ApiError> {
    let item = visible_item(&state, &user, &id).await?;
    let library = Library::from_state(&state);
    let target = body.order.tvdb_type();
    let current = current_order(&item);
    if body.order == current {
        library.confirm_season_order(item.id.0, target).await?;
        return Ok(Json(SeasonOrderChange::Confirmed));
    }
    let refuse = |reason, missing| Ok(Json(SeasonOrderChange::Refused { reason, missing }));
    let Some(tvdb_id) = item.tvdb_id.map(i64::from) else {
        return refuse(SeasonOrderRefusal::MissingTvdbId, None);
    };
    let metadata = Metadata::from_state(&state);
    let raw = metadata.tvdb_raw_seasons(tvdb_id).await?;
    if library.has_untagged_episodes(item.id.0).await? {
        let present = metadata
            .tvdb_ordering_episodes(tvdb_id, current, &raw)
            .await?;
        let ids = present
            .iter()
            .filter_map(|e| Some((coordinates(e)?, e.provider_episode_id.clone()?)))
            .collect();
        library.tag_episodes(item.id.0, ids).await?;
    }
    let episodes = metadata
        .tvdb_ordering_episodes(tvdb_id, body.order, &raw)
        .await?;
    if episodes.is_empty() {
        return refuse(SeasonOrderRefusal::NoAlternativeOrdering, None);
    }
    let known = episodes
        .iter()
        .filter_map(|e| e.provider_episode_id.clone())
        .collect();
    let mapping = episodes
        .iter()
        .filter_map(|e| Some((e.provider_episode_id.clone()?, coordinates(e)?)))
        .filter(|(_, (season, _))| *season != 0)
        .collect();
    match library
        .remap_episodes(item.id.0, target, mapping, known)
        .await?
    {
        Ok(episodes) => Ok(Json(SeasonOrderChange::Remapped { episodes })),
        Err(RemapRefusal::Incomplete(missing)) => {
            refuse(SeasonOrderRefusal::IncompleteOrdering, Some(missing))
        }
        Err(RemapRefusal::MissingProviderIds) => {
            refuse(SeasonOrderRefusal::MissingProviderIds, None)
        }
        Err(RemapRefusal::Conflicting) => refuse(SeasonOrderRefusal::ConflictingMapping, None),
    }
}

fn coordinates(episode: &OrderingEpisode) -> Option<Coordinates> {
    Some((
        i32::try_from(episode.season_number?).ok()?,
        i32::try_from(episode.episode_number).ok()?,
    ))
}
