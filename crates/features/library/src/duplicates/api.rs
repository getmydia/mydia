//! REST under `/api/v1/library/duplicates` for admins (Elixir's
//! `AdminDuplicatesLive`): the plan, trashing redundant copies, undoing a
//! run, and the misfiled scan. Thin: everything goes through
//! [`Duplicates`], which re-verifies every id it is handed.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::collections::HashMap;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use mydia_http::auth::{AdminUser, AtLeast};
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use super::{Decision, Duplicates, Group, GroupFile, Refusal};
use crate::entities::media_files;
use crate::trash::retention_days;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/duplicates/count", get(count))
        .route("/duplicates/plan", post(plan))
        .route("/duplicates/execute", post(execute))
        .route("/duplicates/undo", post(undo))
        .route("/duplicates/misfiled/scan", post(scan_misfiled))
        .route("/duplicates/send-to-review", post(send_to_review))
        .route(
            "/duplicates/misfiled/send-to-review",
            post(send_misfiled_to_review),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(
        count,
        plan,
        execute,
        undo,
        scan_misfiled,
        send_to_review,
        send_misfiled_to_review
    ),
    components(schemas(
        DuplicatesCount,
        PlanRequest,
        DuplicatesPlan,
        DuplicateDecision,
        DuplicateRefusal,
        RefusalDetail,
        DuplicateFile,
        ExecuteRequest,
        ExecuteOutcome,
        FileProblem,
        UndoRequest,
        UndoOutcome,
        SendToReviewRequest,
        SendToReviewOutcome,
        MisfiledScan,
        MisfiledFinding,
        MisfiledFile
    )),
    tags((name = "library", description = "Library listing"))
)]
pub(crate) struct Doc;

/// One file of a duplicate group.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DuplicateFile {
    id: Uuid,
    relative_path: Option<String>,
    size: Option<i64>,
    resolution: Option<String>,
    codec: Option<String>,
    bitrate: Option<i32>,
    extra_kind: Option<String>,
}

impl From<&media_files::Model> for DuplicateFile {
    fn from(m: &media_files::Model) -> Self {
        DuplicateFile {
            id: m.id.0,
            relative_path: m.relative_path.clone(),
            size: m.size,
            resolution: m.resolution.clone(),
            codec: m.codec.clone(),
            bitrate: m.bitrate,
            extra_kind: m.extra_kind.clone(),
        }
    }
}

impl From<&GroupFile> for DuplicateFile {
    fn from(f: &GroupFile) -> Self {
        DuplicateFile::from(&f.model)
    }
}

/// An eligible group: the proposed keeper and the losers, best first.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DuplicateDecision {
    subject_id: Uuid,
    /// `episode` or `movie`.
    subject_type: String,
    /// A movie's title, or "Show S01E02".
    label: String,
    /// Why the keeper was chosen.
    reason: String,
    /// `profile` or `fallback`.
    ranker: String,
    keeper: DuplicateFile,
    losers: Vec<DuplicateFile>,
}

/// What a refusal's explanation needs; only the reason's own fields are set.
#[derive(Debug, Default, Serialize, ToSchema)]
pub(crate) struct RefusalDetail {
    /// `duplicate_registration`: the shared path.
    path: Option<String>,
    /// `unanalyzed`: files without a duration.
    unanalyzed_count: Option<usize>,
    /// The files the check failed on.
    paths: Option<Vec<Option<String>>>,
    /// `duration_mismatch`: (longest - shortest) / longest.
    spread: Option<f64>,
    tolerance: Option<f64>,
    longest: Option<f64>,
    shortest: Option<f64>,
    /// `episode_mismatch`: the row's numbers.
    expected_season: Option<i32>,
    expected_episode: Option<i32>,
    /// `nothing_to_prune`: files left.
    count: Option<usize>,
}

