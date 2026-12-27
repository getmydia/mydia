//! The HLS sessions of this server (`Mydia.Streaming.HlsSessionSupervisor`,
//! the session-facing half of `SessionFiles`, `HlsCleanup`).
//!
//! One session per (file, user). A request whose shape matches the running
//! session reuses it; any other replaces it, so a viewer scrubbing, changing
//! quality or language never accumulates encoders. Starts for one (file,
//! user) are serialized by a per-key gate. Every operation that changes a
//! session runs in a task of its own, so a client hanging up mid-way never
//! leaves an encoder, a directory or a job row behind.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use mydia_config::ConfigHandle;
use mydia_core::auth::{Principal, Role};
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use mydia_events::{Audience, Event, EventBus};
use mydia_library::storage::redact_text;
use mydia_library::{Library, PlayableFile};
use mydia_media::Tools;
use mydia_subtitles::image_track::image_dir;
use mydia_subtitles::{FillState, ImageTrackState, Subtitles, SubtitlesError};
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, EntityTrait as _, QueryFilter as _,
};
use serde::Serialize;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::compat::Tonemap;
use crate::entities::transcode_jobs;
use crate::error::StreamingError;
use crate::hls::args::{PlaylistMode, Seek};
use crate::hls::audio;
use crate::hls::files::{self, SessionFile};
use crate::hls::hwaccel::{HwAccel, HwCaps, Priority};
use crate::hls::plan::{StreamPlan, effective_max_height};
use crate::hls::segments::{SEGMENT_SECONDS, SegmentPlan, index_from_name};
use crate::hls::session::{
    Exit, ExitHook, FFMPEG_PLAYLIST, FULL_PLAYLIST, Fallback, HlsSession, Parts, PlanParams,
    ffmpeg_input,
};

/// `config :mydia, :streaming, session_timeout` (`config.exs`: 30 min).
pub const IDLE_TIMEOUT: Duration = Duration::from_mins(30);
/// How often idle sessions are looked for (`schedule_timeout_check/1`).
pub const CHECK_INTERVAL: Duration = Duration::from_secs(30);
/// How long a segment request waits for the encoder: under mpv's 5 s
/// network timeout, so the 503 reaches the player before it gives up.
pub const SEGMENT_WAIT: Duration = Duration::from_secs(4);
/// How long a windowed session's first playlist is waited for.
pub const PLAYLIST_WAIT: Duration = Duration::from_secs(30);
/// The inline ffprobe budget for a file with no recorded duration
/// (`@inline_probe_budget_ms`).
pub const PROBE_BUDGET: Duration = Duration::from_secs(3);
/// Session directories older than this are removed at boot.
pub const STALE_DIR_AGE: Duration = Duration::from_hours(24);
/// How often a running encoder's playlist is read for finished segments.
const POLL: Duration = Duration::from_millis(250);
/// Only these containers seek where the keyframe lookup predicts.
const PINNABLE_CONTAINERS: [&str; 2] = ["mkv", "mp4"];

/// `HLS_COPY` or `TRANSCODE`. Informational, as in Elixir: the plan decides
/// what is copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HlsMode {
    Copy,
    #[default]
    Transcode,
}

impl HlsMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Transcode => "transcode",
        }
    }
}

/// What a session is asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionOpts {
    pub mode: HlsMode,
    /// Total bitrate cap, kbps.
    pub max_bitrate: Option<i64>,
    /// Requested height ceiling (the configured one applies on top).
    pub max_height: Option<i64>,
    /// Seconds.
    pub start_position: u64,
    /// Requested; FULL degrades to WINDOW when the duration is unknown.
    pub playlist_mode: PlaylistMode,
    /// The viewer's resolved audio language list (`show_audio_language`);
    /// `None` or empty defers to `streaming.audio_language`.
    pub audio_override: Option<Vec<String>>,
}

impl Default for SessionOpts {
    fn default() -> Self {
        Self {
            mode: HlsMode::Transcode,
            max_bitrate: None,
            max_height: None,
            start_position: 0,
            playlist_mode: PlaylistMode::Window,
            audio_override: None,
        }
    }
}

/// Idle and polling timings; overridable for tests.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// A session with no request for this long ends.
    pub idle: Duration,
    /// How often idle sessions are looked for.
    pub check_interval: Duration,
    /// How often an encoder's playlist is read.
    pub poll: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            idle: IDLE_TIMEOUT,
            check_interval: CHECK_INTERVAL,
            poll: POLL,
        }
    }
}

/// A session as its owner sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub id: Uuid,
    pub file_id: Uuid,
    pub mode: HlsMode,
    /// Effective.
    pub playlist_mode: PlaylistMode,
    pub duration: Option<f64>,
    /// As requested when the session started.
    pub start_position: u64,
    /// Where the stream really begins: the keyframe of a pinned copy, else
    /// where the first encoder started.
    pub effective_start_position: u64,
    /// This call started the session (else it reused a running one).
    pub started: bool,
}

