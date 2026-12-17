//! Direct play: a library file served as it is on disk, ranged
//! (`StreamController.stream_file_direct/3`), and the viewers it has
//! (`Mydia.Streaming.DirectPlaySession`).
//!
//! Each (file, user) pair playing directly is one session, held in memory and
//! mirrored by one `transcode_jobs` row of type `direct` (status `playing`,
//! resolution `original`) so it shows in the active jobs. Every request
//! refreshes the session; one idle for [`SESSION_TIMEOUT`] is dropped with its
//! row, checked every [`CHECK_INTERVAL`] as Elixir does.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use mydia_library::Library;
use mydia_library::files::PlayableFile;
use mydia_library::storage::Source;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, EntityTrait as _, QueryFilter as _,
};
use serde_json::json;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::entities::transcode_jobs;
use crate::hls::plan::StreamPlan;

/// `config :mydia, :streaming, session_timeout` (`config/config.exs`: 30
/// minutes; the module's compile-time default of 10 is overridden).
pub const SESSION_TIMEOUT: Duration = Duration::from_mins(30);
/// How often idle sessions are looked for (`schedule_timeout_check/1`).
pub const CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// Whether [`DirectSessions::touch`] opened a session or refreshed one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStart {
    /// A new session; its `transcode_jobs` row was inserted.
    Started,
    /// The pair already had a session; only its activity time moved.
    Existing,
}

#[derive(Debug, Clone)]
struct Session {
    job_id: Uuid,
    started_at: DateTime<Utc>,
    last_activity: DateTime<Utc>,
    plan: Option<StreamPlan>,
}

/// A direct-play or remux session as the dashboard lists it
/// (`Streaming.list_active_sessions/0`): the `transcode_jobs` row id is the
/// session's id, and a remux session carries its `StreamPlan`.
#[derive(Debug, Clone)]
pub struct DirectSessionSummary {
    pub id: Uuid,
    pub file_id: Uuid,
    pub user_id: Uuid,
    /// `direct` or `remux`.
    pub kind: &'static str,
    pub started_at: DateTime<Utc>,
    pub plan: Option<StreamPlan>,
}

/// The direct-play sessions of this server, one per (file, user).
/// Registered in `Services` by the slice; its reaper runs from
/// `Feature::start`.
pub struct DirectSessions {
    db: Db,
    clock: Arc<dyn Clock>,
    sessions: Mutex<HashMap<(Uuid, Uuid, &'static str), Session>>,
}

impl std::fmt::Debug for DirectSessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectSessions").finish_non_exhaustive()
    }
}

