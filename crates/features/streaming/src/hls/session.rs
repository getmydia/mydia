//! One HLS session: its directory, its encoder and where that encoder is
//! (`Mydia.Streaming.HlsSession`, `TranscodeWindow`, and the segment
//! discovery of `FfmpegHlsTranscoder`).
//!
//! Locking: the encoder (`Backend`) sits behind one async mutex. Every
//! change to it (start, relocation, software fallback, shutdown) holds that
//! lock from the decision to the new encoder's spawn, so two requests can
//! never both relocate, and nothing starts an encoder after shutdown has
//! marked the session closed. The window (which segments exist, where the
//! running encoder started) sits behind a plain mutex that is never held
//! across an await; the encoder's runner task writes it, so a relocation
//! that awaits the old runner's exit while holding the encoder lock cannot
//! deadlock against it. Reports carry the generation of the encoder that
//! made them; a relocation bumps it first, so a dying encoder's last
//! reports are dropped. Waiters wake through a `watch` counter bumped on
//! every window change.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use mydia_library::storage::{StorageError, redact_text};
use mydia_library::{Library, PlayableFile};
use mydia_media::{ManagedChild, Tool, Tools};
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use tokio::io::{AsyncBufReadExt as _, BufReader, Lines};
use tokio::process::ChildStdout;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::compat::Tonemap;
use crate::entities::transcode_jobs;
use crate::error::StreamingError;
use crate::hls::args::{self, PlaylistMode, Seek, Tier};
use crate::hls::hwaccel::{HwCaps, Lease};
use crate::hls::manager::SessionOpts;
use crate::hls::plan::{PlanInput, StreamPlan};
use crate::hls::segments::{SEGMENT_SECONDS, SegmentPlan, index_from_name, segment_name};

/// How far past the encoder's last finished segment a request waits rather
/// than relocating (`TranscodeWindow.wait_ahead_segments/0`).
pub const WAIT_AHEAD_SEGMENTS: u32 = 3;
/// The synthetic FULL playlist, written once at start. ffmpeg's own
/// `index.m3u8` (from the resume point, never terminated) sits beside it
/// and is only read for segment discovery.
pub(crate) const FULL_PLAYLIST: &str = "full.m3u8";
/// ffmpeg's playlist.
pub(crate) const FFMPEG_PLAYLIST: &str = "index.m3u8";
/// How long an encoder that closed its output may take to exit.
const EXIT_WAIT: Duration = Duration::from_secs(5);
/// How often the job row's progress is written at most.
const PROGRESS_EVERY: Duration = Duration::from_secs(5);
/// How often a playlist waiter looks at the disk between wake-ups.
const PLAYLIST_RECHECK: Duration = Duration::from_millis(100);

/// What to do about a segment request (`TranscodeWindow.decide/2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    Serve,
    Wait,
    Relocate(u32),
}

/// Where the encoder is (`TranscodeWindow`), plus the generation of the
/// encoder whose reports count.
#[derive(Debug, Clone)]
pub(crate) struct Window {
    available: BTreeSet<u32>,
    first_index: u32,
    last_ready: i64,
    running: bool,
    generation: u64,
}

impl Window {
    fn new(first_index: u32) -> Self {
        Self {
            available: BTreeSet::new(),
            first_index,
            last_ready: i64::from(first_index) - 1,
            running: true,
            generation: 0,
        }
    }

    /// Disk first, so a segment an earlier window wrote is served whatever
    /// the encoder does now.
    pub(crate) fn decide(&self, index: u32) -> Decision {
        if self.available.contains(&index) {
            Decision::Serve
        } else if !self.running || index < self.first_index {
            Decision::Relocate(index)
        } else if i64::from(index) <= self.last_ready + i64::from(WAIT_AHEAD_SEGMENTS) {
            Decision::Wait
        } else {
            Decision::Relocate(index)
        }
    }

    /// Keeps `available`: scrubbing back into a watched region is free.
    fn relocate(&mut self, index: u32) {
        self.first_index = index;
        self.last_ready = i64::from(index) - 1;
        self.running = true;
    }
}