/// A session for the dashboard.
#[derive(Debug, Clone)]
pub struct SessionSummary {
    pub id: Uuid,
    pub file_id: Uuid,
    pub user_id: Uuid,
    pub job_id: Uuid,
    pub mode: HlsMode,
    pub playlist_mode: PlaylistMode,
    pub duration: Option<f64>,
    pub started_at: DateTime<Utc>,
    pub idle_for: Duration,
    pub plan: StreamPlan,
}

/// A session started (dashboard refresh).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionStarted {
    pub id: Uuid,
}

/// A session's plan changed (software fallback).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionUpdated {
    pub id: Uuid,
}

/// A session ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionEnded {
    pub id: Uuid,
}

impl Event for SessionStarted {
    const TOPIC: &'static str = "streaming.session_started";
    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

impl Event for SessionUpdated {
    const TOPIC: &'static str = "streaming.session_updated";
    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

impl Event for SessionEnded {
    const TOPIC: &'static str = "streaming.session_ended";
    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// HLS sessions one user may have at once. Each runs an ffmpeg, and an idle
/// one lives for 30 minutes, so without a limit one account (or one media
/// token) could start an encoder for every file it can see.
pub const MAX_USER_SESSIONS: usize = 8;

type Key = (Uuid, Uuid);
type Gate = tokio::sync::Mutex<()>;

#[derive(Default)]
struct Registry {
    by_id: HashMap<Uuid, Arc<HlsSession>>,
    by_key: HashMap<Key, Uuid>,
}

/// The HLS sessions of this server, registered in `Services` by the slice.
/// Its reaper runs from `Feature::start`, boot cleanup from `after_start`,
/// and `stop_all` from `stop`.
pub struct HlsManager {
    db: Db,
    events: EventBus,
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    hwaccel: Option<HwAccel>,
    base_dir: PathBuf,
    timeouts: Timeouts,
    registry: Mutex<Registry>,
    gates: Mutex<HashMap<Key, Weak<Gate>>>,
    /// Revoked, refused and excess sessions still being torn down.
    teardowns: Mutex<JoinSet<()>>,
}

impl std::fmt::Debug for HlsManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HlsManager")
            .field("base_dir", &self.base_dir)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `fut` to completion in its own task, whatever happens to the caller.
async fn detached<T: Send + 'static>(
    fut: impl Future<Output = T> + Send + 'static,
) -> Result<T, StreamingError> {
    tokio::spawn(fut)
        .await
        .map_err(|e| StreamingError::StartFailed(e.to_string()))
}

/// `std::env::temp_dir()/mydia-hls`.
pub fn default_base_dir() -> PathBuf {
    std::env::temp_dir().join("mydia-hls")
}

impl HlsManager {
    pub fn new(db: Db, events: EventBus, config: ConfigHandle, clock: Arc<dyn Clock>) -> Self {
        Self {
            db,
            events,
            config,
            clock,
            hwaccel: None,
            base_dir: default_base_dir(),
            timeouts: Timeouts::default(),
            registry: Mutex::new(Registry::default()),
            gates: Mutex::new(HashMap::new()),
            teardowns: Mutex::new(JoinSet::new()),
        }
    }

    /// Leases hardware slots from `hwaccel` (without one, every session
    /// encodes in software).
    #[must_use]
    pub fn with_hwaccel(mut self, hwaccel: HwAccel) -> Self {
        self.hwaccel = Some(hwaccel);
        self
    }

    /// Session directories go under `dir` instead of [`default_base_dir`].
    #[must_use]
    pub fn with_base_dir(mut self, dir: PathBuf) -> Self {
        self.base_dir = dir;
        self
    }

    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Starts a session of `file` (already authorized for `p`), or reuses
    /// the caller's running one when it can serve the request
    /// (`HlsSessionSupervisor.start_session/4`).
    pub async fn start(
        self: &Arc<Self>,
        p: &Principal,
        file: &PlayableFile,
        opts: SessionOpts,
    ) -> Result<SessionInfo, StreamingError> {
        self.start_if(p, file, opts, std::future::ready(true)).await
    }

    /// [`Self::start`], ending the session again when `allowed`, awaited once
    /// it is registered, is false. That happens even when the caller has gone
    /// away, and before the start ends any other session of the user.
    pub(crate) async fn start_if(
        self: &Arc<Self>,
        p: &Principal,
        file: &PlayableFile,
        opts: SessionOpts,
        allowed: impl Future<Output = bool> + Send + 'static,
    ) -> Result<SessionInfo, StreamingError> {
        let (this, user_id, file) = (Arc::clone(self), p.user_id, file.clone());
        detached(async move { this.start_or_reuse(user_id, file, opts, allowed).await }).await?
    }

