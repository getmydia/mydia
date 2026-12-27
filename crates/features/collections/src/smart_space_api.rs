//! REST under `/api/v1/collections/smart-space` for the SPA's
//! `/admin/smart-space` page (Elixir `AdminSmartSpaceLive.Index`) and the
//! Smart Space card of a TV show's page (`MediaLive.Show.SmartSpaceEvents`).
//! Thin: everything goes through [`SmartSpace`].
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use mydia_core::auth::Principal;
use mydia_http::auth::{AdminUser, AtLeast, CurrentUser, EditorUser};
use mydia_http::{ApiError, AppState};
use mydia_library::{Library, LibraryError};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::CollectionsError;
use crate::smart_space::inputs::{Cleanup, Unit};
use crate::smart_space::service::DEFAULT_WITHIN_DAYS;
use crate::smart_space::{KeepView, OverrideAttrs, OverrideView, SmartSpace, Target};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/smart-space", get(overview))
        .route("/smart-space/keeps", post(keep))
        .route("/smart-space/keeps/{id}", delete(unkeep))
        .route("/smart-space/shows/{media_item_id}", get(show))
        .route(
            "/smart-space/shows/{media_item_id}/override",
            put(put_override),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(overview, keep, unkeep, show, put_override),
    components(schemas(
        SmartSpaceOverview,
        CleanupBody,
        KeepBody,
        KeepRequest,
        ShowSmartSpace,
        RuleBody,
        OverrideBody,
        OverrideRequest
    ))
)]
pub(crate) struct Doc;

fn unit_str(unit: Unit) -> &'static str {
    match unit {
        Unit::Season => "season",
        Unit::Episode => "episode",
    }
}

/// A cleanup due within the window.
#[derive(Debug, Serialize, ToSchema)]
pub struct CleanupBody {
    pub media_item_id: Uuid,
    pub title: Option<String>,
    /// `season` or `episode`.
    pub unit: &'static str,
    pub season_number: i32,
    /// The first episode (an episode-unit row's episode).
    pub episode_id: Option<Uuid>,
    /// That episode's number, for an episode-unit row's `SxxEyy`.
    pub episode_number: Option<i32>,
    pub episode_ids: Vec<Uuid>,
    pub file_count: usize,
    pub bytes: i64,
    /// When it becomes eligible; at or before now means the next run.
    pub eligible_at: DateTime<Utc>,
}

fn cleanup_body(c: Cleanup, codes: &HashMap<Uuid, (i32, i32)>) -> CleanupBody {
    let first = c.episode_ids.first().copied();
    CleanupBody {
        media_item_id: c.media_item_id,
        title: c.title,
        unit: unit_str(c.unit),
        season_number: c.season_number,
        episode_id: first,
        episode_number: first.and_then(|e| codes.get(&e)).map(|(_, n)| *n),
        file_count: c.file_ids.len(),
        episode_ids: c.episode_ids,
        bytes: c.bytes,
        eligible_at: c.eligible_at,
    }
}

async fn cleanup_bodies(
    svc: &SmartSpace,
    cleanups: Vec<Cleanup>,
) -> Result<Vec<CleanupBody>, CollectionsError> {
    let ids: Vec<Uuid> = cleanups
        .iter()
        .filter(|c| c.unit == Unit::Episode)
        .filter_map(|c| c.episode_ids.first().copied())
        .collect();
    let codes = svc.episode_codes(&ids).await?;
    Ok(cleanups
        .into_iter()
        .map(|c| cleanup_body(c, &codes))
        .collect())
}

/// A keep.
#[derive(Debug, Serialize, ToSchema)]
pub struct KeepBody {
    pub id: Uuid,
    pub media_item_id: Uuid,
    pub title: Option<String>,
    /// Set for a season keep.
    pub season_number: Option<i32>,
    /// Set for an episode keep.
    pub episode_id: Option<Uuid>,
    /// The kept episode's season and number.
    pub episode_season: Option<i32>,
    pub episode_number: Option<i32>,
    pub inserted_at: DateTime<Utc>,
}