/// How an encoder ended, for the manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Exit {
    /// A hardware encode failed to initialise: retry in software.
    HardwareFailed,
    /// Any other failure: the session ends.
    Failed,
}

/// Told when an encoder of session `id`, generation `generation`, failed.
pub(crate) type ExitHook = Arc<dyn Fn(Uuid, u64, Exit) + Send + Sync>;

/// What a software fallback did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fallback {
    /// The report was stale, or the session is closed.
    Ignored,
    Restarted,
    /// The session already fell back once.
    GiveUp,
}

/// Everything a plan is computed from besides the capabilities, kept so a
/// software fallback can recompute it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PlanParams {
    pub max_bitrate_kbps: Option<i64>,
    /// Already the effective ceiling.
    pub max_height: Option<i64>,
    pub audio_index: Option<usize>,
    pub tonemap: Tonemap,
}

impl PlanParams {
    pub(crate) fn plan(&self, file: &PlayableFile, caps: &HwCaps) -> StreamPlan {
        StreamPlan::new(
            file,
            PlanInput {
                max_bitrate_kbps: self.max_bitrate_kbps,
                max_height: self.max_height,
                audio_index: self.audio_index,
                hw: caps,
                tonemap: &self.tonemap,
            },
        )
    }
}

struct Runner {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

/// The encoder side, behind the session's async lock.
pub(crate) struct Backend {
    runner: Option<Runner>,
    closed: bool,
    pub(crate) plan: StreamPlan,
    lease: Option<Lease>,
    fallbacks: u32,
    start_number: u32,
    seek: Option<Seek>,
    pub(crate) args: Vec<OsString>,
    pub(crate) starts: u32,
}

/// What a new session is made of (the manager decides all of it).
pub(crate) struct Parts {
    pub id: Uuid,
    pub user_id: Uuid,
    pub file: PlayableFile,
    pub opts: SessionOpts,
    pub playlist_mode: PlaylistMode,
    pub segment_plan: Option<SegmentPlan>,
    pub duration: Option<f64>,
    pub effective_start: u64,
    pub dir: PathBuf,
    pub job_id: Uuid,
    pub library: Library,
    pub tools: Tools,
    pub params: PlanParams,
    pub plan: StreamPlan,
    pub lease: Option<Lease>,
    pub start_number: u32,
    pub seek: Option<Seek>,
    pub poll: Duration,
    pub on_exit: ExitHook,
    pub db: Db,
    pub clock: Arc<dyn Clock>,
}

/// One running session.
pub(crate) struct HlsSession {
    pub(crate) id: Uuid,
    pub(crate) user_id: Uuid,
    pub(crate) file: PlayableFile,
    /// As requested: what a later request is matched against.
    pub(crate) opts: SessionOpts,
    /// Effective: FULL only with a known duration.
    pub(crate) playlist_mode: PlaylistMode,
    pub(crate) segment_plan: Option<SegmentPlan>,
    pub(crate) duration: Option<f64>,
    /// Where the stream really begins (the keyframe of a pinned copy, else
    /// where the first encoder started).
    pub(crate) effective_start: u64,
    pub(crate) dir: PathBuf,
    pub(crate) job_id: Uuid,
    pub(crate) started_at: DateTime<Utc>,
    pub(crate) library: Library,
    tools: Tools,
    params: PlanParams,
    poll: Duration,
    on_exit: ExitHook,
    db: Db,
    clock: Arc<dyn Clock>,
    last_activity: Mutex<Instant>,
    /// Where playback last asked for a window of each text track, in seconds.
    subtitle_at: Mutex<HashMap<u32, u64>>,
    last_progress: Mutex<Option<Instant>>,
    window: Mutex<Window>,
    changed: watch::Sender<u64>,
    closed: AtomicBool,
    pub(crate) backend: tokio::sync::Mutex<Backend>,
}

impl std::fmt::Debug for HlsSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HlsSession")
            .field("id", &self.id)
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl HlsSession {
    pub(crate) fn new(parts: Parts) -> Arc<Self> {
        let started_at = parts.clock.now();
        Arc::new(Self {
            id: parts.id,
            user_id: parts.user_id,
            file: parts.file,
            opts: parts.opts,
            playlist_mode: parts.playlist_mode,
            segment_plan: parts.segment_plan,
            duration: parts.duration,
            effective_start: parts.effective_start,
            dir: parts.dir,
            job_id: parts.job_id,
            started_at,
            library: parts.library,
            tools: parts.tools,
            params: parts.params,
            poll: parts.poll,
            on_exit: parts.on_exit,
            db: parts.db,
            clock: parts.clock,
            last_activity: Mutex::new(Instant::now()),
            subtitle_at: Mutex::new(HashMap::new()),
            last_progress: Mutex::new(None),
            window: Mutex::new(Window::new(parts.start_number)),
            changed: watch::channel(0).0,
            closed: AtomicBool::new(false),
            backend: tokio::sync::Mutex::new(Backend {
                runner: None,
                closed: false,
                plan: parts.plan,
                lease: parts.lease,
                fallbacks: 0,
                start_number: parts.start_number,
                seek: parts.seek,
                args: Vec::new(),
                starts: 0,
            }),
        })
    }

    fn window(&self) -> MutexGuard<'_, Window> {
        lock(&self.window)
    }

