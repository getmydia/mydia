//! Download history queries, client-status enrichment and status filters
//! (`Mydia.Downloads.History`, `StatusFilter`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_library::Library;
use mydia_library::imports::MEDIA_IMPORT;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::clients::debrid::WhenLimited;
use crate::clients::helpers::redact_url;
use crate::clients::{ClientError, adapter_for};
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::import_history::finished;
use crate::import_jobs::is_for_download;
use crate::model::{
    ClientConfig, ClientType, DownloadStatus, DownloadView, ImportedSeeding, ListOptions,
    PathMappingSuggestion,
};
use crate::service::{CachedClientStatuses, Downloads};

pub const GRAB_TIMEOUT_MINUTES: i64 = 10;

/// Elixir `:client_status_wait_ms`'s default: a bounded read waits this long
/// per client, then falls back to that client's last cached answer.
pub const DEFAULT_CLIENT_STATUS_WAIT: Duration = Duration::from_secs(2);

/// Elixir `Task.async_stream` `max_concurrency: 10` for client polls.
const MAX_CLIENT_POLL_CONCURRENCY: usize = 10;

/// The filter of the Downloads page: every download but the imports that are
/// done and in no client, which only the history lists.
pub const CURRENT: &str = "current";

/// Parameters for `list_downloads_with_status`.
#[derive(Debug, Clone, Default)]
pub struct ListDownloads {
    /// `all` (default), `active`, `completed`, `imported`, `failed`,
    /// `unresolved_files`, or [`CURRENT`].
    pub filter: Option<String>,
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    /// Rows of this library item or of one of these episodes.
    pub item: Option<(Uuid, HashSet<Uuid>)>,
    /// Elixir's `bounded: true`: wait at most the service's
    /// `client_status_wait` (~2 s) per client and fall back to its last
    /// cached status. Pages pass it; jobs acting on status must not.
    pub bounded: bool,
    /// Waits, for minutes if need be, while a debrid provider's request
    /// budget is used up. Without it a listing that does not fit falls back
    /// to the last cached status. Only a job may set it, never a request.
    pub background: bool,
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
    /// `History.fetch_all_client_statuses/2`'s `{:stale, torrents, at}`: a
    /// bounded poll timed out and this is the client's last cached answer.
    Stale {
        torrents: HashMap<String, DownloadStatus>,
        fetched_at: DateTime<Utc>,
    },
    Unreachable,
}

enum ClientState<'a> {
    NoClientAssigned,
    Reachable(&'a HashMap<String, DownloadStatus>),
    Stale {
        torrents: &'a HashMap<String, DownloadStatus>,
        fetched_at: DateTime<Utc>,
    },
    Unreachable,
    Disabled,
    Removed,
}

enum PollOutcome {
    Reachable(HashMap<String, DownloadStatus>),
    Debrid(Vec<crate::clients::debrid::ProviderJob>),
    Error(ClientError),
    TimedOut,
    Unreachable,
}

