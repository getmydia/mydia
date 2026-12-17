//! Download history queries, client-status enrichment and status filters
//! (`Mydia.Downloads.History`, `StatusFilter`).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde_json::Value;
use uuid::Uuid;

use crate::clients::adapter_for;
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::model::{ClientConfig, DownloadStatus, DownloadView, PathMappingSuggestion};
use crate::service::Downloads;

pub const GRAB_TIMEOUT_MINUTES: i64 = 10;

/// Parameters for `list_downloads_with_status`.
#[derive(Debug, Clone, Default)]
pub struct ListDownloads {
    /// `all` (default), `active`, `completed`, `imported`, `failed`,
    /// `unresolved_files`.
    pub filter: Option<String>,
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
}

/// Fields for creating a tracked download record.
#[derive(Debug, Clone, Default)]
pub struct NewDownload {
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub library_path_id: Option<Uuid>,
    pub indexer: Option<String>,
    pub title: String,
    pub download_url: Option<String>,
    pub download_client: Option<String>,
    pub download_client_id: Option<String>,
    pub metadata: Option<Value>,
}

enum ClientPoll {
    Reachable(HashMap<String, DownloadStatus>),
    Unreachable,
}

enum ClientState {
    NoClientAssigned,
    Reachable(HashMap<String, DownloadStatus>),
    Unreachable,
    Disabled,
    Removed,
}

fn parse_metadata(raw: Option<&str>) -> Value {
    raw.and_then(|text| serde_json::from_str::<Value>(text).ok())
        .unwrap_or_else(|| Value::Object(serde_json::Map::default()))
}

fn metadata_i64(metadata: &Value, key: &str) -> Option<i64> {
    metadata.get(key).and_then(Value::as_i64)
}

fn download_status_from_state(state: &str) -> &'static str {
    match state {
        "downloading" => "downloading",
        "seeding" => "seeding",
        "completed" => "completed",
        "paused" => "paused",
        "checking" => "checking",
        "queued" => "queued",
        "failed" => "failed",
        _ => "unknown",
    }
}

/// Minimal view of a stored row (used after an action deletes the row).
pub(crate) fn basic_view(download: &downloads::Model) -> DownloadView {
    let metadata = parse_metadata(download.metadata.as_deref());
    let mut view = base_view(download, &metadata);
    view.status = if download.imported_at.is_some() {
        "imported".to_owned()
    } else if download.completed_at.is_some() {
        "completed".to_owned()
    } else if download.error_message.is_some() {
        "failed".to_owned()
    } else {
        "unknown".to_owned()
    };
    view
}

