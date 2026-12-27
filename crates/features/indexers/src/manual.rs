//! Manual search with grab (`Mydia.Indexers.ManualSearch`,
//! `MydiaWeb.MediaLive.Show.SearchHelpers`, `Mydia.Downloads.Grabber`).
//!
//! The manual dialog searches every enabled indexer interactively, ranks with
//! the media item's quality profile while keeping profile-limited and
//! identity-mismatching releases visible (below the clean rows), and attaches
//! the download context its rows show: prior attempts, tracker grab-cap notes,
//! what is already on disk and the downloads that block a grab. The grab
//! endpoint initiates the chosen release through the `DownloadGrab` hook with
//! manual semantics.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::convert::Infallible;

use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::Response;
use mydia_core::auth::Principal;
use mydia_core::error::{Classify as _, ErrorKind};
use mydia_http::AppState;
use mydia_library::api_items::ApiItem;
use mydia_library::detail::{MediaDetail, MediaFileView};
use mydia_library::listing::MediaKind;
use mydia_library::{Library, LibraryError};
use mydia_quality::MediaType;
use mydia_quality::parse_release_quality;
use mydia_quality::sources;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::admin::CardigannHealth;
use crate::category::type_for_category;
use crate::configs::{TrackerRuleRecord, tracker_key};
use crate::hooks::{DownloadGrab, FilePreviewError, ManualSearchDownloads, TrackerGrabCounts};
use crate::model::{
    BlockingDownload, FileChoice, IndexerSearchError, ManualFilePreview, ManualGrabInput,
    ManualGrabOutcome, ManualSearchContext, PausedIndexer, PriorAttempt, SearchResult,
};
use crate::ranking::{self, RankedResult, RankingOptions, ScoreBreakdown};
use crate::selection::{ManualRankingInput, build_manual_ranking_options};
use crate::service::{
    IndexerProgress, IndexerProgressStatus, IndexersService, SearchAllOptions, SearchAllResult,
};

/// Request body of `POST /api/v1/indexers/search/manual`.
#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct ManualSearchRequest {
    /// Search text; when absent or blank the media item's title (and year or
    /// season/episode markers) names the search, as the manual dialog does.
    pub query: Option<String>,
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub season_number: Option<i32>,
    pub min_seeders: Option<i64>,
    pub indexer_ids: Option<Vec<String>>,
    pub categories: Option<Vec<i32>>,
    pub deadline_ms: Option<u64>,
    pub max_results: Option<u64>,
    /// Releases an earlier search of this dialog already found. They are
    /// deduplicated and ranked together with the new ones, so retrying one
    /// indexer keeps what the others returned.
    #[serde(default)]
    pub known_results: Vec<SearchResult>,
}

/// Whether a release is a movie or a series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseKind {
    Movies,
    Series,
    Unknown,
}

/// What a [`ReleaseKind`] was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseKindSource {
    Category,
    Title,
    None,
}

/// `MydiaWeb.SearchLive.ResultType.detect/1`: the indexer's category says what
/// a release is, else its title does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct ReleaseType {
    pub kind: ReleaseKind,
    pub source: ReleaseKindSource,
}

impl ReleaseType {
    #[must_use]
    pub fn detect(category: Option<i32>, title: &str) -> Self {
        let kind = match category.map(type_for_category) {
            Some("movies") => ReleaseKind::Movies,
            Some("series") => ReleaseKind::Series,
            _ => return Self::from_title(title),
        };
        Self {
            kind,
            source: ReleaseKindSource::Category,
        }
    }

    fn from_title(title: &str) -> Self {
        let kind = match mydia_release_parser::parse(title).r#type {
            mydia_release_parser::MediaType::Movie => ReleaseKind::Movies,
            mydia_release_parser::MediaType::TvShow => ReleaseKind::Series,
            mydia_release_parser::MediaType::Unknown => {
                return Self {
                    kind: ReleaseKind::Unknown,
                    source: ReleaseKindSource::None,
                };
            }
        };
        Self {
            kind,
            source: ReleaseKindSource::Title,
        }
    }
}

/// One ranked manual-search row, carrying what its dialog row needs.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ManualSearchResult {
    pub result: SearchResult,
    pub release_type: ReleaseType,
    pub score: f64,
    pub breakdown: ScoreBreakdown,
    /// Mirrors `breakdown.limit_violation` at the top level for convenience.
    pub limit_violation: Option<String>,
    pub prior_attempt: Option<PriorAttempt>,
    /// Why this release's tracker is at its daily grab cap, or null. Manual
    /// grabs are not refused.
    pub limit_reason: Option<String>,
    /// Zero-based position in the ranked list (`prepare_for_stream/1`).
    pub stream_position: usize,
}

/// What is already on disk for the search context
/// (`MydiaWeb.MediaLive.Show.ExistingFiles.summarize/2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ExistingFilesSummary {
    /// `file` or `season`.
    pub kind: String,
    pub filename: Option<String>,
    pub resolution: Option<String>,
    pub codec: Option<String>,
    pub size: Option<i64>,
    pub source: Option<String>,
    pub on_disk: Option<i64>,
    pub total: Option<i64>,
    pub extra_count: i64,
}

