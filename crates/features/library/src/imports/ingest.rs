//! `Mydia.Library.FileIngest`, `CandidatePromotion`, `MetadataEnricher` and
//! `EpisodeMinter`: decides whether an import candidate stays in review or is
//! promoted into owned media rows.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::TimeDelta;
use mydia_db::DbError;
use mydia_db::types::{DbDate, DbFloat, DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, ConnectionTrait, DatabaseTransaction,
    EntityTrait as _, IntoActiveModel as _, QueryFilter as _, QuerySelect as _, Set,
    TransactionTrait as _,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::queue_errors;
use super::runs::require_editor;
use crate::entities::{episodes, import_candidates, media_file_episodes, media_files, media_items};
use crate::fix_match::content_rating_age;
use crate::hooks::{
    CandidateMatchOutcome, CandidateMatchResult, MetadataFetchError, ProviderEpisode,
    ProviderMetadata,
};
use crate::imports::runs::ImportCandidatesChanged;
use crate::metadata_changes::updated_record;
use crate::{Library, LibraryError};

/// Confidence at or above which unattended ingest promotes a match.
pub const DEFAULT_THRESHOLD: f64 = 0.85;

/// Retry backoff tiers for a candidate that failed to match (`FileIngest`).
const RETRY_BACKOFF_SECONDS: [i64; 5] = [300, 1_800, 7_200, 21_600, 86_400];

/// Ingest policy (`FileIngest.ingest/3` `:policy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IngestPolicy {
    Review,
    Unattended,
}

/// Outcome of matching/ingesting one candidate (`FileIngest` result).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestOutcome {
    Promoted { linked: usize },
    Candidate { id: Uuid },
    NoMatch,
    Failed { error: String },
}

/// Why promoting a candidate group failed (`CandidatePromotion` / `FileIngest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromotionError {
    NoMatch,
    ConflictingProviders,
    LocalShow,
    EmptyGroup,
    MixedGroup,
    DuplicatePath {
        library_path_id: Uuid,
        relative_path: String,
    },
    UnresolvedEpisode,
    Implausible,
    IncompatibleMediaType {
        candidate: String,
        media: String,
    },
    InvalidProviderId(String),
    InvalidMatchResult(String),
    MetadataFetchFailed {
        not_found: bool,
        message: String,
    },
    Storage(String),
    FileMissing,
    /// An accept or delete is queued for the candidate.
    Queued,
    LibraryPathMissing(Uuid),
    CandidateMissing(Uuid),
    StaleCandidate(Uuid),
    WriteFailed(String),
    NoFileImported(Vec<(Uuid, PromotionError)>),
    Raised(String),
    Db(String),
}

impl From<sea_orm::DbErr> for PromotionError {
    fn from(e: sea_orm::DbErr) -> Self {
        db_promo_from_sea(e)
    }
}

impl PromotionError {
    /// Elixir's `inspect/1` text for a reason (`FileIngest.format_error/1`).
    pub fn elixir_inspect(&self) -> String {
        match self {
            Self::NoMatch => ":no_match".to_owned(),
            Self::ConflictingProviders => ":conflicting_providers".to_owned(),
            Self::LocalShow => ":local_show".to_owned(),
            Self::EmptyGroup => ":empty_group".to_owned(),
            Self::MixedGroup => ":mixed_group".to_owned(),
            Self::DuplicatePath {
                library_path_id,
                relative_path,
            } => format!("{{:duplicate_path, \"{library_path_id}\", \"{relative_path}\"}}"),
            Self::UnresolvedEpisode => ":unresolved_episode".to_owned(),
            Self::Implausible => ":implausible".to_owned(),
            Self::IncompatibleMediaType { candidate, media } => {
                format!("{{:incompatible_media_type, \"{candidate}\", \"{media}\"}}")
            }
            Self::InvalidProviderId(id) => format!("{{:invalid_provider_id, \"{id}\"}}"),
            Self::InvalidMatchResult(msg) => format!("{{:invalid_match_result, \"{msg}\"}}"),
            Self::MetadataFetchFailed { message, .. } => {
                format!("{{:metadata_fetch_failed, \"{message}\"}}")
            }
            Self::Storage(msg) => format!("{{:storage, \"{msg}\"}}"),
            Self::FileMissing => ":file_missing".to_owned(),
            Self::Queued => ":queued".to_owned(),
            Self::LibraryPathMissing(id) => format!("{{:library_path_missing, \"{id}\"}}"),
            Self::CandidateMissing(id) => format!("{{:candidate_missing, \"{id}\"}}"),
            Self::StaleCandidate(id) => format!("{{:stale_candidate, \"{id}\"}}"),
            Self::WriteFailed(msg) => msg.clone(),
            Self::NoFileImported(entries) => {
                let inner: Vec<String> = entries
                    .iter()
                    .map(|(id, r)| format!("(\"{id}\", {})", r.elixir_inspect()))
                    .collect();
                format!("{{:no_file_imported, [{}]}}", inner.join(", "))
            }
            Self::Raised(msg) => format!("{{:raised, \"{msg}\"}}"),
            Self::Db(msg) => format!("{{:db, \"{msg}\"}}"),
        }
    }

    /// `FileIngest.format_error/1`.
    pub fn format_error(&self) -> String {
        match self {
            Self::WriteFailed(msg) => msg.clone(),
            other => other.elixir_inspect(),
        }
    }

    /// `FileIngest.single_file_reason/1`.
    #[must_use]
    pub fn single_file_reason(self) -> Self {
        match self {
            Self::NoFileImported(mut entries) if entries.len() == 1 => entries
                .pop()
                .map_or(Self::NoFileImported(Vec::new()), |(_, r)| r),
            other => other,
        }
    }

    /// `AcceptQueue.terminal_accept_error?/1`.
    pub fn is_terminal_accept_error(&self) -> bool {
        match self {
            Self::NoMatch
            | Self::ConflictingProviders
            | Self::LocalShow
            | Self::EmptyGroup
            | Self::UnresolvedEpisode
            | Self::Implausible
            | Self::MixedGroup
            | Self::NoFileImported(_)
            | Self::DuplicatePath { .. }
            | Self::IncompatibleMediaType { .. }
            | Self::InvalidProviderId(_)
            | Self::InvalidMatchResult(_)
            | Self::WriteFailed(_) => true,
            Self::MetadataFetchFailed { not_found, .. } => *not_found,
            _ => false,
        }
    }

    /// `AcceptQueue.short_reason/1`.
    pub fn short_reason(&self) -> String {
        match self {
            Self::MetadataFetchFailed { message, .. } | Self::Raised(message) => message.clone(),
            Self::Storage(kind) => format!("storage {kind}"),
            other => other.elixir_inspect(),
        }
    }

    /// `AcceptQueue.retry_exhausted_message/1`.
    pub fn retry_exhausted_message(&self) -> String {
        let reason: String = self.short_reason().chars().take(120).collect();
        format!("Import failed after several attempts: {reason}")
    }

    /// `QueueErrors.message/1`.
    pub fn queue_message(&self) -> String {
        queue_errors::message(self)
    }

    /// `QueueErrors.file_message/2`.
    pub fn queue_file_message(&self, candidate: &import_candidates::Model) -> String {
        queue_errors::file_message(self, candidate.parsed_info.as_deref())
    }
}

impl std::fmt::Display for PromotionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.elixir_inspect())
    }
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "structured error conversion at a transaction boundary"
)]
pub(super) fn promo_db(e: PromotionError) -> DbError {
    DbError::Query(sea_orm::DbErr::Custom(format!(
        "__PROMO__{}",
        serde_json::to_string(&e).unwrap_or_else(|_| "\"unknown\"".to_owned())
    )))
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "structured error conversion at a transaction boundary"
)]
pub(super) fn db_promo(e: DbError) -> PromotionError {
    let text = e.to_string();
    if let Some(rest) = text.split("__PROMO__").nth(1)
        && let Ok(err) = serde_json::from_str::<PromotionError>(rest)
    {
        return err;
    }
    PromotionError::Db(text)
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "structured error conversion at a transaction boundary"
)]
fn db_promo_from_sea(e: sea_orm::DbErr) -> PromotionError {
    PromotionError::Db(e.to_string())
}