/// Lists one client's downloads, giving up after `limit` when there is one.
async fn poll_client(
    client_type: ClientType,
    adapter_config: &crate::clients::AdapterConfig,
    tracked_ids: Vec<String>,
    limit: Option<Duration>,
    background: bool,
) -> PollOutcome {
    if client_type == ClientType::Debrid {
        let limited = if background {
            WhenLimited::Wait
        } else {
            WhenLimited::GiveUp
        };
        let call =
            crate::clients::debrid::list_provider_jobs(adapter_config, &tracked_ids, limited);
        return if let Some(wait) = limit {
            match tokio::time::timeout(wait, call).await {
                Ok(Ok(jobs)) => PollOutcome::Debrid(jobs),
                Ok(Err(ClientError::Timeout(_))) => PollOutcome::TimedOut,
                Ok(Err(error)) => PollOutcome::Error(error),
                Err(_elapsed) => PollOutcome::TimedOut,
            }
        } else {
            match call.await {
                Ok(jobs) => PollOutcome::Debrid(jobs),
                Err(ClientError::Timeout(_)) if !background => PollOutcome::TimedOut,
                Err(error) => PollOutcome::Error(error),
            }
        };
    }
    let adapter = adapter_for(client_type);
    let options = ListOptions {
        tracked_ids,
        ..ListOptions::default()
    };
    let call = adapter.list_torrents(adapter_config, &options);
    if let Some(wait) = limit {
        match tokio::time::timeout(wait, call).await {
            Ok(Ok(statuses)) => PollOutcome::Reachable(index_statuses(statuses)),
            Ok(Err(error)) => PollOutcome::Error(error),
            Err(_elapsed) => PollOutcome::TimedOut,
        }
    } else {
        match call.await {
            Ok(statuses) => PollOutcome::Reachable(index_statuses(statuses)),
            Err(error) => PollOutcome::Error(error),
        }
    }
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

/// A release link as every signed-in user may read it. A magnet's trackers are
/// left out: a private tracker's announce URL holds the passkey.
pub(crate) fn public_link(link: &str) -> String {
    match link.split_once('?') {
        Some((scheme, query)) if scheme.eq_ignore_ascii_case("magnet:") => {
            let shown: Vec<&str> = query
                .split('&')
                .filter(|pair| pair.starts_with("xt=") || pair.starts_with("dn="))
                .collect();
            format!("{scheme}?{}", shown.join("&"))
        }
        _ => redact_url(link),
    }
}

/// The metadata as every signed-in user may read it: an indexer's guid is
/// often its download link, API key or passkey included.
pub(crate) fn public_metadata(metadata: &Value) -> Value {
    let mut metadata = metadata.clone();
    if let Some(guid) = metadata.get_mut("guid")
        && let Some(raw) = guid.as_str()
    {
        *guid = Value::String(public_link(raw));
    }
    metadata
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
        download_url: download.download_url.as_deref().map(public_link),
        download_client: download.download_client.clone(),
        download_client_id: download.download_client_id.clone(),
        metadata: public_metadata(metadata),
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
        rematch_eligible: None,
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
        stall_deadline_at: None,
        auto_reject_capped: false,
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
        seeding_goal: None,
        imported_seeding: None,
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

pub(crate) fn enrich_torrent(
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
    view.in_client = Some(true);
    crate::observed_upload::put_upload(&mut view, status);
    view
}

/// How an imported torrent stands in its own client `config`.
pub(crate) fn imported_seeding(
    view: &DownloadView,
    config: &ClientConfig,
) -> Option<ImportedSeeding> {
    let client = config.client_type;
    if view.imported_at.is_none() || view.in_client != Some(true) || !client.seeding_guard() {
        return None;
    }
    let paused = match view.status.as_str() {
        "seeding" => false,
        "paused" => true,
        // rTorrent's word for a finished torrent that was stopped.
        "completed" if client == ClientType::Rtorrent => true,
        _ => return None,
    };
    Some(ImportedSeeding {
        paused,
        can_pause: !config.removes_stopped(),
    })
}

fn orphan_state(view: &DownloadView) -> bool {
    crate::client_adoption::orphan_state(
        view.import_failure_reason.as_deref(),
        view.error_message.as_deref(),
    )
}

fn find_claimant(
    client_id: &str,
    statuses: &HashMap<String, ClientPoll>,
    client_types: &HashMap<String, ClientType>,
) -> Option<String> {
    let mut claimants = Vec::new();
    for (name, poll) in statuses {
        let ClientPoll::Reachable(torrents) = poll else {
            continue;
        };
        if !client_types
            .get(name)
            .is_some_and(|client_type| crate::client_adoption::adoptable(*client_type))
        {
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

fn index_statuses(statuses: Vec<DownloadStatus>) -> HashMap<String, DownloadStatus> {
    statuses
        .into_iter()
        .map(|status| (status.id.clone(), status))
        .collect()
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
        let inserted = active.insert(self.db.conn()).await.map_err(|error| {
            // The unique `(download_client, download_client_id)` pair.
            if matches!(
                error.sql_err(),
                Some(sea_orm::SqlErr::UniqueConstraintViolation(_))
            ) {
                DownloadsError::conflict("already_tracked")
            } else {
                error.into()
            }
        })?;
        self.events
            .publish(crate::events::DownloadStarted::from_row(
                &inserted, "started",
            ));
        self.events
            .publish(crate::events::DownloadUpdated::from_row(
                &inserted, "created",
            ));
        Ok(inserted)
    }

    /// Delete a download row, returning whether a row was removed.
    pub async fn delete_download(&self, id: Uuid) -> Result<bool, DownloadsError> {
        let row = downloads::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?;
        let result = downloads::Entity::delete_by_id(DbUuid(id))
            .exec(self.db.conn())
            .await?;
        if result.rows_affected > 0
            && let Some(row) = row
        {
            self.events
                .publish(crate::events::DownloadUpdated::from_row(&row, "removed"));
        }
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
        let updated = active.update(self.db.conn()).await?;
        self.events
            .publish(crate::events::DownloadUpdated::from_row(
                &updated, "updated",
            ));
        Ok(updated)
    }

    /// [`Downloads::update_download`] inside the caller's transaction, so the
    /// row change commits or rolls back with the caller's work.
    pub async fn update_download_in(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        row: downloads::Model,
        apply: impl FnOnce(&mut downloads::ActiveModel),
    ) -> Result<downloads::Model, DownloadsError> {
        let mut active = sea_orm::IntoActiveModel::into_active_model(row);
        apply(&mut active);
        active.updated_at = Set(UtcSeconds::new(self.now()));
        let updated = active.update(txn).await?;
        self.events
            .publish(crate::events::DownloadUpdated::from_row(
                &updated, "updated",
            ));
        Ok(updated)
    }

    /// `History.broadcast_download_update/1`: publishes the row's current state
    /// as `download.updated` so open download views refetch. A row that is gone
    /// has nothing to show and publishes nothing.
    pub async fn broadcast_download_update(&self, id: Uuid) -> Result<(), DownloadsError> {
        let Some(row) = downloads::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(());
        };
        self.events
            .publish(crate::events::DownloadUpdated::from_row(&row, "updated"));
        Ok(())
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
            .filter(downloads::Column::Id.is_in(ids.iter().map(|id| DbUuid(*id))))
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

    /// `History.list_stuck_downloads/1`: completed downloads whose import never
    /// ran, and (not in Elixir) failed ones whose retry is long overdue. A
    /// failure without a retry time is final. A download whose import still
    /// waits or runs is not stuck.
    pub async fn list_stuck_downloads(
        &self,
        threshold_minutes: i64,
    ) -> Result<Vec<downloads::Model>, DownloadsError> {
        let threshold = self.now() - chrono::Duration::minutes(threshold_minutes);
        let rows = downloads::Entity::find()
            .filter(downloads::Column::CompletedAt.is_not_null())
            .filter(downloads::Column::ImportedAt.is_null())
            .filter(downloads::Column::RemovalRequestedAt.is_null())
            .all(self.db.conn())
            .await?;
        let live = self.jobs.live_jobs(MEDIA_IMPORT.name).await?;
        Ok(rows
            .into_iter()
            .filter(|row| {
                let due = if row.import_failed_at.is_some() {
                    row.import_next_retry_at.as_ref()
                } else {
                    row.completed_at.as_ref()
                };
                due.is_some_and(|due| due.get() < threshold)
            })
            .filter(|row| !live.iter().any(|job| is_for_download(job, row.id.0)))
            .collect())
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

    async fn poll_clients(
        &self,
        configs: &[ClientConfig],
        downloads: &[downloads::Model],
        options: &ListDownloads,
    ) -> HashMap<String, ClientPoll> {
        let background = options.background;
        let permits = Arc::new(Semaphore::new(MAX_CLIENT_POLL_CONCURRENCY));
        let mut tasks = JoinSet::new();
        for config in configs.iter().filter(|c| c.enabled) {
            let name = config.name.clone();
            let tracked_ids: Vec<String> = downloads
                .iter()
                .filter(|d| d.download_client.as_deref() == Some(config.name.as_str()))
                .filter_map(|d| d.download_client_id.clone())
                .collect();
            let client_type = config.client_type;
            let adapter_config = self.adapter_config(config);
            let limit = options.bounded.then_some(self.status_wait);
            let permits = Arc::clone(&permits);
            tasks.spawn(async move {
                let Ok(_permit) = permits.acquire_owned().await else {
                    return (name, PollOutcome::Unreachable);
                };
                let outcome =
                    poll_client(client_type, &adapter_config, tracked_ids, limit, background).await;
                (name, outcome)
            });
        }

        let mut outcomes = HashMap::new();
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok((name, outcome)) => {
                    outcomes.insert(name, outcome);
                }
                Err(error) => {
                    tracing::warn!(%error, "Download client poll task failed");
                }
            }
        }

        let mut results = HashMap::new();
        for config in configs.iter().filter(|c| c.enabled) {
            let name = config.name.clone();
            match outcomes.remove(&name) {
                Some(PollOutcome::Reachable(mut torrents)) => {
                    if let Some(config) = configs.iter().find(|config| config.name == name) {
                        self.apply_remote_fetch(config, &mut torrents, downloads);
                    }
                    let fetched_at = self.now();
                    self.cache_client_statuses(&name, &torrents, fetched_at);
                    results.insert(name, ClientPoll::Reachable(torrents));
                }
                Some(PollOutcome::Debrid(jobs)) => {
                    let Some(config) = configs.iter().find(|config| config.name == name) else {
                        results.insert(name, ClientPoll::Unreachable);
                        continue;
                    };
                    let mut torrents =
                        crate::clients::debrid::apply_debrid_fetch(self, config, &jobs, downloads)
                            .await;
                    self.apply_remote_fetch(config, &mut torrents, downloads);
                    let fetched_at = self.now();
                    self.cache_client_statuses(&name, &torrents, fetched_at);
                    results.insert(name, ClientPoll::Reachable(torrents));
                }
                Some(PollOutcome::Error(error)) => {
                    config.log_failed_listing(&error);
                    results.insert(name, ClientPoll::Unreachable);
                }
                Some(PollOutcome::TimedOut) => {
                    tracing::debug!(client = %name, "Download client did not answer in time");
                    let poll = self.cached_client_statuses(&name).map_or(
                        ClientPoll::Unreachable,
                        |cached| ClientPoll::Stale {
                            torrents: cached.torrents,
                            fetched_at: cached.fetched_at,
                        },
                    );
                    results.insert(name, poll);
                }
                Some(PollOutcome::Unreachable) | None => {
                    results.insert(name, ClientPoll::Unreachable);
                }
            }
        }
        results
    }

    pub(crate) fn cached_client_statuses(&self, client_name: &str) -> Option<CachedClientStatuses> {
        self.status_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(client_name)
            .cloned()
    }

    fn cache_client_statuses(
        &self,
        client_name: &str,
        torrents: &HashMap<String, DownloadStatus>,
        fetched_at: DateTime<Utc>,
    ) {
        self.status_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                client_name.to_owned(),
                CachedClientStatuses {
                    torrents: torrents.clone(),
                    fetched_at,
                },
            );
    }

    fn enrich_orphan(
        row: &downloads::Model,
        metadata: &Value,
        polls: &HashMap<String, ClientPoll>,
        client_types: &HashMap<String, ClientType>,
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

    /// `SeedingGoal.for_download/2` for every row.
    fn enrich_seeding_goals(&self, views: &mut [DownloadView], now: DateTime<Utc>) {
        let target = self.built_in.seeding_target();
        for view in views {
            view.seeding_goal = crate::seeding_goal::for_view(view, target, now);
        }
    }

    /// `DownloadsLive.PathMappingIssues.enrich_counts/1`: how many downloads
    /// a one-click "apply mapping and retry" would re-run, counted once per
    /// distinct suggested remote prefix.
    async fn enrich_mapping_counts(
        &self,
        views: &mut [DownloadView],
    ) -> Result<(), DownloadsError> {
        let mut prefixes: HashSet<String> = views
            .iter()
            .filter_map(|view| {
                view.path_mapping_suggestion
                    .as_ref()
                    .map(|suggestion| suggestion.remote_prefix.clone())
            })
            .collect();
        let mut counts = HashMap::new();
        for prefix in prefixes.drain() {
            let count = self
                .list_path_mapping_mismatches_under_prefix(&prefix)
                .await?
                .len();
            counts.insert(prefix, i64::try_from(count).unwrap_or(i64::MAX));
        }
        for view in views {
            if let Some(suggestion) = &view.path_mapping_suggestion {
                view.path_mapping_affected_count = counts.get(&suggestion.remote_prefix).copied();
            }
        }
        Ok(())
    }

    /// `DownloadsLive.Rows.annotate_rematch_eligibility/1`: stamps
    /// `rematch_eligible` on imported rows, true only when the row resolves
    /// to exactly one non-trashed imported file (`Library::count_imported_files_by_download/1`).
    pub(crate) async fn enrich_rematch_eligibility(&self, views: &mut [DownloadView]) {
        let imported: Vec<Uuid> = views
            .iter()
            .filter(|view| view.imported_at.is_some())
            .map(|view| view.id)
            .collect();
        if imported.is_empty() {
            return;
        }
        let library = Library::new(self.db.clone(), self.clock.clone(), self.events.clone());
        let counts = match library.count_imported_files_by_download(&imported).await {
            Ok(counts) => counts,
            Err(error) => {
                tracing::warn!(%error, "Failed to count imported files for rematch eligibility");
                return;
            }
        };
        for view in views {
            if view.imported_at.is_some() {
                view.rematch_eligible = Some(counts.get(&view.id).copied().unwrap_or(0) == 1);
            }
        }
    }

    /// `History.list_downloads_with_status/1`.
    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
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
        if let Some((item, episodes)) = &options.item {
            rows.retain(|row| {
                row.media_item_id.as_ref().is_some_and(|id| id.0 == *item)
                    || row
                        .episode_id
                        .as_ref()
                        .is_some_and(|id| episodes.contains(&id.0))
            });
            // Most items have no download, and then no client is asked.
            if rows.is_empty() {
                return Ok(Vec::new());
            }
        }
        let configs = self.list_client_configs().await?;
        let enabled: Vec<ClientConfig> = configs.iter().filter(|c| c.enabled).cloned().collect();
        let client_types: HashMap<String, ClientType> = configs
            .iter()
            .map(|config| (config.name.clone(), config.client_type))
            .collect();
        let configured_names: HashSet<String> =
            configs.iter().map(|config| config.name.clone()).collect();
        let now = self.now();
        let current = options.filter.as_deref() == Some(CURRENT);

        if enabled.is_empty() {
            let mut views: Vec<DownloadView> = rows
                .iter()
                .filter_map(|row| {
                    let metadata = parse_metadata(row.metadata.as_deref());
                    let enriched = enrich_empty(row, &metadata, now, None);
                    if current && finished(row, &enriched) {
                        return None;
                    }
                    Some(if row.download_client.is_some() {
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
                    })
                })
                .collect();
            self.enrich_seeding_goals(&mut views, now);
            self.enrich_mapping_counts(&mut views).await?;
            self.enrich_rematch_eligibility(&mut views).await;
            return Ok(filter_download_views(views, options.filter.as_deref()));
        }

        let polls = self.poll_clients(&enabled, &rows, options).await;
        let mut views = Vec::with_capacity(rows.len());
        for row in &rows {
            let metadata = parse_metadata(row.metadata.as_deref());
            let state = match row.download_client.as_deref() {
                None => ClientState::NoClientAssigned,
                Some(client_name) if configured_names.contains(client_name) => {
                    match polls.get(client_name) {
                        Some(ClientPoll::Reachable(torrents)) => ClientState::Reachable(torrents),
                        Some(ClientPoll::Stale {
                            torrents,
                            fetched_at,
                        }) => ClientState::Stale {
                            torrents,
                            fetched_at: *fetched_at,
                        },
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
                ClientState::Stale {
                    torrents,
                    fetched_at,
                } => {
                    if let Some(status) = row
                        .download_client_id
                        .as_deref()
                        .and_then(|id| torrents.get(id))
                    {
                        let mut view = enrich_torrent(row, &metadata, status);
                        view.client_config_state = Some("present".to_owned());
                        view.status_as_of = Some(fetched_at);
                        crate::observed_upload::overlay_view(&mut view);
                        view
                    } else {
                        // Absent from the last answer may simply be newer than
                        // the snapshot: unknown, never "missing".
                        let mut view = enrich_unknown(row, &metadata, None);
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
            if current && finished(row, &view) {
                continue;
            }
            view.imported_seeding = enabled
                .iter()
                .find(|config| row.download_client.as_ref() == Some(&config.name))
                .and_then(|config| imported_seeding(&view, config));
            view.removal_requested_at = row.removal_requested_at.as_ref().map(|v| v.get());
            view.removal_kind = row.removal_kind.clone();
            view.removal_delete_files = row.removal_delete_files;
            view.removal_error = row.removal_error.clone();
            views.push(view);
        }
        self.enrich_seeding_goals(&mut views, now);
        self.enrich_mapping_counts(&mut views).await?;
        self.enrich_rematch_eligibility(&mut views).await;
        Ok(filter_download_views(views, options.filter.as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DownloadState;

    fn reachable_status(id: &str) -> ClientPoll {
        let status = DownloadStatus::new(id, "release", DownloadState::Downloading);
        ClientPoll::Reachable(HashMap::from([(id.to_owned(), status)]))
    }

    #[test]
    fn debrid_client_with_the_same_id_is_not_a_claimant() {
        let id = "12345";
        let statuses = HashMap::from([("debrid".to_owned(), reachable_status(id))]);
        let client_types = HashMap::from([("debrid".to_owned(), ClientType::Debrid)]);

        assert_eq!(find_claimant(id, &statuses, &client_types), None);
    }

    #[test]
    fn a_single_torrent_client_with_the_id_is_the_claimant() {
        let id = "12345";
        let statuses = HashMap::from([
            ("debrid".to_owned(), reachable_status(id)),
            ("qbit".to_owned(), reachable_status(id)),
        ]);
        let client_types = HashMap::from([
            ("debrid".to_owned(), ClientType::Debrid),
            ("qbit".to_owned(), ClientType::Qbittorrent),
        ]);

        assert_eq!(
            find_claimant(id, &statuses, &client_types),
            Some("qbit".to_owned())
        );
    }
}
