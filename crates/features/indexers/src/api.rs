#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies query/path types"
)]
//! REST under `/api/v1/indexers`.
//!
//! The five Elixir `IndexerController` routes keep their exact paths,
//! response shapes and `CurrentUser` auth. The additional admin-page/search
//! routes (`/search`, `/tracker-rules`, `/trackers`, `/cardigann/*`,
//! `/categories`, indexer CRUD) are admin-only except search and categories,
//! which the `/search` page uses for signed-in users.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use mydia_core::error::ErrorKind;
use mydia_http::auth::{AdminUser, AtLeast, CurrentUser, EditorUser};
use mydia_http::{ApiError, AppState};
use mydia_settings::{Settings, SettingsError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, OpenApi, ToSchema};

use crate::cardigann::prowlarr::EngineKind;
use crate::category;
use crate::configs::{IndexerConfigInput, IndexerConfigView, TrackerRuleInput, TrackerRuleView};
use crate::definitions::{
    CardigannTestResult, DefinitionFilter, DefinitionSetting, DefinitionSettingOption,
    DefinitionView, SyncStats,
};
use crate::error::IndexerError;
use crate::health::{HealthResult, RateLimitStats};
use crate::login_flow::{IndexerLoginAnswers, IndexerLoginResult};
use crate::manual::{
    FilePreviewResponse, ManualGrabRequest, ManualSearchRequest, ManualSearchResponse,
};
use crate::model::{
    BlockingDownload, ManualGrabOutcome, PausedIndexer, PausedIndexerOutcome, PausedIndexerRetest,
    PriorAttempt, ProwlarrIndexer, SearchResult,
};
use crate::service::{IndexersService, SearchAllOptions, SearchAllResult};
use crate::sightings::TrackerRow;
use crate::stats::SearchStatsSummary;

/// `/api/v1/indexers/` (trailing slash). The OpenAPI document, and so the
/// SPA's generated client, spells the collection route `"/"`; axum nests that
/// at `/api/v1/indexers` only, so the slashed spelling is merged at the top
/// level (static paths outrank the `/api/v1` nest).
pub(crate) fn trailing_slash_routes() -> Router<AppState> {
    Router::new().route("/api/v1/indexers/", get(list_indexers).post(create_indexer))
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list_indexers).post(create_indexer))
        .route("/searchable", get(list_searchable))
        .route("/refresh", post(refresh_indexers))
        .route("/test", post(test_unsaved_indexer))
        .route("/search", get(search))
        .route("/search/manual", post(manual_search))
        .route("/search/stats", get(search_stats))
        .route("/search/failures", get(search_failures))
        .route("/grab", post(manual_grab))
        .route("/grab/files", post(preview_grab_files))
        .route("/categories", get(list_categories))
        .route("/trackers", get(list_trackers))
        .route(
            "/tracker-rules",
            get(list_tracker_rules).post(create_tracker_rule),
        )
        .route(
            "/tracker-rules/{id}",
            get(get_tracker_rule)
                .patch(update_tracker_rule)
                .delete(delete_tracker_rule),
        )
        .route("/flaresolverr", get(flaresolverr_status))
        .route("/flaresolverr/test", post(flaresolverr_test))
        .route(
            "/cardigann/engine",
            get(cardigann_engine).put(update_cardigann_engine),
        )
        .route("/cardigann/engine/retry", post(retry_cardigann_engine))
        .route(
            "/cardigann/engine/cache",
            delete(delete_cardigann_engine_cache),
        )
        .route("/cardigann/summary", get(definitions_summary))
        .route("/cardigann/health", get(cardigann_health))
        .route("/cardigann/sync", post(sync_definitions))
        .route("/cardigann/definitions", get(list_definitions))
        .route("/cardigann/definitions/{id}", get(get_definition))
        .route(
            "/cardigann/definitions/{id}/settings",
            get(get_definition_settings),
        )
        .route("/cardigann/definitions/{id}/add", post(add_definition))
        .route(
            "/cardigann/definitions/{id}/remove",
            post(remove_definition),
        )
        .route(
            "/cardigann/definitions/{id}/enable",
            post(enable_definition),
        )
        .route(
            "/cardigann/definitions/{id}/disable",
            post(disable_definition),
        )
        .route(
            "/cardigann/definitions/{id}/config",
            put(configure_definition),
        )
        .route(
            "/cardigann/definitions/{id}/flaresolverr",
            put(definition_flaresolverr),
        )
        .route("/cardigann/definitions/{id}/test", post(test_definition))
        .route(
            "/cardigann/definitions/{id}/login",
            post(begin_definition_login),
        )
        .route(
            "/cardigann/definitions/{id}/login/answers",
            post(answer_definition_login),
        )
        .route("/prowlarr/{id}/indexers", get(list_prowlarr_indexers))
        .route(
            "/{id}",
            get(get_indexer)
                .patch(update_indexer)
                .delete(delete_indexer),
        )
        .route("/{id}/test", post(test_indexer))
        .route("/{id}/reset-failures", post(reset_failures))
        .route("/{id}/retest-paused", post(retest_paused_indexers))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_indexers,
        list_searchable,
        create_indexer,
        refresh_indexers,
        search,
        manual_search,
        manual_grab,
        preview_grab_files,
        search_stats,
        search_failures,
        list_categories,
        list_trackers,
        list_tracker_rules,
        create_tracker_rule,
        get_tracker_rule,
        update_tracker_rule,
        delete_tracker_rule,
        flaresolverr_status,
        flaresolverr_test,
        cardigann_engine,
        update_cardigann_engine,
        retry_cardigann_engine,
        delete_cardigann_engine_cache,
        definitions_summary,
        cardigann_health,
        sync_definitions,
        list_definitions,
        get_definition,
        get_definition_settings,
        add_definition,
        remove_definition,
        enable_definition,
        disable_definition,
        configure_definition,
        definition_flaresolverr,
        test_definition,
        begin_definition_login,
        answer_definition_login,
        list_prowlarr_indexers,
        get_indexer,
        update_indexer,
        delete_indexer,
        test_indexer,
        test_unsaved_indexer,
        reset_failures,
        retest_paused_indexers
    ),
    components(schemas(
        IndexerListResponse,
        IndexerListItem,
        IndexerDetailResponse,
        IndexerDetail,
        IndexerMessageResponse,
        HealthResult,
        RateLimitStats,
        IndexerConfigView,
        IndexerConfigInput,
        TrackerRuleView,
        TrackerRuleInput,
        TrackerRow,
        DefinitionSetting,
        DefinitionSettingOption,
        DefinitionView,
        CardigannTestResult,
        SyncStats,
        SearchAllResult,
        SearchResult,
        ManualSearchRequest,
        ManualSearchResponse,
        crate::manual::ManualSearchEvent,
        crate::search_events::ItemSearchFinished,
        crate::manual::ManualIndexerProgress,
        crate::service::IndexerProgressStatus,
        crate::manual::ManualSearchResult,
        crate::manual::ExistingFilesSummary,
        BlockingDownload,
        PriorAttempt,
        ManualGrabRequest,
        ManualGrabOutcome,
        crate::model::GrabDownload,
        crate::model::ManualGrabTarget,
        ProwlarrIndexer,
        PausedIndexer,
        PausedIndexerOutcome,
        PausedIndexerRetest,
        SearchStatsSummary,
        IndexerConfigureRequest,
        DefinitionFlaresolverrRequest,
        crate::admin::FlareSolverrSummary,
        crate::admin::FlareSolverrTestRequest,
        crate::admin::FlareSolverrTestResult,
        CardigannEngineRequest,
        crate::admin::CardigannEngineStatus,
        crate::admin::CardigannHealth,
        IndexerErrorBody
    )),
    tags((name = "indexers", description = "Indexer configuration, Cardigann definitions, tracker rules and search"))
)]
pub(crate) struct Doc;

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = IndexerErrorBody)]
pub(crate) struct IndexerErrorBody {
    error: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = IndexerListResponse)]