fn storable_parsed_info(m: &CandidateMatchResult) -> String {
    let mut map = Map::new();
    map.insert("type".into(), json!(m.media_type));
    map.insert("season".into(), json!(m.season));
    map.insert("episodes".into(), json!(m.episodes));
    map.insert("is_sample".into(), json!(m.is_sample));
    map.insert("is_trailer".into(), json!(m.is_trailer));
    map.insert("is_extra".into(), json!(m.is_extra));
    Value::Object(map).to_string()
}

/// Fields compared before an optimistic candidate update
/// (`FileIngest.snapshot_query/1`, `CandidatePromotion.snapshot_fields/1`).
#[derive(Debug, Clone, PartialEq)]
struct CandidateSnapshot {
    id: DbUuid,
    library_path_id: DbUuid,
    relative_path: String,
    anchor_key: String,
    size: Option<i64>,
    mtime: Option<UtcSeconds>,
    parsed_info: Option<String>,
    provider_type: Option<String>,
    provider_id: Option<String>,
    title: Option<String>,
    year: Option<i32>,
    media_type: Option<String>,
    confidence: Option<DbFloat>,
    attempts: i32,
    last_error: Option<String>,
    next_retry_at: Option<UtcSeconds>,
    dismissed_at: Option<UtcSeconds>,
    discovered_at: UtcSeconds,
    inserted_at: UtcSeconds,
    updated_at: UtcSeconds,
}

fn snapshot(m: &import_candidates::Model) -> CandidateSnapshot {
    CandidateSnapshot {
        id: m.id,
        library_path_id: m.library_path_id,
        relative_path: m.relative_path.clone(),
        anchor_key: m.anchor_key.clone(),
        size: m.size,
        mtime: m.mtime,
        parsed_info: m.parsed_info.clone(),
        provider_type: m.provider_type.clone(),
        provider_id: m.provider_id.clone(),
        title: m.title.clone(),
        year: m.year,
        media_type: m.media_type.clone(),
        confidence: m.confidence,
        attempts: m.attempts,
        last_error: m.last_error.clone(),
        next_retry_at: m.next_retry_at,
        dismissed_at: m.dismissed_at,
        discovered_at: m.discovered_at,
        inserted_at: m.inserted_at,
        updated_at: m.updated_at,
    }
}

pub(super) fn parsed_map(raw: Option<&str>) -> Map<String, Value> {
    raw.and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn extra_match(candidate: &import_candidates::Model, m: &CandidateMatchResult) -> bool {
    if m.is_sample || m.is_trailer || m.is_extra {
        return true;
    }
    let info = parsed_map(candidate.parsed_info.as_deref());
    ["is_sample", "is_trailer", "is_extra"]
        .iter()
        .any(|key| info.get(*key).and_then(Value::as_bool).unwrap_or(false))
}

/// Candidate's stored assignment as a match (`ImportCandidate.to_match/1`).
pub(crate) fn candidate_match_result(c: &import_candidates::Model) -> CandidateMatchResult {
    candidate_to_match(c)
}

fn candidate_to_match(c: &import_candidates::Model) -> CandidateMatchResult {
    let info = parsed_map(c.parsed_info.as_deref());
    let season = info
        .get("season")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok());
    let episodes: Vec<i32> = info
        .get("episodes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_i64().and_then(|n| i32::try_from(n).ok()))
                .collect()
        })
        .unwrap_or_default();
    let media_type = if c.media_type.as_deref() == Some("tv_show") {
        "tv_show"
    } else {
        "movie"
    };
    let title = c.title.clone().unwrap_or_default();
    CandidateMatchResult {
        candidate_id: c.id.0,
        provider_type: c.provider_type.clone().unwrap_or_default(),
        provider_id: c.provider_id.clone().unwrap_or_default(),
        title,
        year: c.year,
        media_type: media_type.to_owned(),
        confidence: c.confidence.map_or(1.0, |c| c.0),
        from_local_db: false,
        season,
        episodes,
        is_sample: false,
        is_trailer: false,
        is_extra: false,
    }
}

/// Media item fields built from provider metadata.
#[derive(Debug, Clone, Default)]
struct MediaItemAttrs {
    title: String,
    original_title: Option<String>,
    year: Option<i32>,
    tmdb_id: Option<i32>,
    tvdb_id: Option<i32>,
    imdb_id: Option<String>,
    metadata_json: Option<String>,
    metadata_source: Option<String>,
    metadata_source_pinned: bool,
    media_type: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrepareOperation {
    Create,
    Update,
    StampSource,
    Reuse,
}

struct Prepared {
    media_type: String,
    operation: PrepareOperation,
    media_item_id: Option<DbUuid>,
    attrs: MediaItemAttrs,
    episodes: Vec<ProviderEpisode>,
}

#[derive(Debug)]
pub struct PromotionSuccess {
    pub media_files: Vec<Uuid>,
    pub skipped: Vec<(Uuid, PromotionError)>,
    pub media_item_id: Uuid,
    changed_item: bool,
    /// The item `Media.create_media_item/3` created when this promotion ran.
    created_item: Option<CreatedItem>,
    /// The activity record of an existing item the promotion enriched.
    enriched: Option<ActivityRecord>,
}

/// The new item a promotion created (`Media.create_media_item/3`): it
/// publishes `media_item.added` and auto-approves matching pending requests.
#[derive(Debug)]
struct CreatedItem {
    media_type: String,
    title: String,
    year: Option<i32>,
    tmdb_id: Option<i32>,
    tvdb_id: Option<i32>,
}

enum FileOutcome {
    Imported(Uuid),
    Dropped(DbUuid, PromotionError),
    Skipped(DbUuid, PromotionError),
}

enum Parent {
    Movie {
        media_item_id: DbUuid,
    },
    Episode {
        episode_id: DbUuid,
        extra_episode_ids: Vec<DbUuid>,
    },
}

async fn find_existing_by_external_id(
    conn: &impl ConnectionTrait,
    provider_type: &str,
    provider_id: i64,
    media_type: &str,
) -> Result<Option<media_items::Model>, sea_orm::DbErr> {
    let Ok(id) = i32::try_from(provider_id) else {
        return Ok(None);
    };
    let mut q = media_items::Entity::find().filter(media_items::Column::Type.eq(media_type));
    q = match provider_type {
        "tvdb" => q.filter(media_items::Column::TvdbId.eq(id)),
        "tmdb" => q.filter(media_items::Column::TmdbId.eq(id)),
        _ => return Ok(None),
    };
    q.one(conn).await
}

async fn episodes_exist_for_show(
    conn: &impl ConnectionTrait,
    show_id: DbUuid,
) -> Result<bool, sea_orm::DbErr> {
    Ok(episodes::Entity::find()
        .filter(episodes::Column::MediaItemId.eq(show_id))
        .limit(1)
        .one(conn)
        .await?
        .is_some())
}

async fn episode_bounds(
    conn: &impl ConnectionTrait,
    show_id: DbUuid,
) -> Result<(i32, i32), sea_orm::DbErr> {
    let rows: Vec<(i32, i32)> = episodes::Entity::find()
        .select_only()
        .column(episodes::Column::SeasonNumber)
        .column(episodes::Column::EpisodeNumber)
        .filter(episodes::Column::MediaItemId.eq(show_id))
        .filter(episodes::Column::SeasonNumber.gt(0))
        .into_tuple()
        .all(conn)
        .await?;
    let max_season = rows.iter().map(|(s, _)| *s).max().unwrap_or(0);
    let max_episode = rows.iter().map(|(_, e)| *e).max().unwrap_or(0);
    Ok((max_season, max_episode))
}

async fn should_monitor_new_episode(
    conn: &impl ConnectionTrait,
    show: &media_items::Model,
    season_number: i32,
) -> Result<bool, sea_orm::DbErr> {
    if show.monitored == Some(false) {
        return Ok(false);
    }
    let flags: Vec<Option<bool>> = episodes::Entity::find()
        .select_only()
        .column(episodes::Column::Monitored)
        .filter(episodes::Column::MediaItemId.eq(show.id))
        .filter(episodes::Column::SeasonNumber.eq(season_number))
        .into_tuple()
        .all(conn)
        .await?;
    if flags.is_empty() {
        let default = show.monitor_new_seasons.as_deref().unwrap_or("all");
        Ok(season_number > 0 && default == "all")
    } else {
        Ok(flags.into_iter().any(|f| f == Some(true)))
    }
}

async fn ensure_episode_link(
    txn: &DatabaseTransaction,
    file_id: DbUuid,
    episode_id: DbUuid,
    now: UtcSeconds,
) -> Result<(), PromotionError> {
    let model = media_file_episodes::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        media_file_id: Set(file_id),
        episode_id: Set(episode_id),
        inserted_at: Set(now),
        updated_at: Set(now),
    };
    media_file_episodes::Entity::insert(model)
        .on_conflict_do_nothing_on([
            media_file_episodes::Column::MediaFileId,
            media_file_episodes::Column::EpisodeId,
        ])
        .exec(txn)
        .await
        .map_err(db_promo_from_sea)?;
    Ok(())
}