fn base_view(download: &downloads::Model, metadata: &Value) -> DownloadView {
    let path_mapping_suggestion =
        if download.import_failure_reason.as_deref() == Some("path_mapping_mismatch") {
            match (
                download.path_mapping_remote_prefix.as_deref(),
                download.path_mapping_local_prefix.as_deref(),
            ) {
                (Some(remote), Some(local)) => Some(PathMappingSuggestion {
                    remote_prefix: remote.to_owned(),
                    local_prefix: local.to_owned(),
                }),
                _ => None,
            }
        } else {
            None
        };
    DownloadView {
        id: download.id.0,
        media_item_id: download.media_item_id.as_ref().map(|id| id.0),
        episode_id: download.episode_id.as_ref().map(|id| id.0),
        title: download.title.clone(),
        indexer: download.indexer.clone(),
        download_url: download.download_url.clone(),
        download_client: download.download_client.clone(),
        download_client_id: download.download_client_id.clone(),
        metadata: metadata.clone(),
        match_status: download.match_status.clone(),
        inserted_at: download.inserted_at.get(),
        updated_at: download.updated_at.get(),
        status: "unknown".to_owned(),
        progress: 0.0,
        download_speed: 0,
        upload_speed: 0,
        eta: None,
        size: metadata_i64(metadata, "size").unwrap_or(0),
        downloaded: 0,
        uploaded: 0,
        ratio: 0.0,
        live_uploaded: None,
        live_uploaded_at: None,
        uploaded_session_only: false,
        seeding_time: None,
        seeders: metadata_i64(metadata, "seeders"),
        leechers: metadata_i64(metadata, "leechers"),
        save_path: None,
        files: None,
        file_progress: None,
        completed_at: download.completed_at.as_ref().map(|v| v.get()),
        client_completed_at: None,
        error_message: download.error_message.clone(),
        client_failure_category: None,
        client_error_detail: None,
        db_completed_at: download.completed_at.as_ref().map(|v| v.get()),
        imported_at: download.imported_at.as_ref().map(|v| v.get()),
        import_retry_count: download.import_retry_count,
        import_last_error: download.import_last_error.clone(),
        import_failure_reason: download.import_failure_reason.clone(),
        import_reported_path: download.import_reported_path.clone(),
        import_next_retry_at: download.import_next_retry_at.as_ref().map(|v| v.get()),
        import_failed_at: download.import_failed_at.as_ref().map(|v| v.get()),
        content_checked_at: download.content_checked_at.as_ref().map(|v| v.get()),
        path_mapping_suggestion,
        path_mapping_affected_count: None,
        last_progress_at: download.last_progress_at.as_ref().map(|v| v.get()),
        last_known_bytes: download.last_known_bytes,
        last_observed_at: download.last_observed_at.as_ref().map(|v| v.get()),
        stalled_since: download.stalled_since.as_ref().map(|v| v.get()),
        in_client: None,
        client_config_state: None,
        adoptable_client: None,
        removal_requested_at: download.removal_requested_at.as_ref().map(|v| v.get()),
        removal_kind: download.removal_kind.clone(),
        removal_delete_files: download.removal_delete_files,
        removal_error: download.removal_error.clone(),
        status_as_of: None,
        media_title: None,
        media_type: None,
        library_item_id: download.media_item_id.as_ref().map(|id| id.0),
        episode_season: None,
        episode_number: None,
        episode_title: None,
    }
}

fn pending_grab(download: &downloads::Model) -> bool {
    download.download_client.is_none() && download.download_client_id.is_none()
}

fn grab_status(download: &downloads::Model, now: DateTime<Utc>) -> &'static str {
    let cutoff = now - chrono::Duration::minutes(GRAB_TIMEOUT_MINUTES);
    if download.inserted_at.get() > cutoff {
        "grabbing"
    } else {
        "failed"
    }
}

fn enrich_empty(
    download: &downloads::Model,
    metadata: &Value,
    now: DateTime<Utc>,
    in_client: Option<bool>,
) -> DownloadView {
    let mut view = base_view(download, metadata);
    view.status = if download.imported_at.is_some() {
        "imported".to_owned()
    } else if download.completed_at.is_some() {
        "completed".to_owned()
    } else if download.error_message.is_some() {
        "failed".to_owned()
    } else if pending_grab(download) {
        grab_status(download, now).to_owned()
    } else {
        "missing".to_owned()
    };
    if view.error_message.is_none() && view.status == "failed" {
        view.error_message = Some("Grab timed out".to_owned());
    }
    if download.completed_at.is_some() {
        view.progress = 100.0;
    }
    view.in_client = in_client;
    view
}

fn enrich_unknown(
    download: &downloads::Model,
    metadata: &Value,
    in_client: Option<bool>,
) -> DownloadView {
    let mut view = base_view(download, metadata);
    view.status = "unknown".to_owned();
    view.progress = if download.completed_at.is_some() {
        100.0
    } else {
        0.0
    };
    view.in_client = in_client;
    view
}

