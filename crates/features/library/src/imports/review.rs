//! Import candidate review, filtering, grouping, editing, and bulk queueing
//! (`Mydia.ImportCandidates`, `Review`, `Edits`, `AcceptQueue`, `Rematch`, `Deletion`,
//! `LocalShows`, `SelectionScope`).

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_core::auth::Principal;
use mydia_db::DbError;
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use mydia_jobs::{JobState, Jobs, JobsError, Unique, UniqueStates, WorkerDef};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, ConnectionTrait as _, DatabaseTransaction,
    EntityTrait as _, IntoActiveModel as _, PaginatorTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use super::ingest::{IngestOutcome, IngestPolicy, PromotionError, candidate_match_result};
use super::runs::{ImportCandidatesChanged, importable_type, require_editor};
use crate::entities::{episodes, import_candidates, media_file_episodes, media_files, media_items};
use crate::hooks::CandidateMatchOutcome;
use crate::scan::walk;
use crate::{Library, LibraryError};

/// Test seam between the delete claim and the ownership check (Elixir's
/// `after_claim` test option): runs inside the claim transaction.
type PreClaimHook = Arc<
    dyn for<'a> Fn(&'a DatabaseTransaction) -> futures::future::BoxFuture<'a, Result<(), DbError>>
        + Send
        + Sync,
>;

/// Confidence threshold at or above which a candidate group is `ready`.
pub const AUTO_ACCEPT_THRESHOLD: f64 = 0.85;
const ID_CHUNK: usize = 500;
const DEFAULT_LIMIT: u64 = 50;
const MAX_LIMIT: u64 = 500;

/// `use Oban.Worker, queue: :default, max_attempts: 3, unique: [period: 300,
/// keys: [:library_path_id], states: [:available, :scheduled, :retryable]]`.
pub const APPLY_IMPORT_CANDIDATES: WorkerDef = WorkerDef::new("Mydia.Jobs.ApplyImportCandidates")
    .queue("default")
    .max_attempts(3)
    .unique(
        Unique::new()
            .period(300)
            .keys(&["library_path_id"])
            .states(UniqueStates::List(&[
                JobState::Available,
                JobState::Scheduled,
                JobState::Retryable,
            ])),
    );

/// `use Oban.Worker, queue: :default, max_attempts: 3, unique: [period: 300,
/// keys: [:library_path_id], states: [:available, :scheduled, :retryable]]`.
pub const DELETE_IMPORT_CANDIDATES: WorkerDef = WorkerDef::new("Mydia.Jobs.DeleteImportCandidates")
    .queue("default")
    .max_attempts(3)
    .unique(
        Unique::new()
            .period(300)
            .keys(&["library_path_id"])
            .states(UniqueStates::List(&[
                JobState::Available,
                JobState::Scheduled,
                JobState::Retryable,
            ])),
    );

/// `use Oban.Worker, queue: :default, max_attempts: 3, unique: [period: 300,
/// keys: [:library_path_id], states: [:available, :scheduled, :retryable]]`.
pub const REMATCH_IMPORT_CANDIDATES: WorkerDef =
    WorkerDef::new("Mydia.Jobs.RematchImportCandidates")
        .queue("default")
        .max_attempts(3)
        .unique(
            Unique::new()
                .period(300)
                .keys(&["library_path_id"])
                .states(UniqueStates::List(&[
                    JobState::Available,
                    JobState::Scheduled,
                    JobState::Retryable,
                ])),
        );

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, Default)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryCandidateStatus)]
pub enum CandidateStatus {
    #[default]
    Pending,
    Queued,
    Ignored,
    All,
}

impl CandidateStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "queued" => Some(Self::Queued),
            "ignored" | "dismissed" => Some(Self::Ignored),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, Default)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryReviewBand)]
pub enum ReviewBand {
    #[default]
    All,
    Ready,
    NeedsAttention,
    NoMatch,
}

impl ReviewBand {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "all" => Some(Self::All),
            "ready" => Some(Self::Ready),
            "needs_attention" => Some(Self::NeedsAttention),
            "no_match" => Some(Self::NoMatch),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryBandCounts)]
pub struct BandCounts {
    pub ready: u64,
    pub needs_attention: u64,
    pub no_match: u64,
    pub queued: u64,
    pub ignored: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryImportCandidate)]
pub struct ImportCandidateView {
    pub id: Uuid,
    pub library_path_id: Uuid,
    pub relative_path: String,
    pub anchor_key: String,
    pub size: Option<i64>,
    pub mtime: Option<DateTime<Utc>>,
    pub parsed_info: Value,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub episodes: Vec<i32>,
    pub provider_type: Option<String>,
    pub provider_id: Option<String>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub media_type: Option<String>,
    pub confidence: Option<f64>,
    pub attempts: i32,
    pub last_error: Option<String>,
    pub next_retry_at: Option<DateTime<Utc>>,
    pub dismissed_at: Option<DateTime<Utc>>,
    pub discovered_at: DateTime<Utc>,
    pub queued_op: Option<String>,
    pub queued_at: Option<DateTime<Utc>>,
    pub queue_error: Option<String>,
    pub returned_at: Option<DateTime<Utc>>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[expect(clippy::similar_names, reason = "TMDB and TVDB ids")]
impl From<import_candidates::Model> for ImportCandidateView {
    fn from(m: import_candidates::Model) -> Self {
        let parsed_info: Value = m
            .parsed_info
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        let season_number = parsed_info
            .get("season")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok());
        let episodes: Vec<i32> = parsed_info
            .get("episodes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_i64().and_then(|n| i32::try_from(n).ok()))
                    .collect()
            })
            .unwrap_or_default();
        let episode_number = episodes.first().copied();
        let tmdb_id = (m.provider_type.as_deref() == Some("tmdb"))
            .then(|| m.provider_id.as_deref().and_then(|s| s.parse::<i32>().ok()))
            .flatten();
        let tvdb_id = (m.provider_type.as_deref() == Some("tvdb"))
            .then(|| m.provider_id.as_deref().and_then(|s| s.parse::<i32>().ok()))
            .flatten();
        Self {
            id: m.id.0,
            library_path_id: m.library_path_id.0,
            relative_path: m.relative_path,
            anchor_key: m.anchor_key,
            size: m.size,
            mtime: m.mtime.map(UtcSeconds::get),
            parsed_info,
            season_number,
            episode_number,
            episodes,
            provider_type: m.provider_type,
            provider_id: m.provider_id,
            tmdb_id,
            tvdb_id,
            title: m.title,
            year: m.year,
            media_type: m.media_type,
            confidence: m.confidence.map(|c| c.0),
            attempts: m.attempts,
            last_error: m.last_error,
            next_retry_at: m.next_retry_at.map(UtcSeconds::get),
            dismissed_at: m.dismissed_at.map(UtcSeconds::get),
            discovered_at: m.discovered_at.get(),
            queued_op: m.queued_op,
            queued_at: m.queued_at.map(UtcSeconds::get),
            queue_error: m.queue_error,
            returned_at: m.returned_at.map(UtcSeconds::get),
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryImportCandidateGroup)]
pub struct ImportCandidateGroupView {
    pub anchor_key: String,
    pub library_path_id: Uuid,
    pub display_title: String,
    pub file_count: u64,
    pub provider_type: Option<String>,
    pub provider_id: Option<String>,
    pub suggested_title: Option<String>,
    pub suggested_year: Option<i32>,
    pub media_type: Option<String>,
    pub min_confidence: Option<f64>,
    pub provider_count: u64,
    pub band: ReviewBand,
    pub dismissed: bool,
    pub queued: bool,
    pub queue_error: Option<String>,
    pub error_count: u64,
    pub distinct_error_count: u64,
    pub returned_count: u64,
}

#[derive(Debug, Clone, Default)]
pub struct CandidateFilter {
    pub library_path_id: Option<Uuid>,
    pub status: CandidateStatus,
    pub band: ReviewBand,
    pub anchor_key: Option<String>,
    pub q: Option<String>,
    pub offset: u64,
    pub limit: u64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = LibraryCandidatePage)]
pub struct CandidatePage {
    pub candidates: Vec<ImportCandidateView>,
    pub groups: Vec<ImportCandidateGroupView>,
    pub total: u64,
    pub band_counts: BandCounts,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[schema(as = LibraryCandidatePatch)]
pub struct CandidatePatch {
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub provider_type: Option<String>,
    pub provider_id: Option<String>,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub episodes: Option<Vec<i32>>,
    pub title: Option<String>,
    pub media_type: Option<String>,
    pub year: Option<i32>,
    pub confidence: Option<f64>,
    pub dismissed: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[schema(as = LibraryGroupMatchInput)]
pub struct GroupMatchInput {
    pub provider_type: String,
    pub provider_id: String,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub media_type: String,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[schema(as = LibraryCandidateBulkSelection)]
pub struct BulkSelection {
    #[serde(default)]
    pub candidate_ids: Vec<Uuid>,
    pub library_path_id: Option<Uuid>,
    #[serde(default)]
    pub anchor_keys: Vec<String>,
    #[serde(default)]
    pub all_matching: bool,
    pub status: Option<CandidateStatus>,
    pub band: Option<ReviewBand>,
    pub q: Option<String>,
    #[serde(default)]
    pub excluded_anchor_keys: Vec<String>,
    #[serde(default)]
    pub exclude_returned: bool,
    pub expected_files: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryQueueApplyResult)]
pub struct QueueApplyResult {
    pub queued: u64,
    pub skipped: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryQueueDeleteResult)]
pub struct QueueDeleteResult {
    pub files: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryQueueRematchResult)]
pub struct QueueRematchResult {
    pub queued: u64,
}