    fn bump(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    pub(crate) fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// A heartbeat: playlist and segment requests keep the session alive.
    pub(crate) fn touch(&self) {
        *lock(&self.last_activity) = Instant::now();
    }

    /// Notes that text track `index` is being watched at `at_s`.
    pub(crate) fn set_subtitle_at(&self, index: u32, at_s: u64) {
        lock(&self.subtitle_at).insert(index, at_s);
    }

    /// Where text track `index` was last watched, `0` when it was not.
    pub(crate) fn subtitle_at(&self, index: u32) -> u64 {
        lock(&self.subtitle_at).get(&index).copied().unwrap_or(0)
    }

    pub(crate) fn idle_for(&self) -> Duration {
        lock(&self.last_activity).elapsed()
    }

    /// Whether `generation` is the running encoder's.
    pub(crate) fn is_current(&self, generation: u64) -> bool {
        self.window().generation == generation
    }

    /// Starts the first encoder.
    pub(crate) async fn launch(self: &Arc<Self>) -> Result<(), StreamingError> {
        let mut backend = self.backend.lock().await;
        let generation = self.window().generation;
        self.spawn_encoder(&mut backend, generation).await
    }

    /// Ends the session's encoder and removes its directory. `false` when
    /// it had already ended. No encoder starts after this.
    pub(crate) async fn shutdown(&self) -> bool {
        let mut backend = self.backend.lock().await;
        if backend.closed {
            return false;
        }
        backend.closed = true;
        self.closed.store(true, Ordering::SeqCst);
        stop_runner(&mut backend).await;
        backend.lease = None;
        drop(backend);
        self.bump();
        self.remove_dir().await;
        true
    }

    pub(crate) async fn remove_dir(&self) {
        match remove_dir_retrying(&self.dir).await {
            Ok(()) => tracing::info!(session_id = %self.id, "cleaned up HLS session directory"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(dir = %self.dir.display(), %error, "failed to clean up HLS session directory");
            }
        }
    }

    /// `request_segment/2` of a FULL session: the segment's path once it is
    /// on disk, waiting up to `wait` for the encoder, or moving the encoder
    /// to it first when it is too far from where the encoder is.
    pub(crate) async fn request_segment(
        self: &Arc<Self>,
        index: u32,
        wait: Duration,
    ) -> Result<PathBuf, StreamingError> {
        let Some(plan) = self.segment_plan else {
            return Err(StreamingError::NotFound);
        };
        // Past the plan, the encoder would be sent beyond the end of the file.
        if index >= plan.count {
            return Err(StreamingError::NotFound);
        }
        let path = self.dir.join(segment_name(index));
        let mut changes = self.changed.subscribe();
        // Decided and acted on in a task of its own: a client hanging up must
        // not cut a relocation short between stopping one encoder and
        // starting the next.
        let this = Arc::clone(self);
        let serve = tokio::spawn(async move {
            let mut backend = this.backend.lock().await;
            if backend.closed {
                return Err(StreamingError::SessionNotFound);
            }
            let decision = this.window().decide(index);
            match decision {
                Decision::Serve => return Ok(true),
                Decision::Wait => {}
                Decision::Relocate(target) => {
                    tracing::info!(session_id = %this.id, target, "relocating the HLS encoder");
                    this.relocate(&mut backend, target).await;
                }
            }
            Ok(false)
        })
        .await
        .map_err(|e| StreamingError::StartFailed(e.to_string()))??;
        if serve {
            return Ok(path);
        }
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            if self.window().available.contains(&index) {
                return Ok(path);
            }
            if self.closed() {
                return Err(StreamingError::SessionNotFound);
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Err(_) => return Err(StreamingError::SegmentNotReady),
                Ok(Err(_)) => return Err(StreamingError::SessionNotFound),
                Ok(Ok(())) => {}
            }
        }
    }

