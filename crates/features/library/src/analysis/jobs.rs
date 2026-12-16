//! The analysis workers: `Mydia.Jobs.FileAnalysis`, `Mydia.Jobs.HdrBackfill`
//! and `Mydia.Jobs.ExtraClassification`, with Elixir's options.

use std::sync::Arc;

use chrono::TimeDelta;
use mydia_db::dialect::comparable_timestamp;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_http::AppState;
use mydia_jobs::{
    Job, JobState, Jobs, Outcome, Unique, UniqueField, UniqueStates, Worker, WorkerDef,
};
use mydia_media::Tools;
use sea_orm::sea_query::{Expr, ExprTrait as _, Func, Query};
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, Order, QueryFilter as _, QueryOrder as _, QuerySelect as _,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::analyzer;
use super::apply::{ApplyOutcome, FileLocation};
use super::extra::{self, ClassifiedFile, Decision};
use super::{BATCH_SIZE, MAX_ATTEMPTS};
use crate::entities::{media_files, media_items};
use crate::files::FileMeta;
use crate::{Library, LibraryError};

/// `use Oban.Worker, queue: :analysis, max_attempts: 3, unique: [period:
/// 60, fields: [:worker], states: <incomplete>]`.
pub const FILE_ANALYSIS: WorkerDef = WorkerDef::new("Mydia.Jobs.FileAnalysis")
    .queue("analysis")
    .max_attempts(3)
    .unique(
        Unique::new()
            .period(60)
            .fields(&[UniqueField::Worker])
            .states(UniqueStates::Incomplete),
    );

/// `queue: :analysis, max_attempts: 3, unique: [period: 300, fields:
/// [:worker], states: <incomplete>]`.
pub const HDR_BACKFILL: WorkerDef = WorkerDef::new("Mydia.Jobs.HdrBackfill")
    .queue("analysis")
    .max_attempts(3)
    .unique(
        Unique::new()
            .period(300)
            .fields(&[UniqueField::Worker])
            .states(UniqueStates::Incomplete),
    );

/// The self-reschedule's unique options: the worker's, without
/// `executing`, so the follow-up is not matched against the running job.
const HDR_RESCHEDULE_UNIQUE: Unique = Unique::new()
    .period(300)
    .fields(&[UniqueField::Worker])
    .states(UniqueStates::List(&[
        JobState::Suspended,
        JobState::Available,
        JobState::Scheduled,
        JobState::Retryable,
    ]));

/// `queue: :default, max_attempts: 3, unique: [period: 60, fields:
/// [:worker], states: <incomplete>]`.
pub const EXTRA_CLASSIFICATION: WorkerDef = WorkerDef::new("Mydia.Jobs.ExtraClassification")
    .queue("default")
    .max_attempts(3)
    .unique(
        Unique::new()
            .period(60)
            .fields(&[UniqueField::Worker])
            .states(UniqueStates::Incomplete),
    );

/// A settled movie is re-checked after this long.
const RECHECK_AFTER_HOURS: i64 = 24;

/// What one `FileAnalysis` tick selected.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchReport {
    /// Un-analyzed rows probed (or charged for an unresolvable path).
    pub analyzed: Vec<Uuid>,
    /// Analyzed rows re-probed by the repair lane.
    pub repaired: Vec<Uuid>,
}

/// What one `HdrBackfill` pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HdrBackfillReport {
    pub stamped: Vec<Uuid>,
    pub skipped: Vec<Uuid>,
}

impl Library {
    /// Library paths on `s3://` roots, whose files cannot be read until
    /// storage backends land; the analysis lanes leave them alone.
    async fn remote_library_ids(&self) -> Result<Vec<DbUuid>, LibraryError> {
        let Some(paths) = &self.paths else {
            return Ok(vec![]);
        };
        let list = paths.list().await.map_err(LibraryError::LibraryPaths)?;
        Ok(list
            .iter()
            .filter(|lp| lp.path.starts_with("s3://"))
            .filter_map(|lp| Uuid::parse_str(&lp.id).ok().map(DbUuid))
            .collect())
    }