pub(crate) struct IndexerListResponse {
    data: Vec<IndexerListItem>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = IndexerListItem)]
pub(crate) struct IndexerListItem {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    enabled: bool,
    priority: i32,
    base_url: Option<String>,
    rate_limit: Option<i32>,
    health: HealthResult,
    rate_limit_stats: RateLimitStats,
    consecutive_failures: i32,
    /// While Mydia holds off after an HTTP 429, when it resumes.
    cooldown_until: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = IndexerDetailResponse)]
pub(crate) struct IndexerDetailResponse {
    data: IndexerDetail,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = IndexerDetail)]
pub(crate) struct IndexerDetail {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    enabled: bool,
    priority: i32,
    base_url: Option<String>,
    api_key: Option<String>,
    indexer_ids: Vec<String>,
    categories: Vec<String>,
    rate_limit: Option<i32>,
    min_post_age_minutes: Option<i32>,
    connection_settings: Value,
    health: HealthResult,
    rate_limit_stats: RateLimitStats,
    consecutive_failures: i32,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = IndexerMessageResponse)]
pub(crate) struct IndexerMessageResponse {
    message: String,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct SearchQuery {
    q: Option<String>,
    min_seeders: Option<i64>,
    max_results: Option<u64>,
    categories: Option<String>,
    library_type: Option<String>,
    indexer_ids: Option<String>,
    deduplicate: Option<bool>,
    deadline_ms: Option<u64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct StatsQuery {
    window: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct FailuresQuery {
    indexer_id: String,
    limit: Option<u64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DefinitionQuery {
    #[serde(rename = "type")]
    kind: Option<String>,
    language: Option<String>,
    enabled: Option<bool>,
    in_library: Option<bool>,
    search: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = IndexerConfigureRequest)]
pub(crate) struct IndexerConfigureRequest {
    config: Value,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = IndexerDefinitionFlaresolverrRequest)]
pub(crate) struct DefinitionFlaresolverrRequest {
    required: Option<bool>,
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct CardigannEngineRequest {
    // Text here, so that the setting's own rule and error text apply.
    #[schema(value_type = EngineKind)]
    engine: String,
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"error": "Indexer not found"})),
    )
        .into_response()
}

fn service(state: &AppState) -> IndexersService {
    IndexersService::from_state(state)
}

/// One indexer a search can be limited to.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = SearchableIndexer)]
pub(crate) struct SearchableIndexer {
    id: String,
    name: String,
    /// The connection's type, or `cardigann` for a definition.
    #[serde(rename = "type")]
    kind: String,
}