    /// A WINDOW session's playlist: ffmpeg's own, once it exists, waiting
    /// up to `wait` (`await_ready/2`).
    pub(crate) async fn wait_playlist(&self, wait: Duration) -> Result<PathBuf, StreamingError> {
        let path = self.dir.join(FFMPEG_PLAYLIST);
        let mut changes = self.changed.subscribe();
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            if self.closed() {
                return Err(StreamingError::SessionNotFound);
            }
            if tokio::fs::try_exists(&path).await.unwrap_or(false) {
                return Ok(path);
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(StreamingError::PlaylistTimeout);
            }
            let until = deadline.min(now + PLAYLIST_RECHECK);
            if let Ok(Err(_)) = tokio::time::timeout_at(until, changes.changed()).await {
                return Err(StreamingError::SessionNotFound);
            }
        }
    }

    /// The hardware encode failed: drop the hardware slot, plan in
    /// software and restart where the encoder was, once per session.
    pub(crate) async fn fallback(self: &Arc<Self>, generation: u64) -> Fallback {
        let mut backend = self.backend.lock().await;
        if backend.closed || !self.is_current(generation) {
            return Fallback::Ignored;
        }
        if backend.fallbacks >= 1 {
            return Fallback::GiveUp;
        }
        backend.lease = None;
        let software =
            HwCaps::software("fell back to software after a hardware failure in this session");
        backend.plan = self.params.plan(&self.file, &software);
        backend.fallbacks += 1;
        tracing::warn!(
            session_id = %self.id,
            start_number = backend.start_number,
            "hardware encode failed, restarting in software"
        );
        match self.playlist_mode {
            PlaylistMode::Full => {
                let target = backend.start_number;
                self.relocate(&mut backend, target).await;
            }
            PlaylistMode::Window => {
                let generation = {
                    let mut window = self.window();
                    window.generation += 1;
                    window.running = true;
                    window.generation
                };
                stop_runner(&mut backend).await;
                self.restart(&mut backend, generation).await;
            }
        }
        Fallback::Restarted
    }

    /// Moves the encoder to segment `target` (`relocate/2`), keeping every
    /// segment already on disk. The caller holds the encoder lock.
    async fn relocate(self: &Arc<Self>, backend: &mut Backend, target: u32) {
        let generation = {
            let mut window = self.window();
            window.generation += 1;
            window.relocate(target);
            window.generation
        };
        stop_runner(backend).await;
        backend.start_number = target;
        backend.seek =
            (target > 0).then(|| Seek::Position(u64::from(target) * u64::from(SEGMENT_SECONDS)));
        self.restart(backend, generation).await;
    }

    async fn restart(self: &Arc<Self>, backend: &mut Backend, generation: u64) {
        if let Err(error) = self.spawn_encoder(backend, generation).await {
            tracing::error!(
                session_id = %self.id,
                error = %redact_text(&error.to_string()),
                "failed to restart the HLS encoder"
            );
            self.window().running = false;
        }
        self.bump();
    }

    async fn spawn_encoder(
        self: &Arc<Self>,
        backend: &mut Backend,
        generation: u64,
    ) -> Result<(), StreamingError> {
        // Resolved on every (re)start: a presigned S3 URL expires, and a seek
        // or hardware fallback restarts ffmpeg long after the first one was
        // minted.
        let input = ffmpeg_input(&self.library, &self.file).await?;
        // The previous encoder's playlist would otherwise be read as this
        // one's until it writes its own.
        match tokio::fs::remove_file(self.dir.join(FFMPEG_PLAYLIST)).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let args = args::hls(
            &backend.plan,
            &input,
            &self.dir,
            backend.start_number,
            backend.seek,
            self.playlist_mode,
        );
        let child = self.tools.spawn(Tool::Ffmpeg, &args)?;
        let hardware = backend.plan.tier().is_some_and(|t| t != Tier::Software);
        tracing::info!(
            session_id = %self.id,
            start_number = backend.start_number,
            tier = backend.plan.tier().map_or("copy", Tier::name),
            input = %redact_text(&input),
            "starting the HLS encoder"
        );
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(run(
            Arc::downgrade(self),
            child,
            Watching {
                generation,
                start_number: backend.start_number,
                hardware,
                poll: self.poll,
            },
            stopped,
        ));
        backend.runner = Some(Runner { stop, task });
        backend.args = args;
        backend.starts += 1;
        Ok(())
    }

    /// Reads ffmpeg's playlist and records the segments the encoder of
    /// `generation` has finished.
    async fn poll_playlist(&self, generation: u64, start_number: u32) {
        let Ok(text) = tokio::fs::read_to_string(self.dir.join(FFMPEG_PLAYLIST)).await else {
            return;
        };
        let indices: Vec<u32> = text
            .lines()
            .filter_map(|line| index_from_name(line.trim()))
            .collect();
        // With -hls_list_size 0 a playlist begins at its writer's
        // -start_number; one that begins elsewhere belongs to another
        // encoder (`own_indices/2`).
        if indices.first() != Some(&start_number) {
            return;
        }
        let fresh = {
            let mut window = self.window();
            if window.generation != generation {
                return;
            }
            let mut fresh = false;
            for index in indices {
                fresh |= window.available.insert(index);
                window.last_ready = window.last_ready.max(i64::from(index));
            }
            fresh
        };
        if fresh {
            self.bump();
        }
    }

    /// The encoder of `generation` exited.
    fn encoder_finished(&self, generation: u64) {
        let mut window = self.window();
        if window.generation == generation {
            window.running = false;
        }
        drop(window);
        self.bump();
    }

    /// One `-progress` line: the job row's progress, at most every few
    /// seconds, clamped below 1 (a stream is never done).
    fn progress_line(&self, line: &str) {
        let Some(micros) = line
            .strip_prefix("out_time_us=")
            .and_then(|v| v.trim().parse::<i64>().ok())
        else {
            return;
        };
        let Some(duration) = self.duration.filter(|d| *d > 0.0) else {
            return;
        };
        {
            let mut last = lock(&self.last_progress);
            if last.is_some_and(|at| at.elapsed() < PROGRESS_EVERY) {
                return;
            }
            *last = Some(Instant::now());
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "media times are far below 2^52 microseconds"
        )]
        let mut position = micros as f64 / 1_000_000.0;
        if self.playlist_mode == PlaylistMode::Window {
            // No -copyts: output time starts at the seek point.
            #[expect(clippy::cast_precision_loss, reason = "seconds")]
            {
                position += self.effective_start as f64;
            }
        }
        let progress = (position / duration).clamp(0.0, 0.99);
        let (db, job_id, at) = (
            self.db.clone(),
            self.job_id,
            UtcSeconds::new(self.clock.now()),
        );
        tokio::spawn(async move {
            let result = transcode_jobs::Entity::update_many()
                .col_expr(
                    transcode_jobs::Column::Progress,
                    Expr::value(DbFloat(progress)),
                )
                .col_expr(transcode_jobs::Column::UpdatedAt, Expr::value(at))
                .filter(transcode_jobs::Column::Id.eq(DbUuid(job_id)))
                .exec(db.conn())
                .await;
            if let Err(error) = result {
                tracing::debug!(%error, "could not record stream progress");
            }
        });
    }
}