    async fn start_or_reuse(
        self: Arc<Self>,
        user_id: Uuid,
        file: PlayableFile,
        opts: SessionOpts,
        allowed: impl Future<Output = bool> + Send,
    ) -> Result<SessionInfo, StreamingError> {
        let key = (file.id, user_id);
        let gate = self.gate(key);
        let _held = gate.lock().await;
        let existing = {
            let registry = lock(&self.registry);
            registry
                .by_key
                .get(&key)
                .and_then(|id| registry.by_id.get(id))
                .cloned()
        };
        if let Some(existing) = existing {
            if !existing.closed() && matches(&existing, &opts) {
                existing.touch();
                self.end_unless(&existing, allowed).await?;
                return Ok(info(&existing, false));
            }
            tracing::info!(session_id = %existing.id, "replacing an HLS session that cannot serve the request");
            self.end_session(&existing).await;
        }
        // One new session per user at a time (always taken after the file's
        // gate), so a burst of starts cannot run more encoders than the limit
        // allows before the first excess one is ended.
        let user_gate = self.gate((Uuid::nil(), user_id));
        let _starting = user_gate.lock().await;
        let session = self.launch(user_id, file, opts).await?;
        {
            let mut registry = lock(&self.registry);
            registry.by_key.insert(key, session.id);
            registry.by_id.insert(session.id, Arc::clone(&session));
        }
        self.end_unless(&session, allowed).await?;
        self.end_excess(user_id, session.id).await;
        self.events.publish(SessionStarted { id: session.id });
        crate::playback::publish_started(&self.events, user_id, &session.file);
        Ok(info(&session, true))
    }

    /// Ends `session` and refuses the start when `allowed` is false.
    async fn end_unless(
        self: &Arc<Self>,
        session: &Arc<HlsSession>,
        allowed: impl Future<Output = bool> + Send,
    ) -> Result<(), StreamingError> {
        if allowed.await {
            return Ok(());
        }
        let _ = self.spawn_teardown(session).await;
        Err(StreamingError::MediaFileNotFound)
    }

    /// Ends the user's least recently used sessions over
    /// [`MAX_USER_SESSIONS`], never `newest`.
    async fn end_excess(self: &Arc<Self>, user_id: Uuid, newest: Uuid) {
        let mut others: Vec<Arc<HlsSession>> = lock(&self.registry)
            .by_id
            .values()
            .filter(|s| s.user_id == user_id && s.id != newest)
            .cloned()
            .collect();
        others.sort_by_key(|s| s.idle_for());
        let excess = others.split_off(others.len().min(MAX_USER_SESSIONS - 1));
        // Unregistered before the first teardown is awaited, so no request
        // is handed a session that is about to end.
        let ending: Vec<_> = excess
            .iter()
            .map(|session| {
                tracing::info!(session_id = %session.id, %user_id, "ending an HLS session: the user has too many");
                self.spawn_teardown(session)
            })
            .collect();
        for ended in ending {
            let _ = ended.await;
        }
    }