/// Response of `POST /api/v1/indexers/search/manual`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ManualSearchResponse {
    pub query: String,
    pub results: Vec<ManualSearchResult>,
    pub indexer_errors: Vec<IndexerSearchError>,
    pub indexers_searched: usize,
    pub existing_files: Option<ExistingFilesSummary>,
    pub blocking_downloads: Vec<BlockingDownload>,
}

/// One indexer's state in a manual search stream
/// (`Mydia.Indexers.Structs.IndexerProgress`), carrying the ranked rows the
/// dialog should show at that point.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ManualIndexerProgress {
    pub indexer: String,
    pub indexer_id: String,
    pub status: IndexerProgressStatus,
    pub result_count: usize,
    pub error: Option<String>,
    pub error_type: Option<String>,
    pub duration_ms: u64,
    /// The indexers Prowlarr skipped because it paused them after failures.
    pub paused: Vec<PausedIndexer>,
    pub completed: usize,
    pub total: usize,
    pub results: Vec<ManualSearchResult>,
}

/// One newline-delimited JSON event of `POST /api/v1/indexers/search/manual`
/// (`Mydia.Indexers.ManualSearch.run/5` sends `on_start` and
/// `on_indexer_result` progress before the ranked response).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ManualSearchEvent {
    /// `on_start`: one `pending` entry per indexer before any request is made.
    Start {
        query: String,
        total: usize,
        indexers: Vec<ManualIndexerProgress>,
        /// Whether a quality profile scores the rows; without one they are
        /// sorted by seeders.
        profile: bool,
        /// The Cardigann trackers taking part, or null while Cardigann is off.
        cardigann: Option<CardigannHealth>,
        existing_files: Option<ExistingFilesSummary>,
        blocking_downloads: Vec<BlockingDownload>,
        /// Whether the client a torrent grab would use can choose files, so
        /// the rows offer "Choose files…".
        file_choice: bool,
    },
    /// `on_indexer_result`: one indexer settled and the ranked rows so far.
    IndexerResult { indexer: ManualIndexerProgress },
    /// The search finished with the full ranked response.
    Done { response: ManualSearchResponse },
    /// The search failed after the stream started.
    Error { message: String },
}

/// Request body of `POST /api/v1/indexers/grab`: the chosen release plus the
/// manual search target context.
#[derive(Debug, Deserialize, ToSchema)]
pub struct ManualGrabRequest {
    pub result: SearchResult,
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub season_number: Option<i32>,
    pub library_path_id: Option<Uuid>,
    pub client_name: Option<String>,
    pub category: Option<String>,
    /// Download only these files of the torrent; every wanted file when
    /// absent.
    pub file_choice: Option<FileChoice>,
}

/// Why `POST /api/v1/indexers/grab/files` has no file list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FilePreviewUnavailable {
    /// The release is already downloading.
    DuplicateDownload,
    /// Its files are already in the library.
    AlreadyHaveFiles,
    /// An NZB, or a download client that cannot choose files.
    Unsupported,
    /// The torrent listed no files.
    NoFiles,
    /// The torrent could not be fetched or listed.
    Failed,
}

/// Response of `POST /api/v1/indexers/grab/files`: the listed files, or why
/// there are none.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FilePreviewResponse {
    Ready { preview: ManualFilePreview },
    Unavailable { reason: FilePreviewUnavailable },
}

struct ResolvedSearchContext {
    media_item_id: Option<Uuid>,
    episode_id: Option<Uuid>,
    season_number: Option<i32>,
    media_kind: Option<String>,
    detail: Option<MediaDetail>,
    api_item: Option<ApiItem>,
    expected_season: Option<u32>,
    expected_episode: Option<u32>,
    episode_count: Option<u32>,
    default_query: Option<String>,
}

impl ResolvedSearchContext {
    fn hook_target(&self) -> ManualSearchContext {
        ManualSearchContext {
            media_item_id: self.media_item_id,
            episode_id: self.episode_id,
            season_number: self.season_number,
            media_kind: self.media_kind.clone(),
        }
    }
}

fn library_error(error: LibraryError, not_found: &str) -> crate::error::IndexerError {
    match error.kind() {
        ErrorKind::NotFound => crate::error::IndexerError::NotFound(not_found.to_owned()),
        ErrorKind::Invalid => crate::error::IndexerError::InvalidConfig(error.to_string()),
        ErrorKind::Conflict => crate::error::IndexerError::Conflict(error.to_string()),
        ErrorKind::Unavailable => crate::error::IndexerError::ConnectionFailed(error.to_string()),
        ErrorKind::Unauthorized | ErrorKind::Forbidden => {
            crate::error::IndexerError::AuthenticationFailed(error.to_string())
        }
        ErrorKind::Internal => crate::error::IndexerError::Internal(error.to_string()),
    }
}

fn invalid(message: impl Into<String>) -> crate::error::IndexerError {
    crate::error::IndexerError::InvalidConfig(message.into())
}