fn provider_kind(provider_type: &str) -> Option<&'static str> {
    match provider_type {
        "tmdb" => Some("tmdb"),
        "tvdb" => Some("tvdb"),
        _ => None,
    }
}

fn media_date_year(metadata_json: Option<&str>, metadata_year: Option<i32>) -> Option<i32> {
    if metadata_year.is_some() {
        return metadata_year;
    }
    let value: Value = serde_json::from_str(metadata_json?).ok()?;
    value
        .get("year")
        .and_then(Value::as_i64)
        .and_then(|y| i32::try_from(y).ok())
        .or_else(|| {
            ["release_date", "first_air_date"]
                .into_iter()
                .find_map(|key| {
                    value
                        .get(key)
                        .and_then(Value::as_str)
                        .and_then(|s| s.get(..4))
                        .and_then(|s| s.parse::<i32>().ok())
                })
        })
}

impl Library {
    fn clock_now(&self) -> UtcSeconds {
        UtcSeconds::new(self.clock.now())
    }

    /// Match results to ingest: updates candidate rows, promotes confident
    /// matches under `:unattended`, and returns how many candidates were
    /// promoted. `BatchMatcher`/scan/import-run share this path.
    pub async fn ingest_candidate_matches(
        &self,
        outcomes: &HashMap<Uuid, CandidateMatchOutcome>,
        policy: IngestPolicy,
    ) -> Result<usize, LibraryError> {
        let mut ids: Vec<Uuid> = outcomes.keys().copied().collect();
        ids.sort_unstable();
        let mut promoted = 0usize;
        for id in ids {
            let Some(outcome) = outcomes.get(&id) else {
                continue;
            };
            let row = import_candidates::Entity::find_by_id(DbUuid(id))
                .one(self.db.conn())
                .await?;
            let Some(row) = row else {
                continue;
            };
            let matched = match outcome {
                CandidateMatchOutcome::Matched(m) => Some(m.clone()),
                CandidateMatchOutcome::NoMatch | CandidateMatchOutcome::Error(_) => None,
            };
            match self.ingest_candidate_match(&row, matched, policy).await {
                Ok(IngestOutcome::Promoted { .. }) => promoted += 1,
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(candidate_id = %id, %error, "Could not ingest a matched candidate");
                }
            }
        }
        Ok(promoted)
    }

    /// One candidate's match outcome (`rematch` uses this after filtering
    /// retryable matcher errors).
    pub async fn ingest_candidate_outcome(
        &self,
        candidate_id: Uuid,
        outcome: &CandidateMatchOutcome,
        policy: IngestPolicy,
    ) -> Result<IngestOutcome, LibraryError> {
        let row = import_candidates::Entity::find_by_id(DbUuid(candidate_id))
            .one(self.db.conn())
            .await?;
        let Some(row) = row else {
            return Ok(IngestOutcome::NoMatch);
        };
        let matched = match outcome {
            CandidateMatchOutcome::Matched(m) => Some(m.clone()),
            CandidateMatchOutcome::NoMatch | CandidateMatchOutcome::Error(_) => None,
        };
        self.ingest_candidate_match(&row, matched, policy).await
    }

    async fn ingest_candidate_match(
        &self,
        candidate: &import_candidates::Model,
        matched: Option<CandidateMatchResult>,
        policy: IngestPolicy,
    ) -> Result<IngestOutcome, LibraryError> {
        let Some(m) = matched else {
            return match self.record_candidate_failure(candidate, "no_match").await {
                Ok(()) | Err(PromotionError::CandidateMissing(_)) => Ok(IngestOutcome::NoMatch),
                Err(error) => Ok(IngestOutcome::Failed {
                    error: error.format_error(),
                }),
            };
        };

        let decide_promote = match policy {
            IngestPolicy::Review => false,
            IngestPolicy::Unattended => self.maybe_promote(candidate, &m).await,
        };

        if !decide_promote {
            return match self.update_candidate_with_match(candidate, &m).await {
                Ok(updated) => Ok(IngestOutcome::Candidate { id: updated.id.0 }),
                Err(error) => Ok(IngestOutcome::Failed {
                    error: error.format_error(),
                }),
            };
        }

        match self
            .promote_group(std::slice::from_ref(candidate), Some(m), true)
            .await
        {
            Ok(success) => Ok(IngestOutcome::Promoted {
                linked: success.media_files.len(),
            }),
            Err(reason) => {
                let reason = reason.single_file_reason();
                let formatted = reason.format_error();
                if let Err(error) = self.record_candidate_failure(candidate, &formatted).await {
                    if matches!(error, PromotionError::CandidateMissing(_)) {
                        return Ok(IngestOutcome::Failed { error: formatted });
                    }
                    return Ok(IngestOutcome::Failed {
                        error: error.format_error(),
                    });
                }
                Ok(IngestOutcome::Failed { error: formatted })
            }
        }
    }

    async fn maybe_promote(
        &self,
        candidate: &import_candidates::Model,
        m: &CandidateMatchResult,
    ) -> bool {
        if candidate.returned_at.is_some() {
            return false;
        }
        if extra_match(candidate, m) {
            return false;
        }
        if self.cross_provider_tv(candidate, m).await {
            return false;
        }
        m.confidence >= DEFAULT_THRESHOLD
    }

    async fn cross_provider_tv(
        &self,
        candidate: &import_candidates::Model,
        m: &CandidateMatchResult,
    ) -> bool {
        if m.from_local_db {
            return false;
        }
        if !matches!(m.provider_type.as_str(), "tmdb" | "tvdb") {
            return false;
        }
        if m.media_type != "tv_show" {
            return false;
        }
        let Some(paths) = &self.paths else {
            return false;
        };
        let Ok(Some(lp)) = paths.get(&candidate.library_path_id.0.to_string()).await else {
            return false;
        };
        match lp.tv_metadata_source.as_deref() {
            Some("tmdb" | "tvdb") => {
                lp.tv_metadata_source.as_deref() != Some(m.provider_type.as_str())
            }
            _ => false,
        }
    }

    async fn update_candidate_with_match(
        &self,
        candidate: &import_candidates::Model,
        m: &CandidateMatchResult,
    ) -> Result<import_candidates::Model, PromotionError> {
        let snapshot = snapshot(candidate);
        let parsed_info = storable_parsed_info(m);
        let media_type = if m.media_type.is_empty() {
            candidate.media_type.clone()
        } else {
            Some(m.media_type.clone())
        };
        let provider_type = if m.provider_type.is_empty() {
            candidate.provider_type.clone()
        } else {
            Some(m.provider_type.clone())
        };
        let provider_id = if m.provider_id.is_empty() {
            candidate.provider_id.clone()
        } else {
            Some(m.provider_id.clone())
        };
        let title = if m.title.is_empty() {
            candidate.title.clone()
        } else {
            Some(m.title.clone())
        };
        let year = m.year;
        let confidence = Some(DbFloat(m.confidence));
        let now = self.clock_now();
        let original = snapshot.clone();

        let result = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let Some(row) = import_candidates::Entity::find_by_id(original.id)
                        .one(txn)
                        .await?
                    else {
                        return Err(promo_db(PromotionError::CandidateMissing(original.id.0)));
                    };
                    if snapshot_of_row(&row) != snapshot {
                        return Err(promo_db(PromotionError::StaleCandidate(original.id.0)));
                    }
                    let mut am = row.into_active_model();
                    am.provider_type = Set(provider_type);
                    am.provider_id = Set(provider_id);
                    am.title = Set(title);
                    am.year = Set(year);
                    am.media_type = Set(media_type);
                    am.confidence = Set(confidence);
                    am.parsed_info = Set(Some(parsed_info));
                    am.attempts = Set(snapshot.attempts);
                    am.last_error = Set(None);
                    am.next_retry_at = Set(None);
                    am.updated_at = Set(now);
                    let saved = am.update(txn).await?;
                    Ok(saved)
                })
            })
            .await;
        result.map_err(db_promo)
    }

    async fn record_candidate_failure(
        &self,
        candidate: &import_candidates::Model,
        error: &str,
    ) -> Result<(), PromotionError> {
        let id = candidate.id;
        let error = error.to_owned();
        let now = self.clock_now();
        let result = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let Some(stored) = import_candidates::Entity::find_by_id(id).one(txn).await?
                    else {
                        return Err(promo_db(PromotionError::CandidateMissing(id.0)));
                    };
                    let attempts = stored.attempts + 1;
                    let index = usize::try_from(attempts.saturating_sub(1))
                        .unwrap_or(usize::MAX)
                        .min(RETRY_BACKOFF_SECONDS.len() - 1);
                    let seconds = RETRY_BACKOFF_SECONDS[index];
                    let next = UtcSeconds::new(now.get() + TimeDelta::seconds(seconds));
                    let mut am = stored.into_active_model();
                    am.attempts = Set(attempts);
                    am.last_error = Set(Some(error));
                    am.next_retry_at = Set(Some(next));
                    am.updated_at = Set(now);
                    am.update(txn).await?;
                    Ok(())
                })
            })
            .await;
        result.map_err(db_promo)
    }

    /// `CandidatePromotion.promote_group/3`: promotes one anchor group.
    #[expect(clippy::too_many_lines, reason = "one ownership transaction port")]
    pub async fn promote_group(
        &self,
        candidates: &[import_candidates::Model],
        match_result: Option<CandidateMatchResult>,
        allow_episode_creation: bool,
    ) -> Result<PromotionSuccess, PromotionError> {
        let Some(first) = candidates.first() else {
            return Err(PromotionError::EmptyGroup);
        };
        if candidates
            .iter()
            .any(|c| c.library_path_id != first.library_path_id || c.anchor_key != first.anchor_key)
        {
            return Err(PromotionError::MixedGroup);
        }
        let mut sorted = candidates.to_vec();
        sorted.sort_by_key(|c| c.id);
        let snapshot_by_id: BTreeMap<DbUuid, CandidateSnapshot> =
            sorted.iter().map(|c| (c.id, snapshot(c))).collect();

        let prepare = self
            .prepare_promotion(&sorted, match_result.as_ref())
            .await?;

        let now = self.clock_now();
        let snapshot_for_txn = snapshot_by_id.clone();
        let sorted_for_txn = sorted.clone();
        let first_id = first.library_path_id;
        let result = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    // Serialize promotions on Postgres on the library path row.
                    if txn.get_database_backend() == sea_orm::DbBackend::Postgres {
                        txn.execute_unprepared(&format!(
                            "SELECT id FROM library_paths WHERE id = '{}' FOR UPDATE",
                            first_id.0
                        ))
                        .await?;
                    }
                    let mut locked = Vec::with_capacity(sorted_for_txn.len());
                    for candidate in &sorted_for_txn {
                        let Some(row) = import_candidates::Entity::find_by_id(candidate.id)
                            .one(txn)
                            .await?
                        else {
                            return Err(promo_db(PromotionError::CandidateMissing(candidate.id.0)));
                        };
                        if let Some(expected) = snapshot_for_txn.get(&candidate.id)
                            && snapshot_of_row(&row) != *expected
                        {
                            return Err(promo_db(PromotionError::StaleCandidate(candidate.id.0)));
                        }
                        locked.push(row);
                    }
                    if let Some(existing) = locked.first()
                        && locked.iter().any(|c| {
                            c.library_path_id != existing.library_path_id
                                || c.anchor_key != existing.anchor_key
                        })
                    {
                        return Err(promo_db(PromotionError::MixedGroup));
                    }

                    let (media_item, changed_item, enriched) =
                        persist_media_item(txn, &prepare, &now).await?;
                    if prepare.operation == PrepareOperation::Create
                        || prepare.operation == PrepareOperation::Update
                    {
                        if prepare.media_type == "tv_show" && !prepare.episodes.is_empty() {
                            upsert_episodes(txn, &media_item, &prepare.episodes, now)
                                .await
                                .map_err(promo_db)?;
                        } else if prepare.media_type == "tv_show" {
                            // Episode list is fetched separately; ensure the
                            // show's metadata is persisted anyway.
                        }
                    }

                    let outcomes =
                        insert_group_files(txn, &locked, &media_item, allow_episode_creation, now)
                            .await
                            .map_err(promo_db)?;
                    let mut media_files = Vec::new();
                    let mut skipped = Vec::new();
                    let mut entries: Vec<(DbUuid, PromotionError)> = Vec::new();
                    for outcome in outcomes {
                        match outcome {
                            FileOutcome::Imported(id) => media_files.push(id),
                            FileOutcome::Skipped(id, reason) => {
                                entries.push((id, reason.clone()));
                                skipped.push((id.0, reason));
                            }
                            FileOutcome::Dropped(id, reason) => {
                                entries.push((id, reason));
                            }
                        }
                    }
                    if media_files.is_empty() {
                        entries.sort_by_key(|(id, _)| *id);
                        return Err(promo_db(PromotionError::NoFileImported(
                            entries.into_iter().map(|(id, r)| (id.0, r)).collect(),
                        )));
                    }
                    for (id, reason) in &skipped {
                        let Some(candidate) = locked.iter().find(|c| c.id.0 == *id) else {
                            continue;
                        };
                        import_candidates::Entity::update_many()
                            .col_expr(
                                import_candidates::Column::QueuedOp,
                                Expr::value(Option::<String>::None),
                            )
                            .col_expr(
                                import_candidates::Column::QueuedAt,
                                Expr::value(Option::<UtcSeconds>::None),
                            )
                            .col_expr(
                                import_candidates::Column::QueueError,
                                Expr::value(Some(reason.queue_file_message(candidate))),
                            )
                            .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                            .filter(import_candidates::Column::Id.eq(DbUuid(*id)))
                            .filter(import_candidates::Column::QueuedOp.eq("accept"))
                            .exec(txn)
                            .await?;
                    }
                    let created_item =
                        (prepare.operation == PrepareOperation::Create).then(|| CreatedItem {
                            media_type: media_item.r#type.clone(),
                            title: media_item.title.clone(),
                            year: media_item.year,
                            tmdb_id: media_item.tmdb_id,
                            tvdb_id: media_item.tvdb_id,
                        });
                    Ok(PromotionSuccess {
                        media_files,
                        skipped,
                        media_item_id: media_item.id.0,
                        changed_item,
                        created_item,
                        enriched,
                    })
                })
            })
            .await
            .map_err(db_promo)?;

        // `MetadataEnricher.finalize/1`: after the ownership transaction
        // commits, write `.nfo` sidecars for the promoted item, then reconcile
        // its sidecar subtitles.
        self.write_media_nfos(result.media_item_id).await;
        let _ = self.reconcile_sidecars_for_files(&result.media_files).await;
        // The promotion's `Media.create_media_item(Scope.system(), ..)`
        // records `media_item.added` as `system`/`media_context` and
        // auto-approves pending requests for the created item, as `add_media`
        // does; the system actor leaves `approved_by` unset.
        if let Some(created) = &result.created_item {
            self.events.publish(ActivityRecord {
                category: "media".into(),
                kind: "media_item.added".into(),
                actor_type: Some("system".into()),
                actor_id: Some("media_context".into()),
                resource_type: Some("media_item".into()),
                resource_id: Some(result.media_item_id),
                severity: Severity::Info,
                metadata: json!({
                    "title": created.title,
                    "media_type": created.media_type,
                    "year": created.year,
                    "tmdb_id": created.tmdb_id,
                }),
            });
            self.auto_approve_matching_requests(
                &created.media_type,
                created.tmdb_id,
                created.tvdb_id,
                result.media_item_id,
                None,
            )
            .await;
        }
        if let Some(record) = &result.enriched {
            self.events.publish(record.clone());
        }
        if result.changed_item {
            self.events.publish(crate::ItemUpdated {
                id: result.media_item_id,
            });
        }
        Ok(result)
    }

    #[expect(clippy::too_many_lines, reason = "one metadata preparation port")]
    async fn prepare_promotion(
        &self,
        candidates: &[import_candidates::Model],
        match_result: Option<&CandidateMatchResult>,
    ) -> Result<Prepared, PromotionError> {
        let Some(m) = match_result else {
            return Err(PromotionError::InvalidMatchResult(
                "Match result missing required fields: provider_id or provider_type".into(),
            ));
        };
        let Some(provider_type) = provider_kind(&m.provider_type) else {
            return Err(PromotionError::InvalidMatchResult(
                "Match result missing required fields: provider_id or provider_type".into(),
            ));
        };
        if m.provider_id.trim().is_empty() {
            return Err(PromotionError::InvalidMatchResult(
                "Match result missing required fields: provider_id or provider_type".into(),
            ));
        }
        let provider_id = m
            .provider_id
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or_else(|| PromotionError::InvalidProviderId(m.provider_id.clone()))?;
        let media_type = match m.media_type.as_str() {
            "tv_show" => "tv_show",
            _ => "movie",
        };
        let media_type_short = if media_type == "tv_show" {
            "tv_show"
        } else {
            "movie"
        };
        let candidate = &candidates[0];

        let existing = find_existing_by_external_id(
            self.db.conn(),
            provider_type,
            provider_id,
            media_type_short,
        )
        .await
        .map_err(db_promo_from_sea)?;

        let now = self.clock.now();
        let hour_ago = now - TimeDelta::hours(1);
        let mut operation = PrepareOperation::Create;
        let mut media_item_id = None;
        let mut resolved_provider = provider_type.to_owned();
        let mut resolved_id = provider_id;
        let mut existing_for_eps: Option<media_items::Model> = None;

        if let Some(item) = existing {
            media_item_id = Some(item.id);
            let recently_enriched = item.updated_at.get() > hour_ago;
            if recently_enriched && media_type == "tv_show" && item.metadata_source.is_none() {
                operation = PrepareOperation::StampSource;
                resolved_provider = provider_type.to_owned();
                resolved_id = provider_id;
            } else if recently_enriched {
                operation = PrepareOperation::Reuse;
                resolved_provider = item
                    .metadata_source
                    .clone()
                    .unwrap_or_else(|| provider_type.to_owned());
                resolved_id = provider_id;
                existing_for_eps = Some(item);
            } else {
                let stored_provider = item
                    .metadata_source
                    .clone()
                    .unwrap_or_else(|| provider_type.to_owned());
                let fetch_id = if stored_provider == provider_type {
                    Some(provider_id)
                } else if stored_provider == "tmdb" {
                    item.tmdb_id.map(i64::from)
                } else if stored_provider == "tvdb" {
                    item.tvdb_id.map(i64::from)
                } else {
                    None
                };
                match fetch_id {
                    None => {
                        tracing::warn!(
                            media_item_id = %item.id.0,
                            stored_provider = %stored_provider,
                            "Stored provenance overrides the matched provider but the item has no id for it; reusing existing metadata"
                        );
                        operation = PrepareOperation::Reuse;
                        resolved_provider = stored_provider;
                        resolved_id = provider_id;
                        existing_for_eps = Some(item);
                    }
                    Some(fetch_id) => {
                        operation = PrepareOperation::Update;
                        resolved_provider = stored_provider;
                        resolved_id = fetch_id;
                        existing_for_eps = Some(item);
                    }
                }
            }
        }

        let needs_fetch = matches!(
            operation,
            PrepareOperation::Create | PrepareOperation::Update
        );
        let mut fetched_meta: Option<ProviderMetadata> = None;
        if needs_fetch {
            let fetch_episodes = if media_type == "tv_show" {
                match media_item_id {
                    Some(id) => !episodes_exist_for_show(self.db.conn(), id)
                        .await
                        .map_err(db_promo_from_sea)?,
                    None => true,
                }
            } else {
                false
            };
            let Some(lookup) = self.metadata.clone() else {
                if operation == PrepareOperation::Update
                    && let Some(item) = existing_for_eps.take()
                {
                    return Ok(Prepared {
                        media_type: media_type.to_owned(),
                        operation: PrepareOperation::Reuse,
                        media_item_id: Some(item.id),
                        attrs: attrs_from_reused_item(&item),
                        episodes: Vec::new(),
                    });
                }
                return Err(PromotionError::MetadataFetchFailed {
                    not_found: false,
                    message: "metadata lookup unavailable".into(),
                });
            };
            let season_order = existing_for_eps
                .as_ref()
                .and_then(|i| i.season_order.as_deref());
            let fetched = lookup
                .fetch_by_ref(
                    &resolved_provider,
                    resolved_id,
                    media_type,
                    fetch_episodes,
                    season_order,
                )
                .await;
            match fetched {
                Ok(meta) => {
                    if operation == PrepareOperation::Create {
                        resolved_provider = provider_type.to_owned();
                        resolved_id = provider_id;
                    }
                    fetched_meta = Some(meta);
                }
                Err(error) => {
                    if operation == PrepareOperation::Update {
                        tracing::warn!(
                            error = %error,
                            "Failed to fetch updated metadata, returning existing item"
                        );
                        let item = existing_for_eps.take().ok_or_else(|| {
                            PromotionError::WriteFailed("existing media item vanished".into())
                        })?;
                        return Ok(Prepared {
                            media_type: media_type.to_owned(),
                            operation: PrepareOperation::Reuse,
                            media_item_id: Some(item.id),
                            attrs: attrs_from_reused_item(&item),
                            episodes: Vec::new(),
                        });
                    }
                    let not_found = matches!(error, MetadataFetchError::NotFound);
                    return Err(PromotionError::MetadataFetchFailed {
                        not_found,
                        message: error.to_string(),
                    });
                }
            }
        }

        let attrs = match (&fetched_meta, operation) {
            (Some(meta), PrepareOperation::Create | PrepareOperation::Update) => {
                let mut attrs = self
                    .build_media_item_attrs(
                        meta,
                        &resolved_provider,
                        resolved_id,
                        media_type_short,
                        &m.title,
                        media_item_id,
                    )
                    .await?;
                // Only a show has a provider choice to keep.
                if operation == PrepareOperation::Create && media_type == "tv_show" {
                    attrs.metadata_source_pinned = self
                        .should_pin_provider(&resolved_provider, candidate.library_path_id)
                        .await;
                }
                attrs
            }
            (_, PrepareOperation::StampSource) => MediaItemAttrs {
                media_type: media_type_short.to_owned(),
                metadata_source: Some(provider_type.to_owned()),
                ..MediaItemAttrs::default()
            },
            (_, PrepareOperation::Reuse) => {
                let item = existing_for_eps.take().ok_or_else(|| {
                    PromotionError::WriteFailed("existing media item vanished".into())
                })?;
                attrs_from_reused_item(&item)
            }
            _ => {
                return Err(PromotionError::MetadataFetchFailed {
                    not_found: false,
                    message: "metadata fetch returned no metadata".into(),
                });
            }
        };
        let episodes = fetched_meta
            .map(|meta| {
                if media_type == "tv_show" && operation != PrepareOperation::Reuse {
                    meta.episodes
                } else {
                    Vec::new()
                }
            })
            .unwrap_or_default();

        Ok(Prepared {
            media_type: media_type.to_owned(),
            operation,
            media_item_id,
            attrs,
            episodes,
        })
    }

    async fn should_pin_provider(&self, provider: &str, library_path_id: DbUuid) -> bool {
        let Some(paths) = &self.paths else {
            return false;
        };
        let Ok(Some(lp)) = paths.get(&library_path_id.0.to_string()).await else {
            return false;
        };
        matches!(lp.tv_metadata_source.as_deref(), Some("tmdb" | "tvdb"))
            && lp.tv_metadata_source.as_deref() != Some(provider)
    }

    #[expect(clippy::similar_names, reason = "TMDB and TVDB ids")]
    async fn build_media_item_attrs(
        &self,
        meta: &ProviderMetadata,
        provider: &str,
        provider_id: i64,
        media_type: &str,
        fallback_title: &str,
        exclude_id: Option<DbUuid>,
    ) -> Result<MediaItemAttrs, PromotionError> {
        let title = if meta.title.trim().is_empty() {
            fallback_title.to_owned()
        } else {
            meta.title.clone()
        };
        if title.trim().is_empty() {
            return Err(PromotionError::WriteFailed("title can't be blank".into()));
        }
        let primary = i32::try_from(provider_id)
            .map_err(|_| PromotionError::WriteFailed("provider id is out of range".into()))?;
        let mut tmdb_id = if provider == "tmdb" {
            Some(primary)
        } else {
            meta.tmdb_id
        };
        let mut tvdb_id = if provider == "tvdb" {
            Some(primary)
        } else {
            meta.tvdb_id
        };

        // `ExternalIds.put_free_ids/3`: only fill a cross provider id when no
        // other row of the same type owns it.
        if provider != "tmdb"
            && let Some(id) = tmdb_id
            && self
                .provider_id_owned("tmdb", id, media_type, exclude_id)
                .await?
        {
            tracing::warn!(
                tmdb_id = id,
                "TMDB id is already owned by another media item"
            );
            tmdb_id = None;
        }
        if provider != "tvdb"
            && let Some(id) = tvdb_id
            && self
                .provider_id_owned("tvdb", id, media_type, exclude_id)
                .await?
        {
            tracing::warn!(
                tvdb_id = id,
                "TVDB id is already owned by another media item"
            );
            tvdb_id = None;
        }

        Ok(MediaItemAttrs {
            title,
            original_title: meta.original_title.clone(),
            year: media_date_year(meta.metadata_json.as_deref(), meta.year),
            tmdb_id,
            tvdb_id,
            imdb_id: meta.imdb_id.clone(),
            metadata_json: meta.metadata_json.clone(),
            metadata_source: if media_type == "tv_show" {
                Some(provider.to_owned())
            } else {
                None
            },
            metadata_source_pinned: false,
            media_type: media_type.to_owned(),
        })
    }

    async fn provider_id_owned(
        &self,
        provider: &str,
        id: i32,
        media_type: &str,
        exclude_id: Option<DbUuid>,
    ) -> Result<bool, PromotionError> {
        let mut q = media_items::Entity::find().filter(media_items::Column::Type.eq(media_type));
        q = if provider == "tvdb" {
            q.filter(media_items::Column::TvdbId.eq(id))
        } else {
            q.filter(media_items::Column::TmdbId.eq(id))
        };
        if let Some(exclude) = exclude_id {
            q = q.filter(media_items::Column::Id.ne(exclude));
        }
        Ok(q.one(self.db.conn())
            .await
            .map_err(db_promo_from_sea)?
            .is_some())
    }

    /// `ImportCandidates.queue_delete_candidate/1`: marks one candidate for
    /// permanent deletion, enqueuing `DeleteImportCandidates` in the same
    /// transaction.
    pub async fn queue_delete_candidate(
        &self,
        p: &mydia_core::auth::Principal,
        candidate_id: Uuid,
        jobs: Option<&mydia_jobs::Jobs>,
    ) -> Result<crate::imports::review::ImportCandidateView, LibraryError> {
        require_editor(p)?;
        let now = self.clock_now();
        let jobs_cloned = jobs.cloned();
        let updated = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let Some(row) = import_candidates::Entity::find_by_id(DbUuid(candidate_id))
                        .one(txn)
                        .await?
                    else {
                        return Err(promo_db(PromotionError::CandidateMissing(candidate_id)));
                    };
                    if row.queued_op.is_some() || row.dismissed_at.is_some() {
                        return Err(promo_db(PromotionError::CandidateMissing(candidate_id)));
                    }
                    let lp = row.library_path_id;
                    let mut am = row.into_active_model();
                    am.queued_op = Set(Some("delete".to_owned()));
                    am.queued_at = Set(Some(now));
                    am.queue_error = Set(None);
                    am.dismissed_at = Set(None);
                    am.updated_at = Set(now);
                    let saved = am.update(txn).await?;
                    if let Some(jobs) = &jobs_cloned {
                        jobs.insert_in(
                            txn,
                            super::review::DELETE_IMPORT_CANDIDATES.new_job(json!({
                                "library_path_id": lp.0.to_string()
                            })),
                        )
                        .await
                        .map_err(|e| DbError::Query(sea_orm::DbErr::Custom(e.to_string())))?;
                    }
                    Ok(saved)
                })
            })
            .await
            .map_err(|e| {
                let err = db_promo(e);
                match err {
                    PromotionError::CandidateMissing(_) => LibraryError::NotFound,
                    other => {
                        LibraryError::Db(DbError::Query(sea_orm::DbErr::Custom(other.to_string())))
                    }
                }
            })?;
        self.events.publish(ImportCandidatesChanged {
            library_path_id: updated.library_path_id.0,
        });
        Ok(crate::imports::review::ImportCandidateView::from(updated))
    }
}