    /// Builds a session: its directory, plan, job row and first encoder.
    /// Undoes all of it when the encoder does not start.
    async fn launch(
        self: &Arc<Self>,
        user_id: Uuid,
        file: PlayableFile,
        opts: SessionOpts,
    ) -> Result<Arc<HlsSession>, StreamingError> {
        let (library, input) = self.session_input(&file).await?;
        let tools = Tools::from_env()?;
        let duration = match file.duration {
            Some(d) => Some(d),
            None => probe_duration(&tools, &input).await,
        };
        let segment_plan = match opts.playlist_mode {
            PlaylistMode::Full => duration.and_then(SegmentPlan::build),
            PlaylistMode::Window => None,
        };
        let playlist_mode = if segment_plan.is_some() {
            PlaylistMode::Full
        } else {
            PlaylistMode::Window
        };

        let config = self.config.current();
        let (configured, prefer_default) = audio::configured(&config);
        let audio_index = audio::select(
            &file,
            opts.audio_override.as_deref(),
            None,
            &configured,
            prefer_default,
        );
        let params = PlanParams {
            max_bitrate_kbps: opts.max_bitrate,
            max_height: effective_max_height(&config, opts.max_height),
            audio_index,
            tonemap: Tonemap::current(),
        };
        // Only an encode ever reaches the hardware, so only an encode leases
        // a slot; it is held for the whole session, across relocations.
        let software = HwCaps::software("no hardware slot free for playback");
        let encodes = params.plan(&file, &software).encode_video;
        let (caps, lease) = match (&self.hwaccel, encodes) {
            (Some(hw), true) => match hw.lease(Priority::Playback).await {
                Some(lease) => (hw.capabilities().await, Some(lease)),
                None => (software, None),
            },
            _ => (software, None),
        };
        let plan = params.plan(&file, &caps);

        let (start_number, seek, effective_start) =
            starting_point(segment_plan, &opts, &tools, &file, &input, &plan).await;

        let id = Uuid::new_v4();
        let dir = self.base_dir.join(id.to_string());
        tokio::fs::create_dir_all(&dir).await?;
        if let Some(segments) = segment_plan
            && let Err(error) = tokio::fs::write(dir.join(FULL_PLAYLIST), segments.playlist()).await
        {
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return Err(error.into());
        }
        let job_id = match self.insert_job(&file, user_id).await {
            Ok(job_id) => job_id,
            Err(error) => {
                let _ = tokio::fs::remove_dir_all(&dir).await;
                return Err(error.into());
            }
        };
        tracing::info!(
            session_id = %id, file_id = %file.id, %user_id, mode = opts.mode.as_str(),
            ?playlist_mode, "starting HLS session"
        );
        let session = HlsSession::new(Parts {
            id,
            user_id,
            file,
            opts,
            playlist_mode,
            segment_plan,
            duration,
            effective_start,
            dir,
            job_id,
            library,
            tools,
            params,
            plan,
            lease,
            start_number,
            seek,
            poll: self.timeouts.poll,
            on_exit: self.exit_hook(),
            db: self.db.clone(),
            clock: self.clock.clone(),
        });
        if let Err(error) = session.launch().await {
            tracing::error!(
                session_id = %id,
                error = %redact_text(&error.to_string()),
                "failed to start the HLS encoder"
            );
            session.shutdown().await;
            self.delete_job(job_id).await;
            return Err(error);
        }
        Ok(session)
    }

    /// The library over the current config (storage backends included) and
    /// what ffmpeg reads for `file`.
    async fn session_input(
        &self,
        file: &PlayableFile,
    ) -> Result<(Library, String), StreamingError> {
        let library = Library::from_parts(
            self.db.clone(),
            self.clock.clone(),
            self.events.clone(),
            &self.config,
        );
        let input = ffmpeg_input(&library, file).await?;
        Ok((library, input))
    }

    fn exit_hook(self: &Arc<Self>) -> ExitHook {
        let manager = Arc::downgrade(self);
        Arc::new(move |id, generation, exit| {
            let manager = manager.clone();
            tokio::spawn(async move {
                if let Some(manager) = manager.upgrade() {
                    manager.encoder_failed(id, generation, exit).await;
                }
            });
        })
    }

    /// An encoder failed: a hardware failure retries once in software;
    /// anything else ends the session (its encoder is its life).
    async fn encoder_failed(&self, id: Uuid, generation: u64, exit: Exit) {
        let Some(session) = lock(&self.registry).by_id.get(&id).cloned() else {
            return;
        };
        let give_up = match exit {
            Exit::HardwareFailed => {
                if let Some(hw) = &self.hwaccel {
                    hw.report_failure(session.file.video_codec.as_deref());
                }
                match session.fallback(generation).await {
                    Fallback::Restarted => {
                        self.events.publish(SessionUpdated { id });
                        false
                    }
                    Fallback::Ignored => false,
                    Fallback::GiveUp => {
                        tracing::error!(session_id = %id, "hardware fallback already used; giving up");
                        true
                    }
                }
            }
            Exit::Failed => session.is_current(generation),
        };
        if give_up {
            self.end_session(&session).await;
        }
    }

    /// The caller's session `sid`, as a heartbeat (`get_info/1`).
    pub fn get(&self, p: &Principal, sid: Uuid) -> Option<SessionInfo> {
        let session = self.owned(p, sid)?;
        session.touch();
        Some(info(&session, false))
    }

    /// Ends the caller's session `sid`: kills its encoder, removes its
    /// directory and job row. `false` when there is no such session.
    pub async fn end(self: &Arc<Self>, p: &Principal, sid: Uuid) -> bool {
        let Some(session) = self.owned(p, sid) else {
            return false;
        };
        let this = Arc::clone(self);
        let _ = detached(async move { this.end_session(&session).await }).await;
        true
    }

    /// Every session, for the dashboard.
    pub async fn list(&self) -> Vec<SessionSummary> {
        let sessions: Vec<Arc<HlsSession>> = lock(&self.registry).by_id.values().cloned().collect();
        let mut out = Vec::with_capacity(sessions.len());
        for s in sessions {
            let plan = s.backend.lock().await.plan.clone();
            out.push(SessionSummary {
                id: s.id,
                file_id: s.file.id,
                user_id: s.user_id,
                job_id: s.job_id,
                mode: s.opts.mode,
                playlist_mode: s.playlist_mode,
                duration: s.duration,
                started_at: s.started_at,
                idle_for: s.idle_for(),
                plan,
            });
        }
        out.sort_by_key(|s| s.started_at);
        out
    }

