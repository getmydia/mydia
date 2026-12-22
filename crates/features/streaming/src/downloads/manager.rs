//! Offline download transcodes (`Mydia.Downloads.JobManager`,
//! `FfmpegMp4Transcoder`, `Downloads.Transcoding`).
//!
//! A job is one `transcode_jobs` row of type `download`, global per (file,
//! resolution) as the partial unique index makes it: every user asking for
//! the same quality shares one job and one output file. At most
//! [`MAX_CONCURRENT`] ffmpeg processes run; the rest wait in a FIFO queue.
//! `original` transcodes nothing: its job completes at once with the source
//! file as its output, so nothing here may ever delete an `original`
//! job's output.
//!
//! One task owns each running ffmpeg. It drains `-progress`, and kills and
//! reaps the process when told to stop (cancel, shutdown) or when the
//! manager is dropped, then removes the partial output. Cancelling waits for
//! that task before it deletes the row and the finished output, so no
//! process or file outlives the call.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use mydia_events::{Audience, Event, EventBus};
use mydia_library::PlayableFile;
use mydia_media::{ManagedChild, MediaError, Tool, Tools};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, DbErr, EntityTrait as _,
    QueryFilter as _, QueryOrder as _, SqlErr,
};
use serde::Serialize;
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::options::{self, RESOLUTIONS};
use crate::compat::{Hdr, Tonemap};
use crate::entities::transcode_jobs;
use crate::hls::args::{self, AccelInput, Tier};
use crate::hls::hwaccel::{HwAccel, HwCaps, Priority};
use crate::hls::session::hwaccel_failure;

/// Concurrent transcodes (`JobManager`'s `max_concurrent` default).
pub const MAX_CONCURRENT: usize = 2;
/// The error a job interrupted by a restart is marked with.
pub const INTERRUPTED: &str = "interrupted by restart";
/// How often a job's progress is written at most.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);
/// How long an encoder that closed its output may take to exit.
const EXIT_WAIT: Duration = Duration::from_secs(5);

/// `download` rows are what this manager owns.
const TYPE: &str = "download";

/// `$TMPDIR/mydia/transcodes` (`:transcode_cache_dir`'s default
/// `/tmp/mydia/transcodes`).
pub fn default_output_dir() -> PathBuf {
    std::env::temp_dir().join("mydia").join("transcodes")
}

/// A download job changed, was created or was deleted (job lists and the
/// detail page of its file refresh).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DownloadJobUpdated {
    pub id: Uuid,
}

impl Event for DownloadJobUpdated {
    const TOPIC: &'static str = "streaming.job_updated";
    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

/// Why a job could not be created.
#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    /// Not `original`, `1080p`, `720p` or `480p`.
    #[error("invalid resolution")]
    InvalidResolution,
    /// The file has no local path to read from.
    #[error("source file not found")]
    SourceNotFound,
    #[error("database: {0}")]
    Db(#[from] DbErr),
}

/// Where a job is in the manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Running,
    Queued,
}

/// What a transcode needs from its file.
#[derive(Debug, Clone)]
struct Work {
    id: Uuid,
    height: i64,
    input: PathBuf,
    source_codec: Option<String>,
    duration: Option<f64>,
}

struct Running {
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct State {
    active: HashMap<Uuid, Running>,
    queue: VecDeque<Work>,
}

/// Calls [`TranscodeJobs::finished`] when a job's task ends, so a task
/// that panics still gives its slot to the next queued job.
struct Finished {
    jobs: Arc<TranscodeJobs>,
    id: Uuid,
}

impl Drop for Finished {
    fn drop(&mut self) {
        self.jobs.finished(self.id);
    }
}

/// How one encode ended.
enum Outcome {
    Done(PathBuf),
    Failed(String),
    Stopped,
}

/// The download transcodes of this server. Registered in `Services` by the
/// slice; `boot` runs from `Feature::after_start` and `stop_all` from
/// `Feature::stop`.
pub struct TranscodeJobs {
    db: Db,
    events: EventBus,
    clock: Arc<dyn Clock>,
    tools: Option<Tools>,
    hwaccel: Option<HwAccel>,
    dir: PathBuf,
    max: usize,
    state: Mutex<State>,
}

impl std::fmt::Debug for TranscodeJobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranscodeJobs")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TranscodeJobs {
    pub fn new(db: Db, events: EventBus, clock: Arc<dyn Clock>) -> Self {
        Self {
            db,
            events,
            clock,
            tools: None,
            hwaccel: None,
            dir: default_output_dir(),
            max: MAX_CONCURRENT,
            state: Mutex::new(State::default()),
        }
    }

