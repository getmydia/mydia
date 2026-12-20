//! Import runs lifecycle (`Mydia.Library.ImportRun`, `Mydia.Library.ImportRuns`).

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use mydia_core::auth::{Principal, Role};
use mydia_db::DbError;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::{Audience, Event};
use mydia_jobs::{HistoryFilter, JobState, Jobs, JobsError, Unique, UniqueStates, WorkerDef};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, EntityTrait as _, IntoActiveModel as _,
    PaginatorTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::{import_candidates, import_runs, media_files};
use crate::hooks::LibraryPathData;
use crate::scan::parse::{self, type_compatible};
use crate::scan::walk::{self, WalkError};
use crate::{Library, LibraryError};

/// `use Oban.Worker, queue: :imports, max_attempts: 3, unique: [period: :infinity,
/// states: [:available, :scheduled, :executing, :retryable, :suspended],
/// keys: [:import_run_id]]`.
pub const IMPORT_RUN: WorkerDef = WorkerDef::new("Mydia.Jobs.ImportRun")
    .queue("imports")
    .max_attempts(3)
    .unique(
        Unique::new()
            .infinity()
            .keys(&["import_run_id"])
            .states(UniqueStates::Incomplete),
    );

pub const IMPORTABLE_TYPES: &[&str] = &["movies", "series", "mixed"];
pub const ACTIVE_STATUSES: &[&str] = &["running", "stopping"];
pub const TERMINAL_STATUSES: &[&str] = &["done", "failed", "stopped"];

pub const INTERRUPTED_RUN_ERROR: &str = "This import was interrupted, most likely by a restart while it was running. Everything it had already added was kept. Start it again to carry on from where it stopped.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, Default)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryImportMode)]
pub enum ImportMode {
    #[default]
    Review,
    Unattended,
}

impl ImportMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ImportMode::Review => "review",
            ImportMode::Unattended => "unattended",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "review" => Some(ImportMode::Review),
            "unattended" => Some(ImportMode::Unattended),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryImportStatus)]
pub enum ImportStatus {
    Running,
    Stopping,
    Stopped,
    Done,
    Failed,
}

impl ImportStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ImportStatus::Running => "running",
            ImportStatus::Stopping => "stopping",
            ImportStatus::Stopped => "stopped",
            ImportStatus::Done => "done",
            ImportStatus::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "running" => Some(ImportStatus::Running),
            "stopping" => Some(ImportStatus::Stopping),
            "stopped" => Some(ImportStatus::Stopped),
            "done" => Some(ImportStatus::Done),
            "failed" => Some(ImportStatus::Failed),
            _ => None,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Stopped | Self::Done | Self::Failed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryImportPhase)]
pub enum ImportPhase {
    Scanning,
    Matching,
    Finished,
}

impl ImportPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            ImportPhase::Scanning => "scanning",
            ImportPhase::Matching => "matching",
            ImportPhase::Finished => "finished",
        }
    }
}

/// Serialized `import_runs` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryImportRun)]
pub struct ImportRunView {
    pub id: Uuid,
    pub library_path_id: Uuid,
    pub user_id: Option<Uuid>,
    pub mode: String,
    pub status: String,
    pub phase: String,
    pub files_discovered: i32,
    pub files_matched: i32,
    pub files_linked: i32,
    pub current_file: Option<String>,
    pub error: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<import_runs::Model> for ImportRunView {
    fn from(m: import_runs::Model) -> Self {
        Self {
            id: m.id.0,
            library_path_id: m.library_path_id.0,
            user_id: m.user_id.map(|u| u.0),
            mode: m.mode,
            status: m.status,
            phase: m.phase,
            files_discovered: m.files_discovered,
            files_matched: m.files_matched,
            files_linked: m.files_linked,
            current_file: m.current_file,
            error: m.error,
            started_at: m.started_at.map(UtcSeconds::get),
            finished_at: m.finished_at.map(UtcSeconds::get),
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }
}

/// Published whenever an import run starts, advances, or finishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportRunUpdated {
    pub run: ImportRunView,
}

impl Event for ImportRunUpdated {
    const TOPIC: &'static str = "library.import_run_updated";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::User)
    }
}

/// Published whenever `import_candidates` for a library path change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportCandidatesChanged {
    pub library_path_id: Uuid,
}

impl Event for ImportCandidatesChanged {
    const TOPIC: &'static str = "library.import_candidates_changed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::User)
    }
}

pub fn importable_type(library_type: &str) -> bool {
    IMPORTABLE_TYPES.contains(&library_type)
}

pub(crate) fn require_editor(p: &Principal) -> Result<(), LibraryError> {
    if p.can_edit_media() {
        Ok(())
    } else {
        Err(LibraryError::Forbidden)
    }
}