fn non_negative(value: i32, name: &str) -> Result<u32, crate::error::IndexerError> {
    u32::try_from(value).map_err(|_| invalid(format!("{name} must be zero or greater")))
}

/// `Media.season_pack_episode_count/2`: aired episodes in the season (or all
/// if none aired yet), never below one.
fn season_pack_episode_count(
    detail: &MediaDetail,
    season_number: i32,
    today: chrono::NaiveDate,
) -> u32 {
    let episodes = detail
        .seasons
        .iter()
        .find(|season| season.season_number == season_number)
        .map(|season| season.episodes.as_slice())
        .unwrap_or(&[]);
    let aired = episodes
        .iter()
        .filter(|episode| episode.air_date.is_some_and(|date| date <= today))
        .count();
    let count = if aired > 0 { aired } else { episodes.len() }.max(1);
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn item_default_query(detail: &MediaDetail, season_number: Option<i32>) -> String {
    match detail.kind {
        MediaKind::Movie => match detail.year {
            Some(year) => format!("{} {year}", detail.title),
            None => detail.title.clone(),
        },
        MediaKind::TvShow => match season_number {
            Some(season) => format!("{} S{season:02}", detail.title),
            None => detail.title.clone(),
        },
    }
}

async fn resolve_search_context(
    state: &AppState,
    principal: &Principal,
    request: &ManualSearchRequest,
) -> Result<ResolvedSearchContext, crate::error::IndexerError> {
    let library = Library::from_state(state);
    let mut context = ResolvedSearchContext {
        media_item_id: request.media_item_id,
        episode_id: request.episode_id,
        season_number: request.season_number,
        media_kind: None,
        detail: None,
        api_item: None,
        expected_season: None,
        expected_episode: None,
        episode_count: None,
        default_query: None,
    };

    if let Some(episode_id) = request.episode_id {
        let episode = library
            .episode_for(principal, episode_id)
            .await
            .map_err(|error| library_error(error, "Episode not found"))?;
        let show_id = episode.media_item_id.0;
        if let Some(media_item_id) = request.media_item_id
            && media_item_id != show_id
        {
            return Err(invalid("episode does not belong to media item"));
        }
        if let Some(season_number) = request.season_number
            && season_number != episode.season_number
        {
            return Err(invalid("season_number does not match episode"));
        }
        let detail = library
            .detail(principal, show_id)
            .await
            .map_err(|error| library_error(error, "Media item not found"))?;
        let media_kind = detail.kind.as_str().to_owned();
        let title = detail.title.clone();
        let api_item = library
            .api_items(&[show_id])
            .await
            .map_err(|error| library_error(error, "Media item not found"))?
            .into_iter()
            .next();
        let default_query = format!(
            "{title} S{:02}E{:02}",
            episode.season_number, episode.episode_number
        );
        context.media_item_id = Some(show_id);
        context.media_kind = Some(media_kind);
        context.detail = Some(detail);
        context.api_item = api_item;
        context.expected_season = non_negative(episode.season_number, "episode season_number").ok();
        context.expected_episode =
            non_negative(episode.episode_number, "episode episode_number").ok();
        context.default_query = Some(default_query);
        return Ok(context);
    }

    if let Some(season_number) = request.season_number
        && season_number < 0
    {
        return Err(invalid("season_number must be zero or greater"));
    }

    if let Some(media_item_id) = request.media_item_id {
        let detail = library
            .detail(principal, media_item_id)
            .await
            .map_err(|error| library_error(error, "Media item not found"))?;
        let media_kind = detail.kind.as_str().to_owned();
        if let Some(season_number) = request.season_number {
            if detail.kind != MediaKind::TvShow {
                return Err(invalid("season_number requires a tv_show"));
            }
            let season = non_negative(season_number, "season_number")?;
            let today = state.clock.now().date_naive();
            context.expected_season = Some(season);
            context.episode_count = Some(season_pack_episode_count(&detail, season_number, today));
        }
        let default_query = item_default_query(&detail, request.season_number);
        let api_item = library
            .api_items(&[media_item_id])
            .await
            .map_err(|error| library_error(error, "Media item not found"))?
            .into_iter()
            .next();
        context.media_kind = Some(media_kind);
        context.detail = Some(detail);
        context.api_item = api_item;
        context.default_query = Some(default_query);
        return Ok(context);
    }

    if request.season_number.is_some() {
        return Err(invalid("media_item_id is required with season_number"));
    }
    Ok(context)
}

// ---- Existing files on disk (ExistingFiles.summarize/2) ----

struct FileQuality {
    resolution: Option<String>,
    codec: Option<String>,
    source: Option<String>,
}

fn basename(path: Option<&str>) -> String {
    path.unwrap_or("")
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_owned()
}

/// `SearchHelpers.codec_family/1`.
fn codec_family(codec: Option<&str>) -> Option<String> {
    let codec = codec?.to_ascii_lowercase();
    let family = if codec.contains("265") || codec.contains("hevc") {
        "HEVC"
    } else if codec.contains("264") || codec.contains("avc") {
        "AVC"
    } else if codec.contains("av1") {
        "AV1"
    } else if codec.contains("vp9") {
        "VP9"
    } else if codec.contains("xvid") {
        "XviD"
    } else if codec.contains("divx") {
        "DivX"
    } else {
        return None;
    };
    Some(family.to_owned())
}

fn filename_of(file: &MediaFileView) -> String {
    basename(file.relative_path.as_deref().or(file.path.as_deref()))
}

fn file_quality(file: &MediaFileView) -> FileQuality {
    let filename = filename_of(file);
    let parsed = parse_release_quality(&filename);
    let resolution = file.resolution.clone().or(parsed.resolution);
    let codec = codec_family(file.codec.as_deref().or(parsed.codec.as_deref()))
        .or_else(|| file.codec.clone());
    let source = parsed.source.or_else(|| sources::detect(&filename));
    FileQuality {
        resolution,
        codec,
        source,
    }
}

fn versions(files: &[MediaFileView]) -> Vec<&MediaFileView> {
    files
        .iter()
        .filter(|file| file.extra_kind.is_none())
        .collect()
}

fn file_summary(files: &[&MediaFileView]) -> Option<ExistingFilesSummary> {
    let first = *files.first()?;
    let quality = file_quality(first);
    Some(ExistingFilesSummary {
        kind: "file".to_owned(),
        filename: Some(filename_of(first)),
        resolution: quality.resolution,
        codec: quality.codec,
        size: first.size,
        source: quality.source,
        on_disk: None,
        total: None,
        extra_count: i64::try_from(files.len() - 1).unwrap_or(i64::MAX),
    })
}

fn dominant(values: impl Iterator<Item = Option<String>>) -> Option<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for value in values.flatten() {
        *counts.entry(value).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .min_by(|(left, left_count), (right, right_count)| {
            right_count.cmp(left_count).then_with(|| left.cmp(right))
        })
        .map(|(value, _)| value)
}

fn summarize_existing(
    context: &ResolvedSearchContext,
    today: chrono::NaiveDate,
) -> Option<ExistingFilesSummary> {
    let detail = context.detail.as_ref()?;
    if context.episode_id.is_none()
        && context.season_number.is_none()
        && detail.kind == MediaKind::Movie
    {
        let files = versions(&detail.files);
        return file_summary(&files);
    }
    if let Some(episode_id) = context.episode_id {
        let episode = detail
            .seasons
            .iter()
            .flat_map(|season| season.episodes.iter())
            .find(|episode| episode.id == episode_id)?;
        let files = versions(&episode.files);
        return file_summary(&files);
    }
    let season_number = context.season_number?;
    let episodes: Vec<_> = detail
        .seasons
        .iter()
        .filter(|season| season.season_number == season_number)
        .flat_map(|season| season.episodes.iter())
        .collect();
    let with_files: Vec<_> = episodes
        .iter()
        .copied()
        .filter(|episode| !versions(&episode.files).is_empty())
        .collect();
    if with_files.is_empty() {
        return None;
    }
    let qualities: Vec<FileQuality> = with_files
        .iter()
        .flat_map(|episode| versions(&episode.files))
        .map(file_quality)
        .collect();
    let on_disk = i64::try_from(with_files.len()).unwrap_or(i64::MAX);
    // Unaired episodes would make a complete season read as incomplete.
    let total = i64::try_from(
        episodes
            .iter()
            .filter(|episode| {
                episode.air_date.is_none_or(|date| date <= today)
                    || with_files.iter().any(|filed| filed.id == episode.id)
            })
            .count(),
    )
    .unwrap_or(i64::MAX);
    Some(ExistingFilesSummary {
        kind: "season".to_owned(),
        filename: None,
        resolution: dominant(qualities.iter().map(|quality| quality.resolution.clone())),
        codec: dominant(qualities.iter().map(|quality| quality.codec.clone())),
        size: None,
        source: dominant(qualities.iter().map(|quality| quality.source.clone())),
        on_disk: Some(on_disk),
        total: Some(total),
        extra_count: 0,
    })
}

// ---- Tracker caps and download context panels ----

async fn grab_caps(state: &AppState, rules: &[TrackerRuleRecord]) -> HashMap<String, (i64, i64)> {
    let limits: HashMap<String, i64> = rules
        .iter()
        .filter_map(|rule| {
            rule.grab_limit
                .map(|limit| (rule.tracker_key.clone(), i64::from(limit)))
        })
        .collect();
    if limits.is_empty() {
        return HashMap::new();
    }
    let Some(hook) = state.services.get::<dyn TrackerGrabCounts>() else {
        tracing::debug!("TrackerGrabCounts hook is not registered; grab caps are unavailable");
        return HashMap::new();
    };
    let counts = match hook.grab_counts().await {
        Ok(counts) => counts,
        Err(error) => {
            tracing::warn!(%error, "TrackerGrabCounts lookup failed; grab caps are unavailable");
            return HashMap::new();
        }
    };
    limits
        .into_iter()
        .filter_map(|(key, limit)| {
            let count = counts.get(&key).copied().unwrap_or(0);
            (count >= limit).then_some((key, (count, limit)))
        })
        .collect()
}

async fn blocking_downloads(
    state: &AppState,
    target: &ManualSearchContext,
) -> Vec<BlockingDownload> {
    let Some(hook) = state.services.get::<dyn ManualSearchDownloads>() else {
        tracing::debug!("ManualSearchDownloads hook is not registered; blocking downloads skipped");
        return Vec::new();
    };
    match hook.blocking_downloads(target).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "Blocking downloads lookup failed");
            Vec::new()
        }
    }
}