pub(crate) fn parse_parsed_info(raw: Option<&str>) -> Map<String, Value> {
    raw.and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

pub(crate) fn group_band(
    provider_id: Option<&str>,
    provider_type: Option<&str>,
    provider_count: u64,
    min_confidence: Option<f64>,
    returned_count: u64,
) -> ReviewBand {
    if provider_id.is_none() {
        return ReviewBand::NoMatch;
    }
    if provider_type == Some("local") || returned_count > 0 || provider_count != 1 {
        return ReviewBand::NeedsAttention;
    }
    match min_confidence {
        Some(c) if c >= AUTO_ACCEPT_THRESHOLD => ReviewBand::Ready,
        _ => ReviewBand::NeedsAttention,
    }
}

fn humanize_anchor(key: &str) -> String {
    key.split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => {
                    let up: String = first.to_uppercase().collect();
                    let rest: String = chars.as_str().to_lowercase();
                    format!("{up}{rest}")
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn display_title(anchor_key: &str, suggested_title: Option<&str>) -> String {
    if anchor_key == "__root__" {
        return "Loose files".to_owned();
    }
    if let Some(t) = suggested_title.filter(|s| !s.is_empty()) {
        return t.to_owned();
    }
    humanize_anchor(anchor_key)
}

#[expect(
    clippy::too_many_lines,
    reason = "mirrors Elixir's candidate grouping in one fold"
)]
pub(crate) fn build_groups(
    rows: &[import_candidates::Model],
    status: CandidateStatus,
) -> Vec<ImportCandidateGroupView> {
    struct Acc<'a> {
        library_path_id: Uuid,
        anchor_key: String,
        rows: Vec<&'a import_candidates::Model>,
    }
    let mut by_key: BTreeMap<(Uuid, String), Acc<'_>> = BTreeMap::new();
    for r in rows {
        let key = (r.library_path_id.0, r.anchor_key.clone());
        by_key
            .entry(key)
            .or_insert_with(|| Acc {
                library_path_id: r.library_path_id.0,
                anchor_key: r.anchor_key.clone(),
                rows: Vec::new(),
            })
            .rows
            .push(r);
    }

    let mut groups: Vec<ImportCandidateGroupView> = by_key
        .into_values()
        .map(|acc| {
            let mut providers: HashSet<&str> = HashSet::new();
            let mut errors: HashSet<&str> = HashSet::new();
            let mut min_conf: Option<f64> = None;
            let mut max_pid: Option<&str> = None;
            let mut max_ptype: Option<&str> = None;
            let mut max_title: Option<&str> = None;
            let mut max_year: Option<i32> = None;
            let mut max_media_type: Option<&str> = None;
            let mut max_qerr: Option<&str> = None;
            let mut error_count = 0u64;
            let mut returned_count = 0u64;

            for r in &acc.rows {
                if let Some(pid) = r.provider_id.as_deref() {
                    providers.insert(pid);
                    if max_pid.is_none_or(|cur| pid > cur) {
                        max_pid = Some(pid);
                    }
                }
                if let Some(pt) = r.provider_type.as_deref()
                    && max_ptype.is_none_or(|cur| pt > cur)
                {
                    max_ptype = Some(pt);
                }
                if let Some(t) = r.title.as_deref()
                    && max_title.is_none_or(|cur| t > cur)
                {
                    max_title = Some(t);
                }
                if let Some(y) = r.year
                    && max_year.is_none_or(|cur| y > cur)
                {
                    max_year = Some(y);
                }
                if let Some(mt) = r.media_type.as_deref()
                    && max_media_type.is_none_or(|cur| mt > cur)
                {
                    max_media_type = Some(mt);
                }
                if let Some(c) = r.confidence.map(|c| c.0) {
                    min_conf = Some(min_conf.map_or(c, |cur| cur.min(c)));
                }
                if let Some(qe) = r.queue_error.as_deref() {
                    error_count += 1;
                    errors.insert(qe);
                    if max_qerr.is_none_or(|cur| qe > cur) {
                        max_qerr = Some(qe);
                    }
                }
                if r.returned_at.is_some() {
                    returned_count += 1;
                }
            }

            let provider_count = u64::try_from(providers.len()).unwrap_or(u64::MAX);
            let min_confidence = if provider_count > 1 { None } else { min_conf };
            let band = group_band(
                max_pid,
                max_ptype,
                provider_count,
                min_confidence,
                returned_count,
            );
            ImportCandidateGroupView {
                display_title: display_title(&acc.anchor_key, max_title),
                anchor_key: acc.anchor_key,
                library_path_id: acc.library_path_id,
                file_count: u64::try_from(acc.rows.len()).unwrap_or(u64::MAX),
                provider_type: max_ptype.map(str::to_owned),
                provider_id: max_pid.map(str::to_owned),
                suggested_title: max_title.map(str::to_owned),
                suggested_year: max_year,
                media_type: max_media_type.map(str::to_owned),
                min_confidence,
                provider_count,
                band,
                dismissed: status == CandidateStatus::Ignored,
                queued: status == CandidateStatus::Queued,
                queue_error: max_qerr.map(str::to_owned),
                error_count,
                distinct_error_count: u64::try_from(errors.len()).unwrap_or(u64::MAX),
                returned_count,
            }
        })
        .collect();

    groups.sort_by(|a, b| {
        b.file_count
            .cmp(&a.file_count)
            .then_with(|| a.anchor_key.cmp(&b.anchor_key))
            .then_with(|| a.library_path_id.cmp(&b.library_path_id))
    });
    groups
}

fn filter_status_cond(status: CandidateStatus) -> Condition {
    match status {
        CandidateStatus::Pending => Condition::all()
            .add(import_candidates::Column::DismissedAt.is_null())
            .add(import_candidates::Column::QueuedOp.is_null()),
        CandidateStatus::Queued => Condition::all()
            .add(import_candidates::Column::DismissedAt.is_null())
            .add(import_candidates::Column::QueuedOp.is_not_null()),
        CandidateStatus::Ignored => {
            Condition::all().add(import_candidates::Column::DismissedAt.is_not_null())
        }
        CandidateStatus::All => Condition::all(),
    }
}

pub(crate) fn apply_q_filter(
    q: sea_orm::Select<import_candidates::Entity>,
    term: Option<&str>,
    backend: mydia_db::Backend,
) -> sea_orm::Select<import_candidates::Entity> {
    let Some(term) = term.map(str::trim).filter(|s| !s.is_empty()) else {
        return q;
    };
    let token = term.to_lowercase();
    q.filter(
        Condition::any()
            .add(crate::search::contains_expr(
                backend,
                "import_candidates.anchor_key",
                &token,
            ))
            .add(crate::search::contains_expr(
                backend,
                "import_candidates.relative_path",
                &token,
            ))
            .add(crate::search::contains_expr(
                backend,
                "import_candidates.title",
                &token,
            )),
    )
}

impl Library {
    /// Lists import candidates and group rollups with band counts.
    pub async fn list_import_candidates(
        &self,
        p: &Principal,
        filter: CandidateFilter,
    ) -> Result<CandidatePage, LibraryError> {
        require_editor(p)?;
        let mut q = import_candidates::Entity::find().filter(filter_status_cond(filter.status));
        if let Some(lp_id) = filter.library_path_id {
            q = q.filter(import_candidates::Column::LibraryPathId.eq(DbUuid(lp_id)));
        }
        if let Some(anchor) = filter.anchor_key.as_deref() {
            q = q.filter(import_candidates::Column::AnchorKey.eq(anchor));
        }
        q = apply_q_filter(q, filter.q.as_deref(), self.db.backend());
        let rows = q
            .order_by_asc(import_candidates::Column::RelativePath)
            .order_by_asc(import_candidates::Column::Id)
            .all(self.db.conn())
            .await?;

        let all_groups = build_groups(&rows, filter.status);
        let matching_anchors: HashSet<(Uuid, String)> = all_groups
            .iter()
            .filter(|g| filter.band == ReviewBand::All || g.band == filter.band)
            .map(|g| (g.library_path_id, g.anchor_key.clone()))
            .collect();

        let filtered_groups: Vec<ImportCandidateGroupView> = all_groups
            .into_iter()
            .filter(|g| matching_anchors.contains(&(g.library_path_id, g.anchor_key.clone())))
            .collect();

        let filtered_rows: Vec<import_candidates::Model> = if filter.band == ReviewBand::All {
            rows
        } else {
            rows.into_iter()
                .filter(|r| matching_anchors.contains(&(r.library_path_id.0, r.anchor_key.clone())))
                .collect()
        };

        let total = u64::try_from(filtered_rows.len()).unwrap_or(u64::MAX);
        let limit = if filter.limit == 0 {
            DEFAULT_LIMIT
        } else {
            filter.limit.min(MAX_LIMIT)
        };
        let offset = usize::try_from(filter.offset).unwrap_or(usize::MAX);
        let limit_usize = usize::try_from(limit).unwrap_or(usize::MAX);
        let page_candidates = filtered_rows
            .into_iter()
            .skip(offset)
            .take(limit_usize)
            .map(ImportCandidateView::from)
            .collect();

        let band_counts = self.band_counts(filter.library_path_id).await?;
        Ok(CandidatePage {
            candidates: page_candidates,
            groups: filtered_groups,
            total,
            band_counts,
        })
    }

    /// Computes pending band counts + queued/ignored group counts.
    pub async fn band_counts(
        &self,
        library_path_id: Option<Uuid>,
    ) -> Result<BandCounts, LibraryError> {
        let mut q = import_candidates::Entity::find();
        if let Some(lp_id) = library_path_id {
            q = q.filter(import_candidates::Column::LibraryPathId.eq(DbUuid(lp_id)));
        }
        let rows = q.all(self.db.conn()).await?;
        let mut pending = Vec::new();
        let mut queued_keys: HashSet<(Uuid, String)> = HashSet::new();
        let mut ignored_keys: HashSet<(Uuid, String)> = HashSet::new();
        for r in rows {
            if r.dismissed_at.is_some() {
                ignored_keys.insert((r.library_path_id.0, r.anchor_key));
            } else if r.queued_op.is_some() {
                queued_keys.insert((r.library_path_id.0, r.anchor_key));
            } else {
                pending.push(r);
            }
        }
        let groups = build_groups(&pending, CandidateStatus::Pending);
        let mut counts = BandCounts::default();
        for g in groups {
            match g.band {
                ReviewBand::Ready => counts.ready += 1,
                ReviewBand::NeedsAttention => counts.needs_attention += 1,
                ReviewBand::NoMatch => counts.no_match += 1,
                ReviewBand::All => {}
            }
        }
        counts.queued = u64::try_from(queued_keys.len()).unwrap_or(u64::MAX);
        counts.ignored = u64::try_from(ignored_keys.len()).unwrap_or(u64::MAX);
        counts.total = counts.ready + counts.needs_attention + counts.no_match;
        Ok(counts)
    }

