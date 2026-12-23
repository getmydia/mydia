//! REST under `/api/v1/subtitles` (admins): the subtitle provider
//! configurations behind `/admin/subtitle-providers`. Ids are UUIDs, or
//! `registry::<type>` for a built-in default with no row and
//! `runtime::subtitle_provider::<name>` for a YAML entry (percent-encode
//! them in a URL). Secrets are never returned, only whether one is set.
//! Thin: everything goes through [`SubtitleSearch`].

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use mydia_http::auth::AdminUser;
use mydia_http::{ApiError, AppState};
use serde::Serialize;
use utoipa::{OpenApi, ToSchema};

use crate::provider_configs::{ConfigSource, ProviderConfig, ProviderInput};
use crate::providers::{BUILTINS, ProviderType};
use crate::search::SubtitleSearch;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/providers", get(list).post(create))
        .route("/provider-types", get(types))
        .route("/providers/{id}", patch(update).delete(delete))
        .route("/providers/{id}/toggle", post(toggle))
        .route("/providers/{id}/test", post(test))
}

#[derive(OpenApi)]
#[openapi(
    paths(list, types, create, update, delete, toggle, test),
    components(schemas(
        ProviderView,
        ProviderTypeView,
        ProviderInput,
        ProviderType,
        ConfigSource,
        TestResult,
        ErrorBody,
        ErrorDetail
    )),
    tags((name = "subtitles", description = "Subtitles"))
)]
pub(crate) struct Doc;

/// The kernel error shape, for the `OpenAPI` document.
#[derive(Serialize, ToSchema)]
#[schema(as = SubtitlesErrorBody)]
pub(crate) struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Serialize, ToSchema)]
#[schema(as = SubtitlesErrorDetail)]
pub(crate) struct ErrorDetail {
    code: String,
    message: String,
}

/// A provider configuration as the admin page shows it.
#[derive(Serialize, ToSchema)]
#[expect(clippy::struct_excessive_bools, reason = "the JSON shape")]
#[schema(as = SubtitleProvider)]
pub(crate) struct ProviderView {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: ProviderType,
    enabled: bool,
    priority: i32,
    username: Option<String>,
    has_password: bool,
    has_api_key: bool,
    quota_remaining: Option<i32>,
    quota_total: Option<i32>,
    source: ConfigSource,
    /// False while the provider's circuit is open.
    available: bool,
}

/// A provider type the form offers.
#[derive(Serialize, ToSchema)]
#[schema(as = SubtitleProviderTypeOption)]
pub(crate) struct ProviderTypeView {
    #[serde(rename = "type")]
    kind: ProviderType,
    name: String,
    requires_credentials: bool,
}

/// `validate_config/1`'s verdict.
#[derive(Serialize, ToSchema)]
#[schema(as = SubtitleProviderTestResult)]
pub(crate) struct TestResult {
    valid: bool,
    message: String,
}

fn view(service: &SubtitleSearch, c: ProviderConfig) -> ProviderView {
    let set = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.is_empty());
    ProviderView {
        available: service.health().available(c.kind),
        has_password: set(&c.password),
        has_api_key: set(&c.api_key),
        id: c.id,
        name: c.name,
        kind: c.kind,
        enabled: c.enabled,
        priority: c.priority,
        username: c.username,
        quota_remaining: c.quota_remaining,
        quota_total: c.quota_total,
        source: c.source,
    }
}