async fn prior_attempts(
    state: &AppState,
    target: &ManualSearchContext,
    results: &[SearchResult],
) -> Option<HashMap<String, PriorAttempt>> {
    let Some(hook) = state.services.get::<dyn ManualSearchDownloads>() else {
        tracing::debug!("ManualSearchDownloads hook is not registered; prior attempts skipped");
        return None;
    };
    match hook.prior_attempts(target, results).await {
        Ok(attempts) => Some(attempts),
        Err(error) => {
            tracing::warn!(%error, "Prior attempts lookup failed");
            None
        }
    }
}

// ---- Manual search streaming ----

/// One settlement or start notice from the fan-out, folded into events in
/// order.
enum SearchNotice {
    Started(Vec<IndexerProgress>),
    Indexer(IndexerProgress),
    Finished(Result<SearchAllResult, crate::error::IndexerError>),
}

struct ManualSearchStream {
    state: AppState,
    service: IndexersService,
    options: SearchAllOptions,
    query: String,
    min_seeders: i64,
    max_results: usize,
    ranking_options: RankingOptions,
    target: ManualSearchContext,
    caps: HashMap<String, (i64, i64)>,
    existing_files: Option<ExistingFilesSummary>,
    blocking: Vec<BlockingDownload>,
    file_choice: bool,
    cardigann: Option<CardigannHealth>,
    known_results: Vec<SearchResult>,
    /// Whether the caller may grab a release, and so gets its links.
    links: bool,
    tx: mpsc::Sender<Result<Bytes, Infallible>>,
}