impl Drop for HlsSession {
    fn drop(&mut self) {
        // Every path ends a session through `shutdown`; this only catches a
        // session dropped half-built.
        if !self.closed.load(Ordering::SeqCst) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// Removes `dir`. Windows refuses to delete a file that is still open, and an
/// ffmpeg installed by Chocolatey is a launcher whose real ffmpeg outlives it
/// by a moment when killed, so there a failure is retried for up to about
/// three seconds.
async fn remove_dir_retrying(dir: &Path) -> std::io::Result<()> {
    let mut delay = Duration::from_millis(25);
    loop {
        match tokio::fs::remove_dir_all(dir).await {
            Err(e)
                if cfg!(windows)
                    && e.kind() != std::io::ErrorKind::NotFound
                    && delay < Duration::from_secs(1) =>
            {
                tokio::time::sleep(delay).await;
                delay = delay.mul_f32(1.5);
            }
            result => return result,
        }
    }
}

async fn stop_runner(backend: &mut Backend) {
    if let Some(runner) = backend.runner.take() {
        let _ = runner.stop.send(());
        let _ = runner.task.await;
    }
}

/// What a runner reports against.
#[derive(Debug, Clone, Copy)]
struct Watching {
    generation: u64,
    start_number: u32,
    hardware: bool,
    poll: Duration,
}

enum Event {
    Stop,
    Line(Option<String>),
    Tick,
}

async fn next_line(lines: &mut Option<Lines<BufReader<ChildStdout>>>) -> Option<String> {
    match lines {
        Some(lines) => lines.next_line().await.ok().flatten(),
        None => std::future::pending().await,
    }
}

/// Owns one ffmpeg process: drains its `-progress` output, polls its
/// playlist for finished segments, and kills and reaps it when told to stop
/// (or when the session drops the stop sender). An exit of its own is
/// reported to the session.
async fn run(
    session: Weak<HlsSession>,
    mut child: ManagedChild,
    watching: Watching,
    mut stop: oneshot::Receiver<()>,
) {
    let mut lines = child.stdout().map(|s| BufReader::new(s).lines());
    let mut tick = tokio::time::interval(watching.poll);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let event = tokio::select! {
            _ = &mut stop => Event::Stop,
            line = next_line(&mut lines) => Event::Line(line),
            _ = tick.tick() => Event::Tick,
        };
        match event {
            Event::Stop => {
                reap(&mut child).await;
                return;
            }
            Event::Tick => {
                if let Some(session) = session.upgrade() {
                    session
                        .poll_playlist(watching.generation, watching.start_number)
                        .await;
                }
            }
            Event::Line(Some(line)) => {
                if let Some(session) = session.upgrade() {
                    session.progress_line(&line);
                }
            }
            Event::Line(None) => break,
        }
    }
    // Output closed: ffmpeg is exiting.
    let exited = tokio::select! {
        _ = &mut stop => None,
        status = child.wait_with_timeout(EXIT_WAIT) => Some(status),
    };
    let Some(status) = exited else {
        reap(&mut child).await;
        return;
    };
    let Some(session) = session.upgrade() else {
        return;
    };
    // A segment finished between the last poll and the exit.
    session
        .poll_playlist(watching.generation, watching.start_number)
        .await;
    session.encoder_finished(watching.generation);
    match status {
        Ok(status) if status.success() => {
            tracing::info!(session_id = %session.id, "HLS encoder finished");
        }
        other => {
            let tail: Vec<String> = child.stderr_tail().iter().map(|l| redact_text(l)).collect();
            tracing::error!(
                session_id = %session.id,
                status = ?other.as_ref().map(ToString::to_string),
                stderr = ?tail,
                "HLS encoder failed"
            );
            let exit = if watching.hardware && hwaccel_failure(&tail) {
                Exit::HardwareFailed
            } else {
                Exit::Failed
            };
            (session.on_exit)(session.id, watching.generation, exit);
        }
    }
}

/// Kills (if still running) and reaps.
async fn reap(child: &mut ManagedChild) {
    let _ = child.wait_with_timeout(Duration::ZERO).await;
}

/// What ffmpeg reads for `file`: its local path when it exists, or a
/// presigned GET URL for an S3-backed file (`Storage.input/1`).
pub(crate) async fn ffmpeg_input(
    library: &Library,
    file: &PlayableFile,
) -> Result<String, StreamingError> {
    let source = library
        .file_source(file)
        .await
        .map_err(|e| input_error(&e))?;
    source.input().await.map_err(|e| input_error(&e))
}

fn input_error(error: &StorageError) -> StreamingError {
    if error.is_not_found() {
        StreamingError::MediaFileNotFound
    } else {
        StreamingError::StartFailed(redact_text(&error.to_string()))
    }
}

/// `FfmpegHlsTranscoder.hwaccel_failure?/1`: ffmpeg's output describes a
/// hardware initialisation failure.
pub(crate) fn hwaccel_failure(lines: &[String]) -> bool {
    lines.iter().any(|line| {
        let line = line.to_lowercase();
        line.contains("failed to initialise vaapi connection")
            || line.contains("no va display found")
            || line.contains("device creation failed")
            || line.contains("for option 'init_hw_device'")
            || line.contains("for option 'hwaccel_device'")
            || line
                .find("failed to open ")
                .and_then(|at| line[at..].find("/dev/dri/").map(|d| at + d))
                .is_some_and(|at| line[at..].contains("permission denied"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_decisions() {
        let mut w = Window::new(0);
        assert_eq!(w.decide(0), Decision::Wait);
        assert_eq!(w.decide(2), Decision::Wait);
        assert_eq!(w.decide(3), Decision::Relocate(3));
        w.available.extend([0, 1]);
        w.last_ready = 1;
        assert_eq!(w.decide(1), Decision::Serve);
        assert_eq!(w.decide(4), Decision::Wait);
        assert_eq!(w.decide(5), Decision::Relocate(5));
        w.relocate(10);
        assert_eq!(w.decide(1), Decision::Serve);
        assert_eq!(w.decide(9), Decision::Relocate(9));
        assert_eq!(w.decide(12), Decision::Wait);
        w.running = false;
        assert_eq!(w.decide(10), Decision::Relocate(10));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_directory_with_a_file_held_open_is_removed_once_released() {
        use std::os::windows::fs::OpenOptionsExt as _;

        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("session");
        std::fs::create_dir(&dir).unwrap();
        let segment = dir.join("segment_00000.ts");
        std::fs::write(&segment, b"ts").unwrap();
        // No FILE_SHARE_DELETE: the file cannot be deleted while this is open.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&segment)
            .unwrap();
        assert!(std::fs::remove_dir_all(&dir).is_err());
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(held);
        });
        remove_dir_retrying(&dir).await.unwrap();
        release.await.unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn hardware_failures_are_recognised() {
        let tail = |s: &str| vec![s.to_owned()];
        assert!(hwaccel_failure(&tail(
            "[AVHWDeviceContext] No VA display found for device /dev/dri/renderD128."
        )));
        assert!(hwaccel_failure(&tail(
            "Failed to open /dev/dri/renderD128: Permission denied"
        )));
        assert!(hwaccel_failure(&tail(
            "Error parsing global options: for option 'init_hw_device': x"
        )));
        assert!(!hwaccel_failure(&tail("Conversion failed!")));
    }
}