    /// Total pending groups across every importable library path (`ImportCandidates.count_pending/0`).
    pub async fn count_pending_candidates(&self) -> Result<u64, LibraryError> {
        let importable_ids: Option<HashSet<Uuid>> = match &self.paths {
            Some(paths) => Some(
                paths
                    .list()
                    .await
                    .map_err(LibraryError::LibraryPaths)?
                    .into_iter()
                    .filter(|lp| importable_type(&lp.r#type))
                    .filter_map(|lp| Uuid::parse_str(&lp.id).ok())
                    .collect(),
            ),
            None => None,
        };
        let rows: Vec<(DbUuid, String)> = import_candidates::Entity::find()
            .select_only()
            .column(import_candidates::Column::LibraryPathId)
            .column(import_candidates::Column::AnchorKey)
            .filter(import_candidates::Column::DismissedAt.is_null())
            .filter(import_candidates::Column::QueuedOp.is_null())
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let groups: HashSet<(Uuid, String)> = rows
            .into_iter()
            .filter(|(lp_id, _)| {
                importable_ids
                    .as_ref()
                    .is_none_or(|allowed| allowed.contains(&lp_id.0))
            })
            .map(|(lp_id, key)| (lp_id.0, key))
            .collect();
        Ok(u64::try_from(groups.len()).unwrap_or(u64::MAX))
    }

    /// Fetches a single import candidate by id.
    pub async fn get_import_candidate(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<ImportCandidateView, LibraryError> {
        require_editor(p)?;
        let row = import_candidates::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)?;
        Ok(ImportCandidateView::from(row))
    }

    /// Updates a candidate's assignment (`tmdb_id`, `tvdb_id`, `season_number`,
    /// `episode_number`, `episodes`, `title`, `media_type`, `year`, `dismissed`).
    #[expect(
        clippy::too_many_lines,
        reason = "one transactional port of the candidate change"
    )]
    pub async fn update_import_candidate(
        &self,
        p: &Principal,
        id: Uuid,
        patch: CandidatePatch,
    ) -> Result<ImportCandidateView, LibraryError> {
        require_editor(p)?;
        if let Some(mt) = patch.media_type.as_deref()
            && !matches!(mt, "movie" | "tv_show" | "unknown")
        {
            return Err(LibraryError::Invalid(
                "media_type must be 'movie', 'tv_show', or 'unknown'".into(),
            ));
        }
        if let Some(c) = patch.confidence
            && !(0.0..=1.0).contains(&c)
        {
            return Err(LibraryError::Invalid(
                "confidence must be between 0.0 and 1.0".into(),
            ));
        }
        if let Some(pt) = patch.provider_type.as_deref()
            && !matches!(pt, "tmdb" | "tvdb" | "local")
        {
            return Err(LibraryError::Invalid(
                "provider_type must be 'tmdb', 'tvdb', or 'local'".into(),
            ));
        }
        if let Some(tmdb) = patch.tmdb_id
            && tmdb <= 0
        {
            return Err(LibraryError::Invalid("tmdb_id must be positive".into()));
        }
        if let Some(tvdb) = patch.tvdb_id
            && tvdb <= 0
        {
            return Err(LibraryError::Invalid("tvdb_id must be positive".into()));
        }

        let now = UtcSeconds::new(self.clock.now());
        let updated = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let Some(row) = import_candidates::Entity::find_by_id(DbUuid(id))
                        .one(txn)
                        .await?
                    else {
                        return Ok(None);
                    };
                    let mut parsed = parse_parsed_info(row.parsed_info.as_deref());
                    let mut parsed_changed = false;
                    if let Some(season) = patch.season_number {
                        parsed.insert("season".into(), json!(season));
                        parsed_changed = true;
                    }
                    if let Some(eps) = patch.episodes {
                        parsed.insert("episodes".into(), json!(eps));
                        parsed_changed = true;
                    } else if let Some(ep) = patch.episode_number {
                        parsed.insert("episodes".into(), json!([ep]));
                        parsed_changed = true;
                    }
                    if let Some(mt) = &patch.media_type {
                        parsed.insert("type".into(), json!(mt));
                        parsed_changed = true;
                    }

                    let mut am = row.into_active_model();
                    let mut provider_assigned = false;
                    if let Some(tmdb) = patch.tmdb_id {
                        am.provider_type = Set(Some("tmdb".to_owned()));
                        am.provider_id = Set(Some(tmdb.to_string()));
                        provider_assigned = true;
                    } else if let Some(tvdb) = patch.tvdb_id {
                        am.provider_type = Set(Some("tvdb".to_owned()));
                        am.provider_id = Set(Some(tvdb.to_string()));
                        provider_assigned = true;
                    } else {
                        if let Some(pt) = patch.provider_type {
                            am.provider_type = Set(Some(pt));
                            provider_assigned = true;
                        }
                        if let Some(pid) = patch.provider_id {
                            am.provider_id = Set(Some(pid));
                            provider_assigned = true;
                        }
                    }

                    if provider_assigned {
                        am.confidence = Set(Some(DbFloat(patch.confidence.unwrap_or(1.0))));
                        am.last_error = Set(None);
                        am.attempts = Set(0);
                        am.next_retry_at = Set(None);
                    } else if let Some(c) = patch.confidence {
                        am.confidence = Set(Some(DbFloat(c)));
                    }

                    if let Some(title) = patch.title {
                        am.title = Set(Some(title));
                    }
                    if let Some(year) = patch.year {
                        am.year = Set(Some(year));
                    }
                    if let Some(mt) = patch.media_type {
                        am.media_type = Set(Some(mt));
                    }
                    if parsed_changed {
                        let serialized = serde_json::to_string(&Value::Object(parsed))
                            .unwrap_or_else(|_| "{}".to_owned());
                        am.parsed_info = Set(Some(serialized));
                    }
                    if let Some(dismissed) = patch.dismissed {
                        if dismissed {
                            am.dismissed_at = Set(Some(now));
                        } else {
                            am.dismissed_at = Set(None);
                        }
                    }
                    am.updated_at = Set(now);
                    let saved = am.update(txn).await?;
                    Ok(Some(saved))
                })
            })
            .await?
            .ok_or(LibraryError::NotFound)?;

        self.events.publish(ImportCandidatesChanged {
            library_path_id: updated.library_path_id.0,
        });
        Ok(ImportCandidateView::from(updated))
    }

    /// `ImportCandidates.change_match/3`: updates every undismissed candidate in
    /// `(library_path_id, anchor_key)` to a human-picked match with confidence 1.0.
    pub async fn change_group_match(
        &self,
        p: &Principal,
        library_path_id: Uuid,
        anchor_key: &str,
        match_input: GroupMatchInput,
    ) -> Result<u64, LibraryError> {
        require_editor(p)?;
        if !matches!(match_input.provider_type.as_str(), "tmdb" | "tvdb") {
            return Err(LibraryError::Invalid(
                "provider_type must be 'tmdb' or 'tvdb'".into(),
            ));
        }
        if !matches!(match_input.media_type.as_str(), "movie" | "tv_show") {
            return Err(LibraryError::Invalid(
                "media_type must be 'movie' or 'tv_show'".into(),
            ));
        }
        let now = UtcSeconds::new(self.clock.now());
        let anchor_owned = anchor_key.to_owned();
        let rows = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let res = import_candidates::Entity::update_many()
                        .col_expr(
                            import_candidates::Column::ProviderId,
                            Expr::value(match_input.provider_id),
                        )
                        .col_expr(
                            import_candidates::Column::ProviderType,
                            Expr::value(match_input.provider_type),
                        )
                        .col_expr(
                            import_candidates::Column::Title,
                            Expr::value(match_input.title),
                        )
                        .col_expr(
                            import_candidates::Column::Year,
                            Expr::value(match_input.year),
                        )
                        .col_expr(
                            import_candidates::Column::MediaType,
                            Expr::value(match_input.media_type),
                        )
                        .col_expr(
                            import_candidates::Column::Confidence,
                            Expr::value(DbFloat(1.0)),
                        )
                        .col_expr(
                            import_candidates::Column::LastError,
                            Expr::value(Option::<String>::None),
                        )
                        .col_expr(import_candidates::Column::Attempts, Expr::value(0))
                        .col_expr(
                            import_candidates::Column::NextRetryAt,
                            Expr::value(Option::<UtcSeconds>::None),
                        )
                        .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                        .filter(
                            import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)),
                        )
                        .filter(import_candidates::Column::AnchorKey.eq(anchor_owned))
                        .filter(import_candidates::Column::DismissedAt.is_null())
                        .exec(txn)
                        .await?;
                    Ok(res.rows_affected)
                })
            })
            .await?;

        if rows == 0 {
            return Err(LibraryError::NotFound);
        }
        self.events
            .publish(ImportCandidatesChanged { library_path_id });
        Ok(rows)
    }

    /// Resolves candidate IDs matching a [`BulkSelection`], grouped by `library_path_id`.
    async fn resolve_selection(
        &self,
        sel: &BulkSelection,
        default_status: CandidateStatus,
    ) -> Result<Vec<import_candidates::Model>, LibraryError> {
        if !sel.candidate_ids.is_empty() {
            let mut out = Vec::new();
            for chunk in sel.candidate_ids.chunks(ID_CHUNK) {
                let ids: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
                let mut rows = import_candidates::Entity::find()
                    .filter(import_candidates::Column::Id.is_in(ids))
                    .all(self.db.conn())
                    .await?;
                out.append(&mut rows);
            }
            return Ok(out);
        }

        let Some(lp_id) = sel.library_path_id else {
            return Ok(Vec::new());
        };
        let status = sel.status.unwrap_or(default_status);
        let mut q = import_candidates::Entity::find()
            .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(lp_id)))
            .filter(filter_status_cond(status));

        if !sel.all_matching {
            if sel.anchor_keys.is_empty() {
                return Ok(Vec::new());
            }
            let mut out = Vec::new();
            for chunk in sel.anchor_keys.chunks(ID_CHUNK) {
                let mut rows = q
                    .clone()
                    .filter(import_candidates::Column::AnchorKey.is_in(chunk.to_vec()))
                    .all(self.db.conn())
                    .await?;
                out.append(&mut rows);
            }
            return Ok(out);
        }

        q = apply_q_filter(q, sel.q.as_deref(), self.db.backend());
        let rows = q.all(self.db.conn()).await?;
        let excluded: HashSet<&str> = sel
            .excluded_anchor_keys
            .iter()
            .map(String::as_str)
            .collect();
        let rows: Vec<import_candidates::Model> = rows
            .into_iter()
            .filter(|r| !excluded.contains(r.anchor_key.as_str()))
            .collect();

        let band = sel.band.unwrap_or(ReviewBand::All);
        if band == ReviewBand::All {
            return Ok(rows);
        }
        let matching_keys: HashSet<String> = build_groups(&rows, status)
            .into_iter()
            .filter(|g| g.band == band)
            .map(|g| g.anchor_key)
            .collect();
        Ok(rows
            .into_iter()
            .filter(|r| matching_keys.contains(&r.anchor_key))
            .collect())
    }

    /// Dismisses a selection (`dismissed_at = now` on pending rows). Files stay on disk.
    pub async fn dismiss_candidates(
        &self,
        p: &Principal,
        sel: BulkSelection,
    ) -> Result<u64, LibraryError> {
        require_editor(p)?;
        let rows = self
            .resolve_selection(&sel, CandidateStatus::Pending)
            .await?;
        let ids: Vec<DbUuid> = rows
            .iter()
            .filter(|r| r.dismissed_at.is_none() && r.queued_op.is_none())
            .map(|r| r.id)
            .collect();
        if ids.is_empty() {
            return Ok(0);
        }
        let lps: HashSet<Uuid> = rows.iter().map(|r| r.library_path_id.0).collect();
        let now = UtcSeconds::new(self.clock.now());
        let updated = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut count = 0u64;
                    for chunk in ids.chunks(ID_CHUNK) {
                        count += import_candidates::Entity::update_many()
                            .col_expr(import_candidates::Column::DismissedAt, Expr::value(now))
                            .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                            .filter(import_candidates::Column::Id.is_in(chunk.to_vec()))
                            .filter(import_candidates::Column::DismissedAt.is_null())
                            .filter(import_candidates::Column::QueuedOp.is_null())
                            .exec(txn)
                            .await?
                            .rows_affected;
                    }
                    Ok(count)
                })
            })
            .await?;

        if updated > 0 {
            for lp in lps {
                self.events.publish(ImportCandidatesChanged {
                    library_path_id: lp,
                });
            }
        }
        Ok(updated)
    }

    /// Restores dismissed candidates (`dismissed_at = NULL`).
    pub async fn restore_candidates(
        &self,
        p: &Principal,
        sel: BulkSelection,
    ) -> Result<u64, LibraryError> {
        require_editor(p)?;
        let rows = self
            .resolve_selection(&sel, CandidateStatus::Ignored)
            .await?;
        let ids: Vec<DbUuid> = rows
            .iter()
            .filter(|r| r.dismissed_at.is_some())
            .map(|r| r.id)
            .collect();
        if ids.is_empty() {
            return Ok(0);
        }
        let lps: HashSet<Uuid> = rows.iter().map(|r| r.library_path_id.0).collect();
        let now = UtcSeconds::new(self.clock.now());
        let updated = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut count = 0u64;
                    for chunk in ids.chunks(ID_CHUNK) {
                        count += import_candidates::Entity::update_many()
                            .col_expr(
                                import_candidates::Column::DismissedAt,
                                Expr::value(Option::<UtcSeconds>::None),
                            )
                            .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                            .filter(import_candidates::Column::Id.is_in(chunk.to_vec()))
                            .filter(import_candidates::Column::DismissedAt.is_not_null())
                            .exec(txn)
                            .await?
                            .rows_affected;
                    }
                    Ok(count)
                })
            })
            .await?;

        if updated > 0 {
            for lp in lps {
                self.events.publish(ImportCandidatesChanged {
                    library_path_id: lp,
                });
            }
        }
        Ok(updated)
    }

    /// Queues eligible candidates in `sel` for promotion (`queued_op = "accept"`)
    /// and enqueues `Mydia.Jobs.ApplyImportCandidates` per library path.
    #[expect(
        clippy::too_many_lines,
        reason = "one transactional port of the accept queue"
    )]
    pub async fn queue_apply_candidates(
        &self,
        p: &Principal,
        sel: BulkSelection,
        jobs: Option<&Jobs>,
    ) -> Result<QueueApplyResult, LibraryError> {
        require_editor(p)?;
        let rows = self
            .resolve_selection(&sel, CandidateStatus::Pending)
            .await?;
        let pending_rows: Vec<import_candidates::Model> = rows
            .into_iter()
            .filter(|r| r.dismissed_at.is_none() && r.queued_op.is_none())
            .collect();
        if pending_rows.is_empty() {
            return Ok(QueueApplyResult::default());
        }

        // Check group eligibility (unless explicit candidate_ids were passed with direct matches,
        // still require provider_id present, single distinct provider_id per group, not "local").
        let groups = build_groups(&pending_rows, CandidateStatus::Pending);
        let eligible_anchors: HashSet<(Uuid, String)> = groups
            .iter()
            .filter(|g| {
                g.provider_id.is_some()
                    && g.provider_count == 1
                    && g.provider_type.as_deref() != Some("local")
                    && (!sel.exclude_returned || g.returned_count == 0)
            })
            .map(|g| (g.library_path_id, g.anchor_key.clone()))
            .collect();

        let total_groups = u64::try_from(groups.len()).unwrap_or(u64::MAX);
        let eligible_groups = u64::try_from(eligible_anchors.len()).unwrap_or(u64::MAX);
        let eligible_ids: Vec<DbUuid> = pending_rows
            .iter()
            .filter(|r| eligible_anchors.contains(&(r.library_path_id.0, r.anchor_key.clone())))
            .map(|r| r.id)
            .collect();
        if eligible_ids.is_empty() {
            return Ok(QueueApplyResult {
                queued: 0,
                skipped: total_groups,
            });
        }

        let lps: Vec<Uuid> = eligible_anchors
            .iter()
            .map(|(lp, _)| *lp)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let now = UtcSeconds::new(self.clock.now());
        let jobs_cloned = jobs.cloned();
        let lps_for_txn = lps.clone();

        let marked = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut updated = 0u64;
                    for chunk in eligible_ids.chunks(ID_CHUNK) {
                        updated += import_candidates::Entity::update_many()
                            .col_expr(import_candidates::Column::QueuedOp, Expr::value("accept"))
                            .col_expr(import_candidates::Column::QueuedAt, Expr::value(now))
                            .col_expr(
                                import_candidates::Column::QueueError,
                                Expr::value(Option::<String>::None),
                            )
                            .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                            .filter(import_candidates::Column::Id.is_in(chunk.to_vec()))
                            .filter(import_candidates::Column::DismissedAt.is_null())
                            .filter(import_candidates::Column::QueuedOp.is_null())
                            .exec(txn)
                            .await?
                            .rows_affected;
                    }
                    if updated > 0
                        && let Some(jobs) = &jobs_cloned
                    {
                        for lp in lps_for_txn {
                            jobs.insert_in(
                                txn,
                                APPLY_IMPORT_CANDIDATES
                                    .new_job(json!({ "library_path_id": lp.to_string() })),
                            )
                            .await
                            .map_err(|e| match e {
                                JobsError::Db(db) => db,
                                other => DbError::Query(sea_orm::DbErr::Custom(other.to_string())),
                            })?;
                        }
                    }
                    Ok(updated)
                })
            })
            .await?;

        if marked > 0 {
            for lp in lps {
                self.events.publish(ImportCandidatesChanged {
                    library_path_id: lp,
                });
            }
            Ok(QueueApplyResult {
                queued: eligible_groups,
                skipped: total_groups.saturating_sub(eligible_groups),
            })
        } else {
            Ok(QueueApplyResult {
                queued: 0,
                skipped: total_groups,
            })
        }
    }

    /// Cancels `queued_op = "accept"` back to pending review (`AcceptQueue.cancel_accept/1`).
    pub async fn cancel_queued_accept(
        &self,
        p: &Principal,
        sel: BulkSelection,
    ) -> Result<u64, LibraryError> {
        require_editor(p)?;
        let rows = self
            .resolve_selection(&sel, CandidateStatus::Queued)
            .await?;
        let accept_rows: Vec<import_candidates::Model> = rows
            .into_iter()
            .filter(|r| r.queued_op.as_deref() == Some("accept"))
            .collect();
        if accept_rows.is_empty() {
            return Ok(0);
        }
        let ids: Vec<DbUuid> = accept_rows.iter().map(|r| r.id).collect();
        let lps: HashSet<Uuid> = accept_rows.iter().map(|r| r.library_path_id.0).collect();
        let now = UtcSeconds::new(self.clock.now());
        let updated = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut count = 0u64;
                    for chunk in ids.chunks(ID_CHUNK) {
                        count += import_candidates::Entity::update_many()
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
                                Expr::value(Option::<String>::None),
                            )
                            .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                            .filter(import_candidates::Column::Id.is_in(chunk.to_vec()))
                            .filter(import_candidates::Column::QueuedOp.eq("accept"))
                            .exec(txn)
                            .await?
                            .rows_affected;
                    }
                    Ok(count)
                })
            })
            .await?;

        if updated > 0 {
            for lp in lps {
                self.events.publish(ImportCandidatesChanged {
                    library_path_id: lp,
                });
            }
        }
        Ok(updated)
    }

    /// Queues candidates in `sel` for permanent deletion from disk (`queued_op = "delete"`),
    /// validating `expected_files` if given and enqueuing `Mydia.Jobs.DeleteImportCandidates`.
    pub async fn queue_delete_candidates(
        &self,
        p: &Principal,
        sel: BulkSelection,
        jobs: Option<&Jobs>,
    ) -> Result<QueueDeleteResult, LibraryError> {
        require_editor(p)?;
        let rows = self
            .resolve_selection(&sel, CandidateStatus::Pending)
            .await?;
        let ids: Vec<DbUuid> = rows
            .iter()
            .filter(|r| r.queued_op.is_none())
            .map(|r| r.id)
            .collect();
        let lps: Vec<Uuid> = rows
            .iter()
            .filter(|r| r.queued_op.is_none())
            .map(|r| r.library_path_id.0)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();

        let now = UtcSeconds::new(self.clock.now());
        let expected = sel.expected_files;
        let jobs_cloned = jobs.cloned();
        let lps_for_txn = lps.clone();

        let files = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut updated = 0u64;
                    for chunk in ids.chunks(ID_CHUNK) {
                        updated += import_candidates::Entity::update_many()
                            .col_expr(import_candidates::Column::QueuedOp, Expr::value("delete"))
                            .col_expr(import_candidates::Column::QueuedAt, Expr::value(now))
                            .col_expr(
                                import_candidates::Column::QueueError,
                                Expr::value(Option::<String>::None),
                            )
                            .col_expr(
                                import_candidates::Column::DismissedAt,
                                Expr::value(Option::<UtcSeconds>::None),
                            )
                            .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                            .filter(import_candidates::Column::Id.is_in(chunk.to_vec()))
                            .filter(import_candidates::Column::QueuedOp.is_null())
                            .exec(txn)
                            .await?
                            .rows_affected;
                    }
                    if let Some(exp) = expected
                        && updated != exp
                    {
                        return Err(DbError::Query(sea_orm::DbErr::Custom(format!(
                            "__COUNT_CHANGED__:{updated}"
                        ))));
                    }
                    if updated > 0
                        && let Some(jobs) = &jobs_cloned
                    {
                        for lp in lps_for_txn {
                            jobs.insert_in(
                                txn,
                                DELETE_IMPORT_CANDIDATES
                                    .new_job(json!({ "library_path_id": lp.to_string() })),
                            )
                            .await
                            .map_err(|e| match e {
                                JobsError::Db(db) => db,
                                other => DbError::Query(sea_orm::DbErr::Custom(other.to_string())),
                            })?;
                        }
                    }
                    Ok(updated)
                })
            })
            .await
            .map_err(|e| {
                let msg = e.to_string();
                if let Some(rest) = msg.split("__COUNT_CHANGED__:").nth(1) {
                    LibraryError::Conflict(format!("Selection file count changed ({rest})"))
                } else {
                    LibraryError::Db(e)
                }
            })?;

        if files > 0 {
            for lp in lps {
                self.events.publish(ImportCandidatesChanged {
                    library_path_id: lp,
                });
            }
        }
        Ok(QueueDeleteResult { files })
    }

    /// Queues candidates in `sel` for rematching (`queued_op = "rematch"`) and
    /// enqueues `Mydia.Jobs.RematchImportCandidates`.
    pub async fn queue_rematch_candidates(
        &self,
        p: &Principal,
        sel: BulkSelection,
        jobs: Option<&Jobs>,
    ) -> Result<QueueRematchResult, LibraryError> {
        require_editor(p)?;
        let rows = self
            .resolve_selection(&sel, CandidateStatus::Pending)
            .await?;
        let pending_rows: Vec<import_candidates::Model> = rows
            .into_iter()
            .filter(|r| r.dismissed_at.is_none() && r.queued_op.is_none())
            .collect();
        if pending_rows.is_empty() {
            return Ok(QueueRematchResult::default());
        }

        let group_count = u64::try_from(
            pending_rows
                .iter()
                .map(|r| (r.library_path_id.0, r.anchor_key.clone()))
                .collect::<HashSet<_>>()
                .len(),
        )
        .unwrap_or(u64::MAX);
        let ids: Vec<DbUuid> = pending_rows.iter().map(|r| r.id).collect();
        let lps: Vec<Uuid> = pending_rows
            .iter()
            .map(|r| r.library_path_id.0)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let now = UtcSeconds::new(self.clock.now());
        let jobs_cloned = jobs.cloned();
        let lps_for_txn = lps.clone();

        let marked = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut updated = 0u64;
                    for chunk in ids.chunks(ID_CHUNK) {
                        updated += import_candidates::Entity::update_many()
                            .col_expr(import_candidates::Column::QueuedOp, Expr::value("rematch"))
                            .col_expr(import_candidates::Column::QueuedAt, Expr::value(now))
                            .col_expr(
                                import_candidates::Column::QueueError,
                                Expr::value(Option::<String>::None),
                            )
                            .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                            .filter(import_candidates::Column::Id.is_in(chunk.to_vec()))
                            .filter(import_candidates::Column::DismissedAt.is_null())
                            .filter(import_candidates::Column::QueuedOp.is_null())
                            .exec(txn)
                            .await?
                            .rows_affected;
                    }
                    if updated > 0
                        && let Some(jobs) = &jobs_cloned
                    {
                        for lp in lps_for_txn {
                            jobs.insert_in(
                                txn,
                                REMATCH_IMPORT_CANDIDATES
                                    .new_job(json!({ "library_path_id": lp.to_string() })),
                            )
                            .await
                            .map_err(|e| match e {
                                JobsError::Db(db) => db,
                                other => DbError::Query(sea_orm::DbErr::Custom(other.to_string())),
                            })?;
                        }
                    }
                    Ok(updated)
                })
            })
            .await?;

        if marked > 0 {
            for lp in lps {
                self.events.publish(ImportCandidatesChanged {
                    library_path_id: lp,
                });
            }
            Ok(QueueRematchResult {
                queued: group_count,
            })
        } else {
            Ok(QueueRematchResult { queued: 0 })
        }
    }

    /// `LocalShows.create_local_show/2`: creates a synthetic local TV show from an
    /// anchor folder's pending candidates without an external metadata provider.
    #[expect(
        clippy::too_many_lines,
        reason = "one transactional port of `LocalShows.create_local_show/2`"
    )]
    pub async fn create_local_show(
        &self,
        p: &Principal,
        library_path_id: Uuid,
        anchor_key: &str,
    ) -> Result<Uuid, LibraryError> {
        enum LocalShowOutcome {
            Missing,
            AlreadyCreated,
            Created(Uuid),
        }

        require_editor(p)?;
        let anchor_owned = anchor_key.to_owned();
        let now = UtcSeconds::new(self.clock.now());
        let show_title = humanize_anchor(anchor_key);
        let show_id = Uuid::new_v4();

        let outcome = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let candidates = import_candidates::Entity::find()
                        .filter(
                            import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)),
                        )
                        .filter(import_candidates::Column::AnchorKey.eq(&anchor_owned))
                        .filter(import_candidates::Column::DismissedAt.is_null())
                        .filter(import_candidates::Column::QueuedOp.is_null())
                        .order_by_asc(import_candidates::Column::RelativePath)
                        .all(txn)
                        .await?;
                    if candidates.is_empty() {
                        return Ok(LocalShowOutcome::Missing);
                    }
                    if candidates
                        .iter()
                        .all(|c| c.provider_type.as_deref() == Some("local"))
                    {
                        return Ok(LocalShowOutcome::AlreadyCreated);
                    }

                    let show = media_items::ActiveModel {
                        id: Set(DbUuid(show_id)),
                        r#type: Set("tv_show".to_owned()),
                        title: Set(show_title),
                        original_title: Set(None),
                        year: Set(None),
                        tmdb_id: Set(None),
                        imdb_id: Set(None),
                        metadata: Set(None),
                        monitored: Set(Some(false)),
                        inserted_at: Set(now),
                        updated_at: Set(now),
                        quality_profile_id: Set(None),
                        category: Set(Some("tv_show".to_owned())),
                        category_override: Set(false),
                        seasons_refreshed_at: Set(None),
                        tvdb_id: Set(None),
                        metadata_source: Set(None),
                        last_upgrade_check_at: Set(None),
                        library_path_id: Set(Some(DbUuid(library_path_id))),
                        monitor_new_seasons: Set(None),
                        season_order: Set(None),
                        content_rating_age: Set(None),
                        last_language_check_at: Set(None),
                        download_audio_language: Set(None),
                        metadata_source_pinned: Set(false),
                        poster_override: Set(None),
                        minimum_availability: Set(None),
                    }
                    .insert(txn)
                    .await?;

                    for cand in candidates {
                        let parsed = parse_parsed_info(cand.parsed_info.as_deref());
                        let season = parsed
                            .get("season")
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok());
                        let ep_num = parsed
                            .get("episodes")
                            .and_then(Value::as_array)
                            .and_then(|a| a.first())
                            .and_then(Value::as_i64)
                            .and_then(|v| i32::try_from(v).ok());
                        let (Some(season_num), Some(episode_num)) = (season, ep_num) else {
                            continue;
                        };
                        let existing_ep = episodes::Entity::find()
                            .filter(episodes::Column::MediaItemId.eq(show.id))
                            .filter(episodes::Column::SeasonNumber.eq(season_num))
                            .filter(episodes::Column::EpisodeNumber.eq(episode_num))
                            .one(txn)
                            .await?;
                        let ep_id = if let Some(ep) = existing_ep {
                            ep.id
                        } else {
                            let base_title = std::path::Path::new(&cand.relative_path)
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .map(str::to_owned);
                            episodes::ActiveModel {
                                id: Set(DbUuid(Uuid::new_v4())),
                                media_item_id: Set(show.id),
                                season_number: Set(season_num),
                                episode_number: Set(episode_num),
                                title: Set(base_title),
                                air_date: Set(None),
                                metadata: Set(None),
                                monitored: Set(Some(false)),
                                inserted_at: Set(now),
                                updated_at: Set(now),
                                last_upgrade_check_at: Set(None),
                                absolute_number: Set(None),
                                provider_episode_id: Set(None),
                                last_language_check_at: Set(None),
                            }
                            .insert(txn)
                            .await?
                            .id
                        };

                        let dup = media_files::Entity::find()
                            .filter(media_files::Column::LibraryPathId.eq(cand.library_path_id))
                            .filter(media_files::Column::RelativePath.eq(&cand.relative_path))
                            .one(txn)
                            .await?;
                        if dup.is_some() {
                            continue;
                        }
                        let mf = media_files::ActiveModel {
                            id: Set(DbUuid(Uuid::new_v4())),
                            media_item_id: Set(None),
                            episode_id: Set(Some(ep_id)),
                            path: Set(None),
                            size: Set(cand.size),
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
                            library_path_id: Set(Some(cand.library_path_id)),
                            relative_path: Set(Some(cand.relative_path.clone())),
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
                        .insert(txn)
                        .await?;

                        media_file_episodes::ActiveModel {
                            id: Set(DbUuid(Uuid::new_v4())),
                            media_file_id: Set(mf.id),
                            episode_id: Set(ep_id),
                            inserted_at: Set(now),
                            updated_at: Set(now),
                        }
                        .insert(txn)
                        .await?;

                        import_candidates::Entity::delete_by_id(cand.id)
                            .exec(txn)
                            .await?;
                    }

                    // Mark any leftover unnumbered pending candidates as local
                    import_candidates::Entity::update_many()
                        .col_expr(
                            import_candidates::Column::ProviderType,
                            Expr::value("local"),
                        )
                        .col_expr(
                            import_candidates::Column::ProviderId,
                            Expr::value(show.id.0.to_string()),
                        )
                        .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                        .filter(
                            import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)),
                        )
                        .filter(import_candidates::Column::AnchorKey.eq(&anchor_owned))
                        .filter(import_candidates::Column::DismissedAt.is_null())
                        .filter(import_candidates::Column::QueuedOp.is_null())
                        .exec(txn)
                        .await?;

                    Ok(LocalShowOutcome::Created(show.id.0))
                })
            })
            .await?;

        match outcome {
            LocalShowOutcome::Missing => Err(LibraryError::NotFound),
            LocalShowOutcome::AlreadyCreated => {
                Err(LibraryError::Conflict("Local show already created".into()))
            }
            LocalShowOutcome::Created(id) => {
                self.events
                    .publish(ImportCandidatesChanged { library_path_id });
                Ok(id)
            }
        }
    }
}