    /// How many sessions run in `mode`, for the metrics.
    pub(crate) fn count(&self, mode: HlsMode) -> u64 {
        let registry = lock(&self.registry);
        let running = registry.by_id.values().filter(|s| s.opts.mode == mode);
        running.map(|_| 1).sum()
    }

    /// What `name` means inside the caller's session `sid`
    /// (`SessionFiles.resolve/3`), heartbeating it. `index.m3u8` is the
    /// FULL playlist, or ffmpeg's once it exists (waiting up to `wait`);
    /// a FULL segment waits up to `wait` for the encoder or moves it;
    /// `subs_*` files are materialized (a window anew each time); anything
    /// else is a file in the session directory.
    pub async fn resolve(
        &self,
        p: &Principal,
        sid: Uuid,
        name: &str,
        wait: Duration,
    ) -> Result<SessionFile, StreamingError> {
        let session = self.owned(p, sid).ok_or(StreamingError::SessionNotFound)?;
        session.touch();
        if name == FFMPEG_PLAYLIST {
            let path = match session.playlist_mode {
                PlaylistMode::Full => session.dir.join(FULL_PLAYLIST),
                PlaylistMode::Window => session.wait_playlist(wait).await?,
            };
            return Ok(SessionFile::new(path, name));
        }
        if session.playlist_mode == PlaylistMode::Full
            && let Some(index) = index_from_name(name)
        {
            let path = session.request_segment(index, wait).await?;
            return Ok(SessionFile::new(path, name));
        }
        self.session_file(&session, name).await
    }

    /// A file under a track directory of the caller's session (the
    /// variant routes, kept for layouts with per-track directories):
    /// `track/name`, else `name` at the top for a segment.
    pub async fn resolve_track(
        &self,
        p: &Principal,
        sid: Uuid,
        track: &str,
        name: &str,
    ) -> Result<SessionFile, StreamingError> {
        let session = self.owned(p, sid).ok_or(StreamingError::SessionNotFound)?;
        session.touch();
        let nested = files::safe_path(&session.dir, &format!("{track}/{name}"))
            .ok_or(StreamingError::PathTraversal)?;
        if name == FFMPEG_PLAYLIST {
            return if is_file(&nested).await {
                Ok(SessionFile::new(nested, name))
            } else {
                Err(StreamingError::VariantNotFound)
            };
        }
        let flat = files::safe_path(&session.dir, name).ok_or(StreamingError::PathTraversal)?;
        for path in [nested, flat] {
            if !files::is_live_subtitle(&path) && is_file(&path).await {
                return Ok(SessionFile::new(path, name));
            }
        }
        Err(StreamingError::NotFound)
    }

    async fn session_file(
        &self,
        session: &HlsSession,
        name: &str,
    ) -> Result<SessionFile, StreamingError> {
        if let Some(file) = self.subtitle_file(session, name).await? {
            return Ok(file);
        }
        let path = files::safe_path(&session.dir, name).ok_or(StreamingError::PathTraversal)?;
        if !files::is_live_subtitle(&path) && is_file(&path).await {
            Ok(SessionFile::new(path, name))
        } else {
            Err(StreamingError::NotFound)
        }
    }

    /// The subtitle file `name` stands for, `None` when it is no subtitle
    /// name.
    async fn subtitle_file(
        &self,
        session: &HlsSession,
        name: &str,
    ) -> Result<Option<SessionFile>, StreamingError> {
        let subtitles = Subtitles::new(self.db.clone())
            .with_clock(self.clock.clone())
            .with_library(session.library.clone());
        if let Some(index) = files::image_subtitle_index(name) {
            return match subtitles
                .image_track(&session.file, index, &image_dir(&session.file))
                .await
            {
                ImageTrackState::Ready(path) => Ok(Some(SessionFile::new(path, name))),
                ImageTrackState::Pending => Err(StreamingError::SubtitlePending),
                ImageTrackState::Failed => Err(StreamingError::SubtitleFailed),
            };
        }
        let result = if let Some((index, at_s)) = files::window_subtitle(name) {
            session.set_subtitle_at(index, at_s);
            window_file(&subtitles, session, index, at_s).await
        } else if let Some(index) = files::full_subtitle(name) {
            full_file(&subtitles, session, index).await
        } else if let Some(track) = files::text_subtitle_track(name) {
            subtitles
                .session_vtt(&session.file, track, &session.dir)
                .await
                .map_err(subtitle_error)
        } else {
            return Ok(None);
        };
        if session.closed() {
            // The extraction may have recreated the directory of a session
            // that ended meanwhile.
            session.remove_dir().await;
            return Err(StreamingError::SessionNotFound);
        }
        result.map(|path| Some(SessionFile::new(path, name)))
    }