/// The enabled indexers the search page offers, for any signed-in user:
/// connections first, then Cardigann definitions while Cardigann is on.
#[utoipa::path(
    get,
    path = "/searchable",
    operation_id = "indexers_list_searchable",
    tag = "indexers",
    responses(
        (status = 200, description = "Enabled indexers", body = Vec<SearchableIndexer>),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn list_searchable(
    State(state): State<AppState>,
    _user: CurrentUser,
) -> Result<Json<Vec<SearchableIndexer>>, ApiError> {
    let service = service(&state);
    let mut indexers: Vec<SearchableIndexer> = service
        .list_indexers()
        .await?
        .into_iter()
        .filter(|record| record.enabled)
        .map(|record| SearchableIndexer {
            id: record.id,
            name: record.name,
            kind: record.kind,
        })
        .collect();
    if service.cardigann_enabled() {
        let enabled = DefinitionFilter {
            enabled: Some(true),
            ..DefinitionFilter::default()
        };
        indexers.extend(
            service
                .list_definitions(enabled)
                .await?
                .into_iter()
                .map(|definition| SearchableIndexer {
                    id: definition.id,
                    name: definition.name,
                    kind: "cardigann".to_owned(),
                }),
        );
    }
    Ok(Json(indexers))
}

/// Lists all indexer configurations with health and rate limit status.
#[utoipa::path(
    get,
    path = "/",
    operation_id = "indexers_list_indexers",
    tag = "indexers",
    responses(
        (status = 200, description = "Indexers with health and rate limit status", body = IndexerListResponse),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn list_indexers(
    State(state): State<AppState>,
    _user: CurrentUser,
) -> Result<Json<IndexerListResponse>, ApiError> {
    let service = service(&state);
    let rows = service.list_indexers_with_status().await?;
    Ok(Json(IndexerListResponse {
        data: rows
            .into_iter()
            .map(|(record, health, stats, failures)| IndexerListItem {
                cooldown_until: service.cooldown_until(&record.id),
                id: record.id,
                name: record.name,
                kind: record.kind,
                enabled: record.enabled,
                priority: record.priority,
                base_url: record.base_url,
                rate_limit: record.rate_limit,
                health,
                rate_limit_stats: stats,
                consecutive_failures: failures,
            })
            .collect(),
    }))
}

/// Creates an indexer configuration.
#[utoipa::path(
    post,
    path = "/",
    operation_id = "indexers_create_indexer",
    tag = "indexers",
    request_body = IndexerConfigInput,
    responses(
        (status = 201, description = "Created indexer", body = IndexerConfigView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Validation error", body = IndexerErrorBody)
    )
)]
pub(crate) async fn create_indexer(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(input): Json<IndexerConfigInput>,
) -> Result<(StatusCode, Json<IndexerConfigView>), ApiError> {
    let record = service(&state).create_indexer(input).await?;
    Ok((
        StatusCode::CREATED,
        Json(IndexerConfigView::detailed(&record)),
    ))
}

/// Forces a refresh of all indexer health checks.
#[utoipa::path(
    post,
    path = "/refresh",
    operation_id = "indexers_refresh_indexers",
    tag = "indexers",
    responses(
        (status = 202, description = "Refresh initiated", body = IndexerMessageResponse),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn refresh_indexers(
    State(state): State<AppState>,
    _user: CurrentUser,
) -> Result<(StatusCode, Json<IndexerMessageResponse>), ApiError> {
    service(&state).refresh_all_indexers().await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(IndexerMessageResponse {
            message: "Health check refresh initiated".to_owned(),
        }),
    ))
}

/// Gets a specific indexer configuration with health status.
#[utoipa::path(
    get,
    path = "/{id}",
    operation_id = "indexers_get_indexer",
    tag = "indexers",
    params(("id" = String, Path, description = "Indexer id or runtime id")),
    responses(
        (status = 200, description = "Indexer with health and rate limit status", body = IndexerDetailResponse),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Indexer not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn get_indexer(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let svc = service(&state);
    let record = match svc.get_indexer(&id).await {
        Ok(record) => record,
        Err(IndexerError::NotFound(_)) => return Ok(not_found()),
        Err(error) => return Err(error.into()),
    };
    let health = match svc.check_health(&record.id, false).await {
        Ok(health) => health,
        Err(IndexerError::NotFound(_)) => return Ok(not_found()),
        Err(error) => return Err(error.into()),
    };
    let stats = svc.runtime().rate_limit_stats(&record.id);
    let failures = svc.runtime().failure_count(&record.id);
    Ok(Json(IndexerDetailResponse {
        data: IndexerDetail {
            id: record.id.clone(),
            name: record.name,
            kind: record.kind,
            enabled: record.enabled,
            priority: record.priority,
            base_url: record.base_url,
            api_key: record
                .api_key
                .filter(|k| !k.is_empty())
                .map(|_| "***".to_owned()),
            indexer_ids: record.indexer_ids,
            categories: record.categories,
            rate_limit: record.rate_limit,
            min_post_age_minutes: record.min_post_age_minutes,
            // Free-form, so an operator may have put a secret in it.
            connection_settings: if user.is_admin() {
                record.connection_settings
            } else {
                json!({})
            },
            health,
            rate_limit_stats: stats,
            consecutive_failures: failures,
        },
    })
    .into_response())
}

/// Updates an indexer configuration.
#[utoipa::path(
    patch,
    path = "/{id}",
    operation_id = "indexers_update_indexer",
    tag = "indexers",
    params(("id" = String, Path, description = "Indexer id")),
    request_body = IndexerConfigInput,
    responses(
        (status = 200, description = "Updated indexer", body = IndexerConfigView),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Indexer not found", body = IndexerErrorBody),
        (status = 422, description = "Validation error", body = IndexerErrorBody)
    )
)]
pub(crate) async fn update_indexer(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Json(input): Json<IndexerConfigInput>,
) -> Result<Json<IndexerConfigView>, ApiError> {
    let record = service(&state).update_indexer(&id, input).await?;
    Ok(Json(IndexerConfigView::detailed(&record)))
}

