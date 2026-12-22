//! REST under `/api/v1/import-lists` for admins (the SPA replacement for
//! Elixir's `AdminImportListsLive`). Thin: everything goes through
//! [`ImportListsService`] and the worker enqueue helpers.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mydia_core::error::ErrorKind;
use mydia_http::auth::AdminUser;
use mydia_http::{ApiError, AppState};
use mydia_jobs::JobsError;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::domain::{
    EffectiveItemStatus, ImportListItemStatus, ImportListMediaType, ItemStatusFilter,
};
use crate::jobs::{SyncJobOptions, enqueue_sync, jobs_for_state};
use crate::service::{
    AddPendingStats, CreateFromPresetInput, CreateImportListInput, ImportListItemCounts,
    ImportListItemView, ImportListView, ImportListsService, PresetView, TestConnectionInput,
    TestConnectionResult, UpdateImportListInput,
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list).post(create))
        .route("/presets", get(list_presets))
        .route("/presets/{preset_id}", post(create_from_preset))
        .route("/test-connection", post(test_connection))
        .route("/sync", post(sync_all))
        .route("/{id}", get(show).patch(update).delete(destroy))
        .route("/{id}/toggle", post(toggle))
        .route("/{id}/test", post(test_list))
        .route("/{id}/sync", post(sync_list))
        .route("/{id}/items", get(list_items))
        .route("/{id}/items/count", get(count_items))
        .route("/{id}/items/add-pending", post(add_all_pending))
        .route("/{id}/items/{item_id}", get(show_item))
        .route("/{id}/items/{item_id}/reset", post(reset_item))
        .route("/{id}/items/{item_id}/ignore", post(ignore_item))
        .route("/{id}/items/{item_id}/add", post(add_item))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list,
        create,
        show,
        update,
        destroy,
        toggle,
        list_presets,
        create_from_preset,
        test_connection,
        test_list,
        sync_list,
        sync_all,
        list_items,
        count_items,
        show_item,
        reset_item,
        ignore_item,
        add_item,
        add_all_pending
    ),
    components(schemas(
        ImportListView,
        ImportListItemView,
        ImportListItemCounts,
        ImportListMediaType,
        ImportListItemStatus,
        EffectiveItemStatus,
        PresetView,
        crate::domain::PresetDefinition,
        CreateImportListInput,
        UpdateImportListInput,
        CreateFromPresetInput,
        TestConnectionInput,
        TestConnectionResult,
        crate::provider::ProviderItem,
        AddPendingStats,
        ItemCount,
        JobEnqueued,
        SyncAllResult
    )),
    tags((name = "import_lists", description = "Import lists"))
)]
pub(crate) struct Doc;

fn service(state: &AppState) -> Result<ImportListsService, ApiError> {
    let svc = ImportListsService::from_state(state);
    svc.ensure_enabled()?;
    Ok(svc)
}

fn jobs_error(err: &JobsError) -> ApiError {
    ApiError::new(ErrorKind::Internal, "internal_error", err.to_string())
}

fn parse_list_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| ApiError::from(crate::ImportListsError::NotFound))
}

fn parse_item_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| ApiError::from(crate::ImportListsError::ItemNotFound))
}

fn parse_media_type(raw: Option<&str>) -> Result<Option<ImportListMediaType>, ApiError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(raw) => ImportListMediaType::parse(raw).map(Some).ok_or_else(|| {
            ApiError::from(crate::ImportListsError::Invalid(format!(
                "media_type is invalid: {raw}"
            )))
        }),
    }
}

fn parse_status(raw: Option<&str>) -> Result<ItemStatusFilter, ApiError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(ItemStatusFilter::All),
        Some(raw) => ItemStatusFilter::parse(raw).ok_or_else(|| {
            ApiError::from(crate::ImportListsError::Invalid(format!(
                "status is invalid: {raw}"
            )))
        }),
    }
}

/// What a sync request enqueued.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = ImportListJobEnqueued)]
pub(crate) struct JobEnqueued {
    pub job_id: i64,
    pub conflict: bool,
}

/// Count of every enabled list sync request enqueued.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = ImportListSyncAllResult)]
pub(crate) struct SyncAllResult {
    pub count: usize,
}

/// Number of items matching an effective-status filter.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[schema(as = ImportListItemCount)]
pub(crate) struct ItemCount {
    pub count: u64,
}

/// `GET /` filters.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListParams {
    /// `true` or `false`.
    enabled: Option<bool>,
    /// `movie` or `tv_show`.
    media_type: Option<String>,
}

/// `GET /{id}/items` filters and pagination.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ItemsParams {
    /// `all` (default), `to_add`, `pending`, `in_library` or `failed`.
    status: Option<String>,
    /// Rows to return.
    limit: Option<usize>,
    /// Rows to skip (default 0).
    offset: Option<usize>,
}