    /// Ends every session idle for the idle timeout or longer. Returns how
    /// many ended.
    pub async fn reap(&self) -> usize {
        let idle: Vec<Arc<HlsSession>> = lock(&self.registry)
            .by_id
            .values()
            .filter(|s| s.idle_for() >= self.timeouts.idle)
            .cloned()
            .collect();
        for session in &idle {
            tracing::info!(session_id = %session.id, "HLS session inactive, terminating");
            self.end_session(session).await;
        }
        idle.len()
    }

    /// Runs [`reap`](Self::reap) every check interval while the manager lives.
    pub fn spawn_reaper(self: &Arc<Self>) {
        let manager = Arc::downgrade(self);
        let every = self.timeouts.check_interval;
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                manager.reap().await;
            }
        });
    }

    /// Ends each of `user_id`'s sessions whose file `keep` rejects
    /// (`HlsSessionSupervisor.stop_user_sessions/2`). Returns how many ended.
    /// They stop being served at once; their encoders and files go in tasks
    /// of their own, so a slow removal delays no other revocation.
    pub async fn stop_user_sessions<F, Fut>(self: &Arc<Self>, user_id: Uuid, keep: F) -> usize
    where
        F: Fn(Uuid) -> Fut,
        Fut: Future<Output = bool>,
    {
        let sessions: Vec<Arc<HlsSession>> = lock(&self.registry)
            .by_id
            .values()
            .filter(|s| s.user_id == user_id)
            .cloned()
            .collect();
        let mut ended = 0;
        for session in &sessions {
            if !keep(session.file.id).await {
                tracing::info!(session_id = %session.id, "HLS session no longer allowed, terminating");
                drop(self.spawn_teardown(session));
                ended += 1;
            }
        }
        ended
    }

    /// Unregisters `session` and ends it in a task that [`Self::stop_all`]
    /// waits for. The receiver resolves once it has ended.
    fn spawn_teardown(self: &Arc<Self>, session: &Arc<HlsSession>) -> oneshot::Receiver<()> {
        let (done, ended) = oneshot::channel();
        // Locked first: `stop_all` finds the session in the registry or its
        // teardown here, never neither.
        let mut teardowns = lock(&self.teardowns);
        self.unregister(session);
        let (this, session) = (Arc::clone(self), Arc::clone(session));
        while teardowns.try_join_next().is_some() {}
        teardowns.spawn(async move {
            this.end_session(&session).await;
            let _ = done.send(());
        });
        ended
    }

    /// Ends every session and finishes the teardowns under way (server
    /// shutdown).
    pub async fn stop_all(&self) {
        let all: Vec<Arc<HlsSession>> = lock(&self.registry).by_id.values().cloned().collect();
        for session in &all {
            self.end_session(session).await;
        }
        let mut teardowns = std::mem::take(&mut *lock(&self.teardowns));
        while teardowns.join_next().await.is_some() {}
    }

    /// Boot cleanup (`Application.cleanup_stale_hls_sessions/0`): removes
    /// session directories older than a day and every `transcode_jobs` row
    /// of type `stream`, `direct` or `remux` (no session survives a restart;
    /// Elixir leaves `remux` rows behind, a deliberate fix).
    pub async fn boot_cleanup(&self) {
        let removed = remove_stale_dirs(&self.base_dir, SystemTime::now()).await;
        if removed > 0 {
            tracing::info!("Cleaned up {removed} stale HLS session directories");
        }
        let deleted = transcode_jobs::Entity::delete_many()
            .filter(transcode_jobs::Column::Type.is_in(["stream", "direct", "remux"]))
            .exec(self.db.conn())
            .await;
        if let Err(error) = deleted {
            tracing::warn!(%error, "could not delete leftover streaming jobs");
        }
    }

    /// Unregisters `session`, kills its encoder, removes its directory and
    /// job row, and announces the end. Safe to call twice.
    async fn end_session(&self, session: &Arc<HlsSession>) {
        self.unregister(session);
        if session.shutdown().await {
            self.delete_job(session.job_id).await;
            tracing::info!(session_id = %session.id, "terminated HLS session");
            self.events.publish(SessionEnded { id: session.id });
        }
    }

    /// Requests no longer find `session` after this.
    fn unregister(&self, session: &HlsSession) {
        let mut registry = lock(&self.registry);
        registry.by_id.remove(&session.id);
        let key = (session.file.id, session.user_id);
        if registry.by_key.get(&key) == Some(&session.id) {
            registry.by_key.remove(&key);
        }
    }

    fn owned(&self, p: &Principal, sid: Uuid) -> Option<Arc<HlsSession>> {
        lock(&self.registry)
            .by_id
            .get(&sid)
            .filter(|s| s.user_id == p.user_id && !s.closed())
            .cloned()
    }

    fn gate(&self, key: Key) -> Arc<Gate> {
        let mut gates = lock(&self.gates);
        gates.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = gates.get(&key).and_then(Weak::upgrade) {
            return existing;
        }
        let fresh = Arc::new(Gate::new(()));
        gates.insert(key, Arc::downgrade(&fresh));
        fresh
    }

    async fn insert_job(&self, file: &PlayableFile, user_id: Uuid) -> Result<Uuid, sea_orm::DbErr> {
        let job_id = Uuid::new_v4();
        let at = UtcSeconds::new(self.clock.now());
        // Informational only.
        let resolution = file
            .resolution
            .as_deref()
            .filter(|r| matches!(*r, "1080p" | "720p" | "480p"))
            .unwrap_or("original");
        transcode_jobs::ActiveModel {
            id: Set(DbUuid(job_id)),
            media_file_id: Set(DbUuid(file.id)),
            user_id: Set(Some(DbUuid(user_id))),
            r#type: Set("stream".to_owned()),
            status: Set("transcoding".to_owned()),
            resolution: Set(resolution.to_owned()),
            progress: Set(Some(DbFloat(0.0))),
            output_path: Set(None),
            file_size: Set(None),
            error: Set(None),
            started_at: Set(Some(at)),
            completed_at: Set(None),
            last_accessed_at: Set(None),
            inserted_at: Set(at),
            updated_at: Set(at),
        }
        .insert(self.db.conn())
        .await?;
        Ok(job_id)
    }

    async fn delete_job(&self, job_id: Uuid) {
        if let Err(error) = transcode_jobs::Entity::delete_by_id(DbUuid(job_id))
            .exec(self.db.conn())
            .await
        {
            tracing::warn!(%job_id, %error, "could not delete a stream job");
        }
    }

    /// The running encoder's arguments (tests).
    #[doc(hidden)]
    pub async fn backend_args(&self, sid: Uuid) -> Option<Vec<String>> {
        let session = lock(&self.registry).by_id.get(&sid).cloned()?;
        let backend = session.backend.lock().await;
        Some(
            backend
                .args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
        )
    }

    /// How many encoders the session has started (tests).
    #[doc(hidden)]
    pub async fn backend_starts(&self, sid: Uuid) -> Option<u32> {
        let session = lock(&self.registry).by_id.get(&sid).cloned()?;
        Some(session.backend.lock().await.starts)
    }

    /// The session's directory (tests).
    #[doc(hidden)]
    pub fn session_dir(&self, sid: Uuid) -> Option<PathBuf> {
        lock(&self.registry).by_id.get(&sid).map(|s| s.dir.clone())
    }
}