/// Deletes an indexer configuration.
#[utoipa::path(
    delete,
    path = "/{id}",
    operation_id = "indexers_delete_indexer",
    tag = "indexers",
    params(("id" = String, Path, description = "Indexer id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Indexer not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn delete_indexer(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    service(&state).delete_indexer(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Tests connection to a specific indexer (forces a fresh check).
#[utoipa::path(
    post,
    path = "/{id}/test",
    operation_id = "indexers_test_indexer",
    tag = "indexers",
    params(("id" = String, Path, description = "Indexer id")),
    responses(
        (status = 200, description = "Test result with health status", body = Value),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Indexer not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn test_indexer(
    State(state): State<AppState>,
    _user: CurrentUser,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    match service(&state).check_health(&id, true).await {
        Ok(health) => Ok(Json(json!({"data": health})).into_response()),
        Err(IndexerError::NotFound(_)) => Ok(not_found()),
        Err(error) => Err(error.into()),
    }
}

/// Tests connection settings before an indexer is saved.
#[utoipa::path(
    post,
    path = "/test",
    operation_id = "indexers_test_unsaved_indexer",
    tag = "indexers",
    request_body = IndexerConfigInput,
    responses(
        (status = 200, description = "Test result with health status", body = Value),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Invalid configuration", body = IndexerErrorBody)
    )
)]
pub(crate) async fn test_unsaved_indexer(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(input): Json<IndexerConfigInput>,
) -> Result<Json<Value>, ApiError> {
    let health = service(&state).test_unsaved_indexer(input).await?;
    Ok(Json(json!({"data": health})))
}

/// Resets the failure counter for a specific indexer.
#[utoipa::path(
    post,
    path = "/{id}/reset-failures",
    operation_id = "indexers_reset_indexer_failures",
    tag = "indexers",
    params(("id" = String, Path, description = "Indexer id")),
    responses(
        (status = 200, description = "Failure counter reset", body = IndexerMessageResponse),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Indexer not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn reset_failures(
    State(state): State<AppState>,
    _user: CurrentUser,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    match service(&state).reset_failures(&id).await {
        Ok(()) => Ok(Json(IndexerMessageResponse {
            message: "Failure counter reset successfully".to_owned(),
        })
        .into_response()),
        Err(IndexerError::NotFound(_)) => Ok(not_found()),
        Err(error) => Err(error.into()),
    }
}

/// Asks Prowlarr to retest each paused indexer in a Prowlarr config's scope,
/// then re-reads what is still paused (`Indexers.retest_paused_prowlarr_indexers/1`).
#[utoipa::path(
    post,
    path = "/{id}/retest-paused",
    operation_id = "indexers_retest_paused_indexers",
    tag = "indexers",
    params(("id" = String, Path, description = "Indexer config id")),
    responses(
        (status = 200, description = "Retest outcomes and still-paused indexers", body = PausedIndexerRetest),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Neither an admin nor an editor"),
        (status = 404, description = "Indexer not found", body = IndexerErrorBody),
        (status = 503, description = "Prowlarr status request failed", body = IndexerErrorBody)
    )
)]
pub(crate) async fn retest_paused_indexers(
    State(state): State<AppState>,
    _editor: EditorUser,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let service = service(&state);
    let result = service.retest_paused_prowlarr_indexers(&id).await;
    if matches!(result, Err(IndexerError::NotFound(_))) {
        return Ok(not_found());
    }
    // Re-reads Prowlarr, so the list names only what is still paused.
    let _ = service.check_health(&id, true).await;
    match result {
        Ok(result) => Ok(Json(result).into_response()),
        Err(error) => Err(error.into()),
    }
}

/// Searches configured indexers (`/search` page and manual search). A caller
/// who may not grab a release gets the results without their links, and an
/// opaque id in place of `download_url`: the links carry the indexer's API key
/// or passkey.
#[utoipa::path(
    get,
    path = "/search",
    operation_id = "indexers_search",
    tag = "indexers",
    params(SearchQuery),
    responses(
        (status = 200, description = "Search results", body = SearchAllResult),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn search(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Query(query): Query<SearchQuery>,
) -> Result<Json<SearchAllResult>, ApiError> {
    let q = query.q.unwrap_or_default();
    if q.trim().is_empty() {
        return Ok(Json(SearchAllResult {
            results: Vec::new(),
            indexer_errors: Vec::new(),
            indexers_searched: 0,
        }));
    }
    let mut options = SearchAllOptions {
        min_seeders: query.min_seeders.unwrap_or(0),
        max_results: query
            .max_results
            .map(|v| usize::try_from(v).unwrap_or(100))
            .unwrap_or(100),
        deduplicate: query.deduplicate.unwrap_or(true),
        deadline_ms: query.deadline_ms.unwrap_or(120_000),
        // `/search` is the manual search UI (`ManualSearch`), which keeps
        // releases the automatic validity rule would drop.
        interactive: true,
        ..SearchAllOptions::default()
    };
    if let Some(kind) = query.library_type.as_deref()
        && kind != "all"
    {
        options.categories = category::categories_for_type(kind);
    }
    if let Some(raw) = query.categories.as_deref() {
        let parsed: Vec<i32> = raw
            .split(',')
            .filter_map(|v| v.trim().parse::<i32>().ok())
            .collect();
        if !parsed.is_empty() {
            options.categories = parsed;
        }
    }
    if let Some(raw) = query.indexer_ids.as_deref() {
        let ids: Vec<String> = raw
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .collect();
        if !ids.is_empty() {
            options.indexer_ids = Some(ids);
        }
    }
    let mut found = service(&state).search_all(&q, &options).await?;
    if !principal.can_edit_media() {
        found
            .results
            .iter_mut()
            .for_each(SearchResult::withhold_links);
    }
    Ok(Json(found))
}

/// Profile-aware manual search from the media detail page
/// (`Mydia.Indexers.ManualSearch` + `SearchHelpers.build_manual_ranking_opts`):
/// interactive indexer fan-out, manual ranking with profile limits and
/// identity removal kept visible, and the dialog's per-row context. Answers a
/// newline-delimited JSON stream (`ManualSearchEvent`): an `on_start` pending
/// event, one `indexer_result` per indexer as it settles, then the ranked
/// response.
#[utoipa::path(
    post,
    path = "/search/manual",
    operation_id = "indexers_manual_search",
    tag = "indexers",
    request_body = ManualSearchRequest,
    responses(
        (status = 200, description = "Newline-delimited JSON progress events ending with the ranked manual search response", content_type = "application/x-ndjson", body = crate::manual::ManualSearchEvent),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Media item or episode not found", body = IndexerErrorBody),
        (status = 422, description = "Invalid search context", body = IndexerErrorBody)
    )
)]
pub(crate) async fn manual_search(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Json(request): Json<ManualSearchRequest>,
) -> Result<Response, ApiError> {
    Ok(crate::manual::manual_search_stream(&state, &principal, request).await?)
}