fn snapshot_of_row(row: &import_candidates::Model) -> CandidateSnapshot {
    snapshot(row)
}

fn attrs_from_reused_item(item: &media_items::Model) -> MediaItemAttrs {
    MediaItemAttrs {
        title: item.title.clone(),
        original_title: item.original_title.clone(),
        year: item.year,
        tmdb_id: item.tmdb_id,
        tvdb_id: item.tvdb_id,
        imdb_id: item.imdb_id.clone(),
        metadata_json: item.metadata.clone(),
        metadata_source: item.metadata_source.clone(),
        metadata_source_pinned: item.metadata_source_pinned,
        media_type: item.r#type.clone(),
    }
}

#[expect(clippy::too_many_lines, reason = "one metadata persistence match")]
async fn persist_media_item(
    txn: &DatabaseTransaction,
    prepared: &Prepared,
    now: &UtcSeconds,
) -> Result<(media_items::Model, bool, Option<ActivityRecord>), DbError> {
    match prepared.operation {
        PrepareOperation::Create => {
            let attrs = &prepared.attrs;
            let model = media_items::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                r#type: Set(attrs.media_type.clone()),
                title: Set(attrs.title.clone()),
                original_title: Set(attrs.original_title.clone()),
                year: Set(attrs.year),
                tmdb_id: Set(attrs.tmdb_id),
                imdb_id: Set(attrs.imdb_id.clone()),
                metadata: Set(attrs.metadata_json.clone()),
                monitored: Set(Some(true)),
                inserted_at: Set(*now),
                updated_at: Set(*now),
                quality_profile_id: Set(None),
                category: Set(Some(
                    crate::maintenance::reclassify::classify(
                        &attrs.media_type,
                        attrs.metadata_json.as_deref(),
                    )
                    .to_owned(),
                )),
                category_override: Set(false),
                seasons_refreshed_at: Set(None),
                tvdb_id: Set(attrs.tvdb_id),
                metadata_source: Set(attrs.metadata_source.clone()),
                last_upgrade_check_at: Set(None),
                library_path_id: Set(None),
                monitor_new_seasons: Set(Some("all".to_owned())),
                season_order: Set(None),
                content_rating_age: Set(content_rating_age(attrs.metadata_json.as_deref())),
                last_language_check_at: Set(None),
                download_audio_language: Set(None),
                metadata_source_pinned: Set(attrs.metadata_source_pinned),
                poster_override: Set(None),
                minimum_availability: Set(None),
            };
            let saved = model.insert(txn).await?;
            Ok((saved, true, None))
        }
        PrepareOperation::Update => {
            let Some(id) = prepared.media_item_id else {
                return Err(promo_db(PromotionError::WriteFailed(
                    "media item missing".into(),
                )));
            };
            let Some(item) = media_items::Entity::find_by_id(id).one(txn).await? else {
                return Err(promo_db(PromotionError::WriteFailed(format!(
                    "media item {id:?} is missing"
                ))));
            };
            let attrs = &prepared.attrs;
            let old = item.clone();
            let mut am = item.into_active_model();
            am.title = Set(attrs.title.clone());
            am.original_title = Set(attrs.original_title.clone());
            am.year = Set(attrs.year);
            am.imdb_id = Set(attrs.imdb_id.clone());
            am.metadata = Set(attrs.metadata_json.clone());
            am.content_rating_age = Set(content_rating_age(attrs.metadata_json.as_deref()));
            if let Some(id) = attrs.tmdb_id {
                am.tmdb_id = Set(Some(id));
            }
            if let Some(id) = attrs.tvdb_id {
                am.tvdb_id = Set(Some(id));
            }
            if attrs.media_type == "tv_show" {
                am.metadata_source = Set(attrs.metadata_source.clone());
            }
            am.updated_at = Set(*now);
            let saved = am.update(txn).await?;
            let enriched = updated_record(
                &old,
                &saved,
                ("system", "media_context"),
                "Metadata enriched",
            );
            Ok((saved, true, enriched))
        }
        PrepareOperation::StampSource => {
            let Some(id) = prepared.media_item_id else {
                return Err(promo_db(PromotionError::WriteFailed(
                    "media item missing".into(),
                )));
            };
            let Some(item) = media_items::Entity::find_by_id(id).one(txn).await? else {
                return Err(promo_db(PromotionError::WriteFailed(format!(
                    "media item {id:?} is missing"
                ))));
            };
            let mut am = item.into_active_model();
            am.metadata_source = Set(prepared.attrs.metadata_source.clone());
            am.updated_at = Set(*now);
            let saved = am.update(txn).await?;
            Ok((saved, true, None))
        }
        PrepareOperation::Reuse => {
            let Some(id) = prepared.media_item_id else {
                return Err(promo_db(PromotionError::WriteFailed(
                    "media item missing".into(),
                )));
            };
            let Some(item) = media_items::Entity::find_by_id(id).one(txn).await? else {
                return Err(promo_db(PromotionError::WriteFailed(format!(
                    "media item {id:?} is missing"
                ))));
            };
            Ok((item, false, None))
        }
    }
}