/// `session_matches?/2`: the same requested shape, and either a FULL
/// session (it moves its encoder anywhere) or the same offset.
fn matches(session: &HlsSession, request: &SessionOpts) -> bool {
    let running = &session.opts;
    let audio = |a: &Option<Vec<String>>| a.clone().filter(|l| !l.is_empty());
    running.playlist_mode == request.playlist_mode
        && running.max_bitrate == request.max_bitrate
        && running.max_height == request.max_height
        && audio(&running.audio_override) == audio(&request.audio_override)
        && (session.playlist_mode == PlaylistMode::Full
            || running.start_position == request.start_position)
}

fn info(session: &HlsSession, started: bool) -> SessionInfo {
    SessionInfo {
        id: session.id,
        file_id: session.file.id,
        mode: session.opts.mode,
        playlist_mode: session.playlist_mode,
        duration: session.duration,
        start_position: session.opts.start_position,
        effective_start_position: session.effective_start,
        started,
    }
}

/// Writes the cues around `at_s` to the session directory. Extracted again for
/// every request: the track's offset may have changed since the last one.
async fn window_file(
    subtitles: &Subtitles,
    session: &HlsSession,
    index: u32,
    at_s: u64,
) -> Result<PathBuf, StreamingError> {
    let body = subtitles
        .window_vtt(&session.file, index, at_s)
        .await
        .map_err(subtitle_error)?;
    let path = session.dir.join(format!("subs_{index}.at_{at_s}.vtt"));
    let tmp = path.with_extension(format!("tmp-{}", Uuid::new_v4()));
    let written = async {
        tokio::fs::write(&tmp, body).await?;
        tokio::fs::rename(&tmp, &path).await
    }
    .await;
    if let Err(error) = written {
        let _ = tokio::fs::remove_file(&tmp).await;
        tracing::warn!(session_id = %session.id, %error, "could not write a subtitle window");
        return Err(StreamingError::SubtitleFailed);
    }
    Ok(path)
}

