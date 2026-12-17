//! The admin streaming dashboard (`AdminDashboardLive`'s live part): the
//! running HLS sessions, the download jobs in flight and the ones that
//! finished. Plays per day come from `GET /api/v1/system/playback-stats`
//! (streaming does not depend on `system`).
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::routing::{delete, get};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use mydia_core::auth::Principal;
use mydia_core::error::ErrorKind;
use mydia_db::types::UtcSeconds;
use mydia_http::auth::{AdminUser, AtLeast, SessionProfiles};
use mydia_http::{ApiError, AppState};
use mydia_library::hooks::ItemKey;
use mydia_library::{FileRef, FileTitle, Library};
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
};
use serde::Serialize;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::direct::{DirectSessionSummary, DirectSessions};
use crate::downloads::{self, DownloadError};
use crate::entities::transcode_jobs;
use crate::hls::manager::{HlsManager, SessionSummary};
use crate::hls::plan::StreamPlan;
use crate::playback::Playback;

/// Finished jobs listed (`limit: 15`).
const RECENT_LIMIT: u64 = 15;

/// Routes under `/api/v1/streaming`.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/dashboard", get(dashboard))
        .route("/jobs/{id}", delete(cancel_job))
}

#[derive(OpenApi)]
#[openapi(
    paths(dashboard, cancel_job),
    components(schemas(
        Dashboard,
        SessionView,
        PlanView,
        DashboardUser,
        SessionProgress,
        JobView,
        CancelledJob
    ))
)]
pub(crate) struct Doc;

/// Who is watching, or who started a job.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DashboardUser {
    id: Uuid,
    /// None for an account without a username (an OIDC user).
    username: Option<String>,
}

/// Where the viewer is in the title (their saved progress).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct SessionProgress {
    position_seconds: i32,
    duration_seconds: Option<i32>,
}

/// What the session's ffmpeg does (`StreamPlan`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct PlanView {
    encode_video: bool,
    encode_audio: bool,
    /// `software`, `hybrid` or `full_hardware`; absent for a video copy.
    hardware: Option<String>,
    /// `zscale`, `libplacebo` or `vaapi`.
    tonemap: Option<String>,
    scale_width: Option<i64>,
    scale_height: Option<i64>,
    /// Video kbps.
    bitrate: Option<i64>,
    video_codec: Option<String>,
    audio_codec: Option<String>,
}

impl From<&StreamPlan> for PlanView {
    fn from(plan: &StreamPlan) -> Self {
        Self {
            encode_video: plan.encode_video,
            encode_audio: plan.encode_audio,
            hardware: plan.accel.as_ref().map(|a| a.tier.name().to_owned()),
            tonemap: plan.tonemap.map(|t| t.name().to_owned()),
            scale_width: plan.scale_width,
            scale_height: plan.scale_height,
            bitrate: plan.bitrate,
            video_codec: plan.video_codec.clone(),
            audio_codec: plan.audio_codec.clone(),
        }
    }
}

/// A running playback session: HLS, direct play or remux.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct SessionView {
    id: Uuid,
    media_file_id: Uuid,
    user: DashboardUser,
    /// The movie's title, or the show's.
    title: String,
    /// `SxxEyy` and the episode title, for an episode.
    episode: Option<String>,
    /// `copy`, `transcode`, `direct` or `remux`.
    mode: String,
    /// What ffmpeg does; absent for a direct play, which runs none.
    plan: Option<PlanView>,
    progress: Option<SessionProgress>,
    started_at: DateTime<Utc>,
}

/// A download transcode job.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct JobView {
    id: Uuid,
    media_file_id: Uuid,
    user: Option<DashboardUser>,
    title: Option<String>,
    episode: Option<String>,
    resolution: String,
    /// `pending`, `transcoding`, `ready` or `failed`.
    status: String,
    /// 0.0 to 1.0.
    progress: f64,
    error: Option<String>,
    file_size: Option<i64>,
    started_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
}

/// The dashboard's live state.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct Dashboard {
    /// Running HLS, direct play and remux sessions, newest first.
    sessions: Vec<SessionView>,
    /// Download jobs queued or transcoding.
    jobs: Vec<JobView>,
    /// The 15 most recently updated finished (ready or failed) jobs.
    recent: Vec<JobView>,
}