/// One group's member candidates plus the undismissed member total.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = LibraryImportMembers)]
pub struct ImportMembers {
    pub candidates: Vec<ImportCandidateView>,
    pub total: u64,
}

/// Pending group counts for one importable library path.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = LibraryImportLibraryCount)]
pub struct LibraryImportCount {
    pub library_path_id: Uuid,
    pub path: String,
    pub library_type: String,
    pub pending: u64,
    pub ready: u64,
    pub needs_attention: u64,
    pub no_match: u64,
    pub queued: u64,
    pub ignored: u64,
}

/// The import picker's per-library counts and total pending groups.
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[schema(as = LibraryImportLibraryCounts)]
pub struct LibraryImportCounts {
    pub pending: u64,
    pub libraries: Vec<LibraryImportCount>,
}

/// Stats from `drain_accepted/1`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryDrainAcceptedStats)]
pub struct DrainAcceptedStats {
    pub promoted: u64,
    pub failed: u64,
    pub remaining: u64,
}

/// Stats from `drain_delete/1`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryDrainDeleteStats)]
pub struct DrainDeleteStats {
    pub deleted: u64,
    pub failed: u64,
    pub skipped: u64,
}

/// Stats from `drain_rematch/1`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryDrainRematchStats)]
pub struct DrainRematchStats {
    pub files: u64,
    pub failures: u64,
    pub remaining: u64,
}