/// `Mydia.Indexers.ManualSearch.run/5`: validates the request, resolves the
/// dialog context and streams the search as newline-delimited JSON progress
/// events (`ManualSearchEvent`), one per indexer as it settles and ending with
/// the ranked response.
pub async fn manual_search_stream(
    state: &AppState,
    principal: &Principal,
    request: ManualSearchRequest,
) -> Result<Response, crate::error::IndexerError> {
    let context = resolve_search_context(state, principal, &request).await?;
    let query = request
        .query
        .as_deref()
        .map(str::trim)
        .filter(|query| !query.is_empty())
        .map(str::to_owned)
        .or_else(|| context.default_query.clone())
        .ok_or_else(|| invalid("query is required when there is no media item context"))?;

    let service = IndexersService::from_state(state);
    let min_seeders = request.min_seeders.unwrap_or(0).max(0);
    let max_results = request
        .max_results
        .map(|value| usize::try_from(value).unwrap_or(usize::MAX))
        .unwrap_or(100);
    let options = SearchAllOptions {
        min_seeders,
        max_results,
        deduplicate: true,
        categories: request.categories.unwrap_or_default(),
        indexer_ids: request.indexer_ids,
        deadline_ms: request.deadline_ms.unwrap_or(120_000),
        interactive: true,
        report_paused: true,
        ..SearchAllOptions::default()
    };
    let media_type = match context.media_kind.as_deref() {
        Some("movie") => MediaType::Movie,
        Some("tv_show") => MediaType::Episode,
        // Generic search: treat results like `rank_and_dedupe` does, without a
        // movie identity penalty on TV-pattern releases.
        _ => MediaType::Episode,
    };
    let ranking_options = build_manual_ranking_options(ManualRankingInput {
        state,
        media_item: context.api_item.as_ref(),
        media_type,
        search_query: Some(query.clone()),
        min_seeders,
        expected_season: context.expected_season,
        expected_episode: context.expected_episode,
        episode_count: context.episode_count,
    })
    .await;
    let rules = service
        .configs()
        .list_tracker_rules()
        .await
        .unwrap_or_default();
    let caps = grab_caps(state, &rules).await;
    let target = context.hook_target();
    let today = state.clock.now().date_naive();
    let existing_files = summarize_existing(&context, today);
    let blocking = blocking_downloads(state, &target).await;
    let file_choice = match state.services.get::<dyn DownloadGrab>() {
        Some(hook) => hook.file_choice_available().await,
        None => false,
    };
    let cardigann = service.cardigann_health().await.unwrap_or_else(|error| {
        tracing::warn!(%error, "Cardigann summary lookup failed");
        None
    });

    let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(32);
    let stream = ManualSearchStream {
        state: state.clone(),
        service,
        options,
        query,
        min_seeders,
        max_results,
        ranking_options,
        target,
        caps,
        existing_files,
        blocking,
        file_choice,
        cardigann,
        known_results: request.known_results,
        links: principal.can_edit_media(),
        tx,
    };
    tokio::spawn(stream.run());
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .header(header::CACHE_CONTROL, "no-cache")
        .header(mydia_http::UNBUFFERED.0, mydia_http::UNBUFFERED.1)
        .body(Body::from_stream(ReceiverStream::new(rx)))
        .map_err(|error| {
            crate::error::IndexerError::Internal(format!("Could not build search stream: {error}"))
        })
}