fn enrich_torrent(
    download: &downloads::Model,
    metadata: &Value,
    status: &DownloadStatus,
) -> DownloadView {
    let mut view = base_view(download, metadata);
    view.status = download_status_from_state(status.state.status_str()).to_owned();
    if status.state == crate::model::DownloadState::Error {
        view.status = "failed".to_owned();
    }
    view.progress = status.progress;
    view.download_speed = status.download_speed;
    view.upload_speed = status.upload_speed;
    view.eta = status.eta;
    view.size = status.size;
    view.downloaded = status.downloaded;
    view.uploaded = status.uploaded;
    view.ratio = status.ratio;
    view.seeding_time = status.seeding_time;
    view.save_path = (!status.save_path.is_empty()).then(|| status.save_path.clone());
    view.files = status.files.clone();
    view.file_progress = status.file_progress.clone();
    view.completed_at = view.db_completed_at.or(status.completed_at);
    view.client_completed_at = status.completed_at;
    view.client_failure_category = status.failure_category.clone();
    view.client_error_detail = status.failure_detail.clone();
    view.live_uploaded = Some(status.uploaded);
    view.live_uploaded_at = status.observed_at;
    view.uploaded_session_only = status.uploaded_session_only;
    view.in_client = Some(true);
    view
}

fn orphan_state(view: &DownloadView) -> bool {
    view.import_failure_reason.as_deref() == Some("no_client")
        || view.error_message.as_deref().is_some_and(|message| {
            message.contains("is no longer configured in Mydia")
                || message.contains("is disabled in Mydia")
        })
}

fn find_claimant(
    client_id: &str,
    statuses: &HashMap<String, ClientPoll>,
    client_types: &HashMap<String, crate::model::ClientType>,
) -> Option<String> {
    let mut claimants = Vec::new();
    for (name, poll) in statuses {
        let ClientPoll::Reachable(torrents) = poll else {
            continue;
        };
        if !client_types.get(name).is_some_and(|client_type| {
            matches!(
                client_type,
                crate::model::ClientType::Qbittorrent
                    | crate::model::ClientType::Transmission
                    | crate::model::ClientType::Rqbit
                    | crate::model::ClientType::Rtorrent
                    | crate::model::ClientType::Debrid
            )
        }) {
            continue;
        }
        if torrents.contains_key(client_id) {
            claimants.push(name.clone());
        }
    }
    let mut unique = claimants;
    unique.sort();
    unique.dedup();
    match unique.as_slice() {
        [single] => Some(single.clone()),
        _ => None,
    }
}

/// `StatusFilter.filter/2`.
#[must_use]
pub fn filter_download_views(
    downloads: Vec<DownloadView>,
    filter: Option<&str>,
) -> Vec<DownloadView> {
    let Some(filter) = filter else {
        return downloads;
    };
    match filter {
        "all" | "" => downloads,
        "active" => downloads
            .into_iter()
            .filter(|d| {
                d.imported_at.is_none()
                    && matches!(
                        d.status.as_str(),
                        "downloading" | "seeding" | "checking" | "paused" | "queued" | "grabbing"
                    )
            })
            .collect(),
        "completed" => downloads
            .into_iter()
            .filter(|d| d.status == "completed")
            .collect(),
        "imported" => downloads
            .into_iter()
            .filter(|d| d.imported_at.is_some())
            .collect(),
        "failed" => downloads
            .into_iter()
            .filter(|d| {
                (matches!(d.status.as_str(), "failed" | "missing") || d.import_failed_at.is_some())
                    && d.match_status.as_deref() != Some("unresolved_files")
            })
            .collect(),
        "unresolved_files" => downloads
            .into_iter()
            .filter(|d| d.match_status.as_deref() == Some("unresolved_files"))
            .collect(),
        _ => downloads,
    }
}

impl Downloads {
    /// Load a row, returning `None` when it disappeared (ordinary race).
    pub async fn get_download(&self, id: Uuid) -> Result<Option<downloads::Model>, DownloadsError> {
        Ok(downloads::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?)
    }