const AGENT_PAGE_SIZE: usize = 25;
const DELETE_PAGE_SIZE: usize = 250;
const REMATCH_PAGE_SIZE: usize = 250;
const MEMBER_DISPLAY_LIMIT: usize = 200;

fn parse_episode_int(value: Option<&Value>) -> Option<i32> {
    match value {
        Some(Value::Number(n)) => n.as_i64().and_then(|v| i32::try_from(v).ok()),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<i32>().ok()
            }
        }
        _ => None,
    }
}

impl Library {
    /// `ImportCandidates.get_group/3`: one group's aggregate row.
    pub async fn get_import_group(
        &self,
        p: &Principal,
        library_path_id: Uuid,
        anchor_key: &str,
        status: CandidateStatus,
        band: ReviewBand,
        q: Option<&str>,
    ) -> Result<Option<ImportCandidateGroupView>, LibraryError> {
        require_editor(p)?;
        let mut query = import_candidates::Entity::find()
            .filter(filter_status_cond(status))
            .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .filter(import_candidates::Column::AnchorKey.eq(anchor_key));
        query = apply_q_filter(query, q, self.db.backend());
        let rows = query
            .order_by_asc(import_candidates::Column::RelativePath)
            .order_by_asc(import_candidates::Column::Id)
            .all(self.db.conn())
            .await?;
        Ok(build_groups(&rows, status)
            .into_iter()
            .find(|g| g.anchor_key == anchor_key && (band == ReviewBand::All || g.band == band)))
    }