impl ManualSearchStream {
    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    async fn run(self) {
        let Self {
            state,
            service,
            options,
            query,
            min_seeders,
            max_results,
            ranking_options,
            target,
            caps,
            existing_files,
            blocking,
            file_choice,
            cardigann,
            known_results,
            links,
            tx,
        } = self;
        let (notice_tx, mut notice_rx) = mpsc::unbounded_channel::<SearchNotice>();
        let start_tx = notice_tx.clone();
        let indexer_tx = notice_tx.clone();
        let done_tx = notice_tx;
        let search_query = query.clone();
        let search = async move {
            let result = service
                .search_all_with_progress(
                    &search_query,
                    &options,
                    move |pending| {
                        let _ = start_tx.send(SearchNotice::Started(pending.to_vec()));
                    },
                    move |progress| {
                        let _ = indexer_tx.send(SearchNotice::Indexer(progress.clone()));
                    },
                )
                .await;
            let _ = done_tx.send(SearchNotice::Finished(result));
        };
        let consume = async move {
            let retrying = !known_results.is_empty();
            // A result found again replaces its known row, which for a caller
            // who gets no links names the link by its id.
            let pool_key = |result: &SearchResult| {
                let link = if links {
                    result.download_url.clone()
                } else {
                    result.withheld_id()
                };
                (link, result.indexer.clone())
            };
            let mut raw_pool: BTreeMap<(String, String), SearchResult> = known_results
                .into_iter()
                .map(|result| (pool_key(&result), result))
                .collect();
            let mut builder = ManualRowBuilder {
                state: &state,
                target: &target,
                query: &query,
                min_seeders,
                max_results,
                ranking_options: &ranking_options,
                caps: &caps,
                attempts: HashMap::new(),
                checked: HashSet::new(),
                links,
            };
            while let Some(notice) = notice_rx.recv().await {
                match notice {
                    SearchNotice::Started(pending) => {
                        let indexers: Vec<ManualIndexerProgress> =
                            pending.iter().map(pending_indexer_progress).collect();
                        let event = ManualSearchEvent::Start {
                            query: query.clone(),
                            total: indexers.len(),
                            indexers,
                            profile: ranking_options.quality_profile.is_some(),
                            cardigann: cardigann.clone(),
                            existing_files: existing_files.clone(),
                            blocking_downloads: blocking.clone(),
                            file_choice,
                        };
                        if !send_event(&tx, &event).await {
                            break;
                        }
                    }
                    SearchNotice::Indexer(progress) => {
                        for result in &progress.results {
                            raw_pool.insert(pool_key(result), result.clone());
                        }
                        let results = builder.streaming_rows(&raw_pool).await;
                        let event = ManualSearchEvent::IndexerResult {
                            indexer: ManualIndexerProgress {
                                indexer: progress.indexer.clone(),
                                indexer_id: progress.indexer_id.clone(),
                                status: progress.status,
                                result_count: progress.result_count,
                                error: progress.error.clone(),
                                error_type: progress.error_type.clone(),
                                duration_ms: progress.duration_ms,
                                paused: progress.paused.clone(),
                                completed: progress.completed,
                                total: progress.total,
                                results,
                            },
                        };
                        if !send_event(&tx, &event).await {
                            break;
                        }
                    }
                    SearchNotice::Finished(result) => {
                        let event = match result {
                            Ok(response) => {
                                // `response.results` holds only this search's own
                                // releases; a retry answers with the whole pool.
                                let results = if retrying {
                                    builder.streaming_rows(&raw_pool).await
                                } else {
                                    builder.final_rows(&response.results).await
                                };
                                ManualSearchEvent::Done {
                                    response: ManualSearchResponse {
                                        query: query.clone(),
                                        results,
                                        indexer_errors: response.indexer_errors,
                                        indexers_searched: response.indexers_searched,
                                        existing_files: existing_files.clone(),
                                        blocking_downloads: blocking.clone(),
                                    },
                                }
                            }
                            Err(error) => ManualSearchEvent::Error {
                                message: error.message(),
                            },
                        };
                        let _ = send_event(&tx, &event).await;
                        break;
                    }
                }
            }
        };
        tokio::join!(search, consume);
    }
}

fn pending_indexer_progress(progress: &IndexerProgress) -> ManualIndexerProgress {
    ManualIndexerProgress {
        indexer: progress.indexer.clone(),
        indexer_id: progress.indexer_id.clone(),
        status: progress.status,
        result_count: 0,
        error: None,
        error_type: None,
        duration_ms: 0,
        paused: Vec::new(),
        completed: progress.completed,
        total: progress.total,
        results: Vec::new(),
    }
}