impl From<KeepView> for KeepBody {
    fn from(k: KeepView) -> Self {
        KeepBody {
            id: k.id,
            media_item_id: k.media_item_id,
            title: k.title,
            season_number: k.season_number,
            episode_id: k.episode_id,
            episode_season: k.episode.map(|e| e.0),
            episode_number: k.episode.map(|e| e.1),
            inserted_at: k.inserted_at,
        }
    }
}

/// The admin page.
#[derive(Debug, Serialize, ToSchema)]
pub struct SmartSpaceOverview {
    /// The global rule is on, or a show has a custom override.
    pub enabled: bool,
    pub last_run_at: Option<DateTime<Utc>>,
    /// Bytes of everything upcoming.
    pub bytes_due: i64,
    /// Cleanups due within 30 days, soonest first.
    pub upcoming: Vec<CleanupBody>,
    /// Keeps, oldest first.
    pub keeps: Vec<KeepBody>,
}

/// What Smart Space will move to the trash in the next 30 days, and the
/// keeps.
#[utoipa::path(get, path = "/smart-space", operation_id = "collections_get_smart_space", tag = "collections",
    responses((status = 200, body = SmartSpaceOverview), (status = 403, description = "Not an admin")))]
pub(crate) async fn overview(
    State(state): State<AppState>,
    AtLeast(_p): AdminUser,
) -> Result<Json<SmartSpaceOverview>, ApiError> {
    let svc = SmartSpace::from_state(&state);
    let cleanups = svc.upcoming(DEFAULT_WITHIN_DAYS, None).await?;
    let bytes_due = cleanups
        .iter()
        .map(|c| c.bytes)
        .fold(0i64, i64::saturating_add);
    Ok(Json(SmartSpaceOverview {
        enabled: svc.rule_enabled().await?,
        last_run_at: svc.last_run_at().await?,
        bytes_due,
        upcoming: cleanup_bodies(&svc, cleanups).await?,
        keeps: svc
            .list_keeps(None)
            .await?
            .into_iter()
            .map(KeepBody::from)
            .collect(),
    }))
}

/// A keep to add.
#[derive(Debug, Deserialize, ToSchema)]
pub struct KeepRequest {
    pub media_item_id: Uuid,
    /// `show`, `season` or `episode`.
    pub unit: String,
    pub season_number: Option<i32>,
    pub episode_id: Option<Uuid>,
}

/// Refuses an item the caller's restrictions hide, as a missing one.
async fn check_visible(
    state: &AppState,
    principal: &Principal,
    media_item_id: Uuid,
) -> Result<(), CollectionsError> {
    match Library::from_state(state)
        .item_for(principal, media_item_id)
        .await
    {
        Ok(_) => Ok(()),
        Err(LibraryError::NotFound) => Err(CollectionsError::ItemNotFound),
        Err(error) => Err(error.into()),
    }
}

/// Keeps a show, season or episode (`Rules.keep/2`, idempotent). A target
/// that is not a TV show, or not its season or episode, is 422 "Could not
/// keep that.".
#[utoipa::path(post, path = "/smart-space/keeps", operation_id = "collections_add_smart_space_keep", tag = "collections",
    request_body = KeepRequest,
    responses((status = 200, body = KeepBody), (status = 422, description = "Invalid target")))]
pub(crate) async fn keep(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<KeepRequest>,
) -> Result<Json<KeepBody>, ApiError> {
    let target = match (body.unit.as_str(), body.season_number, body.episode_id) {
        ("show", _, _) => Target::Show(body.media_item_id),
        ("season", Some(s), _) => Target::Season(body.media_item_id, s),
        ("episode", _, Some(e)) => Target::Episode(body.media_item_id, e),
        _ => return Err(CollectionsError::InvalidTarget.into()),
    };
    match check_visible(&state, &p, body.media_item_id).await {
        Err(CollectionsError::ItemNotFound) => return Err(CollectionsError::InvalidTarget.into()),
        checked => checked?,
    }
    let keep = SmartSpace::from_state(&state)
        .keep(target, Some(p.user_id))
        .await?;
    Ok(Json(keep.into()))
}

/// Removes a keep; an unknown id is fine.
#[utoipa::path(delete, path = "/smart-space/keeps/{id}", operation_id = "collections_delete_smart_space_keep", tag = "collections",
    params(("id" = String, Path)), responses((status = 204)))]
