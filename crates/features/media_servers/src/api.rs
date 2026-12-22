//! REST routes under `/api/v1/media-servers` for the admin media servers page
//! and its operations. Thin: [`MediaServers`] and [`MediaServersHealth`] hold
//! the rules.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use mydia_db::types::UtcSeconds;
use mydia_http::auth::{AdminUser, AtLeast};
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::config::{MediaServerConfigInput, MediaServerConfigView, ServerConfig};
use crate::error::MediaServersError;
use crate::health::{self, HealthView, MediaServersHealth};
use crate::links::{LinkInput, LinkUpdateInput, RemoteAccountView, UpsertOptions, UserLinkView};
use crate::service::{MediaServers, parse_iso};
use crate::sync_runs::{SyncRunFilter, SyncRunView};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/configs", get(list_configs).post(create_config))
        .route("/configs/test", post(test_new_config))
        .route(
            "/configs/{id}",
            get(get_config).patch(update_config).delete(delete_config),
        )
        .route("/configs/{id}/test", post(test_config))
        .route("/health", get(health_map))
        .route("/configs/{id}/links", get(list_links).post(create_link))
        .route(
            "/configs/{id}/links/{link_id}",
            patch(update_link).delete(delete_link),
        )
        .route("/configs/{id}/accounts", get(list_accounts))
        .route("/configs/{id}/mapping", put(apply_mapping))
        .route("/configs/{id}/sync", post(sync_now))
        .route("/configs/{id}/sync-runs", get(config_sync_runs))
        .route("/sync-runs", get(list_sync_runs))
        .route("/configs/{id}/watch-sync", get(watch_sync_status))
        .route("/configs/{id}/watch-sync/trigger", post(trigger_watch_sync))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_configs,
        create_config,
        test_new_config,
        get_config,
        update_config,
        delete_config,
        test_config,
        health_map,
        list_links,
        create_link,
        update_link,
        delete_link,
        list_accounts,
        apply_mapping,
        sync_now,
        config_sync_runs,
        list_sync_runs,
        watch_sync_status,
        trigger_watch_sync
    ),
    components(schemas(
        MediaServerConfigView,
        MediaServerConfigInput,
        TestConnectionInput,
        UserLinkView,
        LinkInput,
        LinkUpdateInput,
        RemoteAccountView,
        ApplyMappingInput,
        SyncQueuedView,
        SyncRunView,
        WatchSyncStatusView,
        HealthView
    )),
    tags((name = "media-servers", description = "Media servers and watched sync"))
)]
pub(crate) struct Doc;

fn health_service(state: &AppState) -> Result<Arc<MediaServersHealth>, ApiError> {
    state.services.get::<MediaServersHealth>().ok_or_else(|| {
        ApiError::new(
            mydia_core::error::ErrorKind::Internal,
            "internal",
            "media server health service is not available",
        )
    })
}

fn parse_uuid(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| MediaServersError::LinkNotFound.into())
}

/// Every media server config (database rows, then runtime entries).
#[utoipa::path(
    get,
    path = "/configs",
    operation_id = "media_servers_list_configs",
    tag = "media-servers",
    responses(
        (status = 200, description = "Media server configs", body = [MediaServerConfigView]),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_configs(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<Vec<MediaServerConfigView>>, ApiError> {
    let configs = MediaServers::from_state(&state).list_configs().await?;
    Ok(Json(
        configs
            .into_iter()
            .map(MediaServerConfigView::from)
            .collect(),
    ))
}

/// Creates a media server config.
#[utoipa::path(
    post,
    path = "/configs",
    operation_id = "media_servers_create_config",
    tag = "media-servers",
    request_body = MediaServerConfigInput,
    responses(
        (status = 201, description = "Created", body = MediaServerConfigView),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Invalid config")
    )
)]
pub(crate) async fn create_config(
    State(state): State<AppState>,
    AtLeast(actor): AdminUser,
    Json(input): Json<MediaServerConfigInput>,
) -> Result<(StatusCode, Json<MediaServerConfigView>), ApiError> {
    let config = MediaServers::from_state(&state)
        .create_config(input, Some(actor.user_id))
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(MediaServerConfigView::from(config)),
    ))
}