async fn send_event(
    tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    event: &ManualSearchEvent,
) -> bool {
    let mut line = match serde_json::to_string(event) {
        Ok(line) => line,
        Err(error) => {
            tracing::error!(%error, "Manual search event is not serializable");
            return false;
        }
    };
    line.push('\n');
    tx.send(Ok(Bytes::from(line))).await.is_ok()
}

/// Folds settled indexer results into the dialog's ranked rows as they
/// arrive, re-ranking the accumulated pool on every progress message the way
/// Elixir's LiveView does.
struct ManualRowBuilder<'a> {
    state: &'a AppState,
    target: &'a ManualSearchContext,
    query: &'a str,
    min_seeders: i64,
    max_results: usize,
    ranking_options: &'a RankingOptions,
    caps: &'a HashMap<String, (i64, i64)>,
    attempts: HashMap<String, PriorAttempt>,
    checked: HashSet<String>,
    links: bool,
}

impl ManualRowBuilder<'_> {
    async fn ensure_attempts(&mut self, results: &[SearchResult]) {
        let fresh: Vec<SearchResult> = results
            .iter()
            .filter(|result| !self.checked.contains(&result.download_url))
            .cloned()
            .collect();
        if fresh.is_empty() {
            return;
        }
        if let Some(found) = prior_attempts(self.state, self.target, &fresh).await {
            for result in &fresh {
                self.checked.insert(result.download_url.clone());
            }
            self.attempts.extend(found);
        }
    }

    async fn streaming_rows(
        &mut self,
        raw_pool: &BTreeMap<(String, String), SearchResult>,
    ) -> Vec<ManualSearchResult> {
        let pool: Vec<SearchResult> = raw_pool.values().cloned().collect();
        let deduped =
            ranking::rank_and_dedupe(pool, self.query, self.min_seeders, self.max_results, true);
        self.ensure_attempts(&deduped).await;
        let ranked = rank_manual(deduped, self.ranking_options);
        self.annotate(ranked)
    }

    fn annotate(&self, ranked: Vec<RankedResult>) -> Vec<ManualSearchResult> {
        let mut rows = annotate_results(ranked, self.caps, &self.attempts);
        if !self.links {
            for row in &mut rows {
                row.result.withhold_links();
            }
        }
        rows
    }

    async fn final_rows(&mut self, results: &[SearchResult]) -> Vec<ManualSearchResult> {
        self.ensure_attempts(results).await;
        let ranked = rank_manual(results.to_vec(), self.ranking_options);
        self.annotate(ranked)
    }
}

fn rank_manual(results: Vec<SearchResult>, ranking_options: &RankingOptions) -> Vec<RankedResult> {
    if ranking_options.quality_profile.is_some() {
        ranking::rank_all(results, ranking_options)
    } else {
        // `quality_sort_via_ranker/2` without a profile sorts by seeders,
        // descending (Erlang's term order puts nil seeders before numbers).
        let mut results = results;
        results.sort_by(|left, right| {
            right
                .seeders
                .unwrap_or(i64::MAX)
                .cmp(&left.seeders.unwrap_or(i64::MAX))
        });
        results
            .into_iter()
            .map(|result| {
                let outcome = ranking::score_result_with_options(&result, ranking_options);
                RankedResult {
                    score: outcome.breakdown.total,
                    breakdown: outcome.breakdown,
                    result,
                }
            })
            .collect()
    }
}

fn annotate_results(
    ranked: Vec<RankedResult>,
    caps: &HashMap<String, (i64, i64)>,
    attempts: &HashMap<String, PriorAttempt>,
) -> Vec<ManualSearchResult> {
    ranked
        .into_iter()
        .enumerate()
        .map(|(position, entry)| {
            let limit_reason = caps
                .get(&tracker_key(&entry.result.indexer))
                .map(|(count, limit)| format!("daily grab limit reached ({count}/{limit})"));
            let limit_violation = entry.breakdown.limit_violation.clone();
            let prior_attempt = attempts.get(&entry.result.download_url).cloned();
            ManualSearchResult {
                release_type: ReleaseType::detect(entry.result.category, &entry.result.title),
                result: entry.result,
                score: entry.score,
                breakdown: entry.breakdown,
                limit_violation,
                prior_attempt,
                limit_reason,
                stream_position: position,
            }
        })
        .collect()
}

// ---- Manual grab ----

/// `MydiaWeb.MediaLive.Show.SearchEvents.grab_opts/2` + `Downloads.grab_async/2`:
/// validates the target context and initiates the release through the
/// `DownloadGrab` hook with manual semantics.
pub async fn manual_grab(
    state: &AppState,
    principal: &Principal,
    request: ManualGrabRequest,
) -> Result<ManualGrabOutcome, crate::error::IndexerError> {
    let input = grab_input(state, principal, request).await?;
    grab_hook(state)?
        .initiate_manual(&input)
        .await
        .map_err(crate::error::IndexerError::from)
}

