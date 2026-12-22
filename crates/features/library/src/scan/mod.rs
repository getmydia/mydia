//! Library scanning (`Mydia.Jobs.LibraryScanner`, `LibraryScanScheduler`,
//! `Mydia.Library.Scanner`, `Relink.Scan`, `PathAnchor`, `ScanTriggers`).

pub mod anchor;
pub mod events;
pub mod parse;
mod process;
pub mod walk;

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mydia_http::AppState;
use mydia_jobs::{
    CronEntry, Inserted, Job, JobState, Jobs, JobsError, Outcome, Unique, UniqueStates, Worker,
    WorkerDef,
};
use rand::Rng as _;
use serde_json::{Map, Value, json};
use uuid::Uuid;

pub(crate) use process::calculate_relative_path;
pub use process::{ScanError, Scanner};

use crate::hooks::{LibraryPathData, LibraryPathDirectory};

/// `use Oban.Worker, queue: :media, max_attempts: 3, unique: [period:
/// :infinity, states: [:available, :scheduled, :executing, :retryable,
/// :suspended], keys: [:library_path_id, :library_type]]`.
pub const LIBRARY_SCANNER: WorkerDef = WorkerDef::new("Mydia.Jobs.LibraryScanner")
    .queue("media")
    .max_attempts(3)
    .unique(
        Unique::new()
            .infinity()
            .keys(&["library_path_id", "library_type"])
            .states(UniqueStates::List(&[
                JobState::Available,
                JobState::Scheduled,
                JobState::Executing,
                JobState::Retryable,
                JobState::Suspended,
            ])),
    );

/// `use Oban.Worker, queue: :maintenance, max_attempts: 1`.
pub const LIBRARY_SCAN_SCHEDULER: WorkerDef = WorkerDef::new("Mydia.Jobs.LibraryScanScheduler")
    .queue("maintenance")
    .max_attempts(1);

/// Upper bound of the jitter on automatic scans, in seconds (30 minutes).
pub const MAX_JITTER_SECONDS: i64 = 30 * 60;

/// `LibraryScanner.jitter_seconds/0`: 1 to 1800 seconds.
pub fn jitter_seconds() -> i64 {
    rand::rng().random_range(1..=MAX_JITTER_SECONDS)
}

/// `%ScanSummary{}` plus the processor details callers read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanSummary {
    pub new_files: usize,
    pub modified_files: usize,
    pub deleted_files: usize,
    /// Candidates the matcher promoted into owned files.
    pub auto_linked: usize,
    pub restored: usize,
    pub reaped_candidates: u64,
    /// Candidates written or refreshed by discovery.
    pub candidates: usize,
}

/// An outstanding import candidate handed to a [`CandidateMatcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutstandingCandidate {
    pub id: Uuid,
    pub relative_path: String,
    pub absolute_path: String,
    pub media_type: Option<String>,
}

/// The metadata-dependent step of discovery (Elixir `BatchMatcher` +
/// `MetadataMatcher` + `FileIngest.ingest(policy: :unattended)`): match a page
/// of outstanding candidates and promote confident matches into owned media
/// files, returning how many were promoted. Registered in `Services` as
/// `Arc<dyn CandidateMatcher>`; without one, discovered candidates stay
/// outstanding for `/import` review.
#[async_trait]
pub trait CandidateMatcher: Send + Sync {
    async fn match_and_ingest(
        &self,
        library_path: &LibraryPathData,
        candidates: Vec<OutstandingCandidate>,
    ) -> Result<usize, String>;
}

impl Scanner {
    /// The scanner over the server's state: the `LibraryPathDirectory` and
    /// `CandidateMatcher` hooks from `Services`.
    pub fn from_state(state: &AppState) -> Self {
        let mut s = Scanner::new(state.db.clone(), state.clock.clone(), state.events.clone());
        s.paths = state.services.get::<dyn LibraryPathDirectory>();
        s.matcher = state.services.get::<dyn CandidateMatcher>();
        s.lib = Some(crate::Library::from_state(state));
        s
    }