    /// Hands out and takes back hardware encoding slots (background
    /// priority). Without it every job encodes in software.
    #[must_use]
    pub fn with_hwaccel(mut self, hwaccel: HwAccel) -> Self {
        self.hwaccel = Some(hwaccel);
        self
    }

    /// Where outputs are written (default [`default_output_dir`]).
    #[must_use]
    pub fn with_output_dir(mut self, dir: PathBuf) -> Self {
        self.dir = dir;
        self
    }

    /// Uses these tools instead of the ones on `PATH`.
    #[must_use]
    pub fn with_tools(mut self, tools: Tools) -> Self {
        self.tools = Some(tools);
        self
    }

    /// Runs this many transcodes at once (default [`MAX_CONCURRENT`]).
    #[must_use]
    pub fn with_max_concurrent(mut self, max: usize) -> Self {
        self.max = max.max(1);
        self
    }

    /// The output path of job `id`.
    pub fn output_path(&self, id: Uuid) -> PathBuf {
        self.dir.join(format!("{id}.mp4"))
    }

    // ---- rows ----

    /// `Downloads.get_transcode_job/1`, restricted to download jobs.
    pub async fn get(&self, id: Uuid) -> Result<Option<transcode_jobs::Model>, DbErr> {
        transcode_jobs::Entity::find_by_id(DbUuid(id))
            .filter(transcode_jobs::Column::Type.eq(TYPE))
            .one(self.db.conn())
            .await
    }

    /// `list_transcode_jobs_for_media_file/1`: every download job of the
    /// file, newest first.
    pub async fn list_for_file(&self, file: Uuid) -> Result<Vec<transcode_jobs::Model>, DbErr> {
        transcode_jobs::Entity::find()
            .filter(transcode_jobs::Column::MediaFileId.eq(DbUuid(file)))
            .filter(transcode_jobs::Column::Type.eq(TYPE))
            .order_by_desc(transcode_jobs::Column::UpdatedAt)
            .all(self.db.conn())
            .await
    }

    /// The transcodes of `files`, by resolution. An `original` job is the
    /// source file itself, so it is left out.
    pub async fn transcodes_of(&self, files: &[Uuid]) -> Result<Vec<transcode_jobs::Model>, DbErr> {
        let mut found = Vec::new();
        for chunk in files.chunks(500) {
            found.extend(
                transcode_jobs::Entity::find()
                    .filter(
                        transcode_jobs::Column::MediaFileId
                            .is_in(chunk.iter().copied().map(DbUuid)),
                    )
                    .filter(transcode_jobs::Column::Type.eq(TYPE))
                    .filter(transcode_jobs::Column::Resolution.ne("original"))
                    .order_by_desc(transcode_jobs::Column::UpdatedAt)
                    .all(self.db.conn())
                    .await?,
            );
        }
        Ok(found)
    }

    async fn find(
        &self,
        file: Uuid,
        resolution: &str,
    ) -> Result<Option<transcode_jobs::Model>, DbErr> {
        transcode_jobs::Entity::find()
            .filter(transcode_jobs::Column::MediaFileId.eq(DbUuid(file)))
            .filter(transcode_jobs::Column::Resolution.eq(resolution))
            .filter(transcode_jobs::Column::Type.eq(TYPE))
            .one(self.db.conn())
            .await
    }