async fn upsert_episodes(
    txn: &DatabaseTransaction,
    show: &media_items::Model,
    episodes_data: &[ProviderEpisode],
    now: UtcSeconds,
) -> Result<(), PromotionError> {
    for ep in episodes_data {
        let season = ep.season_number;
        let number = ep.episode_number;
        let existing = find_existing_episode(txn, show.id, ep).await?;
        match existing {
            None => {
                let monitored = should_monitor_new_episode(txn, show, season)
                    .await
                    .map_err(db_promo_from_sea)?;
                let model = episodes::ActiveModel {
                    id: Set(DbUuid(Uuid::new_v4())),
                    media_item_id: Set(show.id),
                    season_number: Set(season),
                    episode_number: Set(number),
                    title: Set(ep.title.clone()),
                    air_date: Set(ep.air_date.map(DbDate)),
                    metadata: Set(ep.metadata_json.clone()),
                    monitored: Set(Some(monitored)),
                    inserted_at: Set(now),
                    updated_at: Set(now),
                    last_upgrade_check_at: Set(None),
                    absolute_number: Set(ep.absolute_number),
                    provider_episode_id: Set(ep.provider_episode_id.clone()),
                    last_language_check_at: Set(None),
                };
                if let Err(error) = model.insert(txn).await {
                    // A concurrent minter/upsert may have won the unique
                    // index; adopt its row.
                    if find_by_number_raw(txn, show.id, season, number)
                        .await
                        .map_err(db_promo_from_sea)?
                        .is_none()
                    {
                        return Err(db_promo_from_sea(error));
                    }
                }
            }
            Some(row) => {
                if let Some(am) = crate::add::episode_update(row, ep, now) {
                    am.update(txn).await.map_err(db_promo_from_sea)?;
                }
            }
        }
    }
    Ok(())
}