    /// `LibraryScanner.perform/1` on its args (`library_path_id`, else
    /// `library_type`, else every monitored library).
    pub async fn run(&self, args: &Value) -> Result<(), String> {
        let id = args.get("library_path_id").and_then(Value::as_str);
        let kind = args.get("library_type").and_then(Value::as_str);
        if let Some(id) = id {
            let Some(lp) = self.library_path(id).await.map_err(|e| e.to_string())? else {
                // `Settings.get_library_path!/1` raises.
                return Err(format!("library path {id} not found"));
            };
            return self.scan_library_path(&lp).await.map(|_| ());
        }
        let paths = self.library_paths().await.map_err(|e| e.to_string())?;
        let selected: Vec<_> = match kind {
            // Manual scans by type include unmonitored libraries.
            Some(kind) => paths.into_iter().filter(|p| p.r#type == kind).collect(),
            None => paths.into_iter().filter(|p| p.monitored).collect(),
        };
        for lp in &selected {
            let _ = self.scan_library_path(lp).await;
        }
        Ok(())
    }

    /// `LibraryScanScheduler.due_paths/1`: stored, enabled, monitored paths
    /// with a `scan_interval`, never scanned or scanned at least that many
    /// seconds before `now`.
    pub async fn due_paths(&self, now: DateTime<Utc>) -> Result<Vec<LibraryPathData>, ScanError> {
        Ok(self
            .library_paths()
            .await?
            .into_iter()
            .filter(|p| !p.id.starts_with("runtime::") && p.monitored)
            .filter(|p| match (p.scan_interval, p.last_scan_at) {
                (None, _) => false,
                (Some(_), None) => true,
                (Some(interval), Some(last)) => (now - last).num_seconds() >= i64::from(interval),
            })
            .collect())
    }
}

/// `ScanTriggers.trigger_library_scan/1`: a manual scan of one library, no
/// delay.
pub async fn trigger_library_scan(
    jobs: &Jobs,
    library_path_id: &str,
) -> Result<Inserted, JobsError> {
    jobs.insert(LIBRARY_SCANNER.new_job(json!({"library_path_id": library_path_id})))
        .await
}

/// A manual scan of every library of `library_type` (`movies`, `series`,
/// `mixed`), as the `/movies` and `/tv` re-scan buttons enqueue.
pub async fn trigger_library_type_scan(
    jobs: &Jobs,
    library_type: &str,
) -> Result<Inserted, JobsError> {
    jobs.insert(LIBRARY_SCANNER.new_job(json!({"library_type": library_type})))
        .await
}

/// `ScanTriggers.trigger_full_library_scan/1`: every monitored library,
/// optionally delayed.
pub async fn trigger_full_library_scan(
    jobs: &Jobs,
    schedule_in: Option<i64>,
) -> Result<Inserted, JobsError> {
    let mut job = LIBRARY_SCANNER.new_job(Value::Object(Map::new()));
    if let Some(secs) = schedule_in {
        job = job.schedule_in(secs);
    }
    jobs.insert(job).await
}

/// `Mydia.Jobs.LibraryScanner`.
pub struct LibraryScannerWorker {
    scanner: Scanner,
}

impl LibraryScannerWorker {
    pub fn new(scanner: Scanner) -> Self {
        Self { scanner }
    }
}

#[async_trait]
impl Worker for LibraryScannerWorker {
    fn def(&self) -> &WorkerDef {
        &LIBRARY_SCANNER
    }

    async fn perform(&self, job: &Job) -> Outcome {
        match self.scanner.run(&job.args).await {
            Ok(()) => Outcome::Ok,
            Err(reason) => Outcome::Error(reason),
        }
    }
}

/// `Mydia.Jobs.LibraryScanScheduler`: enqueues a jittered scan per due path.
pub struct LibraryScanSchedulerWorker {
    scanner: Scanner,
    jobs: Arc<Jobs>,
}

impl LibraryScanSchedulerWorker {
    pub fn new(scanner: Scanner, jobs: Arc<Jobs>) -> Self {
        Self { scanner, jobs }
    }
}

#[async_trait]
impl Worker for LibraryScanSchedulerWorker {
    fn def(&self) -> &WorkerDef {
        &LIBRARY_SCAN_SCHEDULER
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        let due = match self.scanner.due_paths(self.scanner.clock.now()).await {
            Ok(due) => due,
            Err(e) => return Outcome::Error(e.to_string()),
        };
        if !due.is_empty() {
            tracing::info!(
                "[LibraryScanScheduler] {} library path(s) due for scan",
                due.len()
            );
        }
        for lp in due {
            let job = LIBRARY_SCANNER
                .new_job(json!({"library_path_id": lp.id}))
                .schedule_in(jitter_seconds());
            if let Err(error) = self.jobs.insert(job).await {
                tracing::warn!(library_path_id = %lp.id, %error, "[LibraryScanScheduler] failed to enqueue scan");
            }
        }
        Outcome::Ok
    }
}

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    let scanner = Scanner::from_state(state);
    let mut out: Vec<Arc<dyn Worker>> = vec![Arc::new(LibraryScannerWorker::new(scanner.clone()))];
    if let Some(jobs) = state.services.get::<Jobs>() {
        out.push(Arc::new(LibraryScanSchedulerWorker::new(scanner, jobs)));
    }
    out
}

pub(crate) fn cron() -> Vec<CronEntry> {
    vec![CronEntry::new("*/15 * * * *", LIBRARY_SCAN_SCHEDULER)]
}