    /// `get_or_create_job/2`: a concurrent insert of the same pair is the
    /// unique index's conflict, answered with the winner's row.
    async fn get_or_create(
        &self,
        file: Uuid,
        resolution: &str,
    ) -> Result<transcode_jobs::Model, DbErr> {
        if let Some(job) = self.find(file, resolution).await? {
            return Ok(job);
        }
        let at = UtcSeconds::new(self.clock.now());
        let inserted = transcode_jobs::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            media_file_id: Set(DbUuid(file)),
            user_id: Set(None),
            r#type: Set(TYPE.to_owned()),
            status: Set("pending".to_owned()),
            resolution: Set(resolution.to_owned()),
            progress: Set(Some(DbFloat(0.0))),
            output_path: Set(None),
            file_size: Set(None),
            error: Set(None),
            started_at: Set(None),
            completed_at: Set(None),
            last_accessed_at: Set(None),
            inserted_at: Set(at),
            updated_at: Set(at),
        }
        .insert(self.db.conn())
        .await;
        match inserted {
            Ok(job) => {
                self.publish(job.id.0);
                Ok(job)
            }
            Err(error) if matches!(error.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) => {
                self.find(file, resolution).await?.ok_or(error)
            }
            Err(error) => Err(error),
        }
    }

    fn publish(&self, id: Uuid) {
        self.events.publish(DownloadJobUpdated { id });
    }

    /// Updates job `id` (a row already deleted by a cancel is fine) and
    /// announces it.
    async fn update(
        &self,
        id: Uuid,
        columns: Vec<(transcode_jobs::Column, sea_orm::sea_query::SimpleExpr)>,
    ) {
        let at = UtcSeconds::new(self.clock.now());
        let mut query = transcode_jobs::Entity::update_many()
            .col_expr(transcode_jobs::Column::UpdatedAt, Expr::value(at));
        for (column, value) in columns {
            query = query.col_expr(column, value);
        }
        match query
            .filter(transcode_jobs::Column::Id.eq(DbUuid(id)))
            .exec(self.db.conn())
            .await
        {
            Ok(_) => self.publish(id),
            Err(error) => tracing::warn!(job_id = %id, %error, "could not update a download job"),
        }
    }

    async fn mark_transcoding(&self, id: Uuid) {
        let at = UtcSeconds::new(self.clock.now());
        self.update(
            id,
            vec![
                (transcode_jobs::Column::Status, Expr::value("transcoding")),
                (transcode_jobs::Column::StartedAt, Expr::value(at)),
            ],
        )
        .await;
    }

    async fn set_progress(&self, id: Uuid, progress: f64) {
        self.update(
            id,
            vec![
                (transcode_jobs::Column::Status, Expr::value("transcoding")),
                (
                    transcode_jobs::Column::Progress,
                    Expr::value(DbFloat(progress)),
                ),
            ],
        )
        .await;
    }

    /// `complete_job/3`: ready, with its output and size.
    async fn complete(&self, id: Uuid, output: &Path, size: Option<i64>) {
        let at = UtcSeconds::new(self.clock.now());
        let mut columns = vec![
            (transcode_jobs::Column::Status, Expr::value("ready")),
            (transcode_jobs::Column::Progress, Expr::value(DbFloat(1.0))),
            (
                transcode_jobs::Column::OutputPath,
                Expr::value(output.to_string_lossy().into_owned()),
            ),
            (transcode_jobs::Column::CompletedAt, Expr::value(at)),
            (transcode_jobs::Column::LastAccessedAt, Expr::value(at)),
        ];
        if let Some(size) = size {
            columns.push((transcode_jobs::Column::FileSize, Expr::value(size)));
        }
        self.update(id, columns).await;
    }

    async fn fail(&self, id: Uuid, error: &str) {
        self.update(
            id,
            vec![
                (transcode_jobs::Column::Status, Expr::value("failed")),
                (transcode_jobs::Column::Error, Expr::value(error.to_owned())),
            ],
        )
        .await;
    }

    /// `touch_last_accessed/1`.
    pub async fn touch(&self, id: Uuid) {
        let at = UtcSeconds::new(self.clock.now());
        let result = transcode_jobs::Entity::update_many()
            .col_expr(transcode_jobs::Column::LastAccessedAt, Expr::value(at))
            .col_expr(transcode_jobs::Column::UpdatedAt, Expr::value(at))
            .filter(transcode_jobs::Column::Id.eq(DbUuid(id)))
            .exec(self.db.conn())
            .await;
        if let Err(error) = result {
            tracing::warn!(job_id = %id, %error, "could not touch a download job");
        }
    }

    // ---- prepare / cancel ----

    /// `DownloadService.prepare/4` for a file the caller may read: the
    /// existing job of (file, resolution) or a new one, started (or queued)
    /// when it is pending. `original` completes at once with the source
    /// file as its output. Returns the job as it is now.
    pub async fn prepare(
        self: &Arc<Self>,
        file: &PlayableFile,
        resolution: &str,
    ) -> Result<transcode_jobs::Model, PrepareError> {
        if !RESOLUTIONS.contains(&resolution) {
            return Err(PrepareError::InvalidResolution);
        }
        let job = self.get_or_create(file.id, resolution).await?;
        if job.status == "pending" {
            let source = file
                .local_path
                .clone()
                .ok_or(PrepareError::SourceNotFound)?;
            match options::height_of(resolution) {
                // `original`: no transcoding, the source is the output.
                None => {
                    let size = file.size.filter(|size| *size > 0);
                    self.complete(job.id.0, &source, size).await;
                }
                Some(height) => self.enqueue(Work {
                    id: job.id.0,
                    height,
                    input: source,
                    source_codec: file.video_codec.clone(),
                    duration: file.duration,
                }),
            }
        }
        Ok(self.get(job.id.0).await?.unwrap_or(job))
    }

    /// `cancel_transcode_job/1`: stops the job's ffmpeg (or takes it off
    /// the queue), waits until it is gone, then deletes the row and the
    /// output the job made. An output that is a library file (`original`,
    /// or any path in `sources`) is never deleted.
    pub async fn cancel(self: &Arc<Self>, job: &transcode_jobs::Model, sources: &[PathBuf]) {
        let id = job.id.0;
        let running = {
            let mut state = lock(&self.state);
            state.queue.retain(|work| work.id != id);
            state
                .active
                .get_mut(&id)
                .map(|running| (running.stop.take(), running.task.take()))
        };
        if let Some((stop, task)) = running {
            if let Some(stop) = stop {
                let _ = stop.send(());
            }
            if let Some(task) = task {
                let _ = task.await;
            }
        }
        // The job's task may have finished it between the caller's lookup
        // and the stop, so the output path is read again.
        let output = match self.get(id).await {
            Ok(Some(current)) => current.output_path,
            _ => job.output_path.clone(),
        };
        if let Err(error) = transcode_jobs::Entity::delete_by_id(DbUuid(id))
            .exec(self.db.conn())
            .await
        {
            tracing::warn!(job_id = %id, %error, "could not delete a download job");
        }
        if let Some(output) = output.as_deref().map(Path::new)
            && job.resolution != "original"
            && !sources.iter().any(|source| source == output)
        {
            remove_file(output).await;
        }
        self.remove_partial(id).await;
        self.publish(id);
    }

    /// Where a job is in the manager (tests).
    pub fn slot(&self, id: Uuid) -> Option<Slot> {
        let state = lock(&self.state);
        if state.active.contains_key(&id) {
            Some(Slot::Running)
        } else if state.queue.iter().any(|work| work.id == id) {
            Some(Slot::Queued)
        } else {
            None
        }
    }

    async fn remove_partial(&self, id: Uuid) {
        remove_file(&self.output_path(id)).await;
    }

    // ---- queue ----

    fn enqueue(self: &Arc<Self>, work: Work) {
        {
            let mut state = lock(&self.state);
            if state.active.contains_key(&work.id)
                || state.queue.iter().any(|queued| queued.id == work.id)
            {
                return;
            }
            state.queue.push_back(work);
        }
        self.pump();
    }

    /// Starts queued jobs, oldest first, while a slot is free.
    fn pump(self: &Arc<Self>) {
        let mut state = lock(&self.state);
        while state.active.len() < self.max {
            let Some(work) = state.queue.pop_front() else {
                break;
            };
            let id = work.id;
            let (stop, stopped) = oneshot::channel();
            let task = tokio::spawn(Arc::clone(self).run(work, stopped));
            state.active.insert(
                id,
                Running {
                    stop: Some(stop),
                    task: Some(task),
                },
            );
        }
    }

    fn finished(self: &Arc<Self>, id: Uuid) {
        lock(&self.state).active.remove(&id);
        self.pump();
    }

    /// Server shutdown: drops the queue, kills every running ffmpeg and
    /// removes its partial output. Rows stay; the next boot marks them
    /// failed.
    pub async fn stop_all(&self) {
        let running: Vec<Running> = {
            let mut state = lock(&self.state);
            state.queue.clear();
            state.active.drain().map(|(_, running)| running).collect()
        };
        for mut running in running {
            if let Some(stop) = running.stop.take() {
                let _ = stop.send(());
            }
            if let Some(task) = running.task.take() {
                let _ = task.await;
            }
        }
    }

    /// Boot: a job left `pending` or `transcoding` lost its ffmpeg with the
    /// last process. Elixir drops them silently (its queue is in memory and
    /// they stay in those states for good); here they are marked failed
    /// with [`INTERRUPTED`], and their partial outputs removed.
    pub async fn boot(&self) {
        let stale = transcode_jobs::Entity::find()
            .filter(transcode_jobs::Column::Type.eq(TYPE))
            .filter(transcode_jobs::Column::Status.is_in(["pending", "transcoding"]))
            .all(self.db.conn())
            .await;
        let stale = match stale {
            Ok(stale) => stale,
            Err(error) => {
                tracing::warn!(%error, "could not look for interrupted download jobs");
                return;
            }
        };
        for job in &stale {
            self.fail(job.id.0, INTERRUPTED).await;
            self.remove_partial(job.id.0).await;
        }
        if !stale.is_empty() {
            tracing::info!("Marked {} interrupted download jobs failed", stale.len());
        }
    }

    // ---- the transcode ----

    async fn run(self: Arc<Self>, work: Work, mut stop: oneshot::Receiver<()>) {
        let id = work.id;
        // Frees the slot however the task ends, a panic included.
        let _finished = Finished {
            jobs: Arc::clone(&self),
            id,
        };
        self.mark_transcoding(id).await;
        match self.encode(&work, &mut stop).await {
            Outcome::Done(output) => {
                let size = tokio::fs::metadata(&output)
                    .await
                    .ok()
                    .and_then(|m| i64::try_from(m.len()).ok())
                    .filter(|size| *size > 0);
                self.complete(id, &output, size).await;
            }
            Outcome::Failed(error) => {
                tracing::error!(job_id = %id, %error, "download transcode failed");
                self.remove_partial(id).await;
                self.fail(id, &error).await;
            }
            Outcome::Stopped => self.remove_partial(id).await,
        }
    }

    /// The encode, once on the hardware tier a background lease allows and,
    /// when that fails to initialise, once more in software (no window or
    /// segment grid to preserve, unlike HLS).
    async fn encode(&self, work: &Work, stop: &mut oneshot::Receiver<()>) -> Outcome {
        let tools = match &self.tools {
            Some(tools) => tools.clone(),
            None => match Tools::from_env() {
                Ok(tools) => tools,
                Err(error) => return Outcome::Failed(format!("ffmpeg is not available: {error}")),
            },
        };
        let output = self.output_path(work.id);
        if let Err(error) = tokio::fs::create_dir_all(&self.dir).await {
            return Outcome::Failed(format!("could not create {}: {error}", self.dir.display()));
        }
        let mut software = false;
        loop {
            // Held until this attempt ends, so the slot is never leaked.
            let (caps, _lease) = self.hardware(software).await;
            let accel = args::accel_with_preset(
                &caps,
                &AccelInput {
                    source_codec: work.source_codec.as_deref(),
                    hdr: Hdr::default(),
                    tonemap: Tonemap::NONE,
                    max_height: Some(work.height),
                    video_bitrate_kbps: None,
                },
                "medium",
            );
            let hardware = accel.tier != Tier::Software;
            let args = ffmpeg_args(&accel.input, &work.input, &accel.video, &output);
            tracing::info!(job_id = %work.id, tier = accel.tier.name(), "starting a download transcode");
            let mut child = match tools.spawn(Tool::Ffmpeg, &args) {
                Ok(child) => child,
                Err(error) => return Outcome::Failed(format!("could not start ffmpeg: {error}")),
            };
            let status = self.watch(work, &mut child, stop).await;
            let Some(status) = status else {
                reap(&mut child).await;
                return Outcome::Stopped;
            };
            match status {
                Ok(status) if status.success() => return Outcome::Done(output),
                other => {
                    let tail = child.stderr_tail();
                    if hardware && !software && hwaccel_failure(&tail) {
                        tracing::warn!(job_id = %work.id, "download transcode hardware encode failed; restarting in software");
                        if let Some(hwaccel) = &self.hwaccel {
                            hwaccel.report_failure(work.source_codec.as_deref());
                        }
                        // `+empty_moov` wrote the dead attempt's header, and
                        // ffmpeg without `-y` would stop at the overwrite
                        // prompt.
                        remove_file(&output).await;
                        software = true;
                        continue;
                    }
                    return Outcome::Failed(exit_message(&other, &tail));
                }
            }
        }
    }

    async fn hardware(&self, software: bool) -> (HwCaps, Option<crate::hls::hwaccel::Lease>) {
        if !software && let Some(hwaccel) = &self.hwaccel {
            if let Some(lease) = hwaccel.lease(Priority::Background).await {
                return (hwaccel.capabilities().await, Some(lease));
            }
            return (
                HwCaps::software("no hardware slot free for a background job"),
                None,
            );
        }
        (HwCaps::software("software encode"), None)
    }

    /// Drains `-progress` until ffmpeg closes it, writing the job's
    /// progress; `None` when told to stop first.
    async fn watch(
        &self,
        work: &Work,
        child: &mut ManagedChild,
        stop: &mut oneshot::Receiver<()>,
    ) -> Option<Result<std::process::ExitStatus, MediaError>> {
        let mut lines = child.stdout().map(|s| BufReader::new(s).lines());
        let mut last = None::<Instant>;
        loop {
            let line = tokio::select! {
                _ = &mut *stop => return None,
                line = next_line(&mut lines) => line,
            };
            let Some(line) = line else { break };
            if let Some(progress) = progress_of(&line, work.duration)
                && last.is_none_or(|at| at.elapsed() >= PROGRESS_EVERY)
            {
                last = Some(Instant::now());
                self.set_progress(work.id, progress).await;
            }
        }
        tokio::select! {
            _ = &mut *stop => None,
            status = child.wait_with_timeout(EXIT_WAIT) => Some(status),
        }
    }
}