/// `{"status": "cancelled"}`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct CancelledJob {
    /// Always `cancelled`.
    status: &'static str,
}

/// Usernames by id, through the accounts hook. A user that no longer exists
/// is absent from the map.
async fn usernames(state: &AppState, ids: &[Uuid]) -> HashMap<Uuid, Option<String>> {
    // Without the hook no name is known, but nobody counts as deleted.
    let Some(profiles) = state.services.get::<dyn SessionProfiles>() else {
        return ids.iter().map(|id| (*id, None)).collect();
    };
    let mut out = HashMap::new();
    for id in ids {
        if out.contains_key(id) {
            continue;
        }
        match profiles.profile(*id, None).await {
            Ok(Some(profile)) => {
                out.insert(*id, profile.username);
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(user = %id, %error, "could not load a dashboard user"),
        }
    }
    out
}

fn job_view(
    row: &transcode_jobs::Model,
    users: &HashMap<Uuid, Option<String>>,
    titles: &HashMap<Uuid, FileTitle>,
) -> JobView {
    let title = titles.get(&row.media_file_id.0);
    JobView {
        id: row.id.0,
        media_file_id: row.media_file_id.0,
        user: row.user_id.map(|id| DashboardUser {
            id: id.0,
            username: users.get(&id.0).cloned().flatten(),
        }),
        title: title.map(|t| t.title.clone()),
        episode: title.and_then(|t| t.episode.clone()),
        resolution: row.resolution.clone(),
        status: row.status.clone(),
        progress: row.progress.map_or(0.0, |p| p.0),
        error: row.error.clone(),
        file_size: row.file_size,
        started_at: row.started_at.map(UtcSeconds::get),
        updated_at: row.updated_at.get(),
    }
}

async fn jobs_with(
    state: &AppState,
    statuses: &[&str],
    downloads_only: bool,
    limit: Option<u64>,
) -> Result<Vec<transcode_jobs::Model>, ApiError> {
    let mut query = transcode_jobs::Entity::find()
        .filter(transcode_jobs::Column::Status.is_in(statuses.iter().copied()))
        .order_by_desc(transcode_jobs::Column::UpdatedAt)
        .order_by_desc(transcode_jobs::Column::Id);
    if downloads_only {
        query = query.filter(transcode_jobs::Column::Type.eq("download"));
    }
    if let Some(limit) = limit {
        query = query.limit(limit);
    }
    query
        .all(state.db.conn())
        .await
        .map_err(|e| ApiError::from(DownloadError::from(e)))
}

fn library_error(error: mydia_library::LibraryError) -> ApiError {
    ApiError::from(error)
}

/// The viewer's saved progress on the file's movie or episode.
async fn progress_of(
    playback: &Playback,
    user: Uuid,
    file: &mydia_library::PlayableFile,
) -> Option<SessionProgress> {
    // An episode file carries both keys; the episode comes first.
    let key = match (file.episode_id, file.media_item_id) {
        (Some(episode), _) => ItemKey::Episode(episode),
        (None, Some(item)) => ItemKey::Movie(item),
        (None, None) => return None,
    };
    let mut rows = playback.progress_for(user, &[key]).await.ok()?;
    rows.remove(&key).map(|row| SessionProgress {
        position_seconds: row.position_seconds,
        duration_seconds: row.duration_seconds,
    })
}

/// One live session of any kind, before it becomes a [`SessionView`].
struct ActiveSession {
    id: Uuid,
    file_id: Uuid,
    user_id: Uuid,
    mode: &'static str,
    plan: Option<PlanView>,
    started_at: DateTime<Utc>,
}

impl From<SessionSummary> for ActiveSession {
    fn from(s: SessionSummary) -> Self {
        Self {
            id: s.id,
            file_id: s.file_id,
            user_id: s.user_id,
            mode: s.mode.as_str(),
            plan: Some(PlanView::from(&s.plan)),
            started_at: s.started_at,
        }
    }
}

impl From<DirectSessionSummary> for ActiveSession {
    fn from(s: DirectSessionSummary) -> Self {
        Self {
            id: s.id,
            file_id: s.file_id,
            user_id: s.user_id,
            mode: s.kind,
            plan: s.plan.as_ref().map(PlanView::from),
            started_at: s.started_at,
        }
    }
}

async fn sessions(
    state: &AppState,
    p: &Principal,
    live: Vec<ActiveSession>,
    users: &HashMap<Uuid, Option<String>>,
    titles: &HashMap<Uuid, FileTitle>,
) -> Vec<SessionView> {
    let library = Library::from_state(state);
    let playback = Playback::from_state(state);
    let mut out = Vec::with_capacity(live.len());
    for s in live {
        // As Elixir: a session whose user or media is gone is not listed.
        let (Some(username), Some(title)) = (users.get(&s.user_id), titles.get(&s.file_id)) else {
            continue;
        };
        let progress = match library.playable_file(p, FileRef::File(s.file_id)).await {
            Ok(file) => progress_of(&playback, s.user_id, &file).await,
            Err(_) => None,
        };
        out.push(SessionView {
            id: s.id,
            media_file_id: s.file_id,
            user: DashboardUser {
                id: s.user_id,
                username: username.clone(),
            },
            title: title.title.clone(),
            episode: title.episode.clone(),
            mode: s.mode.to_owned(),
            plan: s.plan,
            progress,
            started_at: s.started_at,
        });
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.started_at));
    out
}

