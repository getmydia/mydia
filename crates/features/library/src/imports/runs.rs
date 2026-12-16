//! Import runs lifecycle (`Mydia.Library.ImportRun`, `Mydia.Library.ImportRuns`).

use chrono::{DateTime, Utc};
use mydia_core::auth::{Principal, Role};
use mydia_db::DbError;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::{Audience, Event};
use mydia_jobs::{Jobs, JobsError, Unique, UniqueStates, WorkerDef};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::{import_candidates, import_runs};
use crate::hooks::LibraryPathData;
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

    /// Releases active import runs orphaned by an interrupted server boot.
    pub async fn reconcile_interrupted_runs(&self) -> Result<usize, LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        let active = import_runs::Entity::find()
            .filter(import_runs::Column::Status.is_in(ACTIVE_STATUSES.iter().copied()))
            .all(self.db.conn())
            .await?;
        let mut released = 0usize;
        for run in active {
            let new_status = if run.status == ImportStatus::Stopping.as_str() {
                ImportStatus::Stopped
            } else {
                ImportStatus::Failed
            };
            let mut am = run.into_active_model();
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
            released += 1;
        }
        Ok(released)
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
