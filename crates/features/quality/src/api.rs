//! REST under `/api/v1/quality` (admins only). Thin: everything goes through
//! [`QualityService`].
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies query/path types"
)]

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use mydia_http::auth::AdminUser;
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::attrs::{CanonicalAttrs, HdrBase, MediaType};
use crate::custom_formats::{
    CustomFormatScoreResult, MatchedFormatDetail, PatternMatchStatus, PatternTestResult,
};
use crate::guide::matching::{GuideIssue, IssueCount, LibraryMatch, MatchExample};
use crate::guide::suggest::{LibrarySummary, Suggestion, SuggestionReason, ValueCount};
use crate::guide::{
    GuideAnswers, GuideAudio, GuideCodec, GuideHdr, GuideLibrary, GuideNote, GuidePreview,
    GuideProfile, GuideResolution, GuideRules, GuideSize, GuideSizeLimit, GuideStatus, GuideUpdate,
    GuideUpgrades, QualityGuide,
};
use crate::parser::ParsedQuality;
use crate::service::{
    CustomFormatInput, CustomFormatPatch, CustomFormatView, ParsedQualitySummary,
    ProfileFormatScore, QualityProfileInput, QualityProfilePatch, QualityProfileView,
    QualityService, ScoreReleaseRequest, ScoreReleaseResponse,
};
use crate::standards::{ComponentScores, QualityScoreResult, QualityStandards};
use crate::transfer::{PresetCategory, PresetProfile, QualityPreset, quality_presets};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/profiles", get(list_profiles).post(create_profile))
        .route(
            "/profiles/{id}",
            get(get_profile)
                .patch(update_profile)
                .delete(delete_profile),
        )
        .route("/profiles/import", post(import_profile))
        .route("/presets", get(list_presets))
        .route("/presets/{id}/import", post(import_preset))
        .route("/profiles/{id}/scores", put(set_profile_scores))
        .route(
            "/custom-formats",
            get(list_custom_formats).post(create_custom_format),
        )
        .route(
            "/custom-formats/{id}",
            get(get_custom_format)
                .patch(update_custom_format)
                .delete(delete_custom_format),
        )
        .route("/score", post(score_release))
        .route("/guide", get(get_guide).put(save_guide))
        .route("/guide/library", get(get_guide_library))
        .route("/guide/preview", post(preview_guide))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_profiles,
        create_profile,
        get_profile,
        update_profile,
        delete_profile,
        import_profile,
        list_presets,
        import_preset,
        set_profile_scores,
        list_custom_formats,
        create_custom_format,
        get_custom_format,
        update_custom_format,
        delete_custom_format,
        score_release,
        get_guide,
        get_guide_library,
        preview_guide,
        save_guide
    ),
    components(schemas(
        QualityProfileView,
        QualityProfileInput,
        QualityProfilePatch,
        QualityStandards,
        ProfileFormatScore,
        SetProfileScoresRequest,
        ImportProfileRequest,
        QualityPreset,
        PresetCategory,
        PresetProfile,
        CustomFormatView,
        CustomFormatInput,
        CustomFormatPatch,
        ScoreReleaseRequest,
        ScoreReleaseResponse,
        ParsedQualitySummary,
        ParsedQuality,
        CanonicalAttrs,
        HdrBase,
        MediaType,
        QualityScoreResult,
        ComponentScores,
        CustomFormatScoreResult,
        MatchedFormatDetail,
        PatternTestResult,
        PatternMatchStatus,
        GuideAnswers,
        GuideResolution,
        GuideSize,
        GuideSizeLimit,
        GuideCodec,
        GuideHdr,
        GuideAudio,
        GuideUpgrades,
        GuideRules,
        GuideNote,
        GuideStatus,
        GuideProfile,
        GuideLibrary,
        GuidePreview,
        GuideUpdate,
        LibrarySummary,
        ValueCount,
        Suggestion,
        SuggestionReason,
        LibraryMatch,
        GuideIssue,
        IssueCount,
        MatchExample,
        ErrorBody,
        ErrorDetail
    )),
    tags((name = "quality", description = "Quality profiles, custom formats, and release scoring"))
)]
pub(crate) struct Doc;