/// Manual grab of a search result (`SearchEvents.grab_opts/2` +
/// `Downloads.grab_async/2`): starts the download through the downloads
/// slice's `DownloadGrab` hook with manual semantics.
#[utoipa::path(
    post,
    path = "/grab",
    operation_id = "indexers_manual_grab",
    tag = "indexers",
    request_body = ManualGrabRequest,
    responses(
        (status = 201, description = "Download created and its target", body = ManualGrabOutcome),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user"),
        (status = 404, description = "Media item or episode not found", body = IndexerErrorBody),
        (status = 409, description = "Existing download or deleted target", body = IndexerErrorBody),
        (status = 422, description = "Invalid grab request", body = IndexerErrorBody),
        (status = 503, description = "Download client unavailable", body = IndexerErrorBody)
    )
)]
pub(crate) async fn manual_grab(
    State(state): State<AppState>,
    AtLeast(principal): EditorUser,
    Json(request): Json<ManualGrabRequest>,
) -> Result<(StatusCode, Json<ManualGrabOutcome>), ApiError> {
    let outcome = crate::manual::manual_grab(&state, &principal, request).await?;
    Ok((StatusCode::CREATED, Json(outcome)))
}

/// Lists a release's files with Mydia's picks before a manual grab
/// (`Mydia.Downloads.preview_files/2`), so the operator can choose which ones
/// to download. Nothing is added to the client; the grab's `file_choice` names
/// the listing.
#[utoipa::path(
    post,
    path = "/grab/files",
    operation_id = "indexers_preview_grab_files",
    tag = "indexers",
    request_body = ManualGrabRequest,
    responses(
        (status = 200, description = "The files, or why they cannot be listed", body = FilePreviewResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user"),
        (status = 404, description = "Media item or episode not found", body = IndexerErrorBody),
        (status = 422, description = "Invalid grab request", body = IndexerErrorBody)
    )
)]
pub(crate) async fn preview_grab_files(
    State(state): State<AppState>,
    AtLeast(principal): EditorUser,
    Json(request): Json<ManualGrabRequest>,
) -> Result<Json<FilePreviewResponse>, ApiError> {
    Ok(Json(
        crate::manual::preview_files(&state, &principal, request).await?,
    ))
}