    /// Every download row, newest first.
    pub async fn list_downloads(&self) -> Result<Vec<downloads::Model>, DownloadsError> {
        let mut rows = downloads::Entity::find()
            .order_by_desc(downloads::Column::InsertedAt)
            .all(self.db.conn())
            .await?;
        rows.sort_by_key(|row| std::cmp::Reverse(row.inserted_at.get()));
        Ok(rows)
    }

    /// `History.create_download/1`.
    pub async fn create_download(
        &self,
        new: NewDownload,
    ) -> Result<downloads::Model, DownloadsError> {
        if new.title.trim().is_empty() {
            return Err(DownloadsError::invalid("title can't be blank"));
        }
        let now = UtcSeconds::new(self.now());
        let active = downloads::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            media_item_id: Set(new.media_item_id.map(DbUuid)),
            episode_id: Set(new.episode_id.map(DbUuid)),
            indexer: Set(new.indexer),
            title: Set(new.title),
            download_url: Set(new.download_url),
            download_client: Set(new.download_client),
            download_client_id: Set(new.download_client_id),
            completed_at: Set(None),
            error_message: Set(None),
            metadata: Set(new.metadata.map(|m| m.to_string())),
            inserted_at: Set(now),
            updated_at: Set(now),
            import_retry_count: Set(Some(0)),
            import_last_error: Set(None),
            import_next_retry_at: Set(None),
            import_failed_at: Set(None),
            library_path_id: Set(new.library_path_id.map(DbUuid)),
            imported_at: Set(None),
            match_status: Set(None),
            last_progress_at: Set(None),
            last_known_bytes: Set(Some(0)),
            bytes_pulled: Set(None),
            import_failure_reason: Set(None),
            import_reported_path: Set(None),
            last_observed_at: Set(None),
            stalled_since: Set(None),
            content_checked_at: Set(None),
            client_removed_at: Set(None),
            removal_requested_at: Set(None),
            removal_kind: Set(None),
            removal_delete_files: Set(false),
            removal_error: Set(None),
            path_mapping_remote_prefix: Set(None),
            path_mapping_local_prefix: Set(None),
            path_mapping_searched_at: Set(None),
        };
        Ok(active.insert(self.db.conn()).await?)
    }

    /// Delete a download row, returning whether a row was removed.
    pub async fn delete_download(&self, id: Uuid) -> Result<bool, DownloadsError> {
        let result = downloads::Entity::delete_by_id(DbUuid(id))
            .exec(self.db.conn())
            .await?;
        Ok(result.rows_affected > 0)
    }

    /// Update a download from its entity model.
    pub async fn update_download(
        &self,
        row: downloads::Model,
        apply: impl FnOnce(&mut downloads::ActiveModel),
    ) -> Result<downloads::Model, DownloadsError> {
        let mut active = sea_orm::IntoActiveModel::into_active_model(row);
        apply(&mut active);
        active.updated_at = Set(UtcSeconds::new(self.now()));
        Ok(active.update(self.db.conn()).await?)
    }

    /// `History.mark_download_completed/1`.
    pub async fn mark_download_completed(
        &self,
        row: downloads::Model,
    ) -> Result<downloads::Model, DownloadsError> {
        let now = UtcSeconds::new(self.now());
        self.update_download(row, |active| active.completed_at = Set(Some(now)))
            .await
    }

    /// `History.mark_download_failed/2`.
    pub async fn mark_download_failed(
        &self,
        row: downloads::Model,
        message: &str,
    ) -> Result<downloads::Model, DownloadsError> {
        let message = message.to_owned();
        self.update_download(row, |active| active.error_message = Set(Some(message)))
            .await
    }

    /// `History.mark_content_checked/1`.
    pub async fn mark_content_checked(&self, ids: &[Uuid]) -> Result<u64, DownloadsError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = UtcSeconds::new(self.now());
        let result = downloads::Entity::update_many()
            .col_expr(
                downloads::Column::ContentCheckedAt,
                sea_orm::sea_query::Expr::value(now),
            )
            .filter(
                downloads::Column::Id.is_in(ids.iter().map(|id| DbUuid(*id)).collect::<Vec<_>>()),
            )
            .exec(self.db.conn())
            .await?;
        Ok(result.rows_affected)
    }

    /// `History.list_stale_grabs/1`.
    pub async fn list_stale_grabs(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<downloads::Model>, DownloadsError> {
        let cutoff = UtcSeconds::new(now - chrono::Duration::minutes(GRAB_TIMEOUT_MINUTES));
        let rows = downloads::Entity::find()
            .filter(downloads::Column::DownloadClient.is_null())
            .filter(downloads::Column::DownloadClientId.is_null())
            .filter(downloads::Column::ErrorMessage.is_null())
            .filter(downloads::Column::CompletedAt.is_null())
            .filter(downloads::Column::ImportedAt.is_null())
            .filter(downloads::Column::RemovalRequestedAt.is_null())
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .filter(|row| row.inserted_at.get() < cutoff.get())
            .collect())
    }

    /// `History.list_stuck_downloads/1`.
    pub async fn list_stuck_downloads(
        &self,
        threshold_minutes: i64,
    ) -> Result<Vec<downloads::Model>, DownloadsError> {
        let threshold = self.now() - chrono::Duration::minutes(threshold_minutes);
        let rows = downloads::Entity::find()
            .filter(downloads::Column::CompletedAt.is_not_null())
            .filter(downloads::Column::ImportedAt.is_null())
            .filter(downloads::Column::ImportFailedAt.is_null())
            .filter(downloads::Column::RemovalRequestedAt.is_null())
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .filter(|row| {
                row.completed_at
                    .as_ref()
                    .is_some_and(|completed| completed.get() < threshold)
            })
            .collect())
    }

    /// `History.count_completed/0`.
    pub async fn count_completed(&self) -> Result<u64, DownloadsError> {
        let rows = downloads::Entity::find()
            .filter(downloads::Column::ImportedAt.is_not_null())
            .filter(downloads::Column::RemovalRequestedAt.is_null())
            .all(self.db.conn())
            .await?;
        Ok(rows.len() as u64)
    }

    /// `History.count_downloads_for_client/1`.
    pub async fn count_downloads_for_client(
        &self,
        client_name: &str,
    ) -> Result<u64, DownloadsError> {
        let rows = downloads::Entity::find()
            .filter(downloads::Column::DownloadClient.eq(client_name))
            .filter(downloads::Column::ImportedAt.is_null())
            .all(self.db.conn())
            .await?;
        Ok(rows.len() as u64)
    }

    /// `History.clear_downloads_for_removed_client/1`: deletes the orphaned
    /// (`import_failure_reason = "no_client"`) rows that reference
    /// `client_name`, returning how many went. Nothing is removed from the
    /// client, which no longer exists.
    pub async fn clear_downloads_for_removed_client(
        &self,
        client_name: &str,
    ) -> Result<u64, DownloadsError> {
        let result = downloads::Entity::delete_many()
            .filter(downloads::Column::DownloadClient.eq(client_name))
            .filter(downloads::Column::ImportFailureReason.eq("no_client"))
            .exec(self.db.conn())
            .await?;
        Ok(result.rows_affected)
    }

    /// `History.list_path_mapping_mismatches_under_prefix/1`.
    pub async fn list_path_mapping_mismatches_under_prefix(
        &self,
        remote_prefix: &str,
    ) -> Result<Vec<downloads::Model>, DownloadsError> {
        let rows = downloads::Entity::find()
            .filter(downloads::Column::ImportFailedAt.is_not_null())
            .filter(downloads::Column::ImportFailureReason.eq("path_mapping_mismatch"))
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .filter(|row| {
                row.import_reported_path.as_deref().is_some_and(|path| {
                    path == remote_prefix
                        || path.starts_with(&format!("{}/", remote_prefix.trim_end_matches('/')))
                })
            })
            .collect())
    }

    /// `History.count_by_state/0`.
    pub async fn count_by_state(&self) -> Result<(u64, u64, u64), DownloadsError> {
        let rows = self.list_downloads().await?;
        let occupying = |row: &downloads::Model| -> bool {
            row.imported_at.is_none()
                && row.error_message.is_none()
                && (row.import_failed_at.is_none() || row.import_next_retry_at.is_some())
        };
        let failed = |row: &downloads::Model| -> bool {
            row.imported_at.is_none()
                && (row.error_message.is_some()
                    || (row.import_failed_at.is_some() && row.import_next_retry_at.is_none()))
        };
        let active = rows
            .iter()
            .filter(|row| occupying(row) && row.completed_at.is_none())
            .count() as u64;
        let awaiting = rows
            .iter()
            .filter(|row| occupying(row) && row.completed_at.is_some())
            .count() as u64;
        let failed = rows.iter().filter(|row| failed(row)).count() as u64;
        Ok((active, awaiting, failed))
    }

    async fn poll_clients(
        &self,
        configs: &[ClientConfig],
        downloads: &[downloads::Model],
    ) -> HashMap<String, ClientPoll> {
        let mut results = HashMap::new();
        for config in configs.iter().filter(|c| c.enabled) {
            let adapter = adapter_for(config.client_type);
            let tracked_ids: Vec<String> = downloads
                .iter()
                .filter(|d| d.download_client.as_deref() == Some(config.name.as_str()))
                .filter_map(|d| d.download_client_id.clone())
                .collect();
            let options = crate::model::ListOptions {
                tracked_ids,
                ..crate::model::ListOptions::default()
            };
            let outcome = adapter
                .list_torrents(&config.adapter_config(), &options)
                .await;
            match outcome {
                Ok(statuses) => {
                    let map: HashMap<String, DownloadStatus> = statuses
                        .into_iter()
                        .map(|status| (status.id.clone(), status))
                        .collect();
                    results.insert(config.name.clone(), ClientPoll::Reachable(map));
                }
                Err(error) => {
                    tracing::warn!(
                        client = %config.name,
                        %error,
                        "Failed to list downloads from client"
                    );
                    results.insert(config.name.clone(), ClientPoll::Unreachable);
                }
            }
        }
        results
    }

    fn enrich_orphan(
        row: &downloads::Model,
        metadata: &Value,
        polls: &HashMap<String, ClientPoll>,
        client_types: &HashMap<String, crate::model::ClientType>,
        config_state: &str,
        now: DateTime<Utc>,
    ) -> DownloadView {
        let claimant = row
            .download_client_id
            .as_deref()
            .and_then(|client_id| find_claimant(client_id, polls, client_types));
        if let Some((name, status)) = claimant.and_then(|name| {
            let Some(ClientPoll::Reachable(torrents)) = polls.get(&name) else {
                return None;
            };
            Some((name, torrents.get(row.download_client_id.as_deref()?)?))
        }) {
            let mut view = enrich_torrent(row, metadata, status);
            view.client_config_state = Some(config_state.to_owned());
            view.adoptable_client = Some(name);
            view
        } else {
            let mut view = enrich_empty(row, metadata, now, None);
            view.client_config_state = Some(config_state.to_owned());
            view
        }
    }

    /// One download enriched with live status; `NotFound` when the row is gone.
    pub async fn download_view(&self, id: Uuid) -> Result<DownloadView, DownloadsError> {
        self.list_downloads_with_status(&ListDownloads {
            filter: Some("all".to_owned()),
            ..ListDownloads::default()
        })
        .await?
        .into_iter()
        .find(|view| view.id == id)
        .ok_or_else(|| DownloadsError::not_found("Download"))
    }

    /// `History.list_downloads_with_status/1`.
    pub async fn list_downloads_with_status(
        &self,
        options: &ListDownloads,
    ) -> Result<Vec<DownloadView>, DownloadsError> {
        let mut rows = self.list_downloads().await?;
        if let Some(media_item_id) = options.media_item_id {
            rows.retain(|row| {
                row.media_item_id
                    .as_ref()
                    .is_some_and(|id| id.0 == media_item_id)
            });
        }
        if let Some(episode_id) = options.episode_id {
            rows.retain(|row| row.episode_id.as_ref().is_some_and(|id| id.0 == episode_id));
        }
        let configs = self.list_client_configs().await?;
        let enabled: Vec<ClientConfig> = configs.iter().filter(|c| c.enabled).cloned().collect();
        let client_types: HashMap<String, crate::model::ClientType> = configs
            .iter()
            .map(|config| (config.name.clone(), config.client_type))
            .collect();
        let configured_names: HashSet<String> =
            configs.iter().map(|config| config.name.clone()).collect();
        let now = self.now();

        if enabled.is_empty() {
            let views = rows
                .iter()
                .map(|row| {
                    let metadata = parse_metadata(row.metadata.as_deref());
                    let enriched = enrich_empty(row, &metadata, now, None);
                    if row.download_client.is_some() {
                        let mut enriched = enriched;
                        enriched.client_config_state = Some(
                            if configured_names
                                .contains(row.download_client.as_deref().unwrap_or(""))
                            {
                                "disabled".to_owned()
                            } else {
                                "removed".to_owned()
                            },
                        );
                        enriched
                    } else {
                        enriched
                    }
                })
                .collect();
            return Ok(filter_download_views(views, options.filter.as_deref()));
        }

        let polls = self.poll_clients(&enabled, &rows).await;
        let mut views = Vec::with_capacity(rows.len());
        for row in &rows {
            let metadata = parse_metadata(row.metadata.as_deref());
            let state = match row.download_client.as_deref() {
                None => ClientState::NoClientAssigned,
                Some(client_name) if configured_names.contains(client_name) => {
                    match polls.get(client_name) {
                        Some(ClientPoll::Reachable(torrents)) => {
                            ClientState::Reachable(torrents.clone())
                        }
                        Some(ClientPoll::Unreachable) => ClientState::Unreachable,
                        None => ClientState::Disabled,
                    }
                }
                Some(_) => ClientState::Removed,
            };
            let mut view = match state {
                ClientState::NoClientAssigned => enrich_empty(row, &metadata, now, None),
                ClientState::Reachable(torrents) => {
                    if let Some(status) = row
                        .download_client_id
                        .as_deref()
                        .and_then(|id| torrents.get(id))
                    {
                        let mut view = enrich_torrent(row, &metadata, status);
                        view.client_config_state = Some("present".to_owned());
                        if orphan_state(&view) {
                            view.adoptable_client = row.download_client.clone();
                        }
                        view
                    } else {
                        let mut view = enrich_empty(row, &metadata, now, Some(false));
                        view.client_config_state = Some("present".to_owned());
                        view
                    }
                }
                ClientState::Unreachable => {
                    let mut view = enrich_unknown(row, &metadata, None);
                    view.client_config_state = Some("present".to_owned());
                    view
                }
                ClientState::Disabled => {
                    Self::enrich_orphan(row, &metadata, &polls, &client_types, "disabled", now)
                }
                ClientState::Removed => {
                    Self::enrich_orphan(row, &metadata, &polls, &client_types, "removed", now)
                }
            };
            view.removal_requested_at = row.removal_requested_at.as_ref().map(|v| v.get());
            view.removal_kind = row.removal_kind.clone();
            view.removal_delete_files = row.removal_delete_files;
            view.removal_error = row.removal_error.clone();
            views.push(view);
        }
        Ok(filter_download_views(views, options.filter.as_deref()))
    }
}