impl From<&Refusal> for RefusalDetail {
    fn from(r: &Refusal) -> Self {
        let mut d = RefusalDetail::default();
        match r {
            Refusal::DuplicateRegistration { path } => d.path.clone_from(path),
            Refusal::Unanalyzed {
                unanalyzed_count,
                paths,
            } => {
                d.unanalyzed_count = Some(*unanalyzed_count);
                d.paths = Some(paths.clone());
            }
            Refusal::DurationMismatch {
                spread,
                tolerance,
                longest,
                shortest,
            } => {
                d.spread = Some(*spread);
                d.tolerance = Some(*tolerance);
                d.longest = Some(*longest);
                d.shortest = Some(*shortest);
            }
            Refusal::NameMismatch { paths } => d.paths = Some(paths.clone()),
            Refusal::EpisodeMismatch { expected, paths } => {
                d.expected_season = Some(expected.0);
                d.expected_episode = Some(expected.1);
                d.paths = Some(paths.clone());
            }
            Refusal::NothingToPrune { count } => d.count = Some(*count),
        }
        d
    }
}

/// A group that was not proven to hold the same content.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DuplicateRefusal {
    subject_id: Uuid,
    subject_type: String,
    label: String,
    /// `duplicate_registration`, `unanalyzed`, `duration_mismatch`,
    /// `name_mismatch`, `episode_mismatch` or `nothing_to_prune`.
    reason: String,
    detail: RefusalDetail,
    files: Vec<DuplicateFile>,
    /// Files that look filed against the wrong item (none for
    /// `duplicate_registration`).
    suspects: Vec<Uuid>,
}

/// The current plan.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DuplicatesPlan {
    decisions: Vec<DuplicateDecision>,
    refusals: Vec<DuplicateRefusal>,
    /// `media.trash_retention_days`.
    retention_days: i64,
}

/// Keeper overrides: a group's subject id to the file kept instead of the
/// ranked keeper.
#[derive(Debug, Default, Deserialize, ToSchema)]
pub(crate) struct PlanRequest {
    #[serde(default)]
    keepers: HashMap<Uuid, Uuid>,
}

fn decision_view(d: &Decision) -> DuplicateDecision {
    DuplicateDecision {
        subject_id: d.group.subject_id,
        subject_type: d.group.subject_type.as_str().to_owned(),
        label: d.group.label(),
        reason: d.reason.clone(),
        ranker: d.ranker.as_str().to_owned(),
        keeper: (&d.keeper).into(),
        losers: d.losers.iter().map(Into::into).collect(),
    }
}

fn refusal_view(g: &Group, r: &Refusal, suspects: Vec<Uuid>) -> DuplicateRefusal {
    DuplicateRefusal {
        subject_id: g.subject_id,
        subject_type: g.subject_type.as_str().to_owned(),
        label: g.label(),
        reason: r.reason().as_str().to_owned(),
        detail: r.into(),
        files: g.files.iter().map(Into::into).collect(),
        suspects,
    }
}

/// How many items the plan would offer for pruning.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DuplicatesCount {
    count: usize,
}