/// The kernel error shape, for the `OpenAPI` document.
#[derive(Serialize, ToSchema)]
#[schema(as = QualityErrorBody)]
pub(crate) struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Serialize, ToSchema)]
#[schema(as = QualityErrorDetail)]
pub(crate) struct ErrorDetail {
    code: String,
    message: String,
}

/// Optional query parameters for `DELETE /profiles/{id}`.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeleteProfileParams {
    /// Force deletion even when the profile is assigned to media items.
    force: Option<bool>,
}

/// Request body for `PUT /profiles/{id}/scores`.
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct SetProfileScoresRequest {
    pub scores: Vec<ProfileFormatScore>,
}

/// Request body for `POST /profiles/import`.
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct ImportProfileRequest {
    /// Where the exported profile (JSON or YAML) is served.
    pub url: String,
}

/// Imports an exported quality profile from a URL.
#[utoipa::path(
    post,
    path = "/profiles/import",
    operation_id = "quality_import_profile",
    tag = "quality",
    request_body = ImportProfileRequest,
    responses(
        (status = 201, description = "Imported quality profile", body = QualityProfileView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 409, description = "A profile with that name exists", body = ErrorBody),
        (status = 422, description = "The URL serves no valid profile", body = ErrorBody)
    )
)]
pub(crate) async fn import_profile(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(input): Json<ImportProfileRequest>,
) -> Result<(StatusCode, Json<QualityProfileView>), ApiError> {
    let created = QualityService::from_state(&state)
        .import_profile_url(&input.url)
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// Lists the curated quality profile presets.
#[utoipa::path(
    get,
    path = "/presets",
    operation_id = "quality_list_presets",
    tag = "quality",
    responses(
        (status = 200, description = "Presets", body = [QualityPreset]),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_presets(_admin: AdminUser) -> Json<&'static [QualityPreset]> {
    Json(quality_presets())
}

/// Creates the quality profile of a preset.
#[utoipa::path(
    post,
    path = "/presets/{id}/import",
    operation_id = "quality_import_preset",
    tag = "quality",
    params(("id" = String, Path, description = "Preset id")),
    responses(
        (status = 201, description = "Created quality profile", body = QualityProfileView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Preset not found", body = ErrorBody),
        (status = 422, description = "A profile with that name exists", body = ErrorBody)
    )
)]
pub(crate) async fn import_preset(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<QualityProfileView>), ApiError> {
    let created = QualityService::from_state(&state)
        .import_preset(&id)
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// Lists every quality profile ordered by name.
#[utoipa::path(
    get,
    path = "/profiles",
    operation_id = "quality_list_profiles",
    tag = "quality",
    responses(
        (status = 200, description = "Quality profiles", body = [QualityProfileView]),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_profiles(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Vec<QualityProfileView>>, ApiError> {
    Ok(Json(
        QualityService::from_state(&state).list_profiles().await?,
    ))
}

/// Creates a new quality profile.
#[utoipa::path(
    post,
    path = "/profiles",
    operation_id = "quality_create_profile",
    tag = "quality",
    request_body = QualityProfileInput,
    responses(
        (status = 201, description = "Created quality profile", body = QualityProfileView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Validation error", body = ErrorBody)
    )
)]
pub(crate) async fn create_profile(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(input): Json<QualityProfileInput>,
) -> Result<(StatusCode, Json<QualityProfileView>), ApiError> {
    let created = QualityService::from_state(&state)
        .create_profile(input)
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// Fetches a single quality profile by UUID.
#[utoipa::path(
    get,
    path = "/profiles/{id}",
    operation_id = "quality_get_profile",
    tag = "quality",
    params(("id" = Uuid, Path, description = "Quality profile id")),
    responses(
        (status = 200, description = "Quality profile", body = QualityProfileView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Quality profile not found", body = ErrorBody)
    )
)]
pub(crate) async fn get_profile(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<Uuid>,
) -> Result<Json<QualityProfileView>, ApiError> {
    Ok(Json(
        QualityService::from_state(&state).get_profile(id).await?,
    ))
}

/// Updates an existing quality profile.
#[utoipa::path(
    patch,
    path = "/profiles/{id}",
    operation_id = "quality_update_profile",
    tag = "quality",
    params(("id" = Uuid, Path, description = "Quality profile id")),
    request_body = QualityProfilePatch,
    responses(
        (status = 200, description = "Updated quality profile", body = QualityProfileView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Quality profile not found", body = ErrorBody),
        (status = 422, description = "Validation error", body = ErrorBody)
    )
)]
pub(crate) async fn update_profile(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<Uuid>,
    Json(patch): Json<QualityProfilePatch>,
) -> Result<Json<QualityProfileView>, ApiError> {
    Ok(Json(
        QualityService::from_state(&state)
            .update_profile(id, patch)
            .await?,
    ))
}

/// Deletes a quality profile. Refuses with 409 if in use unless `?force=true`.
#[utoipa::path(
    delete,
    path = "/profiles/{id}",
    operation_id = "quality_delete_profile",
    tag = "quality",
    params(
        ("id" = Uuid, Path, description = "Quality profile id"),
        DeleteProfileParams
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Quality profile not found", body = ErrorBody),
        (status = 409, description = "Quality profile is in use", body = ErrorBody)
    )
)]
pub(crate) async fn delete_profile(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<Uuid>,
    Query(params): Query<DeleteProfileParams>,
) -> Result<StatusCode, ApiError> {
    QualityService::from_state(&state)
        .delete_profile(id, params.force.unwrap_or(false))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Replaces a quality profile's custom format score assignments.
#[utoipa::path(
    put,
    path = "/profiles/{id}/scores",
    operation_id = "quality_set_profile_scores",
    tag = "quality",
    params(("id" = Uuid, Path, description = "Quality profile id")),
    request_body = SetProfileScoresRequest,
    responses(
        (status = 200, description = "Updated quality profile with new scores", body = QualityProfileView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Quality profile not found", body = ErrorBody),
        (status = 422, description = "Validation error", body = ErrorBody)
    )
)]
pub(crate) async fn set_profile_scores(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<Uuid>,
    Json(req): Json<SetProfileScoresRequest>,
) -> Result<Json<QualityProfileView>, ApiError> {
    Ok(Json(
        QualityService::from_state(&state)
            .set_profile_scores(id, req.scores)
            .await?,
    ))
}