    /// One `FileAnalysis` tick: up to `batch_size` un-analyzed rows with
    /// attempts left (oldest first), then the repair lane over analyzed rows
    /// missing width, height or streams with whatever capacity is left.
    pub async fn run_file_analysis(
        &self,
        tools: Option<&Tools>,
        batch_size: u64,
        max_attempts: i32,
    ) -> Result<BatchReport, LibraryError> {
        let backend = self.db.backend();
        let remote = self.remote_library_ids().await?;
        let mut unanalyzed = media_files::Entity::find()
            .filter(media_files::Column::AnalyzedAt.is_null())
            .filter(media_files::Column::AnalysisAttempts.lt(max_attempts));
        if !remote.is_empty() {
            unanalyzed = unanalyzed.filter(
                media_files::Column::LibraryPathId
                    .is_null()
                    .or(media_files::Column::LibraryPathId.is_not_in(remote.clone())),
            );
        }
        let rows = unanalyzed
            .order_by(
                comparable_timestamp(
                    backend,
                    Expr::col((media_files::Entity, media_files::Column::InsertedAt)),
                ),
                Order::Asc,
            )
            .order_by_asc(media_files::Column::Id)
            .limit(batch_size)
            .all(self.db.conn())
            .await?;
        let mut report = BatchReport::default();
        for row in &rows {
            let outcome = match self.file_location(row).await? {
                FileLocation::Local(path) => {
                    let result = analyzer::analyze(tools, &path).await;
                    self.apply_analysis(row.id.0, result).await?
                }
                FileLocation::Remote => continue,
                FileLocation::Unresolved => {
                    self.apply_analysis(row.id.0, Err(analyzer::AnalysisError::PathNotResolved))
                        .await?
                }
            };
            if let ApplyOutcome::Failed(reason) = outcome {
                tracing::warn!(file_id = %row.id.0, %reason, "Failed to analyze media file");
            }
            report.analyzed.push(row.id.0);
        }

        let remaining = batch_size.saturating_sub(rows.len() as u64);
        if remaining > 0 {
            let exclude: Vec<DbUuid> = rows.iter().map(|r| r.id).collect();
            for id in self.repair_rows(remaining, max_attempts, &exclude).await? {
                let outcome = self.repair_file_metadata(tools, id).await?;
                if !matches!(outcome, super::RepairOutcome::Repaired) {
                    tracing::warn!(file_id = %id, ?outcome, "Failed to repair media file metadata");
                }
                report.repaired.push(id);
            }
        }
        Ok(report)
    }