impl Library {
    pub(crate) async fn resolve_stored_library_path(
        &self,
        library_path_id: Uuid,
    ) -> Result<LibraryPathData, LibraryError> {
        let Some(paths) = &self.paths else {
            return Err(LibraryError::NotFound);
        };
        paths
            .get(&library_path_id.to_string())
            .await
            .map_err(LibraryError::LibraryPaths)?
            .filter(|lp| !lp.id.starts_with("runtime::"))
            .ok_or(LibraryError::NotFound)
    }

    /// Starts an import run for `library_path_id`, optionally enqueuing `Mydia.Jobs.ImportRun`
    /// in the same write transaction so a run with no job cannot strand the path.
    pub async fn start_import_run(
        &self,
        p: &Principal,
        library_path_id: Uuid,
        mode: ImportMode,
        jobs: Option<&Jobs>,
    ) -> Result<ImportRunView, LibraryError> {
        require_editor(p)?;
        let lp = self.resolve_stored_library_path(library_path_id).await?;
        if !importable_type(&lp.r#type) {
            return Err(LibraryError::Invalid(format!(
                "Only movie, TV and mixed libraries can be imported. This path is a {} library.",
                lp.r#type
            )));
        }

        let now = UtcSeconds::new(self.clock.now());
        let run_id = Uuid::new_v4();
        let user_id = (!p.user_id.is_nil()).then_some(DbUuid(p.user_id));
        let jobs_cloned = jobs.cloned();

        let created = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let active = import_runs::Entity::find()
                        .filter(import_runs::Column::LibraryPathId.eq(DbUuid(library_path_id)))
                        .filter(import_runs::Column::Status.is_in(ACTIVE_STATUSES.iter().copied()))
                        .one(txn)
                        .await?;
                    if active.is_some() {
                        return Err(DbError::Query(sea_orm::DbErr::Custom(
                            "__ACTIVE_IMPORT_RUN__".to_owned(),
                        )));
                    }

                    let model = import_runs::ActiveModel {
                        id: Set(DbUuid(run_id)),
                        library_path_id: Set(DbUuid(library_path_id)),
                        user_id: Set(user_id),
                        mode: Set(mode.as_str().to_owned()),
                        status: Set(ImportStatus::Running.as_str().to_owned()),
                        phase: Set(ImportPhase::Scanning.as_str().to_owned()),
                        files_discovered: Set(0),
                        files_matched: Set(0),
                        files_linked: Set(0),
                        current_file: Set(None),
                        error: Set(None),
                        started_at: Set(Some(now)),
                        finished_at: Set(None),
                        inserted_at: Set(now),
                        updated_at: Set(now),
                    };
                    let inserted = model.insert(txn).await?;

                    if let Some(jobs) = &jobs_cloned {
                        jobs.insert_in(
                            txn,
                            IMPORT_RUN.new_job(json!({ "import_run_id": run_id.to_string() })),
                        )
                        .await
                        .map_err(|e| match e {
                            JobsError::Db(db) => db,
                            other => DbError::Query(sea_orm::DbErr::Custom(other.to_string())),
                        })?;
                    }
                    Ok(inserted)
                })
            })
            .await
            .map_err(|e| {
                let msg = e.to_string();
                if msg.contains("__ACTIVE_IMPORT_RUN__")
                    || msg.contains("import_runs_one_active_per_library_path")
                    || msg.contains("UNIQUE constraint failed")
                {
                    LibraryError::Conflict("Library path already has an active import run".into())
                } else {
                    LibraryError::Db(e)
                }
            })?;

        let view = ImportRunView::from(created);
        self.events.publish(ImportRunUpdated { run: view.clone() });
        Ok(view)
    }

    /// Lists import runs, newest first, optionally filtered by `library_path_id`.
    pub async fn list_import_runs(
        &self,
        p: &Principal,
        library_path_id: Option<Uuid>,
        limit: Option<u64>,
    ) -> Result<Vec<ImportRunView>, LibraryError> {
        require_editor(p)?;
        let mut q = import_runs::Entity::find().order_by_desc(import_runs::Column::InsertedAt);
        if let Some(lp_id) = library_path_id {
            q = q.filter(import_runs::Column::LibraryPathId.eq(DbUuid(lp_id)));
        }
        let rows = q
            .limit(limit.unwrap_or(50).clamp(1, 200))
            .all(self.db.conn())
            .await?;
        Ok(rows.into_iter().map(ImportRunView::from).collect())
    }

    /// Fetches one import run by id.
    pub async fn get_import_run(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<ImportRunView, LibraryError> {
        require_editor(p)?;
        let row = import_runs::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)?;
        Ok(ImportRunView::from(row))
    }

    /// Returns the active (`running` or `stopping`) run for `library_path_id`, if any.
    pub async fn active_import_run(
        &self,
        library_path_id: Uuid,
    ) -> Result<Option<ImportRunView>, LibraryError> {
        let row = import_runs::Entity::find()
            .filter(import_runs::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .filter(import_runs::Column::Status.is_in(ACTIVE_STATUSES.iter().copied()))
            .one(self.db.conn())
            .await?;
        Ok(row.map(ImportRunView::from))
    }

    /// Returns the most recent run for `library_path_id`.
    pub async fn last_import_run(
        &self,
        library_path_id: Uuid,
    ) -> Result<Option<ImportRunView>, LibraryError> {
        let row = import_runs::Entity::find()
            .filter(import_runs::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .order_by_desc(import_runs::Column::InsertedAt)
            .limit(1)
            .one(self.db.conn())
            .await?;
        Ok(row.map(ImportRunView::from))
    }

    /// Requests cooperative stop for a running import run.
    pub async fn stop_import_run(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<ImportRunView, LibraryError> {
        #[allow(
            clippy::large_enum_variant,
            reason = "returned once out of the transaction"
        )]
        enum StopOutcome {
            Missing,
            NotRunning,
            Stopped(import_runs::Model),
        }
        require_editor(p)?;
        let now = UtcSeconds::new(self.clock.now());
        let outcome = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let Some(row) = import_runs::Entity::find_by_id(DbUuid(id)).one(txn).await?
                    else {
                        return Ok(StopOutcome::Missing);
                    };
                    if row.status != ImportStatus::Running.as_str() {
                        return Ok(StopOutcome::NotRunning);
                    }
                    let mut am = row.into_active_model();
                    am.status = Set(ImportStatus::Stopping.as_str().to_owned());
                    am.updated_at = Set(now);
                    let updated = am.update(txn).await?;
                    Ok(StopOutcome::Stopped(updated))
                })
            })
            .await?;

        match outcome {
            StopOutcome::Missing => Err(LibraryError::NotFound),
            StopOutcome::NotRunning => Err(LibraryError::Invalid(
                "can only stop a running import".into(),
            )),
            StopOutcome::Stopped(updated) => {
                let view = ImportRunView::from(updated);
                self.events.publish(ImportRunUpdated { run: view.clone() });
                Ok(view)
            }
        }
    }

    /// Releases active import runs orphaned by an interrupted server boot
    /// (`Mydia.Jobs.ImportRun.reconcile_interrupted_runs/0`). Runs whose
    /// coordinator job is still queued, or is executing on another node, are
    /// left alone; releases cancel their job rows so the boot stale-job reset
    /// cannot re-run them.
    #[allow(clippy::too_many_lines, reason = "one boot reconciliation port")]
    pub async fn reconcile_interrupted_runs(&self) -> Result<usize, LibraryError> {
        let jobs = Jobs::new(self.db.clone(), self.clock.clone());
        let unfinished_states = [
            JobState::Executing,
            JobState::Available,
            JobState::Retryable,
            JobState::Scheduled,
        ];
        let mut unfinished = Vec::new();
        for state in unfinished_states {
            let rows = jobs
                .history(&HistoryFilter {
                    worker: Some(IMPORT_RUN.name.to_owned()),
                    state: Some(state),
                    limit: 100_000,
                    offset: 0,
                })
                .await
                .map_err(jobs_to_library)?;
            unfinished.extend(rows);
        }
        let local = local_node_name();
        let mut live = HashSet::new();
        let mut jobs_by_run: HashMap<String, Vec<i64>> = HashMap::new();
        for job in unfinished {
            let Some(run_id) = job.arg("import_run_id").and_then(|v| v.as_str()) else {
                continue;
            };
            let is_live = match job.state {
                JobState::Executing => job.attempted_by.first().is_some_and(|node| node != &local),
                _ => true,
            };
            if is_live {
                live.insert(run_id.to_owned());
            }
            jobs_by_run
                .entry(run_id.to_owned())
                .or_default()
                .push(job.id);
        }

        let now = UtcSeconds::new(self.clock.now());
        let active = import_runs::Entity::find()
            .filter(import_runs::Column::Status.is_in(ACTIVE_STATUSES.iter().copied()))
            .all(self.db.conn())
            .await?;
        let mut released = 0usize;
        for run in active {
            if live.contains(&run.id.0.to_string()) {
                continue;
            }
            let new_status = if run.status == ImportStatus::Stopping.as_str() {
                ImportStatus::Stopped
            } else {
                ImportStatus::Failed
            };
            let mut am = run.clone().into_active_model();
            am.status = Set(new_status.as_str().to_owned());
            am.phase = Set(ImportPhase::Finished.as_str().to_owned());
            am.current_file = Set(None);
            am.error = Set(Some(INTERRUPTED_RUN_ERROR.to_owned()));
            am.finished_at = Set(Some(now));
            am.updated_at = Set(now);
            let updated = am.update(self.db.conn()).await?;
            self.events.publish(ImportRunUpdated {
                run: ImportRunView::from(updated),
            });
            if let Some(job_ids) = jobs_by_run.get(&run.id.0.to_string()) {
                for id in job_ids {
                    let _ = jobs.cancel(*id).await;
                }
            }
            released += 1;
        }
        Ok(released)
    }

    /// `ImportCandidates.Requeue.requeue_stranded/0`: cancels drain jobs left
    /// executing by this dead node and enqueues one fresh drain per
    /// `(library path, queued_op)` with queued candidates and no pending job.
    #[allow(clippy::too_many_lines, reason = "one boot requeue port")]
    pub async fn requeue_stranded_drains(&self) -> Result<RequeueStats, LibraryError> {
        let jobs = Jobs::new(self.db.clone(), self.clock.clone());
        let workers = [
            ("accept", super::review::APPLY_IMPORT_CANDIDATES),
            ("rematch", super::review::REMATCH_IMPORT_CANDIDATES),
            ("delete", super::review::DELETE_IMPORT_CANDIDATES),
        ];
        let local = local_node_name();
        let mut retired = 0u64;

        for (_, worker) in workers {
            let executing = jobs
                .history(&HistoryFilter {
                    worker: Some(worker.name.to_owned()),
                    state: Some(JobState::Executing),
                    limit: 100_000,
                    offset: 0,
                })
                .await
                .map_err(jobs_to_library)?;
            for job in executing {
                if job.attempted_by.first().is_some_and(|node| node == &local)
                    && jobs.cancel(job.id).await.unwrap_or(false)
                {
                    retired += 1;
                }
            }
        }

        let mut pending: HashSet<(String, String)> = HashSet::new();
        for (_, worker) in workers {
            for state in [
                JobState::Available,
                JobState::Scheduled,
                JobState::Retryable,
            ] {
                let rows = jobs
                    .history(&HistoryFilter {
                        worker: Some(worker.name.to_owned()),
                        state: Some(state),
                        limit: 100_000,
                        offset: 0,
                    })
                    .await
                    .map_err(jobs_to_library)?;
                for job in rows {
                    if let Some(lp) = job.arg("library_path_id").and_then(|v| v.as_str()) {
                        pending.insert((worker.name.to_owned(), lp.to_owned()));
                    }
                }
            }
        }

        let rows: Vec<(DbUuid, Option<String>)> = import_candidates::Entity::find()
            .select_only()
            .column(import_candidates::Column::LibraryPathId)
            .column(import_candidates::Column::QueuedOp)
            .filter(import_candidates::Column::QueuedOp.is_not_null())
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let mut stranded: BTreeMap<(String, String), &'static str> = BTreeMap::new();
        for (lp, op) in rows {
            let Some(op) = op else {
                continue;
            };
            let Some((_, worker)) = workers.iter().find(|(name, _)| *name == op) else {
                tracing::warn!(queued_op = %op, "Skipping import candidates with an unknown queued_op");
                continue;
            };
            stranded.insert((lp.0.to_string(), op), worker.name);
        }

        let mut enqueued = 0u64;
        for ((lp, op), worker_name) in stranded {
            let key = (worker_name.to_owned(), lp.clone());
            if pending.contains(&key) {
                continue;
            }
            let Some((_, worker)) = workers.iter().find(|(_, w)| w.name == worker_name) else {
                continue;
            };
            match jobs
                .insert(worker.new_job(json!({ "library_path_id": lp })))
                .await
            {
                Ok(inserted) if !inserted.conflict => enqueued += 1,
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(library_path_id = %lp, queued_op = %op, %error, "Could not requeue a stranded import drain");
                }
            }
        }
        if retired > 0 || enqueued > 0 {
            tracing::warn!(
                retired,
                enqueued,
                "Requeued import queue drains left behind by an interrupted node"
            );
        }
        Ok(RequeueStats { retired, enqueued })
    }

    /// Lists every active import run across library paths.
    pub async fn list_active_import_runs(
        &self,
        p: &Principal,
    ) -> Result<Vec<ImportRunView>, LibraryError> {
        require_editor(p)?;
        let rows = import_runs::Entity::find()
            .filter(import_runs::Column::Status.is_in(ACTIVE_STATUSES.iter().copied()))
            .order_by_desc(import_runs::Column::InsertedAt)
            .all(self.db.conn())
            .await?;
        Ok(rows.into_iter().map(ImportRunView::from).collect())
    }

    /// Worker read of a run row (no principal check; the job engine runs
    /// without a request principal).
    pub async fn load_import_run(&self, id: Uuid) -> Result<Option<ImportRunView>, LibraryError> {
        let row = import_runs::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?;
        Ok(row.map(ImportRunView::from))
    }

    async fn load_import_run_model(
        &self,
        id: Uuid,
    ) -> Result<Option<import_runs::Model>, LibraryError> {
        Ok(import_runs::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?)
    }

    async fn import_run_stopping(&self, id: Uuid) -> Result<bool, LibraryError> {
        Ok(self
            .load_import_run_model(id)
            .await?
            .is_some_and(|r| r.status == ImportStatus::Stopping.as_str()))
    }

    async fn apply_run_mutation(
        &self,
        run_id: Uuid,
        mutation: RunMutation,
    ) -> Result<ImportRunView, LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        let updated = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let Some(row) = import_runs::Entity::find_by_id(DbUuid(run_id))
                        .one(txn)
                        .await?
                    else {
                        return Err(DbError::Query(sea_orm::DbErr::Custom(
                            "__RUN_NOT_FOUND__".to_owned(),
                        )));
                    };
                    let mut am = row.clone().into_active_model();
                    if let Some(status) = mutation.status {
                        am.status = Set(status.to_owned());
                    }
                    if let Some(phase) = mutation.phase {
                        am.phase = Set(phase.to_owned());
                    }
                    if mutation.discovered != 0 {
                        let n = row.files_discovered.saturating_add(mutation.discovered);
                        am.files_discovered = Set(n);
                    }
                    if mutation.matched != 0 {
                        let n = row.files_matched.saturating_add(mutation.matched);
                        am.files_matched = Set(n);
                    }
                    if mutation.linked != 0 {
                        let n = row.files_linked.saturating_add(mutation.linked);
                        am.files_linked = Set(n);
                    }
                    if mutation.clear_current {
                        am.current_file = Set(None);
                    }
                    if mutation.clear_error {
                        am.error = Set(mutation.error);
                    }
                    if mutation.finish {
                        am.finished_at = Set(Some(now));
                    }
                    am.updated_at = Set(now);
                    am.update(txn).await.map_err(DbError::from)
                })
            })
            .await
            .map_err(|e| {
                if e.to_string().contains("__RUN_NOT_FOUND__") {
                    LibraryError::NotFound
                } else {
                    LibraryError::Db(e)
                }
            })?;
        let view = ImportRunView::from(updated);
        self.events.publish(ImportRunUpdated { run: view.clone() });
        Ok(view)
    }

    #[allow(clippy::too_many_lines, reason = "one scan phase port")]
    async fn write_run_scan_phase(
        &self,
        run_id: Uuid,
    ) -> Result<ImportPhaseOutcome, ImportPhaseError> {
        let run = self
            .load_import_run_model(run_id)
            .await?
            .ok_or_else(|| ImportPhaseError::Message("not_found".into()))?;
        let lp = self
            .resolve_stored_library_path(run.library_path_id.0)
            .await
            .map_err(ImportPhaseError::from_library)?;
        if !importable_type(&lp.r#type) {
            return Err(ImportPhaseError::Message(format!(
                "Only movie, TV and mixed libraries can be imported. This path is a {} library.",
                lp.r#type
            )));
        }
        self.apply_run_mutation(
            run_id,
            RunMutation {
                phase: Some(ImportPhase::Scanning.as_str()),
                ..RunMutation::default()
            },
        )
        .await
        .map_err(ImportPhaseError::from_library)?;

        let found = if lp.path.starts_with("s3://") {
            let storage = self.storage();
            let location = storage
                .location(&lp.path)
                .await
                .map_err(|error| ImportPhaseError::Message(error.message))?;
            walk::scan_s3(&location, &lp.path)
                .await
                .map_err(|error| ImportPhaseError::Message(error.message))?
        } else {
            let root = lp.path.clone();
            let walked =
                tokio::task::spawn_blocking(move || walk::scan(std::path::Path::new(&root)))
                    .await
                    .unwrap_or_else(|e| Err(WalkError::Other(e.to_string())));
            match walked {
                Ok(found) => found,
                Err(WalkError::NotFound) => {
                    return Err(ImportPhaseError::Message(":not_found".into()));
                }
                Err(WalkError::NotDirectory) => {
                    return Err(ImportPhaseError::Message(":not_a_directory".into()));
                }
                Err(WalkError::PermissionDenied) => {
                    return Err(ImportPhaseError::Message(":eacces".into()));
                }
                Err(WalkError::Other(reason)) => {
                    return Err(ImportPhaseError::Message(reason));
                }
            }
        };
        // `ImportRun.sample_or_extra?/1`: samples, trailers and extras never
        // become import candidates or count in files_discovered.
        let found: Vec<walk::FoundFile> = found
            .into_iter()
            .filter(|file| {
                let skip = sample_or_extra(&file.path);
                if skip {
                    tracing::debug!(
                        path = %file.path,
                        "Skipping extra/sample/trailer file during import scan"
                    );
                }
                !skip
            })
            .collect();

        for batch in found.chunks(100) {
            if self
                .import_run_stopping(run_id)
                .await
                .map_err(ImportPhaseError::from_library)?
            {
                return Ok(ImportPhaseOutcome::Stopped);
            }
            let inserted = self
                .insert_scan_candidate_batch(&lp, run.library_path_id.0, batch)
                .await
                .map_err(ImportPhaseError::from_library)?;
            self.apply_run_mutation(
                run_id,
                RunMutation {
                    discovered: i32::try_from(inserted).unwrap_or(i32::MAX),
                    ..RunMutation::default()
                },
            )
            .await
            .map_err(ImportPhaseError::from_library)?;
        }
        Ok(ImportPhaseOutcome::Completed)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one batch insert matching insert_scan_candidate_batch/3"
    )]
    async fn insert_scan_candidate_batch(
        &self,
        lp: &LibraryPathData,
        lp_id: Uuid,
        batch: &[walk::FoundFile],
    ) -> Result<usize, LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        let mut inserted = 0usize;
        for file in batch {
            let rel = walk::relative(&file.path, &lp.path);
            let owned = media_files::Entity::find()
                .filter(media_files::Column::LibraryPathId.eq(DbUuid(lp_id)))
                .filter(media_files::Column::RelativePath.eq(&rel))
                .limit(1)
                .one(self.db.conn())
                .await?
                .is_some();
            if owned {
                continue;
            }
            let parsed = parse::parse_with_path(&file.path);
            if !type_compatible(&lp.r#type, parsed.r#type) {
                continue;
            }
            let mtime = UtcSeconds::new(file.modified_at);
            let anchor = crate::scan::anchor::anchor_for(&file.path, &lp.path);
            let mut info = BTreeMap::new();
            info.insert("episodes", json!(parsed.episodes));
            info.insert("is_extra", json!(parsed.is_extra));
            info.insert("is_sample", json!(parsed.is_sample));
            info.insert("is_trailer", json!(parsed.is_trailer));
            info.insert("season", json!(parsed.season));
            info.insert("type", json!(parsed.r#type));
            let parsed_info = serde_json::to_string(&info).unwrap_or_else(|_| "{}".to_owned());
            let existing = import_candidates::Entity::find()
                .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(lp_id)))
                .filter(import_candidates::Column::RelativePath.eq(&rel))
                .one(self.db.conn())
                .await?;
            match existing {
                None => {
                    let model = import_candidates::ActiveModel {
                        id: Set(DbUuid(Uuid::new_v4())),
                        library_path_id: Set(DbUuid(lp_id)),
                        relative_path: Set(rel),
                        anchor_key: Set(anchor.cluster_key),
                        size: Set(Some(file.size)),
                        mtime: Set(Some(mtime)),
                        parsed_info: Set(Some(parsed_info)),
                        provider_type: Set(None),
                        provider_id: Set(None),
                        title: Set(None),
                        year: Set(None),
                        media_type: Set(Some(parsed.r#type.to_owned())),
                        confidence: Set(None),
                        attempts: Set(0),
                        last_error: Set(None),
                        next_retry_at: Set(None),
                        dismissed_at: Set(None),
                        discovered_at: Set(now),
                        inserted_at: Set(now),
                        updated_at: Set(now),
                        queued_op: Set(None),
                        queued_at: Set(None),
                        queue_error: Set(None),
                        returned_at: Set(None),
                    };
                    model.insert(self.db.conn()).await?;
                    inserted += 1;
                }
                Some(row) => {
                    let changed =
                        row.size != Some(file.size) || row.mtime.is_some_and(|m| m != mtime);
                    let mut model: import_candidates::ActiveModel = row.clone().into();
                    model.anchor_key = Set(anchor.cluster_key);
                    model.size = Set(Some(file.size));
                    model.mtime = Set(Some(mtime));
                    model.media_type = Set(Some(parsed.r#type.to_owned()));
                    let same_info = row
                        .parsed_info
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                        == serde_json::from_str::<serde_json::Value>(&parsed_info).ok();
                    if !same_info {
                        model.parsed_info = Set(Some(parsed_info));
                    }
                    if changed {
                        model.provider_type = Set(None);
                        model.provider_id = Set(None);
                        model.title = Set(None);
                        model.year = Set(None);
                        model.confidence = Set(None);
                        model.attempts = Set(0);
                        model.last_error = Set(None);
                        model.next_retry_at = Set(None);
                    }
                    if model.is_changed() {
                        model.updated_at = Set(now);
                        model.update(self.db.conn()).await?;
                    }
                }
            }
        }
        Ok(inserted)
    }

    #[allow(clippy::too_many_lines, reason = "one match phase port")]
    async fn write_run_match_phase(
        &self,
        run_id: Uuid,
    ) -> Result<ImportPhaseOutcome, ImportPhaseError> {
        let run = self
            .load_import_run_model(run_id)
            .await?
            .ok_or_else(|| ImportPhaseError::Message("not_found".into()))?;
        let lp = self
            .resolve_stored_library_path(run.library_path_id.0)
            .await
            .map_err(ImportPhaseError::from_library)?;
        self.apply_run_mutation(
            run_id,
            RunMutation {
                phase: Some(ImportPhase::Matching.as_str()),
                ..RunMutation::default()
            },
        )
        .await
        .map_err(ImportPhaseError::from_library)?;

        let policy = if run.mode == ImportMode::Unattended.as_str() {
            super::ingest::IngestPolicy::Unattended
        } else {
            super::ingest::IngestPolicy::Review
        };
        let lp_id = run.library_path_id.0;
        let mut after: Option<DbUuid> = None;
        loop {
            if self
                .import_run_stopping(run_id)
                .await
                .map_err(ImportPhaseError::from_library)?
            {
                return Ok(ImportPhaseOutcome::Stopped);
            }
            let now = UtcSeconds::new(self.clock.now());
            let mut q = import_candidates::Entity::find()
                .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(lp_id)))
                .filter(import_candidates::Column::DismissedAt.is_null())
                .filter(import_candidates::Column::ProviderId.is_null())
                .filter(
                    Condition::any()
                        .add(import_candidates::Column::NextRetryAt.is_null())
                        .add(import_candidates::Column::NextRetryAt.lte(now)),
                );
            if let Some(after) = after {
                q = q.filter(import_candidates::Column::Id.gt(after));
            }
            let page = q
                .order_by_asc(import_candidates::Column::Id)
                .limit(50)
                .all(self.db.conn())
                .await
                .map_err(|e| ImportPhaseError::from_library(e.into()))?;
            let Some(last) = page.last() else {
                break;
            };
            after = Some(last.id);
            let chunk: Vec<crate::scan::OutstandingCandidate> = page
                .iter()
                .map(|c| crate::scan::OutstandingCandidate {
                    id: c.id.0,
                    relative_path: c.relative_path.clone(),
                    absolute_path: walk::absolute(&lp.path, &c.relative_path),
                    media_type: c.media_type.clone(),
                })
                .collect();
            let Some(lookup) = self.metadata.clone() else {
                return Err(ImportPhaseError::Message(
                    "metadata lookup unavailable".into(),
                ));
            };
            let outcomes = lookup
                .match_candidates(&lp, &chunk)
                .await
                .map_err(ImportPhaseError::Message)?;
            let promoted = self
                .ingest_candidate_matches(&outcomes, policy)
                .await
                .map_err(ImportPhaseError::from_library)?;
            self.apply_run_mutation(
                run_id,
                RunMutation {
                    matched: i32::try_from(chunk.len()).unwrap_or(i32::MAX),
                    linked: i32::try_from(promoted).unwrap_or(i32::MAX),
                    ..RunMutation::default()
                },
            )
            .await
            .map_err(ImportPhaseError::from_library)?;
        }

        let outstanding = self
            .count_outstanding_candidates(lp_id, UtcSeconds::new(self.clock.now()))
            .await
            .map_err(ImportPhaseError::from_library)?;
        if outstanding > 0 {
            tracing::error!(
                import_run_id = %run_id,
                library_path_id = %lp_id,
                count = outstanding,
                "Import run finished matching but candidates are still outstanding"
            );
            return Err(ImportPhaseError::Message(format!(
                "The import finished but {outstanding} file(s) never got a match result and are still outstanding. This is a bug, please report it."
            )));
        }
        Ok(ImportPhaseOutcome::Completed)
    }

    pub async fn count_outstanding_candidates(
        &self,
        library_path_id: Uuid,
        now: UtcSeconds,
    ) -> Result<u64, LibraryError> {
        Ok(import_candidates::Entity::find()
            .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .filter(import_candidates::Column::DismissedAt.is_null())
            .filter(import_candidates::Column::ProviderId.is_null())
            .filter(
                Condition::any()
                    .add(import_candidates::Column::NextRetryAt.is_null())
                    .add(import_candidates::Column::NextRetryAt.lte(now)),
            )
            .count(self.db.conn())
            .await?)
    }

    /// Phase 1 of an import run (`ImportRun.run_scan_phase/2`).
    pub async fn run_import_scan_phase(
        &self,
        run_id: Uuid,
    ) -> Result<ImportPhaseOutcome, ImportPhaseError> {
        self.write_run_scan_phase(run_id).await
    }

    /// Phase 2 of an import run (`ImportRun.run_match_phase/2`).
    pub async fn run_import_match_phase(
        &self,
        run_id: Uuid,
    ) -> Result<ImportPhaseOutcome, ImportPhaseError> {
        self.write_run_match_phase(run_id).await
    }

    /// Sets a run's phase and publishes the progress event.
    pub async fn set_import_run_phase(
        &self,
        run_id: Uuid,
        phase: ImportPhase,
    ) -> Result<ImportRunView, ImportPhaseError> {
        self.apply_run_mutation(
            run_id,
            RunMutation {
                phase: Some(phase.as_str()),
                ..RunMutation::default()
            },
        )
        .await
        .map_err(ImportPhaseError::from_library)
    }

    /// Finishes a run (done/stopped/failed), clearing `current_file`.
    pub async fn finish_import_run(
        &self,
        run_id: Uuid,
        status: ImportStatus,
        error: Option<String>,
    ) -> Result<ImportRunView, ImportPhaseError> {
        self.apply_run_mutation(
            run_id,
            RunMutation {
                status: Some(status.as_str()),
                phase: Some(ImportPhase::Finished.as_str()),
                clear_current: true,
                clear_error: true,
                error,
                finish: true,
                ..RunMutation::default()
            },
        )
        .await
        .map_err(ImportPhaseError::from_library)
    }

    /// `ImportCandidates.clear_for_library/1`: removes undismissed candidates
    /// and import run history for `library_path_id` when no run is active.
    pub async fn clear_library_import_state(
        &self,
        p: &Principal,
        library_path_id: Uuid,
    ) -> Result<u64, LibraryError> {
        require_editor(p)?;
        let deleted = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let active = import_runs::Entity::find()
                        .filter(import_runs::Column::LibraryPathId.eq(DbUuid(library_path_id)))
                        .filter(import_runs::Column::Status.is_in(ACTIVE_STATUSES.iter().copied()))
                        .one(txn)
                        .await?;
                    if active.is_some() {
                        return Err(DbError::Query(sea_orm::DbErr::Custom(
                            "__ACTIVE_IMPORT_RUN__".to_owned(),
                        )));
                    }

                    let res = import_candidates::Entity::delete_many()
                        .filter(
                            import_candidates::Column::LibraryPathId.eq(DbUuid(library_path_id)),
                        )
                        .filter(import_candidates::Column::DismissedAt.is_null())
                        .exec(txn)
                        .await?;
                    import_runs::Entity::delete_many()
                        .filter(import_runs::Column::LibraryPathId.eq(DbUuid(library_path_id)))
                        .exec(txn)
                        .await?;
                    Ok(res.rows_affected)
                })
            })
            .await
            .map_err(|e| {
                if e.to_string().contains("__ACTIVE_IMPORT_RUN__") {
                    LibraryError::Conflict("Library path has an active import run".into())
                } else {
                    LibraryError::Db(e)
                }
            })?;

        self.events
            .publish(ImportCandidatesChanged { library_path_id });
        Ok(deleted)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportPhaseOutcome {
    Completed,
    Stopped,
}