/// The FlareSolverr summary row: saved config, ENV lock and a live probe.
#[utoipa::path(
    get,
    path = "/flaresolverr",
    operation_id = "indexers_flaresolverr_status",
    tag = "indexers",
    responses(
        (status = 200, description = "FlareSolverr summary and status", body = crate::admin::FlareSolverrSummary),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn flaresolverr_status(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Json<crate::admin::FlareSolverrSummary> {
    Json(service(&state).flaresolverr_status().await)
}

/// Probes a FlareSolverr URL, saved or not, regardless of the Enabled switch
/// (the edit modal's Test button).
#[utoipa::path(
    post,
    path = "/flaresolverr/test",
    operation_id = "indexers_flaresolverr_test",
    tag = "indexers",
    request_body = crate::admin::FlareSolverrTestRequest,
    responses(
        (status = 200, description = "Probe outcome", body = crate::admin::FlareSolverrTestResult),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn flaresolverr_test(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(body): Json<crate::admin::FlareSolverrTestRequest>,
) -> Json<crate::admin::FlareSolverrTestResult> {
    Json(service(&state).flaresolverr_test(&body.url).await)
}

/// The Cardigann engine picker's status.
#[utoipa::path(
    get,
    path = "/cardigann/engine",
    operation_id = "indexers_cardigann_engine",
    tag = "indexers",
    responses(
        (status = 200, description = "Cardigann engine status", body = crate::admin::CardigannEngineStatus),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn cardigann_engine(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Json<crate::admin::CardigannEngineStatus> {
    Json(service(&state).cardigann_engine().await)
}

/// Chooses the engine for library indexers. The built-in one takes over at
/// once. Prowlarr's is downloaded and loaded first, in the background, and the
/// answer has the transition that starts; the `indexers.cardigann_engine` event
/// follows it.
#[utoipa::path(
    put,
    path = "/cardigann/engine",
    operation_id = "indexers_update_cardigann_engine",
    tag = "indexers",
    request_body = CardigannEngineRequest,
    responses(
        (status = 200, description = "Cardigann engine status", body = crate::admin::CardigannEngineStatus),
        (status = 403, description = "Not an admin"),
        (status = 409, description = "Set by the CARDIGANN_ENGINE environment variable"),
        (status = 422, description = "Unknown engine")
    )
)]
pub(crate) async fn update_cardigann_engine(
    State(state): State<AppState>,
    AtLeast(admin): AdminUser,
    Json(body): Json<CardigannEngineRequest>,
) -> Result<Json<crate::admin::CardigannEngineStatus>, ApiError> {
    let settings = Settings::from_state(&state);
    service(&state)
        .choose_cardigann_engine(&settings, &body.engine, admin.user_id)
        .await
        .map(Json)
        .map_err(|error| match error {
            SettingsError::EnvControlled { .. } => {
                ApiError::new(ErrorKind::Conflict, "conflict", error.to_string())
            }
            error => error.into(),
        })
}

/// Repeats a failed switch to Prowlarr's engine now. Changes nothing when none
/// failed.
#[utoipa::path(
    post,
    path = "/cardigann/engine/retry",
    operation_id = "indexers_retry_cardigann_engine",
    tag = "indexers",
    responses(
        (status = 200, description = "Cardigann engine status", body = crate::admin::CardigannEngineStatus),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn retry_cardigann_engine(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Json<crate::admin::CardigannEngineStatus> {
    Json(service(&state).retry_cardigann_engine())
}

/// Deletes the downloaded engine.
#[utoipa::path(
    delete,
    path = "/cardigann/engine/cache",
    operation_id = "indexers_delete_cardigann_engine_cache",
    tag = "indexers",
    responses(
        (status = 200, description = "Cardigann engine status", body = crate::admin::CardigannEngineStatus),
        (status = 403, description = "Not an admin"),
        (status = 409, description = "The built-in engine is not active, or a switch is under way")
    )
)]
pub(crate) async fn delete_cardigann_engine_cache(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<crate::admin::CardigannEngineStatus>, ApiError> {
    let status = service(&state).remove_cardigann_engine_cache().await?;
    Ok(Json(status))
}

/// Per-indexer search stats summary.
#[utoipa::path(
    get,
    path = "/search/stats",
    operation_id = "indexers_search_stats",
    tag = "indexers",
    params(StatsQuery),
    responses(
        (status = 200, description = "Search stats per indexer", body = HashMap<String, Vec<SearchStatsSummary>>),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn search_stats(
    State(state): State<AppState>,
    _admin: AdminUser,
    Query(query): Query<StatsQuery>,
) -> Result<Json<HashMap<String, Vec<SearchStatsSummary>>>, ApiError> {
    let window = query.window.as_deref().unwrap_or("day");
    Ok(Json(service(&state).search_stats_summary(window).await?))
}

/// Recent failed search events for one indexer.
#[utoipa::path(
    get,
    path = "/search/failures",
    operation_id = "indexers_search_failures",
    tag = "indexers",
    params(FailuresQuery),
    responses(
        (status = 200, description = "Recent failure rows", body = Value),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn search_failures(
    State(state): State<AppState>,
    _admin: AdminUser,
    Query(query): Query<FailuresQuery>,
) -> Result<Json<Value>, ApiError> {
    let rows = crate::stats::recent_failures(
        service(&state).db(),
        &query.indexer_id,
        query.limit.unwrap_or(10),
    )
    .await?;
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.id.0,
                "indexer_id": row.indexer_id,
                "indexer_name": row.indexer_name,
                "kind": row.kind,
                "outcome": row.outcome,
                "error_message": row.error_message,
                "duration_ms": row.duration_ms,
                "result_count": row.result_count,
                "inserted_at": row.inserted_at.get(),
            })
        })
        .collect();
    Ok(Json(Value::Array(rows)))
}

/// Lists Torznab categories.
#[utoipa::path(
    get,
    path = "/categories",
    operation_id = "indexers_list_categories",
    tag = "indexers",
    responses(
        (status = 200, description = "Torznab categories", body = Vec<category::CategoryInfo>),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn list_categories(_user: CurrentUser) -> Json<Vec<category::CategoryInfo>> {
    Json(category::all_categories())
}

/// Lists trackers with reported/effective terms and overrides.
#[utoipa::path(
    get,
    path = "/trackers",
    operation_id = "indexers_list_trackers",
    tag = "indexers",
    responses(
        (status = 200, description = "Tracker rows", body = [TrackerRow]),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_trackers(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Vec<TrackerRow>>, ApiError> {
    Ok(Json(service(&state).list_trackers().await?))
}

/// Lists tracker rule overrides.
#[utoipa::path(
    get,
    path = "/tracker-rules",
    operation_id = "indexers_list_tracker_rules",
    tag = "indexers",
    responses(
        (status = 200, description = "Tracker rules", body = [TrackerRuleView]),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_tracker_rules(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Vec<TrackerRuleView>>, ApiError> {
    let rules = service(&state)
        .list_tracker_rules()
        .await?
        .into_iter()
        .map(TrackerRuleView::from)
        .collect();
    Ok(Json(rules))
}

/// Creates a tracker rule override.
#[utoipa::path(
    post,
    path = "/tracker-rules",
    operation_id = "indexers_create_tracker_rule",
    tag = "indexers",
    request_body = TrackerRuleInput,
    responses(
        (status = 201, description = "Created tracker rule", body = TrackerRuleView),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Validation error", body = IndexerErrorBody)
    )
)]
pub(crate) async fn create_tracker_rule(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(input): Json<TrackerRuleInput>,
) -> Result<(StatusCode, Json<TrackerRuleView>), ApiError> {
    let record = service(&state).configs().create_tracker_rule(input).await?;
    Ok((StatusCode::CREATED, Json(TrackerRuleView::from(record))))
}

/// Gets one tracker rule override.
#[utoipa::path(
    get,
    path = "/tracker-rules/{id}",
    operation_id = "indexers_get_tracker_rule",
    tag = "indexers",
    params(("id" = String, Path, description = "Tracker rule id")),
    responses(
        (status = 200, description = "Tracker rule", body = TrackerRuleView),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn get_tracker_rule(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<TrackerRuleView>, ApiError> {
    let record = service(&state).configs().get_tracker_rule(&id).await?;
    Ok(Json(TrackerRuleView::from(record)))
}

/// Updates a tracker rule override.
#[utoipa::path(
    patch,
    path = "/tracker-rules/{id}",
    operation_id = "indexers_update_tracker_rule",
    tag = "indexers",
    params(("id" = String, Path, description = "Tracker rule id")),
    request_body = TrackerRuleInput,
    responses(
        (status = 200, description = "Updated tracker rule", body = TrackerRuleView),
        (status = 404, description = "Not found", body = IndexerErrorBody),
        (status = 422, description = "Validation error", body = IndexerErrorBody)
    )
)]
pub(crate) async fn update_tracker_rule(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Json(input): Json<TrackerRuleInput>,
) -> Result<Json<TrackerRuleView>, ApiError> {
    let record = service(&state)
        .configs()
        .update_tracker_rule(&id, input)
        .await?;
    Ok(Json(TrackerRuleView::from(record)))
}

/// Deletes a tracker rule override.
#[utoipa::path(
    delete,
    path = "/tracker-rules/{id}",
    operation_id = "indexers_delete_tracker_rule",
    tag = "indexers",
    params(("id" = String, Path, description = "Tracker rule id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn delete_tracker_rule(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    service(&state).configs().delete_tracker_rule(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Cardigann definition counts.
#[utoipa::path(
    get,
    path = "/cardigann/summary",
    operation_id = "indexers_definitions_summary",
    tag = "indexers",
    responses(
        (status = 200, description = "Definition counts", body = Value),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn definitions_summary(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(service(&state).definition_counts().await?))
}

/// The library trackers for the health tile, or null while Cardigann is off.
#[utoipa::path(
    get,
    path = "/cardigann/health",
    operation_id = "indexers_cardigann_health",
    tag = "indexers",
    responses(
        (status = 200, description = "Library trackers and their health", body = Option<crate::admin::CardigannHealth>),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn cardigann_health(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Option<crate::admin::CardigannHealth>>, ApiError> {
    Ok(Json(service(&state).cardigann_health().await?))
}

/// Synchronizes Cardigann definitions from GitHub.
#[utoipa::path(
    post,
    path = "/cardigann/sync",
    operation_id = "indexers_sync_definitions",
    tag = "indexers",
    responses(
        (status = 200, description = "Sync stats", body = SyncStats),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn sync_definitions(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<SyncStats>, ApiError> {
    Ok(Json(service(&state).sync_definitions(None).await?))
}

/// Lists Cardigann definitions.
#[utoipa::path(
    get,
    path = "/cardigann/definitions",
    operation_id = "indexers_list_definitions",
    tag = "indexers",
    params(DefinitionQuery),
    responses(
        (status = 200, description = "Definitions", body = [DefinitionView]),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_definitions(
    State(state): State<AppState>,
    _admin: AdminUser,
    Query(query): Query<DefinitionQuery>,
) -> Result<Json<Vec<DefinitionView>>, ApiError> {
    let filter = DefinitionFilter {
        kind: query.kind,
        language: query.language,
        enabled: query.enabled,
        in_library: query.in_library,
        search: query.search,
    };
    Ok(Json(service(&state).list_definitions(filter).await?))
}

/// Gets one Cardigann definition.
#[utoipa::path(
    get,
    path = "/cardigann/definitions/{id}",
    operation_id = "indexers_get_definition",
    tag = "indexers",
    params(("id" = String, Path, description = "Definition id")),
    responses(
        (status = 200, description = "Definition", body = DefinitionView),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn get_definition(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<DefinitionView>, ApiError> {
    Ok(Json(service(&state).get_definition(&id).await?))
}

/// Lists the settings a Cardigann definition declares.
#[utoipa::path(
    get,
    path = "/cardigann/definitions/{id}/settings",
    operation_id = "indexers_get_definition_settings",
    tag = "indexers",
    params(("id" = String, Path, description = "Definition id")),
    responses(
        (status = 200, description = "Declared settings", body = [DefinitionSetting]),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn get_definition_settings(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<Vec<DefinitionSetting>>, ApiError> {
    Ok(Json(service(&state).definition_settings(&id).await?))
}

/// Adds a Cardigann definition to the library and enables it.
#[utoipa::path(
    post,
    path = "/cardigann/definitions/{id}/add",
    operation_id = "indexers_add_definition",
    tag = "indexers",
    params(("id" = String, Path, description = "Definition id")),
    responses(
        (status = 200, description = "Added definition", body = DefinitionView),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn add_definition(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<DefinitionView>, ApiError> {
    Ok(Json(service(&state).add_definition(&id).await?))
}

/// Removes a Cardigann definition from the library.
#[utoipa::path(
    post,
    path = "/cardigann/definitions/{id}/remove",
    operation_id = "indexers_remove_definition",
    tag = "indexers",
    params(("id" = String, Path, description = "Definition id")),
    responses(
        (status = 200, description = "Removed definition", body = DefinitionView),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn remove_definition(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<DefinitionView>, ApiError> {
    Ok(Json(service(&state).remove_definition(&id).await?))
}

/// Enables a library Cardigann definition.
#[utoipa::path(
    post,
    path = "/cardigann/definitions/{id}/enable",
    operation_id = "indexers_enable_definition",
    tag = "indexers",
    params(("id" = String, Path, description = "Definition id")),
    responses(
        (status = 200, description = "Enabled definition", body = DefinitionView),
        (status = 422, description = "Not in library", body = IndexerErrorBody)
    )
)]
pub(crate) async fn enable_definition(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<DefinitionView>, ApiError> {
    Ok(Json(service(&state).enable_definition(&id).await?))
}

/// Disables a Cardigann definition.
#[utoipa::path(
    post,
    path = "/cardigann/definitions/{id}/disable",
    operation_id = "indexers_disable_definition",
    tag = "indexers",
    params(("id" = String, Path, description = "Definition id")),
    responses(
        (status = 200, description = "Disabled definition", body = DefinitionView),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn disable_definition(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<DefinitionView>, ApiError> {
    Ok(Json(service(&state).disable_definition(&id).await?))
}

/// Saves a Cardigann definition's user config.
#[utoipa::path(
    put,
    path = "/cardigann/definitions/{id}/config",
    operation_id = "indexers_configure_definition",
    tag = "indexers",
    params(("id" = String, Path, description = "Definition id")),
    request_body = IndexerConfigureRequest,
    responses(
        (status = 200, description = "Configured definition", body = DefinitionView),
        (status = 422, description = "Validation error", body = IndexerErrorBody)
    )
)]
pub(crate) async fn configure_definition(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Json(body): Json<IndexerConfigureRequest>,
) -> Result<Json<DefinitionView>, ApiError> {
    Ok(Json(
        service(&state)
            .configure_definition(&id, body.config)
            .await?,
    ))
}

/// Updates a Cardigann definition's FlareSolverr flags.
#[utoipa::path(
    put,
    path = "/cardigann/definitions/{id}/flaresolverr",
    operation_id = "indexers_definition_flaresolverr",
    tag = "indexers",
    params(("id" = String, Path, description = "Definition id")),
    request_body = DefinitionFlaresolverrRequest,
    responses(
        (status = 200, description = "Updated definition", body = DefinitionView),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn definition_flaresolverr(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Json(body): Json<DefinitionFlaresolverrRequest>,
) -> Result<Json<DefinitionView>, ApiError> {
    Ok(Json(
        service(&state)
            .update_definition_flaresolverr(&id, body.required, body.enabled)
            .await?,
    ))
}

/// Tests a Cardigann definition connection.
#[utoipa::path(
    post,
    path = "/cardigann/definitions/{id}/test",
    operation_id = "indexers_test_definition",
    tag = "indexers",
    params(("id" = String, Path, description = "Definition id")),
    responses(
        (status = 200, description = "Test result", body = CardigannTestResult),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn test_definition(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<CardigannTestResult>, ApiError> {
    Ok(Json(service(&state).test_cardigann_definition(&id).await?))
}

/// Starts logging in to a Cardigann definition, for a tracker that asks a
/// person for a captcha or a one-time code.
#[utoipa::path(
    post,
    path = "/cardigann/definitions/{id}/login",
    operation_id = "indexers_begin_definition_login",
    tag = "indexers",
    params(("id" = String, Path, description = "Definition id")),
    responses(
        (status = 200, description = "How the login went", body = IndexerLoginResult),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn begin_definition_login(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<IndexerLoginResult>, ApiError> {
    Ok(Json(service(&state).begin_definition_login(&id).await?))
}

/// Answers a login's captcha or one-time code. An attempt can be answered
/// once: after a failure, begin the login again.
#[utoipa::path(
    post,
    path = "/cardigann/definitions/{id}/login/answers",
    operation_id = "indexers_answer_definition_login",
    tag = "indexers",
    params(("id" = String, Path, description = "Definition id")),
    request_body = IndexerLoginAnswers,
    responses(
        (status = 200, description = "How the login went", body = IndexerLoginResult),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn answer_definition_login(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Json(body): Json<IndexerLoginAnswers>,
) -> Result<Json<IndexerLoginResult>, ApiError> {
    Ok(Json(
        service(&state)
            .complete_definition_login(&id, &body)
            .await?,
    ))
}

/// Lists indexers in a Prowlarr instance.
#[utoipa::path(
    get,
    path = "/prowlarr/{id}/indexers",
    operation_id = "indexers_list_prowlarr_indexers",
    tag = "indexers",
    params(("id" = String, Path, description = "Indexer config id")),
    responses(
        (status = 200, description = "Prowlarr indexers", body = [ProwlarrIndexer]),
        (status = 404, description = "Not found", body = IndexerErrorBody)
    )
)]
pub(crate) async fn list_prowlarr_indexers(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<Vec<ProwlarrIndexer>>, ApiError> {
    Ok(Json(service(&state).list_prowlarr_indexers(&id).await?))
}