async fn find_by_number_raw(
    txn: &DatabaseTransaction,
    show_id: DbUuid,
    season: i32,
    number: i32,
) -> Result<Option<episodes::Model>, sea_orm::DbErr> {
    episodes::Entity::find()
        .filter(episodes::Column::MediaItemId.eq(show_id))
        .filter(episodes::Column::SeasonNumber.eq(season))
        .filter(episodes::Column::EpisodeNumber.eq(number))
        .one(txn)
        .await
}

async fn find_existing_episode(
    txn: &DatabaseTransaction,
    show_id: DbUuid,
    ep: &ProviderEpisode,
) -> Result<Option<episodes::Model>, PromotionError> {
    if let Some(provider_id) = &ep.provider_episode_id {
        if let Some(row) = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(show_id))
            .filter(episodes::Column::ProviderEpisodeId.eq(provider_id))
            .one(txn)
            .await
            .map_err(db_promo_from_sea)?
        {
            return Ok(Some(row));
        }
        let by_number = find_by_number_raw(txn, show_id, ep.season_number, ep.episode_number)
            .await
            .map_err(db_promo_from_sea)?;
        Ok(by_number.filter(|row| row.provider_episode_id.is_none()))
    } else {
        find_by_number_raw(txn, show_id, ep.season_number, ep.episode_number)
            .await
            .map_err(db_promo_from_sea)
    }
}