/// `GET /{id}/items/count` filter.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct CountParams {
    /// `all` (default), `to_add`, `pending`, `in_library` or `failed`.
    status: Option<String>,
}

impl ListParams {
    fn into_filters(self) -> Result<(Option<bool>, Option<ImportListMediaType>), ApiError> {
        Ok((self.enabled, parse_media_type(self.media_type.as_deref())?))
    }
}

/// Lists import lists, ordered by enabled then name.
#[utoipa::path(
    get,
    path = "",
    operation_id = "import_lists_list_lists",
    tag = "import_lists",
    params(ListParams),
    responses(
        (status = 200, description = "Import lists", body = Vec<ImportListView>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin, or import lists disabled")
    )
)]
pub(crate) async fn list(
    State(state): State<AppState>,
    _admin: AdminUser,
    Query(params): Query<ListParams>,
) -> Result<Json<Vec<ImportListView>>, ApiError> {
    let svc = service(&state)?;
    let (enabled, media_type) = params.into_filters()?;
    Ok(Json(svc.list_import_lists(enabled, media_type).await?))
}

/// Creates an import list and enqueues its initial sync.
#[utoipa::path(
    post,
    path = "",
    operation_id = "import_lists_create_list",
    tag = "import_lists",
    request_body = CreateImportListInput,
    responses(
        (status = 201, description = "Created", body = ImportListView),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 409, description = "A preset list already exists for this media type"),
        (status = 422, description = "Invalid input")
    )
)]
pub(crate) async fn create(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(input): Json<CreateImportListInput>,
) -> Result<(StatusCode, Json<ImportListView>), ApiError> {
    let svc = service(&state)?;
    let view = svc.create_import_list(input).await?;
    enqueue_initial_sync(&state, view.id).await;
    Ok((StatusCode::CREATED, Json(view)))
}

/// Shows one import list.
#[utoipa::path(
    get,
    path = "/{id}",
    operation_id = "import_lists_get_list",
    tag = "import_lists",
    params(("id" = String, Path, description = "Import list id")),
    responses(
        (status = 200, description = "Import list", body = ImportListView),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such import list")
    )
)]
pub(crate) async fn show(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<ImportListView>, ApiError> {
    let svc = service(&state)?;
    Ok(Json(svc.get_import_list(parse_list_id(&id)?).await?))
}

/// Updates an import list.
#[utoipa::path(
    patch,
    path = "/{id}",
    operation_id = "import_lists_update_list",
    tag = "import_lists",
    params(("id" = String, Path, description = "Import list id")),
    request_body = UpdateImportListInput,
    responses(
        (status = 200, description = "Updated", body = ImportListView),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such import list"),
        (status = 409, description = "A preset list already exists for this media type"),
        (status = 422, description = "Invalid input")
    )
)]
pub(crate) async fn update(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Json(input): Json<UpdateImportListInput>,
) -> Result<Json<ImportListView>, ApiError> {
    let svc = service(&state)?;
    Ok(Json(
        svc.update_import_list(parse_list_id(&id)?, input).await?,
    ))
}

/// Deletes an import list and its items.
#[utoipa::path(
    delete,
    path = "/{id}",
    operation_id = "import_lists_delete_list",
    tag = "import_lists",
    params(("id" = String, Path, description = "Import list id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such import list")
    )
)]
pub(crate) async fn destroy(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let svc = service(&state)?;
    svc.delete_import_list(parse_list_id(&id)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Toggles an import list's enabled flag.
#[utoipa::path(
    post,
    path = "/{id}/toggle",
    operation_id = "import_lists_toggle_list",
    tag = "import_lists",
    params(("id" = String, Path, description = "Import list id")),
    responses(
        (status = 200, description = "Toggled", body = ImportListView),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such import list")
    )
)]
pub(crate) async fn toggle(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<ImportListView>, ApiError> {
    let svc = service(&state)?;
    Ok(Json(svc.toggle_import_list(parse_list_id(&id)?).await?))
}

/// Lists the built-in preset lists and whether each is configured.
#[utoipa::path(
    get,
    path = "/presets",
    operation_id = "import_lists_list_presets",
    tag = "import_lists",
    responses(
        (status = 200, description = "Presets", body = Vec<PresetView>),
        (status = 403, description = "Not an admin, or import lists disabled")
    )
)]
pub(crate) async fn list_presets(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Vec<PresetView>>, ApiError> {
    let svc = service(&state)?;
    Ok(Json(svc.list_presets().await?))
}

/// Creates an import list from a preset and enqueues its initial sync.
#[utoipa::path(
    post,
    path = "/presets/{preset_id}",
    operation_id = "import_lists_create_from_preset",
    tag = "import_lists",
    params(("preset_id" = String, Path, description = "Preset id")),
    request_body = Option<CreateFromPresetInput>,
    responses(
        (status = 201, description = "Created", body = ImportListView),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such preset"),
        (status = 409, description = "The preset is already configured"),
        (status = 422, description = "Invalid input")
    )
)]
pub(crate) async fn create_from_preset(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(preset_id): Path<String>,
    body: Option<Json<CreateFromPresetInput>>,
) -> Result<(StatusCode, Json<ImportListView>), ApiError> {
    let svc = service(&state)?;
    let input = body.map(|Json(b)| b).unwrap_or_default();
    let view = svc.create_from_preset(&preset_id, input).await?;
    enqueue_initial_sync(&state, view.id).await;
    Ok((StatusCode::CREATED, Json(view)))
}