/// The number of eligible groups, without building the whole plan.
#[utoipa::path(
    get,
    path = "/duplicates/count",
    operation_id = "library_count_duplicates",
    tag = "library",
    responses(
        (status = 200, description = "The count", body = DuplicatesCount),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn count(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<DuplicatesCount>, ApiError> {
    let count = Duplicates::from_state(&state).count().await?;
    Ok(Json(DuplicatesCount { count }))
}

/// The plan: eligible groups with their keeper and losers, refused groups
/// with the reason and suspects, and the trash retention.
#[utoipa::path(
    post,
    path = "/duplicates/plan",
    operation_id = "library_plan_duplicates",
    tag = "library",
    request_body = PlanRequest,
    responses(
        (status = 200, description = "The plan", body = DuplicatesPlan),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn plan(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(req): Json<PlanRequest>,
) -> Result<Json<DuplicatesPlan>, ApiError> {
    let plan = Duplicates::from_state(&state).plan(&req.keepers).await?;
    let refusals = plan
        .refusals
        .iter()
        .map(|(g, r)| {
            let mut suspects: Vec<Uuid> = plan
                .suspects
                .get(&g.subject_id)
                .map(|s| s.iter().copied().collect())
                .unwrap_or_default();
            suspects.sort_unstable();
            refusal_view(g, r, suspects)
        })
        .collect();
    Ok(Json(DuplicatesPlan {
        decisions: plan.decisions.iter().map(decision_view).collect(),
        refusals,
        retention_days: retention_days(&state.config.current()),
    }))
}

/// Files to trash, with the keeper overrides the plan on screen was built
/// from.
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct ExecuteRequest {
    file_ids: Vec<Uuid>,
    #[serde(default)]
    keepers: HashMap<Uuid, Uuid>,
}

/// A file a run could not act on, and why: a trash or restore error, or a
/// re-verification reason (a refusal reason, `would_leave_no_file` or
/// `not_in_any_group`).
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct FileProblem {
    id: Uuid,
    reason: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ExecuteOutcome {
    trashed: Vec<DuplicateFile>,
    failed: Vec<FileProblem>,
    aborted: Vec<FileProblem>,
    /// Bytes moved to the trash.
    bytes: i64,
}

/// Trashes the requested files that are, re-verified, losers of eligible
/// groups. Partial failure is reported, not rolled back.
#[utoipa::path(
    post,
    path = "/duplicates/execute",
    operation_id = "library_execute_duplicates",
    tag = "library",
    request_body = ExecuteRequest,
    responses(
        (status = 200, description = "What was trashed, failed and skipped", body = ExecuteOutcome),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn execute(
    State(state): State<AppState>,
    AtLeast(p): AdminUser,
    Json(req): Json<ExecuteRequest>,
) -> Result<Json<ExecuteOutcome>, ApiError> {
    let result = Duplicates::from_state(&state)
        .execute(&req.file_ids, &p.user_id.to_string(), &req.keepers)
        .await?;
    Ok(Json(ExecuteOutcome {
        bytes: result.trashed.iter().map(|f| f.size.unwrap_or(0)).sum(),
        trashed: result.trashed.iter().map(Into::into).collect(),
        failed: result
            .failed
            .into_iter()
            .map(|(id, reason)| FileProblem { id, reason })
            .collect(),
        aborted: result
            .aborted
            .into_iter()
            .map(|(id, a)| FileProblem {
                id,
                reason: a.as_str().to_owned(),
            })
            .collect(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct UndoRequest {
    file_ids: Vec<Uuid>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct UndoOutcome {
    restored: Vec<DuplicateFile>,
    failed: Vec<FileProblem>,
}

/// Restores files a run trashed; ids no longer in the trash are ignored.
#[utoipa::path(
    post,
    path = "/duplicates/undo",
    operation_id = "library_undo_duplicates",
    tag = "library",
    request_body = UndoRequest,
    responses(
        (status = 200, description = "What was restored and what failed", body = UndoOutcome),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn undo(
    State(state): State<AppState>,
    AtLeast(p): AdminUser,
    Json(req): Json<UndoRequest>,
) -> Result<Json<UndoOutcome>, ApiError> {
    let result = Duplicates::from_state(&state)
        .undo(&req.file_ids, &p.user_id.to_string())
        .await?;
    Ok(Json(UndoOutcome {
        restored: result.restored.iter().map(Into::into).collect(),
        failed: result
            .failed
            .into_iter()
            .map(|(id, reason)| FileProblem { id, reason })
            .collect(),
    }))
}

/// A suspect file and why: `wrong_episode` or `unbound`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct MisfiledFile {
    file: DuplicateFile,
    reason: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct MisfiledFinding {
    media_item_id: Uuid,
    title: String,
    /// The item's active files.
    file_count: usize,
    /// None of the item's files binds to its title.
    nothing_binds: bool,
    suspects: Vec<MisfiledFile>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct MisfiledScan {
    findings: Vec<MisfiledFinding>,
}

/// Scans every movie and show for files filed against the wrong item.
/// Reads every file in the library.
#[utoipa::path(
    post,
    path = "/duplicates/misfiled/scan",
    operation_id = "library_scan_misfiled",
    tag = "library",
    responses(
        (status = 200, description = "Items with suspect files, by title", body = MisfiledScan),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn scan_misfiled(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<MisfiledScan>, ApiError> {
    let findings = Duplicates::from_state(&state).scan_misfiled().await?;
    Ok(Json(MisfiledScan {
        findings: findings
            .into_iter()
            .map(|f| MisfiledFinding {
                media_item_id: f.media_item.id.0,
                title: f.media_item.title.clone(),
                file_count: f.file_count,
                nothing_binds: f.nothing_binds,
                suspects: f
                    .suspects
                    .iter()
                    .map(|(file, reason)| MisfiledFile {
                        file: file.into(),
                        reason: reason.as_str().to_owned(),
                    })
                    .collect(),
            })
            .collect(),
    }))
}

/// Files to detach to Review.
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct SendToReviewRequest {
    file_ids: Vec<Uuid>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SendToReviewOutcome {
    returned: Vec<DuplicateFile>,
    failed: Vec<FileProblem>,
    /// Ids skipped on re-verification: `would_leave_no_file`,
    /// `not_in_any_group` or `not_a_suspect`.
    aborted: Vec<FileProblem>,
}

impl From<super::SendToReviewResult> for SendToReviewOutcome {
    fn from(result: super::SendToReviewResult) -> Self {
        Self {
            returned: result.returned.iter().map(Into::into).collect(),
            failed: result
                .failed
                .into_iter()
                .map(|(id, reason)| FileProblem { id, reason })
                .collect(),
            aborted: result
                .aborted
                .into_iter()
                .map(|(id, a)| FileProblem {
                    id,
                    reason: a.as_str().to_owned(),
                })
                .collect(),
        }
    }
}

/// Detaches files of refused duplicate groups to the import review inbox
/// (`Prune.send_to_review/2`): the row goes, the bytes stay. Each id is
/// re-verified; partial failure is reported, not rolled back.
#[utoipa::path(
    post,
    path = "/duplicates/send-to-review",
    operation_id = "library_send_duplicates_to_review",
    tag = "library",
    request_body = SendToReviewRequest,
    responses(
        (status = 200, description = "What was returned, failed and skipped", body = SendToReviewOutcome),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn send_to_review(
    State(state): State<AppState>,
    AtLeast(p): AdminUser,
    Json(req): Json<SendToReviewRequest>,
) -> Result<Json<SendToReviewOutcome>, ApiError> {
    let result = Duplicates::from_state(&state)
        .send_to_review(&req.file_ids, &p.user_id.to_string())
        .await?;
    Ok(Json(result.into()))
}

/// Detaches suspect files of misfiled items to the import review inbox
/// (`Misfile.send_to_review/2`), after re-verifying each against a fresh
/// classification of its item.
#[utoipa::path(
    post,
    path = "/duplicates/misfiled/send-to-review",
    operation_id = "library_send_misfiled_to_review",
    tag = "library",
    request_body = SendToReviewRequest,
    responses(
        (status = 200, description = "What was returned, failed and skipped", body = SendToReviewOutcome),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn send_misfiled_to_review(
    State(state): State<AppState>,
    AtLeast(p): AdminUser,
    Json(req): Json<SendToReviewRequest>,
) -> Result<Json<SendToReviewOutcome>, ApiError> {
    let result = Duplicates::from_state(&state)
        .send_misfiled_to_review(&req.file_ids, &p.user_id.to_string())
        .await?;
    Ok(Json(result.into()))
}