/// Tests an unsaved config's connection.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[schema(as = MediaServerTestConnectionInput)]
pub(crate) struct TestConnectionInput {
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub server_type: Option<String>,
    pub url: Option<String>,
    pub token: Option<String>,
}

#[utoipa::path(
    post,
    path = "/configs/test",
    operation_id = "media_servers_test_new_config",
    tag = "media-servers",
    request_body = TestConnectionInput,
    responses(
        (status = 200, description = "Connection test result", body = HealthView),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Invalid or unsupported config")
    )
)]
pub(crate) async fn test_new_config(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Json(input): Json<TestConnectionInput>,
) -> Result<Json<HealthView>, ApiError> {
    let url = input
        .url
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| MediaServersError::Invalid("url can't be blank".into()))?;
    let server_type = input
        .server_type
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "jellyfin".to_owned());
    if server_type != "jellyfin" {
        return Err(MediaServersError::UnsupportedProvider(server_type).into());
    }
    let config = MediaServers::test_config(
        input.name.as_deref(),
        &server_type,
        &url,
        input.token.as_deref(),
    );
    let now = UtcSeconds::new(state.clock.now()).get();
    Ok(Json(health::probe(&config, now).await?))
}

/// One media server config.
#[utoipa::path(
    get,
    path = "/configs/{id}",
    operation_id = "media_servers_get_config",
    tag = "media-servers",
    params(("id" = String, Path, description = "Media server id")),
    responses(
        (status = 200, description = "The config", body = MediaServerConfigView),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such media server")
    )
)]
pub(crate) async fn get_config(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
) -> Result<Json<MediaServerConfigView>, ApiError> {
    let config = MediaServers::from_state(&state).get_config(&id).await?;
    Ok(Json(MediaServerConfigView::from(config)))
}

/// Changes a stored media server config.
#[utoipa::path(
    patch,
    path = "/configs/{id}",
    operation_id = "media_servers_update_config",
    tag = "media-servers",
    params(("id" = String, Path, description = "Media server id")),
    request_body = MediaServerConfigInput,
    responses(
        (status = 200, description = "Updated", body = MediaServerConfigView),
        (status = 403, description = "Not an admin or runtime-configured"),
        (status = 404, description = "No such media server"),
        (status = 422, description = "Invalid config")
    )
)]
pub(crate) async fn update_config(
    State(state): State<AppState>,
    AtLeast(actor): AdminUser,
    Path(id): Path<String>,
    Json(input): Json<MediaServerConfigInput>,
) -> Result<Json<MediaServerConfigView>, ApiError> {
    let config = MediaServers::from_state(&state)
        .update_config(&id, input, Some(actor.user_id))
        .await?;
    Ok(Json(MediaServerConfigView::from(config)))
}

/// Deletes a stored media server config.
#[utoipa::path(
    delete,
    path = "/configs/{id}",
    operation_id = "media_servers_delete_config",
    tag = "media-servers",
    params(("id" = String, Path, description = "Media server id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 403, description = "Not an admin or runtime-configured"),
        (status = 404, description = "No such media server")
    )
)]
pub(crate) async fn delete_config(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    MediaServers::from_state(&state).delete_config(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Forces a connection check of a saved config, bypassing the cache.
#[utoipa::path(
    post,
    path = "/configs/{id}/test",
    operation_id = "media_servers_test_config",
    tag = "media-servers",
    params(("id" = String, Path, description = "Media server id")),
    responses(
        (status = 200, description = "Connection test result", body = HealthView),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such media server")
    )
)]
pub(crate) async fn test_config(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
) -> Result<Json<HealthView>, ApiError> {
    let health = health_service(&state)?;
    Ok(Json(health.check_health(&id, true).await?))
}