/// The whole track in the subtitle cache, never copied to the session: its
/// path changes with the track's offset.
async fn full_file(
    subtitles: &Subtitles,
    session: &HlsSession,
    index: u32,
) -> Result<PathBuf, StreamingError> {
    match subtitles
        .full_vtt(&session.file, index, session.subtitle_at(index))
        .await
        .map_err(subtitle_error)?
    {
        FillState::Ready(path) => Ok(path),
        FillState::Pending => Err(StreamingError::SubtitlePending),
        FillState::Failed => Err(StreamingError::SubtitleFailed),
    }
}

fn subtitle_error(error: SubtitlesError) -> StreamingError {
    match error {
        SubtitlesError::ImageSubtitle => StreamingError::ImageSubtitle,
        SubtitlesError::Extraction(_) => StreamingError::SubtitleFailed,
        error => {
            let error = redact_text(&error.to_string());
            tracing::warn!(%error, "session subtitle unavailable");
            StreamingError::NotFound
        }
    }
}

async fn is_file(path: &Path) -> bool {
    tokio::fs::metadata(path).await.is_ok_and(|m| m.is_file())
}

/// The duration ffprobe finds within [`PROBE_BUDGET`], else none.
async fn probe_duration(tools: &Tools, input: &str) -> Option<f64> {
    match mydia_media::probe(tools, Path::new(input), PROBE_BUDGET).await {
        Ok(probe) => probe.duration_seconds,
        Err(error) => {
            tracing::info!(
                error = %redact_text(&error.to_string()),
                "no duration within the inline probe budget"
            );
            None
        }
    }
}

/// Where the first encoder starts: `(start_number, seek, effective start)`.
/// A FULL session starts on the segment grid, where every later relocation
/// starts too (`encoder_start_position/3`); a windowed one where it was
/// asked to, or on the keyframe a stream copy really begins on.
async fn starting_point(
    segment_plan: Option<SegmentPlan>,
    opts: &SessionOpts,
    tools: &Tools,
    file: &PlayableFile,
    input: &str,
    plan: &StreamPlan,
) -> (u32, Option<Seek>, u64) {
    let start = opts.start_position;
    if let Some(segments) = segment_plan {
        #[expect(clippy::cast_precision_loss, reason = "seconds")]
        let first = segments.index_for_time(start as f64);
        let at = u64::from(first) * u64::from(SEGMENT_SECONDS);
        return (first, (at > 0).then_some(Seek::Position(at)), at);
    }
    if let Some(keyframe) = pinned_keyframe(tools, file, input, plan, start).await {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a non-negative media time in seconds"
        )]
        let at = keyframe.max(0.0).trunc() as u64;
        return (0, Some(Seek::Keyframe(keyframe)), at);
    }
    (0, (start > 0).then_some(Seek::Position(start)), start)
}

/// `HlsSession.seek_opts/3`: a windowed stream copy resumed past zero from
/// a measured container starts on the keyframe before the offset, so the
/// reported start is where the picture really begins.
async fn pinned_keyframe(
    tools: &Tools,
    file: &PlayableFile,
    input: &str,
    plan: &StreamPlan,
    start: u64,
) -> Option<f64> {
    let container = file.container.as_deref()?;
    if start == 0 || plan.encode_video || !PINNABLE_CONTAINERS.contains(&container) {
        return None;
    }
    #[expect(clippy::cast_precision_loss, reason = "seconds")]
    let target = start as f64;
    mydia_media::keyframe_before(tools, Path::new(input), target)
        .await
        .ok()
        .flatten()
}

/// Removes the directories under `base` last modified more than
/// [`STALE_DIR_AGE`] before `now` (or that cannot be stat'ed).
pub async fn remove_stale_dirs(base: &Path, now: SystemTime) -> usize {
    let Ok(mut entries) = tokio::fs::read_dir(base).await else {
        return 0;
    };
    let mut removed = 0;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let Ok(kind) = entry.file_type().await else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let stale = match entry.metadata().await.and_then(|m| m.modified()) {
            Ok(modified) => now
                .duration_since(modified)
                .is_ok_and(|age| age > STALE_DIR_AGE),
            Err(_) => true,
        };
        if !stale {
            continue;
        }
        match tokio::fs::remove_dir_all(entry.path()).await {
            Ok(()) => {
                tracing::info!(dir = %entry.path().display(), "removed stale HLS directory");
                removed += 1;
            }
            Err(error) => {
                tracing::warn!(dir = %entry.path().display(), %error, "could not remove stale HLS directory");
            }
        }
    }
    removed
}