    /// `FileAnalysis.fetch_repair_rows/3`: overscan, then the in-memory
    /// `repair_candidate?/1` check.
    async fn repair_rows(
        &self,
        limit: u64,
        max_attempts: i32,
        exclude: &[DbUuid],
    ) -> Result<Vec<Uuid>, LibraryError> {
        let backend = self.db.backend();
        let mut q = media_files::Entity::find()
            .filter(media_files::Column::AnalyzedAt.is_not_null())
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(media_files::Column::AnalysisAttempts.lt(max_attempts))
            .filter(media_files::Column::Codec.is_not_null())
            .filter(media_files::Column::Resolution.is_not_null())
            .filter(self.repair_needed());
        if !exclude.is_empty() {
            q = q.filter(media_files::Column::Id.is_not_in(exclude.to_vec()));
        }
        let rows = q
            .order_by(
                comparable_timestamp(
                    backend,
                    Expr::col((media_files::Entity, media_files::Column::UpdatedAt)),
                ),
                Order::Asc,
            )
            .order_by_asc(media_files::Column::Id)
            .limit(Ord::max(limit * 5, 20))
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .filter(|r| {
                let meta = r
                    .metadata
                    .as_deref()
                    .and_then(|t| serde_json::from_str::<Value>(t).ok())
                    .unwrap_or(Value::Null);
                meta.get("width").is_none_or(Value::is_null)
                    || meta.get("height").is_none_or(Value::is_null)
                    || !meta.get("streams").is_some_and(Value::is_array)
            })
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .map(|r| r.id.0)
            .collect())
    }

    /// `HdrBackfill.pending_ids/1`: rows with an HDR value never stamped,
    /// not trashed, by id.
    pub async fn hdr_backfill_pending(&self, limit: u64) -> Result<Vec<Uuid>, LibraryError> {
        Ok(media_files::Entity::find()
            .select_only()
            .column(media_files::Column::Id)
            .filter(media_files::Column::HdrFormat.is_not_null())
            .filter(media_files::Column::HdrBackfilledAt.is_null())
            .filter(media_files::Column::TrashedAt.is_null())
            .order_by_asc(media_files::Column::Id)
            .limit(limit)
            .into_tuple::<DbUuid>()
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|u| u.0)
            .collect())
    }

    /// One `HdrBackfill` batch: re-probe each pending row and stamp it,
    /// with the HDR columns on success. Missing files and unresolvable
    /// paths are stamped; rows on an `s3://` root are skipped.
    pub async fn run_hdr_backfill(
        &self,
        tools: Option<&Tools>,
        batch_size: u64,
    ) -> Result<HdrBackfillReport, LibraryError> {
        let mut report = HdrBackfillReport::default();
        for id in self.hdr_backfill_pending(batch_size).await? {
            let Some(row) = media_files::Entity::find_by_id(DbUuid(id))
                .one(self.db.conn())
                .await?
            else {
                report.skipped.push(id);
                continue;
            };
            // SIMPLIFIED(job:Mydia.Jobs.HdrBackfill): rows on `s3://` roots are skipped
            // (left pending) until storage backends are ported; Elixir stats and probes
            // them through `Mydia.Storage`.
            let hdr = match self.file_location(&row).await? {
                FileLocation::Remote => {
                    tracing::warn!(file_id = %id, "HDR backfill skipping file, storage unavailable");
                    report.skipped.push(id);
                    continue;
                }
                FileLocation::Unresolved => None,
                FileLocation::Local(path) => {
                    if tokio::fs::metadata(&path).await.is_err() {
                        tracing::info!(file_id = %id, "HDR backfill stamping missing file");
                        None
                    } else {
                        match analyzer::analyze(tools, &path).await {
                            Ok(result) => Some(result.hdr),
                            Err(reason) => {
                                tracing::warn!(file_id = %id, %reason, "HDR backfill ffprobe failed");
                                None
                            }
                        }
                    }
                }
            };
            let to_i32 = |v: Option<i64>| v.and_then(|n| i32::try_from(n).ok());
            let mut update = media_files::Entity::update_many().col_expr(
                media_files::Column::HdrBackfilledAt,
                Expr::value(Some(UtcSeconds::new(self.clock.now()))),
            );
            if let Some(hdr) = hdr {
                update = update
                    .col_expr(
                        media_files::Column::HdrFormat,
                        Expr::value(hdr.base.map(|b| b.as_str().to_owned())),
                    )
                    .col_expr(
                        media_files::Column::DolbyVisionProfile,
                        Expr::value(to_i32(hdr.dv_profile)),
                    )
                    .col_expr(
                        media_files::Column::DolbyVisionBlCompatId,
                        Expr::value(to_i32(hdr.bl_compat_id)),
                    );
            }
            update
                .filter(media_files::Column::Id.eq(DbUuid(id)))
                .exec(self.db.conn())
                .await?;
            report.stamped.push(id);
        }
        Ok(report)
    }

    /// One `ExtraClassification` tick: movies with an unchecked classifiable
    /// file, then the oldest-checked movies (checked over 24 h ago) with the
    /// capacity left. Returns the movies classified.
    pub async fn run_extra_classification(
        &self,
        batch_size: u64,
    ) -> Result<Vec<Uuid>, LibraryError> {
        let unchecked: Vec<DbUuid> = if batch_size == 0 {
            vec![]
        } else {
            classifiable()
                .filter(media_files::Column::ExtraCheckedAt.is_null())
                .select_only()
                .column(media_files::Column::MediaItemId)
                .distinct()
                .limit(batch_size)
                .into_tuple::<DbUuid>()
                .all(self.db.conn())
                .await?
        };
        let left = batch_size.saturating_sub(unchecked.len() as u64);
        let aged: Vec<DbUuid> = if left == 0 {
            vec![]
        } else {
            let backend = self.db.backend();
            let cutoff = UtcSeconds::new(self.clock.now() - TimeDelta::hours(RECHECK_AFTER_HOURS));
            let checked_at =
                || Expr::col((media_files::Entity, media_files::Column::ExtraCheckedAt));
            let mut q = classifiable()
                .filter(media_files::Column::ExtraCheckedAt.is_not_null())
                .filter(
                    comparable_timestamp(backend, checked_at())
                        .lt(comparable_timestamp(backend, Expr::val(cutoff))),
                );
            if !unchecked.is_empty() {
                q = q.filter(media_files::Column::MediaItemId.is_not_in(unchecked.clone()));
            }
            q.select_only()
                .column(media_files::Column::MediaItemId)
                .group_by(media_files::Column::MediaItemId)
                .order_by(
                    Expr::expr(Func::min(comparable_timestamp(backend, checked_at()))),
                    Order::Asc,
                )
                .limit(left)
                .into_tuple::<DbUuid>()
                .all(self.db.conn())
                .await?
        };
        let ids: Vec<Uuid> = unchecked.into_iter().chain(aged).map(|u| u.0).collect();
        for id in &ids {
            self.classify_item(*id).await?;
        }
        Ok(ids)
    }

    async fn classify_item(&self, item_id: Uuid) -> Result<(), LibraryError> {
        let item = media_items::Entity::find_by_id(DbUuid(item_id))
            .one(self.db.conn())
            .await?;
        let runtime = item
            .and_then(|i| i.metadata)
            .and_then(|m| serde_json::from_str::<Value>(&m).ok())
            .and_then(|m| {
                m.get("runtime")
                    .and_then(|r| r.as_i64().filter(|_| r.is_i64() || r.is_u64()))
            });
        let files = media_files::Entity::find()
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(media_files::Column::MediaItemId.eq(DbUuid(item_id)))
            .all(self.db.conn())
            .await?;
        let eligible = |f: &media_files::Model| {
            f.analyzed_at.is_some() && f.extra_source.as_deref().is_none_or(|s| s == "duration")
        };
        let (eligible_files, protected): (Vec<_>, Vec<_>) = files.into_iter().partition(eligible);
        let as_classified = |f: &media_files::Model| ClassifiedFile {
            id: f.id.0,
            duration: FileMeta::parse(f.metadata.as_deref()).duration(),
        };
        let mut reference: Vec<ClassifiedFile> = eligible_files.iter().map(as_classified).collect();
        reference.extend(
            protected
                .iter()
                .filter(|f| f.extra_kind.is_none())
                .map(as_classified),
        );
        let protected_version = protected.iter().any(|f| f.extra_kind.is_none());
        let decisions = extra::classify(runtime, &reference, !protected_version);
        let now = UtcSeconds::new(self.clock.now());
        for file in &eligible_files {
            let mut update = media_files::Entity::update_many()
                .col_expr(media_files::Column::ExtraCheckedAt, Expr::value(Some(now)))
                .col_expr(media_files::Column::UpdatedAt, Expr::value(now));
            match decisions.get(&file.id.0) {
                Some(Decision::Extra) => {
                    update = update
                        .col_expr(media_files::Column::ExtraKind, Expr::value(Some("other")))
                        .col_expr(
                            media_files::Column::ExtraSource,
                            Expr::value(Some("duration")),
                        );
                }
                Some(Decision::Version) => {
                    update = update
                        .col_expr(media_files::Column::ExtraKind, Expr::value(None::<String>))
                        .col_expr(
                            media_files::Column::ExtraSource,
                            Expr::value(None::<String>),
                        );
                }
                None => {}
            }
            update
                .filter(media_files::Column::Id.eq(file.id))
                .exec(self.db.conn())
                .await?;
        }
        Ok(())
    }
}