/// Config id -> cached health result (no I/O).
#[utoipa::path(
    get,
    path = "/health",
    operation_id = "media_servers_health_map",
    tag = "media-servers",
    responses(
        (status = 200, description = "Health by config id", body = BTreeMap<String, HealthView>),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn health_map(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<BTreeMap<String, HealthView>>, ApiError> {
    let configs = MediaServers::from_state(&state).list_configs().await?;
    let health = health_service(&state)?;
    Ok(Json(health.status_map(&configs)))
}

/// The user links on one server.
#[utoipa::path(
    get,
    path = "/configs/{id}/links",
    operation_id = "media_servers_list_links",
    tag = "media-servers",
    params(("id" = String, Path, description = "Media server id")),
    responses(
        (status = 200, description = "User links", body = [UserLinkView]),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_links(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
) -> Result<Json<Vec<UserLinkView>>, ApiError> {
    Ok(Json(
        MediaServers::from_state(&state).list_links(&id).await?,
    ))
}

/// Creates or replaces a user link on a server.
#[utoipa::path(
    post,
    path = "/configs/{id}/links",
    operation_id = "media_servers_create_link",
    tag = "media-servers",
    params(("id" = String, Path, description = "Media server id")),
    request_body = LinkInput,
    responses(
        (status = 201, description = "Saved link", body = UserLinkView),
        (status = 403, description = "Not an admin or runtime-configured"),
        (status = 409, description = "Account already mapped"),
        (status = 422, description = "Invalid link")
    )
)]
pub(crate) async fn create_link(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
    Json(input): Json<LinkInput>,
) -> Result<(StatusCode, Json<UserLinkView>), ApiError> {
    let link = MediaServers::from_state(&state)
        .upsert_link(&id, input, UpsertOptions::default())
        .await?;
    Ok((StatusCode::CREATED, Json(link)))
}

/// Changes one user link.
#[utoipa::path(
    patch,
    path = "/configs/{id}/links/{link_id}",
    operation_id = "media_servers_update_link",
    tag = "media-servers",
    params(
        ("id" = String, Path, description = "Media server id"),
        ("link_id" = String, Path, description = "User link id")
    ),
    request_body = LinkUpdateInput,
    responses(
        (status = 200, description = "Updated link", body = UserLinkView),
        (status = 403, description = "Not an admin or runtime-configured"),
        (status = 404, description = "No such link"),
        (status = 409, description = "Account already mapped")
    )
)]
pub(crate) async fn update_link(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path((id, link_id)): Path<(String, String)>,
    Json(input): Json<LinkUpdateInput>,
) -> Result<Json<UserLinkView>, ApiError> {
    let link_id = parse_uuid(&link_id)?;
    let link = MediaServers::from_state(&state)
        .update_link(&id, link_id, input)
        .await?;
    Ok(Json(link))
}