/// What is streaming and transcoding for download right now.
#[utoipa::path(
    get,
    path = "/dashboard",
    operation_id = "streaming_get_dashboard",
    tag = "streaming",
    responses(
        (status = 200, description = "Sessions, queued or running download jobs, recent finished jobs", body = Dashboard),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn dashboard(
    State(state): State<AppState>,
    AtLeast(p): AdminUser,
) -> Result<Json<Dashboard>, ApiError> {
    let hls = match state.services.get::<HlsManager>() {
        Some(hls) => hls.list().await,
        None => Vec::new(),
    };
    let direct = match state.services.get::<DirectSessions>() {
        Some(sessions) => sessions.list().await,
        None => Vec::new(),
    };
    let live: Vec<ActiveSession> = hls
        .into_iter()
        .map(ActiveSession::from)
        .chain(direct.into_iter().map(ActiveSession::from))
        .collect();
    let active = jobs_with(&state, &["pending", "transcoding"], true, None).await?;
    let recent = jobs_with(&state, &["ready", "failed"], false, Some(RECENT_LIMIT)).await?;

    let user_ids: Vec<Uuid> = live
        .iter()
        .map(|s| s.user_id)
        .chain(
            active
                .iter()
                .chain(&recent)
                .filter_map(|j| j.user_id.map(|u| u.0)),
        )
        .collect();
    let file_ids: Vec<Uuid> = live
        .iter()
        .map(|s| s.file_id)
        .chain(active.iter().chain(&recent).map(|j| j.media_file_id.0))
        .collect();
    let users = usernames(&state, &user_ids).await;
    let titles = Library::from_state(&state)
        .file_titles(&file_ids)
        .await
        .map_err(library_error)?;

    Ok(Json(Dashboard {
        sessions: sessions(&state, &p, live, &users, &titles).await,
        jobs: active
            .iter()
            .map(|j| job_view(j, &users, &titles))
            .collect(),
        recent: recent
            .iter()
            .map(|j| job_view(j, &users, &titles))
            .collect(),
    }))
}

/// Cancels a download job: stops its ffmpeg (or takes it off the queue) and
/// deletes the job and the file it made.
#[utoipa::path(
    delete,
    path = "/jobs/{id}",
    operation_id = "streaming_cancel_job",
    tag = "streaming",
    params(("id" = String, Path, description = "Transcode job id")),
    responses(
        (status = 200, description = "Cancelled", body = CancelledJob),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such job")
    )
)]
pub(crate) async fn cancel_job(
    State(state): State<AppState>,
    AtLeast(p): AdminUser,
    Path(id): Path<String>,
) -> Result<Json<CancelledJob>, ApiError> {
    match downloads::cancel_job(&state, &p, &id).await {
        Ok(()) => Ok(Json(CancelledJob {
            status: "cancelled",
        })),
        Err(DownloadError::JobNotFound) => Err(ApiError::new(
            ErrorKind::NotFound,
            "not_found",
            "Transcode job not found",
        )),
        Err(error) => Err(error.into()),
    }
}