/// Tests an ad-hoc list configuration without saving it.
#[utoipa::path(
    post,
    path = "/test-connection",
    operation_id = "import_lists_test_connection",
    tag = "import_lists",
    request_body = TestConnectionInput,
    responses(
        (status = 200, description = "The outcome", body = TestConnectionResult),
        (status = 403, description = "Not an admin, or import lists disabled")
    )
)]
pub(crate) async fn test_connection(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(input): Json<TestConnectionInput>,
) -> Result<Json<TestConnectionResult>, ApiError> {
    let svc = service(&state)?;
    Ok(Json(svc.test_connection(input).await))
}

/// Tests fetching a saved import list.
#[utoipa::path(
    post,
    path = "/{id}/test",
    operation_id = "import_lists_test_list",
    tag = "import_lists",
    params(("id" = String, Path, description = "Import list id")),
    responses(
        (status = 200, description = "The outcome", body = TestConnectionResult),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such import list")
    )
)]
pub(crate) async fn test_list(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<TestConnectionResult>, ApiError> {
    let svc = service(&state)?;
    Ok(Json(svc.test_list(parse_list_id(&id)?).await?))
}

/// Enqueues a sync for one import list.
#[utoipa::path(
    post,
    path = "/{id}/sync",
    operation_id = "import_lists_sync_list",
    tag = "import_lists",
    params(("id" = String, Path, description = "Import list id")),
    responses(
        (status = 202, description = "Sync enqueued", body = JobEnqueued),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such import list")
    )
)]
pub(crate) async fn sync_list(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<JobEnqueued>), ApiError> {
    let svc = service(&state)?;
    let list_id = parse_list_id(&id)?;
    svc.get_import_list(list_id).await?;
    let inserted = enqueue_sync(&jobs_for_state(&state), list_id, SyncJobOptions::default())
        .await
        .map_err(|e| jobs_error(&e))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(JobEnqueued {
            job_id: inserted.job.id,
            conflict: inserted.conflict,
        }),
    ))
}

/// Enqueues a sync for every enabled import list.
#[utoipa::path(
    post,
    path = "/sync",
    operation_id = "import_lists_sync_all",
    tag = "import_lists",
    responses(
        (status = 202, description = "Sync requests enqueued", body = SyncAllResult),
        (status = 403, description = "Not an admin, or import lists disabled")
    )
)]
pub(crate) async fn sync_all(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<(StatusCode, Json<SyncAllResult>), ApiError> {
    let svc = service(&state)?;
    let lists = svc.list_import_lists(Some(true), None).await?;
    let jobs = jobs_for_state(&state);
    let mut count = 0usize;
    for list in lists {
        enqueue_sync(&jobs, list.id, SyncJobOptions::default())
            .await
            .map_err(|e| jobs_error(&e))?;
        count += 1;
    }
    Ok((StatusCode::ACCEPTED, Json(SyncAllResult { count })))
}

/// Lists items for an import list.
#[utoipa::path(
    get,
    path = "/{id}/items",
    operation_id = "import_lists_list_items",
    tag = "import_lists",
    params(
        ("id" = String, Path, description = "Import list id"),
        ItemsParams
    ),
    responses(
        (status = 200, description = "Items", body = Vec<ImportListItemView>),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such import list")
    )
)]
pub(crate) async fn list_items(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Query(params): Query<ItemsParams>,
) -> Result<Json<Vec<ImportListItemView>>, ApiError> {
    let svc = service(&state)?;
    let filter = parse_status(params.status.as_deref())?;
    let items = svc
        .list_import_list_items(
            parse_list_id(&id)?,
            filter,
            params.limit,
            params.offset.unwrap_or(0),
        )
        .await?;
    Ok(Json(items))
}