    /// `ImportCandidates.members/2` (display-limited) plus `member_count/2`.
    pub async fn list_import_members(
        &self,
        p: &Principal,
        library_path_id: Uuid,
        anchor_key: &str,
    ) -> Result<ImportMembers, LibraryError> {
        require_editor(p)?;
        let rows = import_candidates::Entity::find()
            .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .filter(import_candidates::Column::AnchorKey.eq(anchor_key))
            .filter(import_candidates::Column::DismissedAt.is_null())
            .order_by_asc(import_candidates::Column::RelativePath)
            .all(self.db.conn())
            .await?;
        let total = u64::try_from(rows.len()).unwrap_or(u64::MAX);
        let candidates = rows
            .into_iter()
            .take(MEMBER_DISPLAY_LIMIT)
            .map(ImportCandidateView::from)
            .collect();
        Ok(ImportMembers { candidates, total })
    }

    /// `ImportCandidates.update_member_episode/3`: sets one candidate's
    /// season and episode numbers from loose input (strings or numbers).
    pub async fn update_candidate_episode(
        &self,
        p: &Principal,
        candidate_id: Uuid,
        season: Option<&Value>,
        episode: Option<&Value>,
    ) -> Result<ImportCandidateView, LibraryError> {
        require_editor(p)?;
        let parsed_season = parse_episode_int(season);
        let parsed_episode = parse_episode_int(episode);
        let episodes: Vec<i32> = parsed_episode.into_iter().collect();
        let now = UtcSeconds::new(self.clock.now());
        let updated = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let Some(row) = import_candidates::Entity::find_by_id(DbUuid(candidate_id))
                        .one(txn)
                        .await?
                    else {
                        return Ok(None);
                    };
                    let mut parsed = parse_parsed_info(row.parsed_info.as_deref());
                    parsed.insert("season".into(), json!(parsed_season));
                    parsed.insert("episodes".into(), json!(episodes));
                    let serialized = serde_json::to_string(&Value::Object(parsed))
                        .unwrap_or_else(|_| "{}".to_owned());
                    let mut am = row.into_active_model();
                    am.parsed_info = Set(Some(serialized));
                    am.updated_at = Set(now);
                    Ok(Some(am.update(txn).await?))
                })
            })
            .await?
            .ok_or(LibraryError::NotFound)?;
        self.events.publish(ImportCandidatesChanged {
            library_path_id: updated.library_path_id.0,
        });
        Ok(ImportCandidateView::from(updated))
    }

    /// `ImportCandidates.Deletion.count_files/1`: how many files a queued
    /// delete of `sel` would mark right now.
    pub async fn count_selected_candidate_files(
        &self,
        p: &Principal,
        sel: &BulkSelection,
    ) -> Result<u64, LibraryError> {
        require_editor(p)?;
        let rows = self
            .resolve_selection(sel, CandidateStatus::Pending)
            .await?;
        Ok(
            u64::try_from(rows.iter().filter(|r| r.queued_op.is_none()).count())
                .unwrap_or(u64::MAX),
        )
    }

    /// Pending group counts per importable library path (`refresh_counts/1`).
    pub async fn import_library_counts(
        &self,
        p: &Principal,
    ) -> Result<LibraryImportCounts, LibraryError> {
        require_editor(p)?;
        let mut libraries = Vec::new();
        let mut pending = 0u64;
        if let Some(paths) = &self.paths {
            let all = paths.list().await.map_err(LibraryError::LibraryPaths)?;
            for lp in all {
                if !importable_type(&lp.r#type) {
                    continue;
                }
                let Ok(id) = Uuid::parse_str(&lp.id) else {
                    continue;
                };
                let counts = self.band_counts(Some(id)).await?;
                pending += counts.total;
                libraries.push(LibraryImportCount {
                    library_path_id: id,
                    path: lp.path,
                    library_type: lp.r#type,
                    pending: counts.total,
                    ready: counts.ready,
                    needs_attention: counts.needs_attention,
                    no_match: counts.no_match,
                    queued: counts.queued,
                    ignored: counts.ignored,
                });
            }
        }
        Ok(LibraryImportCounts { pending, libraries })
    }

    async fn queued_anchor_members(
        &self,
        library_path_id: Uuid,
        anchor_key: &str,
        op: &str,
    ) -> Result<Vec<import_candidates::Model>, LibraryError> {
        Ok(import_candidates::Entity::find()
            .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .filter(import_candidates::Column::AnchorKey.eq(anchor_key))
            .filter(import_candidates::Column::DismissedAt.is_null())
            .filter(import_candidates::Column::QueuedOp.eq(op))
            .order_by_asc(import_candidates::Column::RelativePath)
            .all(self.db.conn())
            .await?)
    }

    async fn queued_anchor_keys(
        &self,
        library_path_id: Uuid,
        op: &str,
        limit: usize,
        after: Option<&str>,
    ) -> Result<Vec<String>, LibraryError> {
        let mut q = import_candidates::Entity::find()
            .select_only()
            .column(import_candidates::Column::AnchorKey)
            .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .filter(import_candidates::Column::DismissedAt.is_null())
            .filter(import_candidates::Column::QueuedOp.eq(op));
        if let Some(after) = after {
            q = q.filter(import_candidates::Column::AnchorKey.gt(after));
        }
        let rows: Vec<(String,)> = q
            .distinct()
            .order_by_asc(import_candidates::Column::AnchorKey)
            .limit(u64::try_from(limit).unwrap_or(u64::MAX))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(rows.into_iter().map(|(k,)| k).collect())
    }

    async fn queued_row_count(&self, library_path_id: Uuid, op: &str) -> Result<u64, LibraryError> {
        Ok(import_candidates::Entity::find()
            .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .filter(import_candidates::Column::QueuedOp.eq(op))
            .filter(import_candidates::Column::DismissedAt.is_null())
            .count(self.db.conn())
            .await?)
    }

    async fn clear_queue_marker(
        &self,
        library_path_id: Uuid,
        anchor_key: &str,
        op: &str,
        error: &str,
        queued_at_max: Option<UtcSeconds>,
    ) -> Result<u64, LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        let error = error.to_owned();
        let anchor_owned = anchor_key.to_owned();
        let op_owned = op.to_owned();
        let updated = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut q = import_candidates::Entity::update_many()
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
                            Expr::value(Some(error)),
                        )
                        .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                        .filter(
                            import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)),
                        )
                        .filter(import_candidates::Column::DismissedAt.is_null())
                        .filter(import_candidates::Column::QueuedOp.eq(op_owned))
                        .filter(import_candidates::Column::AnchorKey.eq(anchor_owned));
                    if let Some(max) = queued_at_max {
                        q = q.filter(import_candidates::Column::QueuedAt.lte(max));
                    }
                    Ok(q.exec(txn).await?.rows_affected)
                })
            })
            .await?;
        Ok(updated)
    }

    async fn record_queue_failure_reason(
        &self,
        library_path_id: Uuid,
        anchor_key: &str,
        reason: &PromotionError,
    ) -> Result<Option<UtcSeconds>, LibraryError> {
        let rows: Vec<Option<UtcSeconds>> = import_candidates::Entity::find()
            .select_only()
            .column(import_candidates::Column::QueuedAt)
            .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .filter(import_candidates::Column::AnchorKey.eq(anchor_key))
            .filter(import_candidates::Column::DismissedAt.is_null())
            .filter(import_candidates::Column::QueuedOp.eq("accept"))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let max = rows.into_iter().flatten().max();
        let _ = reason;
        Ok(max)
    }

    async fn record_file_queue_errors(
        &self,
        entries: &[(Uuid, PromotionError)],
        members: &[import_candidates::Model],
    ) -> Result<(), LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        for (id, reason) in entries {
            let Some(candidate) = members.iter().find(|c| c.id.0 == *id) else {
                continue;
            };
            let message = reason.queue_file_message(candidate);
            import_candidates::Entity::update_many()
                .col_expr(
                    import_candidates::Column::QueueError,
                    Expr::value(Some(message)),
                )
                .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                .filter(import_candidates::Column::Id.eq(DbUuid(*id)))
                .filter(import_candidates::Column::QueuedOp.is_null())
                .exec(self.db.conn())
                .await?;
        }
        Ok(())
    }

    /// `ImportCandidates.AcceptQueue.drain_accepted/2`.
    #[expect(clippy::too_many_lines, reason = "one drain loop port")]
    pub async fn drain_accepted_candidates(
        &self,
        library_path_id: Uuid,
        allow_episode_creation: bool,
        final_attempt: bool,
    ) -> Result<DrainAcceptedStats, LibraryError> {
        let mut promoted = 0u64;
        let mut failed = 0u64;
        let mut reasons: BTreeMap<String, (PromotionError, Option<UtcSeconds>)> = BTreeMap::new();
        let mut remaining_before = self.queued_row_count(library_path_id, "accept").await?;

        loop {
            let mut after: Option<String> = None;
            loop {
                let keys = self
                    .queued_anchor_keys(
                        library_path_id,
                        "accept",
                        AGENT_PAGE_SIZE,
                        after.as_deref(),
                    )
                    .await?;
                let Some(last) = keys.last().cloned() else {
                    break;
                };
                after = Some(last);
                for anchor_key in keys {
                    let members = self
                        .queued_anchor_members(library_path_id, &anchor_key, "accept")
                        .await?;
                    if members.is_empty() {
                        failed += 1;
                        continue;
                    }
                    let provider_ids: HashSet<&str> = members
                        .iter()
                        .filter_map(|c| c.provider_id.as_deref())
                        .collect();
                    let max_provider_type = members
                        .iter()
                        .filter_map(|c| c.provider_type.as_deref())
                        .max();
                    let outcome = if provider_ids.is_empty() {
                        Err(PromotionError::NoMatch)
                    } else if provider_ids.len() != 1 {
                        Err(PromotionError::ConflictingProviders)
                    } else if max_provider_type == Some("local") {
                        Err(PromotionError::LocalShow)
                    } else {
                        let match_result = candidate_match_result(&members[0]);
                        let result = self
                            .promote_group(&members, Some(match_result), allow_episode_creation)
                            .await;
                        match result {
                            Ok(_) => Ok(()),
                            Err(error) => Err(error),
                        }
                    };
                    match outcome {
                        Ok(()) => {
                            promoted += 1;
                        }
                        Err(reason) => {
                            failed += 1;
                            if reason.is_terminal_accept_error() {
                                self.clear_queue_marker(
                                    library_path_id,
                                    &anchor_key,
                                    "accept",
                                    &reason.queue_message(),
                                    None,
                                )
                                .await?;
                                if let PromotionError::NoFileImported(entries) = &reason {
                                    self.record_file_queue_errors(entries, &members).await?;
                                }
                            } else {
                                tracing::warn!(
                                    library_path_id = %library_path_id,
                                    anchor_key = %anchor_key,
                                    reason = %reason,
                                    "A queued import group did not promote, leaving it queued for retry"
                                );
                                let attempted_at = self
                                    .record_queue_failure_reason(
                                        library_path_id,
                                        &anchor_key,
                                        &reason,
                                    )
                                    .await?;
                                reasons.insert(anchor_key, (reason, attempted_at));
                            }
                        }
                    }
                }
                self.events
                    .publish(ImportCandidatesChanged { library_path_id });
            }
            let remaining = self.queued_row_count(library_path_id, "accept").await?;
            if remaining == 0 {
                self.events
                    .publish(ImportCandidatesChanged { library_path_id });
                return Ok(DrainAcceptedStats {
                    promoted,
                    failed,
                    remaining: 0,
                });
            }
            if remaining < remaining_before {
                remaining_before = remaining;
                continue;
            }
            if final_attempt {
                tracing::warn!(
                    library_path_id = %library_path_id,
                    anchor_count = reasons.len(),
                    "Import retries exhausted, returning queued groups to review"
                );
                for (anchor_key, (reason, attempted_at)) in &reasons {
                    let message = reason.retry_exhausted_message();
                    self.clear_queue_marker(
                        library_path_id,
                        anchor_key,
                        "accept",
                        &message,
                        *attempted_at,
                    )
                    .await?;
                }
                let remaining = self.queued_row_count(library_path_id, "accept").await?;
                self.events
                    .publish(ImportCandidatesChanged { library_path_id });
                return Ok(DrainAcceptedStats {
                    promoted,
                    failed,
                    remaining,
                });
            }
            self.events
                .publish(ImportCandidatesChanged { library_path_id });
            return Ok(DrainAcceptedStats {
                promoted,
                failed,
                remaining,
            });
        }
    }

    fn delete_error_message(reason: DeleteFailure) -> String {
        match reason {
            DeleteFailure::PathNotResolved => {
                "Could not delete from disk: the library path could not be resolved.".to_owned()
            }
            DeleteFailure::Storage(message) => format!("Could not delete: {message}."),
            DeleteFailure::Io(error) => {
                let detail = match error.kind() {
                    std::io::ErrorKind::NotFound => "no such file or directory".to_owned(),
                    std::io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
                    _ => error.to_string(),
                };
                format!("Could not delete from disk: {detail}.")
            }
        }
    }

    async fn restore_failed_delete_candidate(
        &self,
        candidate: &import_candidates::Model,
        message: &str,
    ) -> Result<(), LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        let existing = import_candidates::Entity::find()
            .filter(import_candidates::Column::LibraryPathId.eq(candidate.library_path_id))
            .filter(import_candidates::Column::RelativePath.eq(&candidate.relative_path))
            .one(self.db.conn())
            .await?;
        if let Some(row) = existing {
            let mut am = row.into_active_model();
            am.queued_op = Set(None);
            am.queued_at = Set(None);
            am.queue_error = Set(Some(message.to_owned()));
            am.updated_at = Set(now);
            if let Err(error) = am.update(self.db.conn()).await {
                tracing::error!(candidate_id = %candidate.id.0, %error, "Could not restore an import candidate whose file failed to delete");
            }
            return Ok(());
        }
        let mut row = candidate.clone();
        row.queued_op = None;
        row.queued_at = None;
        row.queue_error = Some(message.to_owned());
        row.updated_at = now;
        let am: import_candidates::ActiveModel = row.into();
        if let Err(error) = am.insert(self.db.conn()).await {
            tracing::error!(candidate_id = %candidate.id.0, %error, "Could not restore an import candidate whose file failed to delete");
        }
        Ok(())
    }

    async fn library_owns_path_on(
        conn: &impl sea_orm::ConnectionTrait,
        path: &str,
        roots: &[(Uuid, String)],
    ) -> Result<bool, DbError> {
        let path_norm = normalize_fs_path(path);
        for (lp_id, root) in roots {
            let root_norm = normalize_fs_path(root);
            let prefix = if root_norm.ends_with('/') {
                root_norm.clone()
            } else {
                format!("{root_norm}/")
            };
            let Some(rel) = path_norm.strip_prefix(&prefix) else {
                continue;
            };
            if media_files::Entity::find()
                .filter(media_files::Column::LibraryPathId.eq(DbUuid(*lp_id)))
                .filter(media_files::Column::RelativePath.eq(rel))
                .limit(1)
                .one(conn)
                .await
                .map_err(DbError::from)?
                .is_some()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `ImportCandidates.Deletion.drain_delete/2`.
    pub async fn drain_delete_candidates(
        &self,
        library_path_id: Uuid,
    ) -> Result<DrainDeleteStats, LibraryError> {
        self.drain_delete_candidates_inner(library_path_id, None)
            .await
    }

    #[expect(clippy::too_many_lines, reason = "one drain loop port")]
    async fn drain_delete_candidates_inner(
        &self,
        library_path_id: Uuid,
        pre_claim: Option<PreClaimHook>,
    ) -> Result<DrainDeleteStats, LibraryError> {
        let mut stats = DrainDeleteStats::default();
        let roots: Vec<(Uuid, String)> = match &self.paths {
            Some(paths) => paths
                .all_roots()
                .await
                .map_err(LibraryError::LibraryPaths)?,
            None => Vec::new(),
        };
        loop {
            let rows = import_candidates::Entity::find()
                .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)))
                .filter(import_candidates::Column::DismissedAt.is_null())
                .filter(import_candidates::Column::QueuedOp.eq("delete"))
                .order_by_asc(import_candidates::Column::Id)
                .limit(DELETE_PAGE_SIZE as u64)
                .all(self.db.conn())
                .await?;
            if rows.is_empty() {
                break;
            }
            for candidate in rows {
                let Some(root) = roots
                    .iter()
                    .find(|(id, _)| *id == candidate.library_path_id.0)
                    .map(|(_, r)| r.clone())
                else {
                    let message = Self::delete_error_message(DeleteFailure::PathNotResolved);
                    self.restore_failed_delete_candidate_for_failure(&candidate, &message)
                        .await?;
                    stats.failed += 1;
                    continue;
                };
                let is_s3 = root.starts_with("s3://");
                let path = if is_s3 {
                    format!(
                        "{}/{}",
                        root.trim_end_matches('/'),
                        candidate.relative_path.trim_start_matches('/')
                    )
                } else {
                    normalize_fs_path(&walk::absolute(&root, &candidate.relative_path))
                };
                // Claim the row and check whether another library owns the
                // path, both inside the same transaction (`claim_for_delete/2`):
                // a promotion that gets there first leaves either no queued row
                // or a media_files row the check below sees.
                let lp = candidate.library_path_id;
                let id = candidate.id;
                let path_for_txn = path.clone();
                let roots_for_txn = roots.clone();
                let hook_for_txn = pre_claim.clone();
                let claimed = self
                    .db
                    .write_txn(move |txn| {
                        Box::pin(async move {
                            if txn.get_database_backend() == sea_orm::DbBackend::Postgres {
                                txn.execute_unprepared(&format!(
                                    "SELECT id FROM library_paths WHERE id = '{}' FOR UPDATE",
                                    lp.0
                                ))
                                .await?;
                            }
                            let deleted = import_candidates::Entity::delete_many()
                                .filter(import_candidates::Column::Id.eq(id))
                                .filter(import_candidates::Column::QueuedOp.eq("delete"))
                                .exec(txn)
                                .await?
                                .rows_affected;
                            if deleted == 0 {
                                return Ok::<u8, DbError>(0);
                            }
                            if let Some(hook) = &hook_for_txn {
                                hook(txn).await?;
                            }
                            if Self::library_owns_path_on(txn, &path_for_txn, &roots_for_txn)
                                .await?
                            {
                                return Ok(1);
                            }
                            Ok(2)
                        })
                    })
                    .await?;
                match claimed {
                    0 | 1 => {
                        stats.skipped += 1;
                        continue;
                    }
                    _ => {}
                }
                let failure = if is_s3 {
                    match self.storage().source(&root, &candidate.relative_path).await {
                        Ok(source) => source
                            .delete()
                            .await
                            .err()
                            .map(|e| DeleteFailure::Storage(e.message)),
                        Err(e) => Some(DeleteFailure::Storage(e.message)),
                    }
                } else {
                    match tokio::fs::remove_file(&path).await {
                        Ok(()) => None,
                        // `File.rm/1` returns `:enoent` for a file already gone
                        // and Elixir counts that as a successful delete.
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                        Err(error) => Some(DeleteFailure::Io(error)),
                    }
                };
                match failure {
                    None => stats.deleted += 1,
                    Some(failure) => {
                        let message = Self::delete_error_message(failure);
                        self.restore_failed_delete_candidate_for_failure(&candidate, &message)
                            .await?;
                        stats.failed += 1;
                    }
                }
            }
            self.events
                .publish(ImportCandidatesChanged { library_path_id });
        }
        self.events
            .publish(ImportCandidatesChanged { library_path_id });
        Ok(stats)
    }

    async fn restore_failed_delete_candidate_for_failure(
        &self,
        candidate: &import_candidates::Model,
        message: &str,
    ) -> Result<(), LibraryError> {
        // If the row is still queued for delete (path unresolved branch), clear
        // the marker and record the failure on the row; otherwise re-insert.
        if let Some(row) = import_candidates::Entity::find_by_id(candidate.id)
            .one(self.db.conn())
            .await?
        {
            let now = UtcSeconds::new(self.clock.now());
            let mut am = row.into_active_model();
            am.queued_op = Set(None);
            am.queued_at = Set(None);
            am.queue_error = Set(Some(message.to_owned()));
            am.updated_at = Set(now);
            am.update(self.db.conn()).await?;
            return Ok(());
        }
        self.restore_failed_delete_candidate(candidate, message)
            .await
    }

    /// `ImportCandidates.Rematch.drain_rematch/2`.
    pub async fn drain_rematch_candidates(
        &self,
        library_path_id: Uuid,
    ) -> Result<DrainRematchStats, LibraryError> {
        let lp = self.resolve_stored_library_path(library_path_id).await?;
        let lookup = self
            .metadata
            .clone()
            .ok_or_else(|| LibraryError::Unavailable("metadata lookup unavailable".into()))?;
        let mut stats = DrainRematchStats::default();
        loop {
            let rows = import_candidates::Entity::find()
                .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)))
                .filter(import_candidates::Column::DismissedAt.is_null())
                .filter(import_candidates::Column::QueuedOp.eq("rematch"))
                .order_by_asc(import_candidates::Column::Id)
                .limit(REMATCH_PAGE_SIZE as u64)
                .all(self.db.conn())
                .await?;
            if rows.is_empty() {
                break;
            }
            let chunk: Vec<crate::scan::OutstandingCandidate> = rows
                .iter()
                .map(|c| crate::scan::OutstandingCandidate {
                    id: c.id.0,
                    relative_path: c.relative_path.clone(),
                    absolute_path: walk::absolute(&lp.path, &c.relative_path),
                    media_type: c.media_type.clone(),
                })
                .collect();
            let outcomes = lookup
                .match_candidates(&lp, &chunk)
                .await
                .map_err(LibraryError::Unavailable)?;
            for row in &rows {
                let outcome = outcomes.get(&row.id.0);
                match outcome {
                    Some(CandidateMatchOutcome::Error(_)) | None => {
                        stats.failures += 1;
                    }
                    Some(outcome) => {
                        match self
                            .ingest_candidate_outcome(row.id.0, outcome, IngestPolicy::Review)
                            .await
                        {
                            Ok(IngestOutcome::Failed { .. }) | Err(_) => {
                                stats.failures += 1;
                            }
                            Ok(_) => stats.files += 1,
                        }
                    }
                }
            }
            let ids: Vec<DbUuid> = rows.iter().map(|r| r.id).collect();
            let now = UtcSeconds::new(self.clock.now());
            import_candidates::Entity::update_many()
                .col_expr(
                    import_candidates::Column::QueuedOp,
                    Expr::value(Option::<String>::None),
                )
                .col_expr(
                    import_candidates::Column::QueuedAt,
                    Expr::value(Option::<UtcSeconds>::None),
                )
                .col_expr(import_candidates::Column::UpdatedAt, Expr::value(now))
                .filter(import_candidates::Column::Id.is_in(ids))
                .filter(import_candidates::Column::QueuedOp.eq("rematch"))
                .exec(self.db.conn())
                .await?;
            self.events
                .publish(ImportCandidatesChanged { library_path_id });
        }
        self.events
            .publish(ImportCandidatesChanged { library_path_id });
        Ok(stats)
    }
}