async fn next_line(
    lines: &mut Option<tokio::io::Lines<BufReader<tokio::process::ChildStdout>>>,
) -> Option<String> {
    match lines {
        Some(lines) => lines.next_line().await.ok().flatten(),
        None => std::future::pending().await,
    }
}

/// Kills (if still running) and reaps.
async fn reap(child: &mut ManagedChild) {
    let _ = child.wait_with_timeout(Duration::ZERO).await;
}

async fn remove_file(path: &Path) {
    match tokio::fs::remove_file(path).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "could not remove a download output");
        }
    }
}

/// `build_ffmpeg_args/4`: the accelerator's input flags before `-i`, then
/// its video arguments, AAC at 128k stereo, and fragmented MP4 so the file
/// is playable before it is complete (losing `-movflags` breaks that
/// silently).
fn ffmpeg_args(
    input_flags: &[String],
    input: &Path,
    video: &[String],
    output: &Path,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = input_flags.iter().map(OsString::from).collect();
    args.push("-i".into());
    args.push(input.into());
    args.extend(video.iter().map(OsString::from));
    for flag in [
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-ar",
        "48000",
        "-ac",
        "2",
        "-movflags",
        "+frag_keyframe+empty_moov+default_base_moof",
        "-progress",
        "pipe:1",
        "-f",
        "mp4",
    ] {
        args.push(flag.into());
    }
    args.push(output.into());
    args
}