#[derive(Debug, thiserror::Error)]
pub enum ImportPhaseError {
    #[error("{0}")]
    Message(String),
}

impl ImportPhaseError {
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the error is consumed into a message"
    )]
    fn from_library(error: LibraryError) -> Self {
        Self::Message(error.to_string())
    }
}

impl From<LibraryError> for ImportPhaseError {
    fn from(error: LibraryError) -> Self {
        Self::from_library(error)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct RequeueStats {
    pub retired: u64,
    pub enqueued: u64,
}

#[derive(Debug, Default, Clone)]
struct RunMutation {
    status: Option<&'static str>,
    phase: Option<&'static str>,
    discovered: i32,
    matched: i32,
    linked: i32,
    clear_current: bool,
    clear_error: bool,
    error: Option<String>,
    finish: bool,
}

/// `ImportRun.sample_or_extra?/1`: a path `SampleDetector.skip_detection?/1`
/// does not skip whose detection marks it as a sample, trailer or extra.
fn sample_or_extra(path: &str) -> bool {
    if mydia_release_parser::sample_detector::skip_detection(path) {
        return false;
    }
    let detection = mydia_release_parser::sample_detector::detect(path);
    detection.is_sample || detection.is_trailer || detection.is_extra
}

fn jobs_to_library(error: JobsError) -> LibraryError {
    match error {
        JobsError::Db(db) => LibraryError::Db(db),
        other => LibraryError::Unavailable(other.to_string()),
    }
}

fn local_node_name() -> String {
    node_name_from(std::env::var("HOSTNAME").ok())
}

/// The node name from `HOSTNAME` (`env`), else the machine's host name, else
/// `mydia`.
fn node_name_from(env: Option<String>) -> String {
    env.or_else(machine_name)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && !s.contains(char::is_whitespace))
        .unwrap_or_else(|| "mydia".to_owned())
}

#[cfg(target_os = "linux")]
fn machine_name() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
}

#[cfg(not(target_os = "linux"))]
fn machine_name() -> Option<String> {
    hostname::get()
        .ok()
        .map(|name| name.to_string_lossy().into_owned())
}

#[cfg(test)]
mod node_name_tests {
    use super::node_name_from;

    #[test]
    fn node_name_prefers_the_environment() {
        assert_eq!(node_name_from(Some(" box-1 \n".to_owned())), "box-1");
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn node_name_is_machine_name_off_linux() {
        let machine = hostname::get().unwrap();
        assert_eq!(node_name_from(None), machine.to_string_lossy().trim());
    }
}