impl DirectSessions {
    pub fn new(db: Db, clock: Arc<dyn Clock>) -> Self {
        Self {
            db,
            clock,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// Records a direct-play request of `file_id` by `user_id`
    /// (`HlsSessionSupervisor.start_direct_session/2`, then a heartbeat): the
    /// first one inserts the `transcode_jobs` row, later ones only refresh
    /// the session. The lock is held over the insert, so concurrent first
    /// requests still make one row.
    pub async fn touch(
        &self,
        file_id: Uuid,
        user_id: Uuid,
    ) -> Result<SessionStart, sea_orm::DbErr> {
        self.touch_kind(file_id, user_id, "direct").await
    }

    /// [`touch`](Self::touch) for a session of another `transcode_jobs` type
    /// (`remux`: `HlsSessionSupervisor.start_remux_session/3`). Sessions of
    /// different kinds for one pair are separate. A refreshed non-direct
    /// session also stamps its row's `last_accessed_at` (the heartbeat).
    pub async fn touch_kind(
        &self,
        file_id: Uuid,
        user_id: Uuid,
        kind: &'static str,
    ) -> Result<SessionStart, sea_orm::DbErr> {
        self.touch_with_plan(file_id, user_id, kind, None).await
    }

    /// [`touch_kind`](Self::touch_kind) for a remux session, recording the
    /// plan the dashboard shows. A reused session gets the new plan
    /// (`DirectPlaySession.update_plan/2`).
    pub async fn touch_remux(
        &self,
        file_id: Uuid,
        user_id: Uuid,
        plan: StreamPlan,
    ) -> Result<SessionStart, sea_orm::DbErr> {
        self.touch_with_plan(file_id, user_id, "remux", Some(plan))
            .await
    }

    async fn touch_with_plan(
        &self,
        file_id: Uuid,
        user_id: Uuid,
        kind: &'static str,
        plan: Option<StreamPlan>,
    ) -> Result<SessionStart, sea_orm::DbErr> {
        let now = self.clock.now();
        let mut sessions = self.sessions.lock().await;
        if let Some(session) = sessions.get_mut(&(file_id, user_id, kind)) {
            session.last_activity = now;
            if plan.is_some() {
                session.plan = plan;
            }
            if kind != "direct" {
                let at = UtcSeconds::new(now);
                transcode_jobs::Entity::update_many()
                    .col_expr(transcode_jobs::Column::LastAccessedAt, Expr::value(at))
                    .col_expr(transcode_jobs::Column::UpdatedAt, Expr::value(at))
                    .filter(transcode_jobs::Column::Id.eq(DbUuid(session.job_id)))
                    .exec(self.db.conn())
                    .await?;
            }
            return Ok(SessionStart::Existing);
        }
        let job_id = Uuid::new_v4();
        let at = UtcSeconds::new(now);
        transcode_jobs::ActiveModel {
            id: Set(DbUuid(job_id)),
            media_file_id: Set(DbUuid(file_id)),
            user_id: Set(Some(DbUuid(user_id))),
            r#type: Set(kind.to_owned()),
            status: Set("playing".to_owned()),
            resolution: Set("original".to_owned()),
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
        tracing::info!(%file_id, %user_id, kind, "starting playback session");
        sessions.insert(
            (file_id, user_id, kind),
            Session {
                job_id,
                started_at: now,
                last_activity: now,
                plan,
            },
        );
        Ok(SessionStart::Started)
    }

    /// Every live direct-play and remux session, as the dashboard lists
    /// them (`Streaming.list_active_sessions/0`).
    pub async fn list(&self) -> Vec<DirectSessionSummary> {
        let mut out: Vec<DirectSessionSummary> = self
            .sessions
            .lock()
            .await
            .iter()
            .map(|((file_id, user_id, kind), session)| DirectSessionSummary {
                id: session.job_id,
                file_id: *file_id,
                user_id: *user_id,
                kind,
                started_at: session.started_at,
                plan: session.plan.clone(),
            })
            .collect();
        out.sort_by_key(|session| session.started_at);
        out
    }

    /// Ends every session idle for [`SESSION_TIMEOUT`] or longer and deletes
    /// its row (a row already gone is fine). Returns how many ended.
    pub async fn reap(&self) -> usize {
        let now = self.clock.now();
        let timeout =
            chrono::TimeDelta::from_std(SESSION_TIMEOUT).unwrap_or(chrono::TimeDelta::MAX);
        let expired: Vec<Session> = {
            let mut sessions = self.sessions.lock().await;
            let keys: Vec<(Uuid, Uuid, &'static str)> = sessions
                .iter()
                .filter(|(_, s)| now - s.last_activity >= timeout)
                .map(|(k, _)| *k)
                .collect();
            keys.iter().filter_map(|k| sessions.remove(k)).collect()
        };
        for session in &expired {
            self.delete_row(session.job_id).await;
        }
        expired.len()
    }

    /// Ends every session and deletes its row (server shutdown).
    pub async fn stop_all(&self) {
        let all: Vec<Session> = self.sessions.lock().await.drain().map(|(_, s)| s).collect();
        for session in all {
            self.delete_row(session.job_id).await;
        }
    }

    async fn delete_row(&self, job_id: Uuid) {
        if let Err(error) = transcode_jobs::Entity::delete_by_id(DbUuid(job_id))
            .exec(self.db.conn())
            .await
        {
            tracing::warn!(%job_id, %error, "could not delete a direct playback job");
        }
    }

    /// Runs [`DirectSessions::reap`] every [`CHECK_INTERVAL`] until the
    /// runtime stops.
    pub fn spawn_reaper(self: Arc<Self>) {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(CHECK_INTERVAL);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                self.reap().await;
            }
        });
    }
}

/// A `{"error": message}` body with `status`.
pub(crate) fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// Where a playable file can be read from, or the Elixir answer when it
/// cannot (`StreamController.stream_media_file/2`), for the routes that
/// need a local file (remux and HLS run ffmpeg on it). An S3-backed file is
/// 502 `Failed to start streaming`: only direct play proxies objects.
pub(crate) fn local_source(file: &PlayableFile) -> Result<PathBuf, Response> {
    if file
        .library_root
        .as_deref()
        .is_some_and(mydia_library::storage::is_s3_path)
    {
        // SIMPLIFIED(streaming): Elixir hands ffmpeg a
        // presigned URL (`Storage.input/1`) so remux and HLS work on S3-backed
        // files; a full port passes `Source::input()` to remux/HLS (path-typed
        // today) and redacts the URL from every ffmpeg log and error.
        tracing::warn!(file_id = %file.id, "remux and HLS of S3-backed media files are not supported");
        return Err(error(StatusCode::BAD_GATEWAY, "Failed to start streaming"));
    }
    let Some(path) = file.local_path.clone() else {
        tracing::error!(file_id = %file.id, "cannot resolve path for media file: missing library path");
        return Err(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Media file path cannot be resolved",
        ));
    };
    if !path.is_file() {
        tracing::warn!(file_id = %file.id, path = %path.display(), "media file not found at resolved path");
        return Err(error(StatusCode::NOT_FOUND, "Media file not found on disk"));
    }
    Ok(path)
}

/// [`local_source`] for direct play: a local file, or the object of an
/// S3-backed library (`Storage.source/1` then `Storage.exists?/1`).
pub(crate) async fn source(library: &Library, file: &PlayableFile) -> Result<Source, Response> {
    let is_s3 = file
        .library_root
        .as_deref()
        .is_some_and(mydia_library::storage::is_s3_path);
    if !is_s3 {
        let path = local_source(file)?;
        return Ok(Source::local_file(&path.to_string_lossy()));
    }
    let Ok(source) = library.file_source(file).await else {
        tracing::error!(file_id = %file.id, "cannot resolve path for media file: unknown storage backend");
        return Err(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Media file path cannot be resolved",
        ));
    };
    if !source.exists().await {
        tracing::warn!(file_id = %file.id, path = %source.path, "media file not found at resolved path");
        return Err(error(StatusCode::NOT_FOUND, "Media file not found on disk"));
    }
    Ok(source)
}

/// Serves `source` ranged with `x-streaming-mode: direct`
/// (`RangeHelper.send_source_ranged/2`: a local file, or a proxied ranged
/// GET of an object, never a redirect to the bucket), plus `extra` headers.
pub(crate) async fn send_ranged(
    source: &Source,
    method: &Method,
    headers: &HeaderMap,
    mut extra: HeaderMap,
) -> Response {
    extra.insert("x-streaming-mode", HeaderValue::from_static("direct"));
    mydia_library::storage::respond::respond(source, method, headers, extra).await
}
