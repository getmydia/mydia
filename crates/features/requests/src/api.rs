//! REST routes under `/api/v1/requests`. Thin: everything goes through
//! [`RequestsService`].
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies query/path types"
)]

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mydia_http::auth::{AdminUser, AtLeast, CurrentUser};
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::error::RequestsError;
use crate::service::{
    ApproveRequestInput, CreateRequestInput, MediaRequestView, RejectRequestInput,
    RequestMediaType, RequestStatsResponse, RequestStatus, RequestUserView, RequestsService,
    UserRequestStats,
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list_requests).post(create_request))
        .route("/me", get(list_my_requests))
        .route("/stats", get(get_stats))
        .route("/{id}", get(get_request).delete(cancel_request))
        .route("/{id}/approve", post(approve_request))
        .route("/{id}/reject", post(reject_request))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_requests,
        create_request,
        list_my_requests,
        get_stats,
        get_request,
        cancel_request,
        approve_request,
        reject_request
    ),
    components(schemas(
        MediaRequestView,
        RequestUserView,
        RequestMediaType,
        RequestStatus,
        CreateRequestInput,
        ApproveRequestInput,
        RejectRequestInput,
        RequestStatsResponse,
        UserRequestStats,
        ErrorBody,
        ErrorDetail
    )),
    tags((name = "requests", description = "Media request submission, review, and statistics"))
)]
pub(crate) struct Doc;

/// The kernel error shape, for the `OpenAPI` document.
#[derive(Serialize, ToSchema)]
#[schema(as = RequestsErrorBody)]
pub(crate) struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Serialize, ToSchema)]
#[schema(as = RequestsErrorDetail)]
pub(crate) struct ErrorDetail {
    code: String,
    message: String,
}

/// Optional query parameters for `GET /api/v1/requests`.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListRequestsParams {
    /// Filter by request status (`pending`, `approved`, `rejected`, or `all`).
    #[param(value_type = Option<RequestStatus>)]
    status: Option<String>,
    /// Filter by media type (`movie`, `tv_show`, or `all`).
    #[param(value_type = Option<RequestMediaType>)]
    media_type: Option<String>,
    /// Filter by requester user UUID.
    requester_id: Option<Uuid>,
}

/// Optional query parameters for `GET /api/v1/requests/me`.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListMyRequestsParams {
    /// Filter by request status (`pending`, `approved`, `rejected`, or `all`).
    #[param(value_type = Option<RequestStatus>)]
    status: Option<String>,
    /// Filter by media type (`movie`, `tv_show`, or `all`).
    #[param(value_type = Option<RequestMediaType>)]
    media_type: Option<String>,
}

/// Optional query parameters for `GET /api/v1/requests/stats`.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct StatsParams {
    /// Restrict statistics to a single requester UUID.
    user_id: Option<Uuid>,
}

fn parse_status(raw: Option<&str>) -> Result<Option<RequestStatus>, RequestsError> {
    match raw.map(str::trim) {
        None | Some("" | "all") => Ok(None),
        Some(other) => RequestStatus::parse(other)
            .map(Some)
            .ok_or_else(|| RequestsError::Invalid(format!("invalid status: {other}"))),
    }
}

fn parse_media_type(raw: Option<&str>) -> Result<Option<RequestMediaType>, RequestsError> {
    match raw.map(str::trim) {
        None | Some("" | "all") => Ok(None),
        Some(other) => RequestMediaType::parse(other)
            .map(Some)
            .ok_or_else(|| RequestsError::Invalid(format!("invalid media_type: {other}"))),
    }
}

/// Lists all media requests for admin review, optionally filtered by `status`,
/// `media_type`, and/or `requester_id`, ordered newest first.
#[utoipa::path(
    get,
    path = "",
    operation_id = "requests_list_all",
    tag = "requests",
    params(ListRequestsParams),
    responses(
        (status = 200, description = "Media requests", body = [MediaRequestView]),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Invalid filter parameter", body = ErrorBody)
    )
)]
pub(crate) async fn list_requests(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Query(params): Query<ListRequestsParams>,
) -> Result<Json<Vec<MediaRequestView>>, ApiError> {
    let status = parse_status(params.status.as_deref())?;
    let media_type = parse_media_type(params.media_type.as_deref())?;
    let rows = RequestsService::from_state(&state)
        .list_all_filtered(status, media_type, params.requester_id)
        .await?;
    Ok(Json(rows))
}