/// Deletes one user link.
#[utoipa::path(
    delete,
    path = "/configs/{id}/links/{link_id}",
    operation_id = "media_servers_delete_link",
    tag = "media-servers",
    params(
        ("id" = String, Path, description = "Media server id"),
        ("link_id" = String, Path, description = "User link id")
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such link")
    )
)]
pub(crate) async fn delete_link(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path((id, link_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let link_id = parse_uuid(&link_id)?;
    MediaServers::from_state(&state)
        .delete_link(&id, link_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Lists the server's remote accounts for the mapping picker.
#[utoipa::path(
    get,
    path = "/configs/{id}/accounts",
    operation_id = "media_servers_list_accounts",
    tag = "media-servers",
    params(("id" = String, Path, description = "Media server id")),
    responses(
        (status = 200, description = "Remote accounts", body = [RemoteAccountView]),
        (status = 403, description = "Not an admin or runtime-configured"),
        (status = 404, description = "No such media server"),
        (status = 422, description = "Unsupported provider")
    )
)]
pub(crate) async fn list_accounts(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
) -> Result<Json<Vec<RemoteAccountView>>, ApiError> {
    let servers = MediaServers::from_state(&state);
    let config = servers.get_config(&id).await?;
    if config.read_only {
        return Err(MediaServersError::ReadOnly(
            "Account mapping needs a database-managed server. Servers configured through env or \
             YAML cannot store account links."
                .into(),
        )
        .into());
    }
    Ok(Json(servers.list_remote_account_views(&config).await?))
}

/// Replaces the account-to-user mapping for one server.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub(crate) struct ApplyMappingInput {
    /// Remote account id -> Mydia user id, or `null` to unlink.
    #[serde(default)]
    pub mapping: BTreeMap<String, Option<Uuid>>,
}

#[utoipa::path(
    put,
    path = "/configs/{id}/mapping",
    operation_id = "media_servers_apply_mapping",
    tag = "media-servers",
    params(("id" = String, Path, description = "Media server id")),
    request_body = ApplyMappingInput,
    responses(
        (status = 200, description = "Saved links", body = [UserLinkView]),
        (status = 403, description = "Not an admin or runtime-configured"),
        (status = 404, description = "No such media server"),
        (status = 409, description = "Duplicate user or account"),
        (status = 422, description = "Unsupported provider")
    )
)]
pub(crate) async fn apply_mapping(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
    Json(input): Json<ApplyMappingInput>,
) -> Result<Json<Vec<UserLinkView>>, ApiError> {
    let servers = MediaServers::from_state(&state);
    let config = servers.get_config(&id).await?;
    if config.read_only {
        return Err(MediaServersError::ReadOnly(
            "Account mapping needs a database-managed server. Servers configured through env or \
             YAML cannot store account links."
                .into(),
        )
        .into());
    }
    let links = servers.apply_mapping(&config, input.mapping).await?;
    Ok(Json(links))
}

/// What an enqueued sync returned.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct SyncQueuedView {
    pub queued: bool,
    pub job_id: i64,
}

/// Queues a server-mode watched sync for one server ("Sync Now").
#[utoipa::path(
    post,
    path = "/configs/{id}/sync",
    operation_id = "media_servers_sync_now",
    tag = "media-servers",
    params(("id" = String, Path, description = "Media server id")),
    responses(
        (status = 202, description = "Queued", body = SyncQueuedView),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such media server")
    )
)]
pub(crate) async fn sync_now(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<SyncQueuedView>), ApiError> {
    queue_sync(&state, &id).await
}

async fn queue_sync(
    state: &AppState,
    id: &str,
) -> Result<(StatusCode, Json<SyncQueuedView>), ApiError> {
    let servers = MediaServers::from_state(state);
    servers.get_config(id).await?;
    let inserted = servers.enqueue_watched_sync_server(id).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(SyncQueuedView {
            queued: true,
            job_id: inserted.job.id,
        }),
    ))
}

