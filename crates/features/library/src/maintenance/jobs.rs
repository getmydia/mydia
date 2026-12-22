//! Oban workers for library maintenance:
//! `Mydia.Jobs.LibraryMove`, `Mydia.Jobs.LibraryRename`,
//! `Mydia.Jobs.LibraryReorganize`, and `Mydia.Jobs.SidecarCleanup`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mydia_core::auth::Role;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_events::{Audience, Event, EventBus};
use mydia_http::AppState;
use mydia_jobs::{
    HistoryFilter, Job, JobState, Jobs, Outcome, Unique, UniqueStates, Worker, WorkerDef,
};
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, IntoActiveModel as _, Set};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::move_item::{self, SourceRecord, StepOutcome};
use super::organizer::{OrganizeAction, OrganizeOpts, ReorganizeSummary};
use super::renamer::{self, RenameError};
use super::sidecars::{self, SidecarError};
use crate::Library;
use crate::entities::{media_files, media_items};
use crate::hooks::LibraryPathData;

/// `use Oban.Worker, queue: :default, max_attempts: 5, unique: [period: :infinity,
/// keys: [:media_item_id], states: [:available, :scheduled, :executing, :retryable]]`.
pub const LIBRARY_MOVE: WorkerDef = WorkerDef::new("Mydia.Jobs.LibraryMove")
    .queue("default")
    .max_attempts(5)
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

/// `use Oban.Worker, queue: :media, max_attempts: 1, unique: [period: :infinity,
/// keys: [:library_path_id], states: <incomplete>]`.
pub const LIBRARY_RENAME: WorkerDef = WorkerDef::new("Mydia.Jobs.LibraryRename")
    .queue("media")
    .max_attempts(1)
    .unique(
        Unique::new()
            .infinity()
            .keys(&["library_path_id"])
            .states(UniqueStates::Incomplete),
    );

/// `use Oban.Worker, queue: :media, max_attempts: 1`.
pub const LIBRARY_REORGANIZE: WorkerDef = WorkerDef::new("Mydia.Jobs.LibraryReorganize")
    .queue("media")
    .max_attempts(1);

/// `use Oban.Worker, queue: :media, max_attempts: 1, unique: [period: :infinity,
/// keys: [:library_path_id], states: <incomplete>]`.
pub const SIDECAR_CLEANUP: WorkerDef = WorkerDef::new("Mydia.Jobs.SidecarCleanup")
    .queue("media")
    .max_attempts(1)
    .unique(
        Unique::new()
            .infinity()
            .keys(&["library_path_id"])
            .states(UniqueStates::Incomplete),
    );

#[derive(Debug, Clone, Serialize)]
pub struct LibraryRenameStarted {
    pub library_path_id: String,
}

impl Event for LibraryRenameStarted {
    const TOPIC: &'static str = "library.rename_started";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryRenameProgress {
    pub library_path_id: String,
    pub done: u64,
    pub total: u64,
}