async fn insert_group_files(
    txn: &DatabaseTransaction,
    candidates: &[import_candidates::Model],
    media_item: &media_items::Model,
    allow_episode_creation: bool,
    now: UtcSeconds,
) -> Result<Vec<FileOutcome>, PromotionError> {
    let mut outcomes = Vec::new();
    for candidate in candidates {
        let sp = txn.begin().await.map_err(db_promo_from_sea)?;
        let result =
            promote_file_in_savepoint(&sp, candidate, media_item, allow_episode_creation, now)
                .await;
        match result {
            Ok(file_id) => {
                sp.commit().await.map_err(db_promo_from_sea)?;
                outcomes.push(FileOutcome::Imported(file_id.0));
            }
            Err(error) => {
                let _ = sp.rollback().await;
                match error {
                    PromotionError::DuplicatePath { .. } => {
                        import_candidates::Entity::delete_by_id(candidate.id)
                            .exec(txn)
                            .await
                            .map_err(db_promo_from_sea)?;
                        outcomes.push(FileOutcome::Dropped(candidate.id, error));
                    }
                    PromotionError::UnresolvedEpisode
                    | PromotionError::Implausible
                    | PromotionError::IncompatibleMediaType { .. }
                    | PromotionError::WriteFailed(_) => {
                        outcomes.push(FileOutcome::Skipped(candidate.id, error));
                    }
                    other => return Err(other),
                }
            }
        }
    }
    Ok(outcomes)
}