/// Triggers watched sync for one server (the watch-sync trigger).
#[utoipa::path(
    post,
    path = "/configs/{id}/watch-sync/trigger",
    operation_id = "media_servers_trigger_watch_sync",
    tag = "media-servers",
    params(("id" = String, Path, description = "Media server id")),
    responses(
        (status = 202, description = "Queued", body = SyncQueuedView),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such media server")
    )
)]
pub(crate) async fn trigger_watch_sync(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<SyncQueuedView>), ApiError> {
    queue_sync(&state, &id).await
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct RunsQuery {
    pub provider: Option<String>,
    pub provider_instance_id: Option<String>,
    pub user_id: Option<Uuid>,
    pub limit: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ConfigRunsQuery {
    pub limit: Option<u64>,
}

fn run_filter(
    provider: Option<String>,
    provider_instance_id: Option<String>,
    user_id: Option<Uuid>,
    limit: Option<u64>,
) -> SyncRunFilter {
    SyncRunFilter {
        provider,
        provider_instance_id,
        user_id,
        limit: Some(limit.unwrap_or(50).min(500)),
    }
}

/// Sync runs for one server, newest first.
#[utoipa::path(
    get,
    path = "/configs/{id}/sync-runs",
    operation_id = "media_servers_config_sync_runs",
    tag = "media-servers",
    params(
        ("id" = String, Path, description = "Media server id"),
        ConfigRunsQuery
    ),
    responses(
        (status = 200, description = "Sync runs", body = [SyncRunView]),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such media server")
    )
)]
pub(crate) async fn config_sync_runs(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
    Query(query): Query<ConfigRunsQuery>,
) -> Result<Json<Vec<SyncRunView>>, ApiError> {
    let servers = MediaServers::from_state(&state);
    let config = servers.get_config(&id).await?;
    let filter = run_filter(Some(config.server_type), Some(config.id), None, query.limit);
    Ok(Json(servers.list_sync_runs(&filter).await?))
}

/// All sync runs, newest first, optionally filtered.
#[utoipa::path(
    get,
    path = "/sync-runs",
    operation_id = "media_servers_list_sync_runs",
    tag = "media-servers",
    params(RunsQuery),
    responses(
        (status = 200, description = "Sync runs", body = [SyncRunView]),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list_sync_runs(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Query(query): Query<RunsQuery>,
) -> Result<Json<Vec<SyncRunView>>, ApiError> {
    let filter = run_filter(
        query.provider,
        query.provider_instance_id,
        query.user_id,
        query.limit,
    );
    Ok(Json(
        MediaServers::from_state(&state)
            .list_sync_runs(&filter)
            .await?,
    ))
}

/// Watched-sync status for one server.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct WatchSyncStatusView {
    pub config_id: String,
    pub provider: String,
    pub enabled: bool,
    pub sync_watched: bool,
    /// `import`, `export` or `bidirectional`.
    pub direction: String,
    pub link_count: usize,
    pub seeded: bool,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_mapping_refresh_at: Option<DateTime<Utc>>,
    pub last_run: Option<SyncRunView>,
    pub health: HealthView,
}

#[utoipa::path(
    get,
    path = "/configs/{id}/watch-sync",
    operation_id = "media_servers_watch_sync_status",
    tag = "media-servers",
    params(("id" = String, Path, description = "Media server id")),
    responses(
        (status = 200, description = "Watch sync status", body = WatchSyncStatusView),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such media server")
    )
)]
pub(crate) async fn watch_sync_status(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
    Path(id): Path<String>,
) -> Result<Json<WatchSyncStatusView>, ApiError> {
    let servers = MediaServers::from_state(&state);
    let config = servers.get_config(&id).await?;
    let link_count = servers.list_links(&config.id).await?.len();
    let last_run = servers.last_run(&config.server_type, &config.id).await?;
    let health_view = health_service(&state)?
        .status_map(std::slice::from_ref(&config))
        .remove(&config.id)
        .unwrap_or_else(HealthView::unknown);
    Ok(Json(WatchSyncStatusView {
        config_id: config.id.clone(),
        provider: config.server_type.clone(),
        enabled: config.enabled,
        sync_watched: config.watched_sync_enabled(),
        direction: direction_of(&config).to_owned(),
        link_count,
        seeded: config.seeded_before(),
        last_synced_at: config
            .connection_setting("last_watched_sync_at")
            .and_then(parse_iso),
        last_mapping_refresh_at: config
            .connection_setting("last_mapping_refresh_at")
            .and_then(parse_iso),
        last_run,
        health: health_view,
    }))
}

fn direction_of(config: &ServerConfig) -> &'static str {
    match config.connection_setting("sync_watched_direction") {
        Some("import") => "import",
        Some("export") => "export",
        _ => "bidirectional",
    }
}