/// Every configuration: stored rows, YAML entries (`source: runtime`,
/// read-only) and built-in defaults with no row (`source: registry`),
/// highest priority first, then by name.
#[utoipa::path(
    get,
    path = "/providers",
    operation_id = "subtitles_list_providers",
    tag = "subtitles",
    responses(
        (status = 200, description = "Providers", body = [ProviderView]),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Vec<ProviderView>>, ApiError> {
    let service = SubtitleSearch::from_state(&state);
    let configs = service.providers(false).await?;
    Ok(Json(
        configs.into_iter().map(|c| view(&service, c)).collect(),
    ))
}

/// The built-in provider types, in the registry's order.
#[utoipa::path(
    get,
    path = "/provider-types",
    operation_id = "subtitles_list_provider_types",
    tag = "subtitles",
    responses(
        (status = 200, description = "Provider types", body = [ProviderTypeView]),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn types(_admin: AdminUser) -> Json<Vec<ProviderTypeView>> {
    Json(
        BUILTINS
            .iter()
            .map(|b| ProviderTypeView {
                kind: b.kind,
                name: b.name.to_owned(),
                requires_credentials: b.requires_credentials,
            })
            .collect(),
    )
}

/// Creates a stored configuration. `OpenSubtitles` needs an API key, a
/// username and a password; `SubDL` an API key.
#[utoipa::path(
    post,
    path = "/providers",
    operation_id = "subtitles_create_provider",
    tag = "subtitles",
    request_body = ProviderInput,
    responses(
        (status = 201, description = "Created", body = ProviderView),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Invalid (`<field> <message>` or a sentence, `; `-joined)", body = ErrorBody)
    )
)]
pub(crate) async fn create(
    State(state): State<AppState>,
    admin: AdminUser,
    Json(input): Json<ProviderInput>,
) -> Result<(StatusCode, Json<ProviderView>), ApiError> {
    let service = SubtitleSearch::from_state(&state);
    let created = service
        .create_provider(input, Some(admin.0.user_id))
        .await?;
    Ok((StatusCode::CREATED, Json(view(&service, created))))
}

/// Saves an edit; absent fields stay and an empty secret clears it. A
/// built-in default becomes a stored row; a YAML entry is 422.
#[utoipa::path(
    patch,
    path = "/providers/{id}",
    operation_id = "subtitles_update_provider",
    tag = "subtitles",
    params(("id" = String, Path, description = "Provider id")),
    request_body = ProviderInput,
    responses(
        (status = 200, description = "Saved", body = ProviderView),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such provider", body = ErrorBody),
        (status = 422, description = "Invalid, or configured in the YAML file", body = ErrorBody)
    )
)]
pub(crate) async fn update(
    State(state): State<AppState>,
    admin: AdminUser,
    Path(id): Path<String>,
    Json(input): Json<ProviderInput>,
) -> Result<Json<ProviderView>, ApiError> {
    let service = SubtitleSearch::from_state(&state);
    let saved = service
        .update_provider(&id, input, Some(admin.0.user_id))
        .await?;
    Ok(Json(view(&service, saved)))
}

/// Deletes a stored configuration; built-in and YAML providers are 422.
#[utoipa::path(
    delete,
    path = "/providers/{id}",
    operation_id = "subtitles_delete_provider",
    tag = "subtitles",
    params(("id" = String, Path, description = "Provider id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such provider", body = ErrorBody),
        (status = 422, description = "A built-in or YAML provider", body = ErrorBody)
    )
)]
pub(crate) async fn delete(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    SubtitleSearch::from_state(&state)
        .delete_provider(&id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Enables or disables a provider; a built-in default gets a stored row, a
/// YAML entry is 422.
#[utoipa::path(
    post,
    path = "/providers/{id}/toggle",
    operation_id = "subtitles_toggle_provider",
    tag = "subtitles",
    params(("id" = String, Path, description = "Provider id")),
    responses(
        (status = 200, description = "Toggled", body = ProviderView),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such provider", body = ErrorBody),
        (status = 422, description = "Configured in the YAML file", body = ErrorBody)
    )
)]
pub(crate) async fn toggle(
    State(state): State<AppState>,
    admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<ProviderView>, ApiError> {
    let service = SubtitleSearch::from_state(&state);
    let saved = service.toggle_provider(&id, Some(admin.0.user_id)).await?;
    Ok(Json(view(&service, saved)))
}

/// Checks a configuration locally (credentials present); sends nothing.
#[utoipa::path(
    post,
    path = "/providers/{id}/test",
    operation_id = "subtitles_test_provider",
    tag = "subtitles",
    params(("id" = String, Path, description = "Provider id")),
    responses(
        (status = 200, description = "The verdict", body = TestResult),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such provider", body = ErrorBody)
    )
)]
pub(crate) async fn test(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<TestResult>, ApiError> {
    let verdict = SubtitleSearch::from_state(&state)
        .test_provider(&id)
        .await?;
    Ok(Json(match verdict {
        Ok(message) => TestResult {
            valid: true,
            message,
        },
        Err(message) => TestResult {
            valid: false,
            message,
        },
    }))
}