/// A `media_files` row for a file just found on disk, not analyzed yet
/// (`MediaFile.scan_changeset/2`).
pub(crate) fn new_file(
    media_item_id: Option<DbUuid>,
    episode_id: Option<DbUuid>,
    library_path_id: DbUuid,
    relative_path: &str,
    size: Option<i64>,
    now: UtcSeconds,
) -> media_files::ActiveModel {
    media_files::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        media_item_id: Set(media_item_id),
        episode_id: Set(episode_id),
        path: Set(None),
        size: Set(size),
        quality_profile_id: Set(None),
        resolution: Set(None),
        codec: Set(None),
        hdr_format: Set(None),
        audio_codec: Set(None),
        bitrate: Set(None),
        verified_at: Set(Some(now)),
        metadata: Set(None),
        inserted_at: Set(now),
        updated_at: Set(now),
        library_path_id: Set(Some(library_path_id)),
        relative_path: Set(Some(relative_path.to_owned())),
        cover_blob: Set(None),
        sprite_blob: Set(None),
        vtt_blob: Set(None),
        preview_blob: Set(None),
        phash: Set(None),
        generated_at: Set(None),
        trashed_at: Set(None),
        analyzed_at: Set(None),
        analysis_attempts: Set(0),
        last_analysis_error: Set(None),
        supersedes_media_file_id: Set(None),
        segment_analysis_state: Set("pending".to_owned()),
        segments_analyzed_at: Set(None),
        segment_analysis_attempts: Set(0),
        last_segment_analysis_error: Set(None),
        fingerprint_blob: Set(None),
        dolby_vision_profile: Set(None),
        dolby_vision_bl_compat_id: Set(None),
        hdr_backfilled_at: Set(None),
        extra_kind: Set(None),
        extra_source: Set(None),
        extra_checked_at: Set(None),
        trashed_reason: Set(None),
    }
}

async fn promote_file_in_savepoint(
    sp: &DatabaseTransaction,
    candidate: &import_candidates::Model,
    media_item: &media_items::Model,
    allow_episode_creation: bool,
    now: UtcSeconds,
) -> Result<DbUuid, PromotionError> {
    if media_files::Entity::find()
        .filter(media_files::Column::LibraryPathId.eq(candidate.library_path_id))
        .filter(media_files::Column::RelativePath.eq(&candidate.relative_path))
        .one(sp)
        .await
        .map_err(db_promo_from_sea)?
        .is_some()
    {
        return Err(PromotionError::DuplicatePath {
            library_path_id: candidate.library_path_id.0,
            relative_path: candidate.relative_path.clone(),
        });
    }
    let parent = resolve_parent(sp, candidate, media_item, allow_episode_creation, now).await?;
    let (media_item_id, episode_id) = match &parent {
        Parent::Movie { media_item_id } => (Some(*media_item_id), None),
        Parent::Episode { episode_id, .. } => (None, Some(*episode_id)),
    };
    let model = new_file(
        media_item_id,
        episode_id,
        candidate.library_path_id,
        &candidate.relative_path,
        candidate.size,
        now,
    );
    let file = model
        .insert(sp)
        .await
        .map_err(|e| PromotionError::WriteFailed(insert_error_text(&e)))?;
    if let Parent::Episode {
        episode_id,
        extra_episode_ids,
    } = parent
    {
        ensure_episode_link(sp, file.id, episode_id, now).await?;
        for extra in extra_episode_ids {
            ensure_episode_link(sp, file.id, extra, now).await?;
        }
    }
    import_candidates::Entity::delete_by_id(candidate.id)
        .exec(sp)
        .await
        .map_err(db_promo_from_sea)?;
    Ok(file.id)
}

pub(super) fn insert_error_text(error: &sea_orm::DbErr) -> String {
    let text = error.to_string();
    // Ecto changeset messages are field-prefixed and sentence-like; keep the
    // database text recognizable in queue_error.
    text.chars().take(180).collect()
}

async fn resolve_parent(
    txn: &DatabaseTransaction,
    candidate: &import_candidates::Model,
    media_item: &media_items::Model,
    allow_episode_creation: bool,
    now: UtcSeconds,
) -> Result<Parent, PromotionError> {
    let candidate_type = candidate.media_type.as_deref().unwrap_or("movie");
    if media_item.r#type == "movie" && candidate_type == "movie" {
        return Ok(Parent::Movie {
            media_item_id: media_item.id,
        });
    }
    if media_item.r#type == "tv_show" && candidate_type == "tv_show" {
        let info = parsed_map(candidate.parsed_info.as_deref());
        let season = info
            .get("season")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok());
        let mut numbers: Vec<i32> = info
            .get("episodes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_i64().and_then(|n| i32::try_from(n).ok()))
                    .collect()
            })
            .unwrap_or_default();
        // `Enum.uniq/1` preserves first-seen order.
        let mut seen = HashSet::new();
        numbers.retain(|n| seen.insert(*n));
        let Some(season) = season else {
            return Err(PromotionError::UnresolvedEpisode);
        };
        if numbers.is_empty() {
            return Err(PromotionError::UnresolvedEpisode);
        }
        let mut episodes = Vec::with_capacity(numbers.len());
        for number in numbers {
            episodes.push(
                find_or_mint_episode(
                    txn,
                    media_item,
                    season,
                    number,
                    candidate,
                    allow_episode_creation,
                    now,
                )
                .await?,
            );
        }
        let primary = episodes.remove(0);
        return Ok(Parent::Episode {
            episode_id: primary.id,
            extra_episode_ids: episodes.into_iter().map(|e| e.id).collect(),
        });
    }
    Err(PromotionError::IncompatibleMediaType {
        candidate: candidate_type.to_owned(),
        media: media_item.r#type.clone(),
    })
}

async fn find_or_mint_episode(
    txn: &DatabaseTransaction,
    show: &media_items::Model,
    season: i32,
    number: i32,
    candidate: &import_candidates::Model,
    allow_episode_creation: bool,
    now: UtcSeconds,
) -> Result<episodes::Model, PromotionError> {
    if let Some(existing) = find_by_number_raw(txn, show.id, season, number)
        .await
        .map_err(db_promo_from_sea)?
    {
        return Ok(existing);
    }
    if !allow_episode_creation {
        return Err(PromotionError::UnresolvedEpisode);
    }
    let (max_season, max_episode) = episode_bounds(txn, show.id)
        .await
        .map_err(db_promo_from_sea)?;
    let mintable = season >= 1
        && season <= max_season + 1
        && number >= 1
        && number <= (max_episode + 10).max(30);
    if !mintable {
        tracing::info!(
            media_item_id = %show.id.0,
            season,
            episode = number,
            "Refusing to create an implausible episode"
        );
        return Err(PromotionError::Implausible);
    }
    let monitored = should_monitor_new_episode(txn, show, season)
        .await
        .map_err(db_promo_from_sea)?;
    // `CandidatePromotion.find_or_mint_episode/5` passes
    // `Path.basename(candidate.relative_path)` to `EpisodeMinter.mint/4`,
    // which titles the minted row with `EpisodeTitle.extract(filename)`.
    let filename = std::path::Path::new(&candidate.relative_path)
        .file_name()
        .and_then(|name| name.to_str());
    let title = mydia_release_parser::episode_title::extract(filename);
    let model = episodes::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        media_item_id: Set(show.id),
        season_number: Set(season),
        episode_number: Set(number),
        title: Set(title),
        air_date: Set(None),
        metadata: Set(None),
        monitored: Set(Some(monitored)),
        inserted_at: Set(now),
        updated_at: Set(now),
        last_upgrade_check_at: Set(None),
        absolute_number: Set(None),
        provider_episode_id: Set(None),
        last_language_check_at: Set(None),
    };
    match model.insert(txn).await {
        Ok(saved) => {
            tracing::info!(
                media_item_id = %show.id.0,
                season,
                episode = number,
                "Created an episode the metadata provider is missing"
            );
            Ok(saved)
        }
        Err(error) => {
            if let Some(existing) = find_by_number_raw(txn, show.id, season, number)
                .await
                .map_err(db_promo_from_sea)?
            {
                Ok(existing)
            } else {
                Err(PromotionError::WriteFailed(insert_error_text(&error)))
            }
        }
    }
}