enum DeleteFailure {
    PathNotResolved,
    Storage(String),
    Io(std::io::Error),
}

fn normalize_fs_path(path: &str) -> String {
    // Elixir `Dirs.normalize/1` keeps an `s3://` root as a plain trimmed
    // prefix instead of resolving it like a local path.
    if path.starts_with("s3://") {
        return path.trim_end_matches('/').to_owned();
    }
    // A root saved with native Windows separators compares like a stored one.
    let stored = mydia_core::paths::to_stored(std::path::Path::new(path));
    let path = stored.as_str();
    let mut out = String::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if let Some(pos) = out.rfind('/') {
                    out.truncate(pos);
                } else {
                    out.clear();
                }
            }
            other => {
                if !out.is_empty() {
                    out.push('/');
                }
                out.push_str(other);
            }
        }
    }
    if path.starts_with('/') {
        format!("/{out}")
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "unit test: setup failures must fail the test"
    )]

    use std::collections::HashMap;
    use std::sync::Arc;

    use mydia_core::clock::FixedClock;
    use mydia_db::harness::{TestDb, backends, execute_all};
    use mydia_events::EventBus;
    use uuid::Uuid;

    use super::*;
    use crate::hooks::{LibraryPathData, LibraryPathDirectory};

    struct RootPath {
        id: Uuid,
        path: String,
    }

    impl RootPath {
        fn data(&self) -> LibraryPathData {
            LibraryPathData {
                id: self.id.to_string(),
                path: self.path.clone(),
                r#type: "movies".to_owned(),
                monitored: true,
                scan_interval: None,
                last_scan_at: None,
                auto_organize: false,
                auto_import: false,
                write_nfo: false,
                auto_rename: false,
                tv_metadata_source: None,
            }
        }
    }

    #[async_trait::async_trait]
    impl LibraryPathDirectory for RootPath {
        async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
            Ok(vec![self.data()])
        }

        async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
            Ok((self.id.to_string() == id).then(|| self.data()))
        }

        async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
            Ok(ids
                .iter()
                .filter(|id| **id == self.id)
                .map(|id| (*id, self.path.clone()))
                .collect())
        }
    }

    /// A `media_files` row created in the claim window (as a concurrent
    /// promotion would) must be seen by the in-transaction ownership check,
    /// so the bytes are not unlinked.
    #[tokio::test]
    async fn delete_claim_ownership_check_runs_inside_the_claim_transaction() {
        for backend in backends() {
            let tdb = TestDb::migrated(backend).await;
            let db = tdb.db().clone();
            let root = tempfile::tempdir().unwrap();
            let root_path = root.path().display().to_string();
            let file_path = root.path().join("gone.mkv");
            std::fs::write(&file_path, b"movie").unwrap();
            let lp_id = Uuid::new_v4();
            let item_id = Uuid::new_v4();
            let candidate_id = Uuid::new_v4();
            let now = UtcSeconds::new(
                DateTime::parse_from_rfc3339("2026-08-18T21:01:36Z")
                    .unwrap()
                    .to_utc(),
            );
            execute_all(
                &db,
                &[
                    &format!(
                        "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                         VALUES ('{lp_id}', '{}', 'movies', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')",
                        root_path.replace('\'', "''")
                    ),
                    &format!(
                        "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
                         VALUES ('{item_id}', 'movie', 'Film', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
                    ),
                    &format!(
                        "INSERT INTO import_candidates (id, library_path_id, relative_path, anchor_key, \
                         size, parsed_info, attempts, queued_op, queued_at, discovered_at, \
                         inserted_at, updated_at) \
                         VALUES ('{candidate_id}', '{lp_id}', 'gone.mkv', 'gone', 5, '{{}}', 0, \
                         'delete', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z', \
                         '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
                    ),
                ],
            )
            .await;
            let lib = Library::new(
                db.clone(),
                Arc::new(FixedClock::new(now.get())),
                EventBus::new(8),
            )
            .with_library_paths(Arc::new(RootPath {
                id: lp_id,
                path: root_path,
            }));

            // Between the old pre-transaction ownership check and the claim
            // transaction, a promotion creates the owning media_files row.
            let hook_sql = format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 size, inserted_at, updated_at) \
                 VALUES ('{}', '{item_id}', '{lp_id}', 'gone.mkv', 5, \
                 '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')",
                Uuid::new_v4()
            );
            let hook: PreClaimHook = Arc::new(move |txn: &DatabaseTransaction| {
                let sql = hook_sql.clone();
                Box::pin(async move {
                    txn.execute_unprepared(&sql).await?;
                    Ok(())
                })
            });

            let stats = lib
                .drain_delete_candidates_inner(lp_id, Some(hook))
                .await
                .unwrap();
            assert_eq!(stats.deleted, 0, "{backend:?}");
            assert_eq!(stats.skipped, 1, "{backend:?}");
            assert_eq!(stats.failed, 0, "{backend:?}");
            assert!(file_path.exists(), "{backend:?}: owned file must stay");
            let candidates = import_candidates::Entity::find()
                .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(lp_id)))
                .all(db.conn())
                .await
                .unwrap();
            assert!(candidates.is_empty(), "{backend:?}");
            let files = media_files::Entity::find()
                .filter(media_files::Column::LibraryPathId.eq(DbUuid(lp_id)))
                .all(db.conn())
                .await
                .unwrap();
            assert_eq!(files.len(), 1, "{backend:?}");
        }
    }
}