/// Lists all custom formats (built-ins merged with overrides, then operator formats).
#[utoipa::path(
    get,
    path = "/custom-formats",
    operation_id = "quality_list_custom_formats",
    tag = "quality",
    responses(
        (status = 200, description = "Custom formats", body = [CustomFormatView]),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_custom_formats(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Vec<CustomFormatView>>, ApiError> {
    Ok(Json(
        QualityService::from_state(&state)
            .list_custom_formats()
            .await?,
    ))
}

/// Creates a new operator-defined custom format.
#[utoipa::path(
    post,
    path = "/custom-formats",
    operation_id = "quality_create_custom_format",
    tag = "quality",
    request_body = CustomFormatInput,
    responses(
        (status = 201, description = "Created custom format", body = CustomFormatView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Validation error", body = ErrorBody)
    )
)]
pub(crate) async fn create_custom_format(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(input): Json<CustomFormatInput>,
) -> Result<(StatusCode, Json<CustomFormatView>), ApiError> {
    let created = QualityService::from_state(&state)
        .create_custom_format(input)
        .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// Fetches a single custom format by UUID or slug.
#[utoipa::path(
    get,
    path = "/custom-formats/{id}",
    operation_id = "quality_get_custom_format",
    tag = "quality",
    params(("id" = String, Path, description = "Custom format UUID or slug")),
    responses(
        (status = 200, description = "Custom format", body = CustomFormatView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Custom format not found", body = ErrorBody)
    )
)]
pub(crate) async fn get_custom_format(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<CustomFormatView>, ApiError> {
    Ok(Json(
        QualityService::from_state(&state)
            .get_custom_format(&id)
            .await?,
    ))
}

/// Updates an operator custom format, or creates/updates an override for a built-in format.
#[utoipa::path(
    patch,
    path = "/custom-formats/{id}",
    operation_id = "quality_update_custom_format",
    tag = "quality",
    params(("id" = String, Path, description = "Custom format UUID or slug")),
    request_body = CustomFormatPatch,
    responses(
        (status = 200, description = "Updated custom format", body = CustomFormatView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Custom format not found", body = ErrorBody),
        (status = 422, description = "Validation error", body = ErrorBody)
    )
)]
pub(crate) async fn update_custom_format(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Json(patch): Json<CustomFormatPatch>,
) -> Result<Json<CustomFormatView>, ApiError> {
    Ok(Json(
        QualityService::from_state(&state)
            .update_custom_format(&id, patch)
            .await?,
    ))
}

/// Deletes an operator custom format, or resets an overridden built-in format.
#[utoipa::path(
    delete,
    path = "/custom-formats/{id}",
    operation_id = "quality_delete_custom_format",
    tag = "quality",
    params(("id" = String, Path, description = "Custom format UUID or slug")),
    responses(
        (status = 204, description = "Deleted or reset"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Custom format not found", body = ErrorBody),
        (status = 422, description = "Built-in format cannot be deleted", body = ErrorBody)
    )
)]
pub(crate) async fn delete_custom_format(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    QualityService::from_state(&state)
        .delete_custom_format(&id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Parses and scores a release name against an optional quality profile (and
/// optionally tests raw custom format regex patterns).
#[utoipa::path(
    post,
    path = "/score",
    operation_id = "quality_score_release",
    tag = "quality",
    request_body = ScoreReleaseRequest,
    responses(
        (status = 200, description = "Parsed quality and score breakdown", body = ScoreReleaseResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Quality profile not found", body = ErrorBody),
        (status = 422, description = "Validation error", body = ErrorBody)
    )
)]
pub(crate) async fn score_release(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(req): Json<ScoreReleaseRequest>,
) -> Result<Json<ScoreReleaseResponse>, ApiError> {
    Ok(Json(
        QualityService::from_state(&state)
            .score_release(req)
            .await?,
    ))
}

/// The answers of the guided quality setup and the profile they made.
#[utoipa::path(
    get,
    path = "/guide",
    operation_id = "quality_get_guide",
    tag = "quality",
    responses(
        (status = 200, description = "Stored answers", body = GuideStatus),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn get_guide(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<GuideStatus>, ApiError> {
    Ok(Json(QualityGuide::from_state(&state).status().await?))
}

/// What the library is like, answers that would suit it, and how it compares
/// with the stored ones.
#[utoipa::path(
    get,
    path = "/guide/library",
    operation_id = "quality_get_guide_library",
    tag = "quality",
    responses(
        (status = 200, description = "Library analysis", body = GuideLibrary),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn get_guide_library(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<GuideLibrary>, ApiError> {
    Ok(Json(QualityGuide::from_state(&state).library().await?))
}

/// The profile a set of answers would make, and how the library compares with
/// it. Stores nothing.
#[utoipa::path(
    post,
    path = "/guide/preview",
    operation_id = "quality_preview_guide",
    tag = "quality",
    request_body = GuideAnswers,
    responses(
        (status = 200, description = "Profile and library match", body = GuidePreview),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn preview_guide(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(answers): Json<GuideAnswers>,
) -> Result<Json<GuidePreview>, ApiError> {
    Ok(Json(
        QualityGuide::from_state(&state).preview(answers).await?,
    ))
}

/// Stores the answers: makes or updates their profile, makes it the default,
/// and on request lets the whole library follow it.
#[utoipa::path(
    put,
    path = "/guide",
    operation_id = "quality_save_guide",
    tag = "quality",
    request_body = GuideUpdate,
    responses(
        (status = 200, description = "Stored answers", body = GuideStatus),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn save_guide(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(update): Json<GuideUpdate>,
) -> Result<Json<GuideStatus>, ApiError> {
    Ok(Json(QualityGuide::from_state(&state).save(update).await?))
}