pub(crate) async fn unkeep(
    State(state): State<AppState>,
    AtLeast(_p): EditorUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if let Ok(id) = Uuid::parse_str(&id) {
        SmartSpace::from_state(&state).unkeep_id(id).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// An effective rule.
#[derive(Debug, Serialize, ToSchema)]
pub struct RuleBody {
    /// `season` or `episode`.
    pub unit: &'static str,
    pub grace_days: i64,
}

/// A show's override row.
#[derive(Debug, Serialize, ToSchema)]
pub struct OverrideBody {
    /// `off` or `custom`.
    pub mode: String,
    pub unit: Option<String>,
    pub grace_days: Option<i32>,
}

impl From<OverrideView> for OverrideBody {
    fn from(o: OverrideView) -> Self {
        OverrideBody {
            mode: o.mode,
            unit: o.unit,
            grace_days: o.grace_days,
        }
    }
}

/// A TV show's Smart Space card.
#[derive(Debug, Serialize, ToSchema)]
pub struct ShowSmartSpace {
    /// The rule that applies (null: none).
    pub rule: Option<RuleBody>,
    /// The show's override (null: it inherits).
    #[serde(rename = "override")]
    pub override_rule: Option<OverrideBody>,
    /// Its cleanups due within 30 days.
    pub due: Vec<CleanupBody>,
    pub keeps: Vec<KeepBody>,
}

/// A TV show's effective rule, override, cleanups due within 30 days and
/// keeps.
#[utoipa::path(get, path = "/smart-space/shows/{media_item_id}", operation_id = "collections_get_show_smart_space", tag = "collections",
    params(("media_item_id" = String, Path)),
    responses((status = 200, body = ShowSmartSpace), (status = 404, description = "Not found")))]
pub(crate) async fn show(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(media_item_id): Path<String>,
) -> Result<Json<ShowSmartSpace>, ApiError> {
    let id = Uuid::parse_str(&media_item_id).map_err(|_| CollectionsError::ItemNotFound)?;
    check_visible(&state, &p, id).await?;
    let svc = SmartSpace::from_state(&state);
    let rule = svc.effective_rule(id).await?;
    let due = svc.upcoming(DEFAULT_WITHIN_DAYS, Some(id)).await?;
    Ok(Json(ShowSmartSpace {
        rule: rule.map(|r| RuleBody {
            unit: unit_str(r.unit),
            grace_days: r.grace_days,
        }),
        override_rule: svc.get_override(id).await?.map(OverrideBody::from),
        due: cleanup_bodies(&svc, due).await?,
        keeps: svc
            .list_keeps(Some(id))
            .await?
            .into_iter()
            .map(KeepBody::from)
            .collect(),
    }))
}

/// The override form.
#[derive(Debug, Deserialize, ToSchema)]
pub struct OverrideRequest {
    /// `inherit`, `off` or `custom`.
    pub mode: String,
    pub unit: Option<String>,
    pub grace_days: Option<i64>,
}

/// Sets a TV show's override (`Rules.put_override/2`); `inherit` removes it
/// and answers null.
#[utoipa::path(put, path = "/smart-space/shows/{media_item_id}/override", operation_id = "collections_put_smart_space_override", tag = "collections",
    params(("media_item_id" = String, Path)), request_body = OverrideRequest,
    responses((status = 200, body = Option<OverrideBody>), (status = 422, description = "Invalid")))]
pub(crate) async fn put_override(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(media_item_id): Path<String>,
    Json(body): Json<OverrideRequest>,
) -> Result<Json<Option<OverrideBody>>, ApiError> {
    let id = Uuid::parse_str(&media_item_id).map_err(|_| CollectionsError::ItemNotFound)?;
    check_visible(&state, &p, id).await?;
    // Elixir's form only sends unit and grace for a custom rule.
    let custom = body.mode == "custom";
    let saved = SmartSpace::from_state(&state)
        .put_override(
            id,
            OverrideAttrs {
                mode: Some(body.mode),
                unit: body.unit.filter(|_| custom),
                grace_days: body.grace_days.filter(|_| custom),
            },
        )
        .await?;
    Ok(Json(saved.map(OverrideBody::from)))
}