/// Movie files `ExtraClassification` may decide: untrashed, analyzed, and
/// not settled by the scanner or an operator.
fn classifiable() -> sea_orm::Select<media_files::Entity> {
    media_files::Entity::find()
        .filter(
            media_files::Column::MediaItemId.in_subquery(
                Query::select()
                    .column(media_items::Column::Id)
                    .from(media_items::Entity)
                    .and_where(media_items::Column::Type.eq("movie"))
                    .to_owned(),
            ),
        )
        .filter(media_files::Column::TrashedAt.is_null())
        .filter(media_files::Column::AnalyzedAt.is_not_null())
        .filter(
            media_files::Column::ExtraSource
                .is_null()
                .or(media_files::Column::ExtraSource.eq("duration")),
        )
}

/// The `FileAnalysis` worker.
pub struct FileAnalysis {
    lib: Library,
}

impl FileAnalysis {
    pub fn new(lib: Library) -> Self {
        Self { lib }
    }
}

#[mydia_jobs::async_trait]
impl Worker for FileAnalysis {
    fn def(&self) -> &WorkerDef {
        &FILE_ANALYSIS
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        let tools = Tools::from_env().ok();
        self.lib
            .run_file_analysis(tools.as_ref(), BATCH_SIZE, MAX_ATTEMPTS)
            .await
            .map(|_| ())
            .into()
    }
}