/// Counts items for an import list, optionally by effective status.
#[utoipa::path(
    get,
    path = "/{id}/items/count",
    operation_id = "import_lists_count_items",
    tag = "import_lists",
    params(
        ("id" = String, Path, description = "Import list id"),
        CountParams
    ),
    responses(
        (status = 200, description = "Item count", body = ItemCount),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such import list")
    )
)]
pub(crate) async fn count_items(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Query(params): Query<CountParams>,
) -> Result<Json<ItemCount>, ApiError> {
    let svc = service(&state)?;
    let filter = parse_status(params.status.as_deref())?;
    let count = svc
        .count_import_list_items(parse_list_id(&id)?, filter)
        .await?;
    Ok(Json(ItemCount { count }))
}

/// Shows one import list item.
#[utoipa::path(
    get,
    path = "/{id}/items/{item_id}",
    operation_id = "import_lists_get_item",
    tag = "import_lists",
    params(
        ("id" = String, Path, description = "Import list id"),
        ("item_id" = String, Path, description = "Import list item id")
    ),
    responses(
        (status = 200, description = "Item", body = ImportListItemView),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such list item")
    )
)]
pub(crate) async fn show_item(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path((id, item_id)): Path<(String, String)>,
) -> Result<Json<ImportListItemView>, ApiError> {
    let svc = service(&state)?;
    Ok(Json(
        svc.get_list_item(parse_list_id(&id)?, parse_item_id(&item_id)?)
            .await?,
    ))
}

/// Resets an import list item to pending.
#[utoipa::path(
    post,
    path = "/{id}/items/{item_id}/reset",
    operation_id = "import_lists_reset_item",
    tag = "import_lists",
    params(
        ("id" = String, Path, description = "Import list id"),
        ("item_id" = String, Path, description = "Import list item id")
    ),
    responses(
        (status = 200, description = "Reset", body = ImportListItemView),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such list item")
    )
)]
pub(crate) async fn reset_item(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path((id, item_id)): Path<(String, String)>,
) -> Result<Json<ImportListItemView>, ApiError> {
    let svc = service(&state)?;
    Ok(Json(
        svc.reset_list_item(parse_list_id(&id)?, parse_item_id(&item_id)?)
            .await?,
    ))
}

/// Ignores an import list item (marks it failed with `Ignored by admin`).
#[utoipa::path(
    post,
    path = "/{id}/items/{item_id}/ignore",
    operation_id = "import_lists_ignore_item",
    tag = "import_lists",
    params(
        ("id" = String, Path, description = "Import list id"),
        ("item_id" = String, Path, description = "Import list item id")
    ),
    responses(
        (status = 200, description = "Ignored", body = ImportListItemView),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such list item")
    )
)]
pub(crate) async fn ignore_item(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path((id, item_id)): Path<(String, String)>,
) -> Result<Json<ImportListItemView>, ApiError> {
    let svc = service(&state)?;
    Ok(Json(
        svc.ignore_list_item(parse_list_id(&id)?, parse_item_id(&item_id)?)
            .await?,
    ))
}

/// Adds one import list item to the library.
#[utoipa::path(
    post,
    path = "/{id}/items/{item_id}/add",
    operation_id = "import_lists_add_item",
    tag = "import_lists",
    params(
        ("id" = String, Path, description = "Import list id"),
        ("item_id" = String, Path, description = "Import list item id")
    ),
    responses(
        (status = 200, description = "Added (or linked) item", body = ImportListItemView),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such list item"),
        (status = 503, description = "Metadata fetch or library creation failed")
    )
)]
pub(crate) async fn add_item(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path((id, item_id)): Path<(String, String)>,
) -> Result<Json<ImportListItemView>, ApiError> {
    let svc = service(&state)?;
    let list_id = parse_list_id(&id)?;
    let item_id = parse_item_id(&item_id)?;
    svc.add_item_to_library(list_id, item_id).await?;
    Ok(Json(svc.get_import_list_item(item_id).await?))
}

/// Adds every pending item of an import list to the library.
#[utoipa::path(
    post,
    path = "/{id}/items/add-pending",
    operation_id = "import_lists_add_pending_items",
    tag = "import_lists",
    params(("id" = String, Path, description = "Import list id")),
    responses(
        (status = 200, description = "Add results", body = AddPendingStats),
        (status = 403, description = "Not an admin, or import lists disabled"),
        (status = 404, description = "No such import list")
    )
)]
pub(crate) async fn add_all_pending(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<AddPendingStats>, ApiError> {
    let svc = service(&state)?;
    Ok(Json(svc.auto_add_items(parse_list_id(&id)?).await?))
}

async fn enqueue_initial_sync(state: &AppState, import_list_id: Uuid) {
    if let Err(err) = enqueue_sync(
        &jobs_for_state(state),
        import_list_id,
        SyncJobOptions::default(),
    )
    .await
    {
        tracing::warn!(
            %import_list_id,
            %err,
            "Import list created but its initial sync could not be enqueued"
        );
    }
}