/// `FileChoiceEvents.choose_files/2`: lists the release's files with Mydia's
/// picks, adding nothing to the client.
pub async fn preview_files(
    state: &AppState,
    principal: &Principal,
    request: ManualGrabRequest,
) -> Result<FilePreviewResponse, crate::error::IndexerError> {
    let input = grab_input(state, principal, request).await?;
    let reason = match grab_hook(state)?.preview_files(&input).await {
        Ok(preview) => return Ok(FilePreviewResponse::Ready { preview }),
        Err(FilePreviewError::DuplicateDownload) => FilePreviewUnavailable::DuplicateDownload,
        Err(FilePreviewError::AlreadyHaveFiles) => FilePreviewUnavailable::AlreadyHaveFiles,
        Err(FilePreviewError::Unsupported) => FilePreviewUnavailable::Unsupported,
        Err(FilePreviewError::NoFiles) => FilePreviewUnavailable::NoFiles,
        Err(FilePreviewError::Failed(_)) => FilePreviewUnavailable::Failed,
    };
    // Only the kind: a fetch error's message can carry the release URL, and
    // with it a tracker passkey.
    tracing::info!(title = %input.result.title, ?reason, "File preview unavailable");
    Ok(FilePreviewResponse::Unavailable { reason })
}

fn grab_hook(
    state: &AppState,
) -> Result<std::sync::Arc<dyn DownloadGrab>, crate::error::IndexerError> {
    state.services.get::<dyn DownloadGrab>().ok_or_else(|| {
        crate::error::IndexerError::Internal("DownloadGrab hook is not registered".to_owned())
    })
}

fn is_download_link(url: &str) -> bool {
    url.trim().split_once(':').is_some_and(|(scheme, _)| {
        ["http", "https", "magnet"]
            .iter()
            .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
    })
}

/// The release and its validated target.
async fn grab_input(
    state: &AppState,
    principal: &Principal,
    request: ManualGrabRequest,
) -> Result<ManualGrabInput, crate::error::IndexerError> {
    if request.result.download_url.trim().is_empty() {
        return Err(invalid("download_url is required"));
    }
    // A client reads anything else as a path on its own host.
    if !is_download_link(&request.result.download_url) {
        return Err(invalid(
            "download_url must be an http, https or magnet link",
        ));
    }
    if let Some(season_number) = request.season_number
        && season_number < 0
    {
        return Err(invalid("season_number must be zero or greater"));
    }

    let library = Library::from_state(state);
    let mut media_item_id = request.media_item_id;
    let mut season_number = request.season_number;
    if let Some(episode_id) = request.episode_id {
        let episode = library
            .episode_for(principal, episode_id)
            .await
            .map_err(|error| library_error(error, "Episode not found"))?;
        if let Some(media_item_id) = media_item_id
            && media_item_id != episode.media_item_id.0
        {
            return Err(invalid("episode does not belong to media item"));
        }
        media_item_id = Some(episode.media_item_id.0);
        if let Some(season) = season_number
            && season != episode.season_number
        {
            return Err(invalid("season_number does not match episode"));
        }
        // An episode grab is never a season pack.
        season_number = None;
    } else if let Some(media_item_id) = media_item_id {
        let detail = library
            .detail(principal, media_item_id)
            .await
            .map_err(|error| library_error(error, "Media item not found"))?;
        if season_number.is_some() && detail.kind != MediaKind::TvShow {
            return Err(invalid("season_number requires a tv_show"));
        }
    } else if season_number.is_some() {
        return Err(invalid("media_item_id is required with season_number"));
    }

    Ok(ManualGrabInput {
        result: request.result,
        media_item_id,
        episode_id: request.episode_id,
        season_number,
        library_path_id: request.library_path_id,
        client_name: request.client_name,
        category: request.category,
        actor_type: Some("user".to_owned()),
        actor_id: Some("manual_search".to_owned()),
        file_choice: request.file_choice,
    })
}

#[cfg(test)]
mod tests {
    use super::{ReleaseKind, ReleaseKindSource, ReleaseType};

    #[test]
    fn a_release_type_comes_from_the_category_then_the_title() {
        let detect = |category, title| {
            let ReleaseType { kind, source } = ReleaseType::detect(category, title);
            (kind, source)
        };
        let episode = "Harbor.Lights.S01E02.1080p.WEB-DL.x264-GRP";
        let movie = "The.Glass.Harbor.2019.1080p.BluRay.x264-GRP";

        assert_eq!(
            detect(Some(2040), episode),
            (ReleaseKind::Movies, ReleaseKindSource::Category)
        );
        assert_eq!(
            detect(Some(5000), movie),
            (ReleaseKind::Series, ReleaseKindSource::Category)
        );
        for category in [None, Some(8000)] {
            assert_eq!(
                detect(category, episode),
                (ReleaseKind::Series, ReleaseKindSource::Title)
            );
            assert_eq!(
                detect(category, "Harbor.Lights.S01.1080p.WEB-DL.x264-GRP"),
                (ReleaseKind::Series, ReleaseKindSource::Title)
            );
            assert_eq!(
                detect(category, movie),
                (ReleaseKind::Movies, ReleaseKindSource::Title)
            );
            assert_eq!(
                detect(category, ""),
                (ReleaseKind::Unknown, ReleaseKindSource::None)
            );
        }
    }
}