/// A `-progress` line's fraction of `duration`, below 1 (done is `ready`).
fn progress_of(line: &str, duration: Option<f64>) -> Option<f64> {
    let micros: f64 = line.strip_prefix("out_time_us=")?.trim().parse().ok()?;
    let duration = duration.filter(|d| *d > 0.0)?;
    Some((micros / 1_000_000.0 / duration).clamp(0.0, 0.99))
}

fn exit_message(status: &Result<std::process::ExitStatus, MediaError>, tail: &[String]) -> String {
    let head = match status {
        Ok(status) => format!(
            "FFmpeg exited with status {}",
            status
                .code()
                .map_or_else(|| "unknown".to_owned(), |c| c.to_string())
        ),
        Err(error) => format!("FFmpeg did not exit: {error}"),
    };
    if tail.is_empty() {
        head
    } else {
        format!("{head}\nFFmpeg output:\n{}", tail.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_panicking_job_task_frees_its_slot() {
        let db = mydia_db::harness::TestDb::migrated(mydia_db::Backend::Sqlite).await;
        let jobs = Arc::new(TranscodeJobs::new(
            db.db().clone(),
            EventBus::new(4),
            Arc::new(mydia_core::clock::SystemClock),
        ));
        let id = Uuid::new_v4();
        lock(&jobs.state).active.insert(
            id,
            Running {
                stop: None,
                task: None,
            },
        );
        let guard = Finished {
            jobs: Arc::clone(&jobs),
            id,
        };
        let task = tokio::spawn(async move {
            let _guard = guard;
            panic!("a job task panicked");
        });
        assert!(task.await.unwrap_err().is_panic());
        assert!(!lock(&jobs.state).active.contains_key(&id));
    }

    #[test]
    fn progress_is_a_fraction_below_one() {
        assert_eq!(progress_of("out_time_us=6000000", Some(12.0)), Some(0.5));
        assert_eq!(progress_of("out_time_us=99000000", Some(12.0)), Some(0.99));
        assert_eq!(progress_of("out_time_us=-5", Some(12.0)), Some(0.0));
        assert_eq!(progress_of("out_time_us=6000000", None), None);
        assert_eq!(progress_of("frame=3", Some(12.0)), None);
    }

    #[test]
    fn args_are_elixirs() {
        let args = ffmpeg_args(
            &[],
            Path::new("/in.mkv"),
            &["-c:v".to_owned(), "libx264".to_owned()],
            Path::new("/out.mp4"),
        );
        let args: Vec<_> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args.join(" "),
            "-i /in.mkv -c:v libx264 -c:a aac -b:a 128k -ar 48000 -ac 2 \
             -movflags +frag_keyframe+empty_moov+default_base_moof -progress pipe:1 \
             -f mp4 /out.mp4"
        );
    }
}