/// Submits a new media request for the signed-in guest.
#[utoipa::path(
    post,
    path = "",
    operation_id = "requests_create_request",
    tag = "requests",
    request_body = CreateRequestInput,
    responses(
        (status = 201, description = "Created media request", body = MediaRequestView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Only guest accounts may submit requests", body = ErrorBody),
        (status = 409, description = "Media already in library or request already exists", body = ErrorBody),
        (status = 422, description = "Validation error", body = ErrorBody)
    )
)]
pub(crate) async fn create_request(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Json(input): Json<CreateRequestInput>,
) -> Result<(StatusCode, Json<MediaRequestView>), ApiError> {
    let created = RequestsService::from_state(&state)
        .create_request(&principal, input)
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// Lists the signed-in user's own media requests, optionally filtered by
/// `status` and/or `media_type`, ordered newest first.
#[utoipa::path(
    get,
    path = "/me",
    operation_id = "requests_list_mine",
    tag = "requests",
    params(ListMyRequestsParams),
    responses(
        (status = 200, description = "Current user's media requests", body = [MediaRequestView]),
        (status = 401, description = "Not signed in"),
        (status = 422, description = "Invalid filter parameter", body = ErrorBody)
    )
)]
pub(crate) async fn list_my_requests(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Query(params): Query<ListMyRequestsParams>,
) -> Result<Json<Vec<MediaRequestView>>, ApiError> {
    let status = parse_status(params.status.as_deref())?;
    let media_type = parse_media_type(params.media_type.as_deref())?;
    let rows = RequestsService::from_state(&state)
        .list_for_user_filtered(&principal, status, media_type)
        .await?;
    Ok(Json(rows))
}

/// Returns aggregate and per-user media request statistics.
#[utoipa::path(
    get,
    path = "/stats",
    operation_id = "requests_get_stats",
    tag = "requests",
    params(StatsParams),
    responses(
        (status = 200, description = "Media request statistics", body = RequestStatsResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn get_stats(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Query(params): Query<StatsParams>,
) -> Result<Json<RequestStatsResponse>, ApiError> {
    let summary = RequestsService::from_state(&state)
        .stats(params.user_id)
        .await?;
    Ok(Json(summary))
}

/// Fetches a single media request by UUID (own request or admin).
#[utoipa::path(
    get,
    path = "/{id}",
    operation_id = "requests_get_request",
    tag = "requests",
    params(("id" = Uuid, Path, description = "Media request ID")),
    responses(
        (status = 200, description = "Media request", body = MediaRequestView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not the requester or an admin", body = ErrorBody),
        (status = 404, description = "Media request not found", body = ErrorBody)
    )
)]
pub(crate) async fn get_request(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Json<MediaRequestView>, ApiError> {
    let view = RequestsService::from_state(&state)
        .get_request(&principal, id)
        .await?;
    Ok(Json(view))
}

/// Withdraws a pending media request (requester or admin).
#[utoipa::path(
    delete,
    path = "/{id}",
    operation_id = "requests_cancel_request",
    tag = "requests",
    params(("id" = Uuid, Path, description = "Media request ID")),
    responses(
        (status = 204, description = "Cancelled"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not the requester or an admin", body = ErrorBody),
        (status = 404, description = "Media request not found", body = ErrorBody),
        (status = 409, description = "Request is no longer pending", body = ErrorBody)
    )
)]
pub(crate) async fn cancel_request(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    RequestsService::from_state(&state)
        .cancel_request(&principal, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Approves a media request, optionally attaching or fulfilling a library item.
/// Approving an already approved or previously rejected request re-links it.
#[utoipa::path(
    post,
    path = "/{id}/approve",
    operation_id = "requests_approve_request",
    tag = "requests",
    params(("id" = Uuid, Path, description = "Media request ID")),
    request_body = ApproveRequestInput,
    responses(
        (status = 200, description = "Approved media request", body = MediaRequestView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Media request not found", body = ErrorBody),
        (status = 503, description = "Library fulfillment failed", body = ErrorBody)
    )
)]
pub(crate) async fn approve_request(
    State(state): State<AppState>,
    AtLeast(admin): AdminUser,
    Path(id): Path<Uuid>,
    body: Option<Json<ApproveRequestInput>>,
) -> Result<Json<MediaRequestView>, ApiError> {
    let input = body.map(|b| b.0).unwrap_or_default();
    let view = RequestsService::from_state(&state)
        .approve_request(&admin, id, input)
        .await?;
    Ok(Json(view))
}

/// Rejects a media request with a required rejection reason. Rejecting an
/// approved request revokes the approval.
#[utoipa::path(
    post,
    path = "/{id}/reject",
    operation_id = "requests_reject_request",
    tag = "requests",
    params(("id" = Uuid, Path, description = "Media request ID")),
    request_body = RejectRequestInput,
    responses(
        (status = 200, description = "Rejected media request", body = MediaRequestView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Media request not found", body = ErrorBody),
        (status = 422, description = "Validation error", body = ErrorBody)
    )
)]
pub(crate) async fn reject_request(
    State(state): State<AppState>,
    AtLeast(admin): AdminUser,
    Path(id): Path<Uuid>,
    Json(input): Json<RejectRequestInput>,
) -> Result<Json<MediaRequestView>, ApiError> {
    let view = RequestsService::from_state(&state)
        .reject_request(&admin, id, input)
        .await?;
    Ok(Json(view))
}