impl Event for LibraryRenameProgress {
    const TOPIC: &'static str = "library.rename_progress";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryRenameCompleted {
    pub library_path_id: String,
    pub renamed: u64,
    pub unchanged: u64,
    pub conflicts: u64,
    pub errors: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Event for LibraryRenameCompleted {
    const TOPIC: &'static str = "library.rename_completed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryReorganizeStarted {
    pub library_path_id: String,
}

impl Event for LibraryReorganizeStarted {
    const TOPIC: &'static str = "library.reorganize_started";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryReorganizeCompleted {
    pub library_path_id: String,
    pub total: usize,
    pub moved: usize,
    pub skipped: usize,
    pub errors: usize,
    /// Why the run failed, so a page waiting for it can stop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Event for LibraryReorganizeCompleted {
    const TOPIC: &'static str = "library.reorganize_completed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SidecarCleanupStarted {
    pub library_path_id: String,
}

impl Event for SidecarCleanupStarted {
    const TOPIC: &'static str = "library.sidecar_cleanup_started";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SidecarCleanupCompleted {
    pub library_path_id: String,
    pub moved: usize,
    pub kept: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Event for SidecarCleanupCompleted {
    const TOPIC: &'static str = "library.sidecar_cleanup_completed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

#[derive(Debug, Deserialize)]
struct LibraryMoveArgs {
    media_item_id: String,
    target_library_path_id: String,
    from_library_path_id: Option<String>,
    actor_id: Option<String>,
    #[serde(default)]
    sources: Vec<SourceRecord>,
}

/// `Mydia.Jobs.LibraryMove` worker.
pub struct LibraryMoveWorker {
    lib: Library,
}

impl LibraryMoveWorker {
    pub fn new(lib: Library) -> Self {
        Self { lib }
    }
}

#[mydia_jobs::async_trait]
impl Worker for LibraryMoveWorker {
    fn def(&self) -> &WorkerDef {
        &LIBRARY_MOVE
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let args: LibraryMoveArgs = match serde_json::from_value(job.args.clone()) {
            Ok(a) => a,
            Err(e) => return Outcome::Discard(format!("invalid LibraryMove args: {e}")),
        };
        let Ok(item_id) = Uuid::parse_str(&args.media_item_id) else {
            return Outcome::Discard("invalid media_item_id".to_owned());
        };
        let item = match media_items::Entity::find_by_id(DbUuid(item_id))
            .one(self.lib.db.conn())
            .await
        {
            Ok(Some(item)) => item,
            Ok(None) => return Outcome::Ok,
            Err(e) => return Outcome::Error(e.to_string()),
        };

        let target = fetch_enabled_library_path(&self.lib, &args.target_library_path_id).await;
        let Some(target) = target else {
            cancel_move(&self.lib, &item, &args).await;
            return Outcome::Cancel("target_unavailable".to_owned());
        };

        let is_final = job.attempt >= job.max_attempts;
        run_move(&self.lib, &item, &target, &args, is_final).await
    }
}

async fn fetch_enabled_library_path(lib: &Library, id: &str) -> Option<LibraryPathData> {
    let paths = lib.paths.as_ref()?;
    let enabled = paths.list().await.ok()?;
    enabled.into_iter().find(|p| p.id == id)
}

async fn cancel_move(lib: &Library, item: &media_items::Model, args: &LibraryMoveArgs) {
    let target_uuid = Uuid::parse_str(&args.target_library_path_id).ok();
    if target_uuid.is_some() && item.library_path_id.map(|u| u.0) == target_uuid {
        let old_lp_id = item.library_path_id.map(|u| u.0);
        let new_lp_id = args
            .from_library_path_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let mut active = item.clone().into_active_model();
        active.library_path_id = Set(new_lp_id.map(DbUuid));
        active.updated_at = Set(UtcSeconds::new(lib.clock.now()));
        if active.update(lib.db.conn()).await.is_ok() {
            lib.events.publish(ActivityRecord {
                category: "media".into(),
                kind: "media_item.updated".into(),
                actor_type: Some("job".into()),
                actor_id: Some("library_move".into()),
                resource_type: Some("media_item".into()),
                resource_id: Some(item.id.0),
                severity: Severity::Info,
                metadata: json!({
                    "title": item.title,
                    "media_type": item.r#type,
                    "reason": "Library move cancelled",
                    "changes": {
                        "library_path_id": {
                            "old": old_lp_id.map(|u| u.to_string()),
                            "new": new_lp_id.map(|u| u.to_string()),
                        }
                    }
                }),
            });
        }
    }
    move_item::record_move_event(lib, item, None, args.actor_id.as_deref(), true).await;
}

async fn run_move(
    lib: &Library,
    item: &media_items::Model,
    target: &LibraryPathData,
    args: &LibraryMoveArgs,
    is_final: bool,
) -> Outcome {
    let (swept_failures, swept_left) = move_item::sweep_sources(lib, &args.sources, target).await;
    let moves = match move_item::plan(lib, item, target).await {
        Ok(m) => m,
        Err(e) => {
            if is_final {
                move_item::record_move_event(
                    lib,
                    item,
                    Some(target),
                    args.actor_id.as_deref(),
                    false,
                )
                .await;
            }
            return Outcome::Error(e);
        }
    };

    let mut folder_files: Vec<media_files::Model> = moves.iter().map(|m| m.file.clone()).collect();
    for s in &args.sources {
        if let (Ok(id), Some(lp_str), Some(rel)) =
            (Uuid::parse_str(&s.id), s.lp.as_deref(), s.rel.as_deref())
            && let Ok(lp_id) = Uuid::parse_str(lp_str)
        {
            folder_files.push(media_files::Model {
                id: DbUuid(id),
                media_item_id: None,
                episode_id: None,
                path: None,
                size: None,
                quality_profile_id: None,
                resolution: None,
                codec: None,
                hdr_format: None,
                audio_codec: None,
                bitrate: None,
                verified_at: None,
                metadata: None,
                inserted_at: UtcSeconds::new(lib.clock.now()),
                updated_at: UtcSeconds::new(lib.clock.now()),
                library_path_id: Some(DbUuid(lp_id)),
                relative_path: Some(rel.to_owned()),
                cover_blob: None,
                sprite_blob: None,
                vtt_blob: None,
                preview_blob: None,
                phash: None,
                generated_at: None,
                trashed_at: None,
                analyzed_at: None,
                analysis_attempts: 0,
                last_analysis_error: None,
                supersedes_media_file_id: None,
                segment_analysis_state: "pending".to_owned(),
                segments_analyzed_at: None,
                segment_analysis_attempts: 0,
                last_segment_analysis_error: None,
                fingerprint_blob: None,
                dolby_vision_profile: None,
                dolby_vision_bl_compat_id: None,
                hdr_backfilled_at: None,
                extra_kind: s.extra.then(|| "featurette".to_owned()),
                extra_source: None,
                extra_checked_at: None,
                trashed_reason: None,
            });
        }
    }
    let lp_ids: Vec<Uuid> = folder_files
        .iter()
        .filter_map(|f| f.library_path_id.map(|u| u.0))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let roots: HashMap<Uuid, String> = lib.library_roots(&lp_ids).await.unwrap_or_default();
    let all_roots = lib.all_library_roots().await.unwrap_or_default();
    let folders = move_item::folders_for(&folder_files, &roots, &all_roots);

    let mut transient_count = swept_failures;
    let mut keep = swept_left;
    for m in &moves {
        let (outcome, left) = move_item::run_file_step(lib, m, target, is_final).await;
        if outcome == StepOutcome::TransientError {
            transient_count += 1;
        }
        keep.extend(left);
    }

    move_item::carry_leftovers(lib, &folders, item, target, &keep).await;
    lib.notify_media_servers(Some(&target.path)).await;

    if transient_count == 0 {
        move_item::record_move_event(lib, item, Some(target), args.actor_id.as_deref(), false)
            .await;
        Outcome::Ok
    } else {
        if is_final {
            move_item::record_move_event(lib, item, Some(target), args.actor_id.as_deref(), false)
                .await;
        }
        Outcome::Error(format!("transient:{transient_count}"))
    }
}

#[derive(Debug, Deserialize)]
struct LibraryPathArg {
    library_path_id: String,
}

/// `Mydia.Jobs.LibraryRename` worker.
pub struct LibraryRenameWorker {
    lib: Library,
    jobs: Option<Arc<Jobs>>,
    events: EventBus,
}

impl LibraryRenameWorker {
    pub fn new(lib: Library, jobs: Option<Arc<Jobs>>, events: EventBus) -> Self {
        Self { lib, jobs, events }
    }
}

#[mydia_jobs::async_trait]
impl Worker for LibraryRenameWorker {
    fn def(&self) -> &WorkerDef {
        &LIBRARY_RENAME
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let args: LibraryPathArg = match serde_json::from_value(job.args.clone()) {
            Ok(a) => a,
            Err(e) => return Outcome::Discard(format!("invalid LibraryRename args: {e}")),
        };
        let lp_id = args.library_path_id;
        self.events.publish(LibraryRenameStarted {
            library_path_id: lp_id.clone(),
        });

        let outcome = self.execute(&lp_id).await;
        match outcome {
            Ok(counts) => {
                self.events.publish(LibraryRenameCompleted {
                    library_path_id: lp_id,
                    renamed: counts.renamed,
                    unchanged: counts.unchanged,
                    conflicts: counts.conflicts,
                    errors: counts.errors,
                    error: None,
                });
                Outcome::Ok
            }
            Err(reason) => {
                self.events.publish(LibraryRenameCompleted {
                    library_path_id: lp_id,
                    renamed: 0,
                    unchanged: 0,
                    conflicts: 0,
                    errors: 0,
                    error: Some(reason.clone()),
                });
                Outcome::Error(reason)
            }
        }
    }
}

impl LibraryRenameWorker {
    async fn execute(&self, lp_id: &str) -> Result<renamer::BulkRenameCounts, String> {
        let lp = match &self.lib.paths {
            Some(paths) => paths
                .get(lp_id)
                .await
                .map_err(|_| "library_unavailable".to_owned())?,
            None => None,
        }
        .ok_or_else(|| "library_unavailable".to_owned())?;

        if let Some(jobs) = &self.jobs {
            let executing = jobs
                .history(&HistoryFilter {
                    worker: Some(SIDECAR_CLEANUP.name.to_owned()),
                    state: Some(JobState::Executing),
                    ..Default::default()
                })
                .await
                .map_err(|e| e.to_string())?;
            let busy = executing.iter().any(|j| {
                j.args
                    .get("library_path_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(lp_id)
            });
            if busy {
                return Err("busy".to_owned());
            }
        }

        renamer::run_bulk_rename(&self.lib, &lp, |done, total| {
            self.events.publish(LibraryRenameProgress {
                library_path_id: lp_id.to_owned(),
                done,
                total,
            });
        })
        .await
        .map_err(|e| match e {
            RenameError::LibraryUnavailable => "library_unavailable".to_owned(),
            other => other.to_string(),
        })
    }
}

/// `Mydia.Jobs.LibraryReorganize` worker.
pub struct LibraryReorganizeWorker {
    lib: Library,
    events: EventBus,
}

impl LibraryReorganizeWorker {
    pub fn new(lib: Library, events: EventBus) -> Self {
        Self { lib, events }
    }
}

#[mydia_jobs::async_trait]
impl Worker for LibraryReorganizeWorker {
    fn def(&self) -> &WorkerDef {
        &LIBRARY_REORGANIZE
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let args: LibraryPathArg = match serde_json::from_value(job.args.clone()) {
            Ok(a) => a,
            Err(e) => return Outcome::Discard(format!("invalid LibraryReorganize args: {e}")),
        };
        let lp_id = args.library_path_id;
        self.events.publish(LibraryReorganizeStarted {
            library_path_id: lp_id.clone(),
        });

        let (summary, error) = match self.execute(&lp_id).await {
            Ok(summary) => (summary, None),
            Err(reason) => (ReorganizeSummary::default(), Some(reason)),
        };
        self.events.publish(LibraryReorganizeCompleted {
            library_path_id: lp_id,
            total: summary.total,
            moved: summary.moved,
            skipped: summary.skipped,
            errors: summary.errors,
            error: error.clone(),
        });
        error.map_or(Outcome::Ok, Outcome::Error)
    }
}

impl LibraryReorganizeWorker {
    async fn execute(&self, lp_id: &str) -> Result<ReorganizeSummary, String> {
        let lp = match &self.lib.paths {
            Some(paths) => paths.get(lp_id).await?,
            None => None,
        }
        .ok_or_else(|| "library_unavailable".to_owned())?;
        let summary = self
            .lib
            .reorganize_library(&lp, OrganizeOpts::default())
            .await
            .map_err(|e| e.to_string())?;
        for detail in &summary.details {
            if detail.action == OrganizeAction::Error {
                tracing::warn!(
                    source = detail.source,
                    destination = detail.destination,
                    reason = detail.reason,
                    "Reorganize left a file in place"
                );
            }
        }
        Ok(summary)
    }
}

#[derive(Debug, Deserialize)]
struct SidecarCleanupArgs {
    library_path_id: String,
    #[serde(default)]
    paths: Vec<String>,
}

/// `Mydia.Jobs.SidecarCleanup` worker.
pub struct SidecarCleanupWorker {
    lib: Library,
    jobs: Option<Arc<Jobs>>,
    events: EventBus,
}

impl SidecarCleanupWorker {
    pub fn new(lib: Library, jobs: Option<Arc<Jobs>>, events: EventBus) -> Self {
        Self { lib, jobs, events }
    }
}

#[mydia_jobs::async_trait]
impl Worker for SidecarCleanupWorker {
    fn def(&self) -> &WorkerDef {
        &SIDECAR_CLEANUP
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let args: SidecarCleanupArgs = match serde_json::from_value(job.args.clone()) {
            Ok(a) => a,
            Err(e) => return Outcome::Discard(format!("invalid SidecarCleanup args: {e}")),
        };
        let lp_id = args.library_path_id;
        self.events.publish(SidecarCleanupStarted {
            library_path_id: lp_id.clone(),
        });

        match self.execute(&lp_id, &args.paths).await {
            Ok(res) => {
                self.events.publish(SidecarCleanupCompleted {
                    library_path_id: lp_id,
                    moved: res.moved,
                    kept: res.kept,
                    container: res.container,
                    error: None,
                });
                Outcome::Ok
            }
            Err(reason) => {
                self.events.publish(SidecarCleanupCompleted {
                    library_path_id: lp_id,
                    moved: 0,
                    kept: 0,
                    container: None,
                    error: Some(reason.clone()),
                });
                Outcome::Error(reason)
            }
        }
    }
}

impl SidecarCleanupWorker {
    async fn execute(
        &self,
        lp_id: &str,
        paths: &[String],
    ) -> Result<sidecars::SidecarCleanupResult, String> {
        let lp = match &self.lib.paths {
            Some(dir) => dir
                .get(lp_id)
                .await
                .map_err(|_| "library_unavailable".to_owned())?,
            None => None,
        }
        .ok_or_else(|| "library_unavailable".to_owned())?;

        if let Some(jobs) = &self.jobs {
            let renames = jobs
                .history(&HistoryFilter {
                    worker: Some(LIBRARY_RENAME.name.to_owned()),
                    state: Some(JobState::Executing),
                    ..Default::default()
                })
                .await
                .map_err(|e| e.to_string())?;
            let moves = jobs
                .history(&HistoryFilter {
                    worker: Some(LIBRARY_MOVE.name.to_owned()),
                    state: Some(JobState::Executing),
                    ..Default::default()
                })
                .await
                .map_err(|e| e.to_string())?;
            let busy_rename = renames.iter().any(|j| {
                j.args
                    .get("library_path_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(lp_id)
            });
            let busy_move = moves.iter().any(|j| {
                j.args
                    .get("target_library_path_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(lp_id)
                    || j.args
                        .get("from_library_path_id")
                        .and_then(serde_json::Value::as_str)
                        == Some(lp_id)
            });
            if busy_rename || busy_move {
                return Err("busy".to_owned());
            }
        }

        sidecars::cleanup_orphans(&self.lib, &lp, paths, self.lib.clock.now())
            .await
            .map_err(|e| match e {
                SidecarError::LibraryUnavailable => "library_unavailable".to_owned(),
                SidecarError::S3Unsupported => "s3_unsupported".to_owned(),
            })
    }
}

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    let lib = Library::from_state(state);
    let jobs = state.services.get::<Jobs>();
    vec![
        Arc::new(LibraryMoveWorker::new(lib.clone())),
        Arc::new(LibraryRenameWorker::new(
            lib.clone(),
            jobs.clone(),
            state.events.clone(),
        )),
        Arc::new(LibraryReorganizeWorker::new(
            lib.clone(),
            state.events.clone(),
        )),
        Arc::new(SidecarCleanupWorker::new(
            lib.clone(),
            jobs.clone(),
            state.events.clone(),
        )),
        Arc::new(super::monitoring_repair::MonitoringRepairWorker::new(
            lib.clone(),
            jobs,
        )),
        Arc::new(super::show_file_repair::ShowFileRepairWorker::new(
            lib.clone(),
        )),
        Arc::new(super::reclassify::MediaReclassifyWorker::new(
            lib,
            state.events.clone(),
        )),
    ]
}