/// The `HdrBackfill` worker. Reschedules itself 5 s later while a batch
/// stamped anything.
pub struct HdrBackfill {
    lib: Library,
    jobs: Option<Arc<Jobs>>,
}

impl HdrBackfill {
    pub fn new(lib: Library, jobs: Option<Arc<Jobs>>) -> Self {
        Self { lib, jobs }
    }
}

#[mydia_jobs::async_trait]
impl Worker for HdrBackfill {
    fn def(&self) -> &WorkerDef {
        &HDR_BACKFILL
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        let tools = Tools::from_env().ok();
        let report = match self.lib.run_hdr_backfill(tools.as_ref(), BATCH_SIZE).await {
            Ok(r) => r,
            Err(e) => return Outcome::Error(e.to_string()),
        };
        if report.stamped.is_empty() && report.skipped.is_empty() {
            tracing::info!("HDR backfill complete, no rows pending");
            return Outcome::Ok;
        }
        if report.stamped.is_empty() {
            tracing::warn!("HDR backfill: storage unavailable, leaving rows pending");
            return Outcome::Ok;
        }
        if let Some(jobs) = &self.jobs
            && let Err(error) = jobs
                .insert(
                    HDR_BACKFILL
                        .new_job(json!({}))
                        .schedule_in(5)
                        .unique(HDR_RESCHEDULE_UNIQUE),
                )
                .await
        {
            tracing::warn!(%error, "HDR backfill: failed to reschedule");
        }
        Outcome::Ok
    }
}

/// `HdrBackfill.enqueue_once/0`: enqueues the backfill at boot. Never
/// fails; an error is logged and the next boot tries again.
pub async fn enqueue_hdr_backfill(state: &AppState) {
    let Some(jobs) = state.services.get::<Jobs>() else {
        return;
    };
    if let Err(error) = jobs.insert(HDR_BACKFILL.new_job(json!({}))).await {
        tracing::warn!(%error, "HDR backfill: failed to enqueue on boot");
    }
}

/// The `ExtraClassification` worker.
pub struct ExtraClassification {
    lib: Library,
}

impl ExtraClassification {
    pub fn new(lib: Library) -> Self {
        Self { lib }
    }
}

#[mydia_jobs::async_trait]
impl Worker for ExtraClassification {
    fn def(&self) -> &WorkerDef {
        &EXTRA_CLASSIFICATION
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        self.lib
            .run_extra_classification(BATCH_SIZE)
            .await
            .map(|_| ())
            .into()
    }
}
