//! `Mydia.Jobs.DownloadMonitor`: polls clients, marks completions/failures,
//! flags missing/stuck/stalled downloads, triggers imports, adopts orphaned
//! and untracked downloads, refreshes the external-torrent scan and finishes
//! deferred client removal.
//!
//! Each poll also runs the built-in client's file selection and seeding
//! policies ([`crate::built_in::policies`]) and enqueues early imports of
//! finished files ([`crate::early_import`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_core::error_report::ErrorReporter;
use mydia_events::activity::Severity;
use mydia_indexers::backoff::SearchBackoffs;
use mydia_jobs::{Job, Outcome, Worker, WorkerDef};
use mydia_library::imports::MEDIA_IMPORT;
use sea_orm::Set;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::client_removal::RemovalResult;
use crate::clients::{adapter_for, helpers};
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::history::ListDownloads;
use crate::import_jobs::{is_for_download, whole_import_args};
use crate::jobs::DOWNLOAD_MONITOR;
use crate::model::DownloadView;
use crate::queue::RejectEvent;
use crate::service::Downloads;

const OBSERVATION_GAP_SECONDS: i64 = 360;
const FAST_FOLLOWUP_INTERVAL_SECONDS: i64 = 15;
const FAST_FOLLOWUP_STEPS: i64 = 7;
const STALL_BLACKLIST_TTL_DAYS: i64 = 1;
const STUCK_THRESHOLD_MINUTES: i64 = 60;

pub struct DownloadMonitor {
    downloads: Downloads,
    error_reporter: Option<Arc<dyn ErrorReporter>>,
}

impl DownloadMonitor {
    pub fn new(downloads: Downloads) -> Self {
        Self {
            downloads,
            error_reporter: None,
        }
    }

    /// The error tracker hook (`ErrorTracker.report/3`): a panic while matching
    /// an untracked torrent is reported through it.
    #[must_use]
    pub fn with_error_reporter(mut self, reporter: Option<Arc<dyn ErrorReporter>>) -> Self {
        self.error_reporter = reporter;
        self
    }

    async fn enqueue_media_import(&self, download: &downloads::Model, save_path: Option<&str>) {
        let job = MEDIA_IMPORT.new_job(whole_import_args(download.id.0, save_path));
        if let Err(error) = self.downloads.jobs.insert(job).await {
            tracing::error!(
                download_id = %download.id.0,
                %error,
                "Failed to enqueue import job"
            );
        }
    }

    async fn handle_completion(&self, id: Uuid, save_path: Option<String>, now: DateTime<Utc>) {
        let Ok(Some(row)) = self.downloads.get_download(id).await else {
            return;
        };
        if row.removal_requested_at.is_some() {
            return;
        }
        let now_seconds = mydia_db::types::UtcSeconds::new(now);
        let updated = if row.completed_at.is_none() {
            match self
                .downloads
                .update_download(row.clone(), |active| {
                    active.completed_at = Set(Some(now_seconds));
                })
                .await
            {
                Ok(updated) => updated,
                Err(error) => {
                    tracing::warn!(
                        download_id = %row.id.0,
                        %error,
                        "Could not mark download completed; skipping import"
                    );
                    return;
                }
            }
        } else {
            row
        };
        self.downloads
            .emit_download_event(
                "download.completed",
                &updated,
                "system",
                "download_monitor",
                Severity::Info,
                json!({}),
            )
            .await;
        self.enqueue_media_import(&updated, save_path.as_deref())
            .await;
    }

    async fn handle_failure(
        &self,
        id: Uuid,
        failure_category: Option<String>,
        failure_detail: Option<String>,
    ) {
        let Ok(Some(row)) = self.downloads.get_download(id).await else {
            return;
        };
        if row.removal_requested_at.is_some() {
            return;
        }
        let failure_slug = helpers::failure_category_slug(failure_category.as_deref());
        let message = row.error_message.clone().unwrap_or_else(|| {
            helpers::failure_message(
                row.download_client.as_deref(),
                failure_category.as_deref(),
                failure_detail.as_deref(),
            )
        });
        self.downloads
            .emit_download_event(
                "download.failed",
                &row,
                "system",
                "download_monitor",
                Severity::Error,
                json!({
                    "error_message": message,
                    "failure_category": failure_slug,
                    "failure_detail": failure_detail,
                }),
            )
            .await;
        self.record_blacklist_entry(&row, failure_slug).await;
        if let Err(error) = self.downloads.delete_download(row.id.0).await {
            tracing::error!(
                download_id = %row.id.0,
                %error,
                "Failed to delete failed download"
            );
        }
    }

    async fn record_blacklist_entry(&self, row: &downloads::Model, failure_reason: &str) {
        let Ok((indexer, guid)) = crate::blacklist::extract_download_key(row) else {
            return;
        };
        let opts = crate::blacklist::download_ban_opts(row);
        if let Err(error) = self
            .downloads
            .add_blacklist(&indexer, &guid, &row.title, failure_reason, &opts)
            .await
        {
            tracing::warn!(
                download_id = %row.id.0,
                %error,
                "Failed to blacklist release"
            );
        }
    }

    fn missing_error_message(client_name: Option<&str>, state: Option<&str>) -> String {
        let client = client_name.unwrap_or("");
        match state {
            Some("removed") => format!(
                "Download client '{client}' is no longer configured in Mydia. The download may still be running in the client itself. Re-add the client to resume tracking, or clear this download."
            ),
            Some("disabled") => format!(
                "Download client '{client}' is disabled in Mydia, so its downloads are no longer tracked. Re-enable the client to resume tracking, or clear this download."
            ),
            _ => format!(
                "Removed from download client '{client}' before import completed. The download may have been manually deleted, or the client may have encountered an error."
            ),
        }
    }

    async fn handle_missing(&self, id: Uuid) {
        let Ok(Some(row)) = self.downloads.get_download(id).await else {
            return;
        };
        if row.removal_requested_at.is_some() || row.error_message.is_some() {
            return;
        }
        // Re-derive the client config state against the live configuration. When
        // it cannot be read, nothing says the client is gone: the next poll
        // asks again.
        let configs = match self.downloads.list_client_configs().await {
            Ok(configs) => configs,
            Err(error) => {
                tracing::warn!(download_id = %id, %error, "Could not read the download clients");
                return;
            }
        };
        let client_name = row.download_client.clone();
        let config_state = client_name.as_deref().and_then(|name| {
            configs
                .iter()
                .find(|config| config.name == name)
                .map(|config| {
                    if config.enabled {
                        "present"
                    } else {
                        "disabled"
                    }
                })
        });
        let state = if configs.is_empty() {
            "removed"
        } else {
            match config_state {
                Some("disabled") => "disabled",
                Some(_) => "present",
                None if client_name.is_some() => "removed",
                None => "present",
            }
        };
        let message = Self::missing_error_message(client_name.as_deref(), Some(state));
        let orphan = matches!(state, "removed" | "disabled");
        let Ok(updated) = self
            .downloads
            .update_download(row.clone(), |active| {
                active.error_message = Set(Some(message.clone()));
                if orphan {
                    active.import_failure_reason = Set(Some("no_client".to_owned()));
                }
            })
            .await
        else {
            return;
        };
        self.downloads
            .emit_download_event(
                "download.failed",
                &updated,
                "system",
                "download_monitor",
                Severity::Error,
                json!({ "error_message": message }),
            )
            .await;
    }

    /// `DownloadMonitor.adopt_download/1`: persist an adoption proposed by the
    /// read path, clearing orphan state when the row carries it.
    async fn adopt_download(&self, view: &DownloadView) {
        let Some(adopted_client) = view.adoptable_client.clone() else {
            return;
        };
        let Ok(Some(row)) = self.downloads.get_download(view.id).await else {
            return;
        };
        if row.removal_requested_at.is_some() {
            return;
        }
        let clear_orphan = crate::client_adoption::orphan_state(
            row.import_failure_reason.as_deref(),
            row.error_message.as_deref(),
        );
        if !clear_orphan && row.download_client.as_deref() == Some(adopted_client.as_str()) {
            return;
        }
        tracing::info!(
            download_id = %view.id,
            previous_client = ?row.download_client,
            adopted_client = %adopted_client,
            "Adopting download onto reconfigured client"
        );
        if let Err(error) = self
            .downloads
            .update_download(row, |active| {
                active.download_client = Set(Some(adopted_client));
                if clear_orphan {
                    active.error_message = Set(None);
                    active.import_failure_reason = Set(None);
                    active.import_last_error = Set(None);
                    active.import_failed_at = Set(None);
                    active.import_next_retry_at = Set(None);
                }
            })
            .await
        {
            tracing::warn!(
                download_id = %view.id,
                %error,
                "Failed to adopt download onto new client"
            );
        }
    }

    /// `DownloadMonitor.tag_legacy_orphan/1`: backfill the grouping tag onto
    /// orphans the previously released code marked, without replaying events.
    async fn tag_legacy_orphan(&self, view: &DownloadView) {
        tracing::info!(
            download_id = %view.id,
            client = ?view.download_client,
            client_config_state = ?view.client_config_state,
            "Tagging pre-existing orphaned download for grouping"
        );
        let Ok(Some(row)) = self.downloads.get_download(view.id).await else {
            return;
        };
        if row.removal_requested_at.is_some() {
            return;
        }
        if let Err(error) = self
            .downloads
            .update_download(row, |active| {
                active.import_failure_reason = Set(Some("no_client".to_owned()));
            })
            .await
        {
            tracing::warn!(
                download_id = %view.id,
                %error,
                "Failed to tag pre-existing orphaned download"
            );
        }
    }

    /// `DownloadMonitor.evaluate_content/1`: active downloads whose file list
    /// is already known to contain no importable video file. Returns
    /// `(bad_ids, checked_ids)`; an empty or unreadable listing means "we do
    /// not know" and is retried next poll.
    async fn evaluate_content(&self, active_ids: &[Uuid]) -> (Vec<Uuid>, Vec<Uuid>) {
        let configs = self
            .downloads
            .list_client_configs()
            .await
            .unwrap_or_default();
        let mut bad = Vec::new();
        let mut checked = Vec::new();
        for id in active_ids {
            let Ok(Some(row)) = self.downloads.get_download(*id).await else {
                continue;
            };
            if row.content_checked_at.is_some() {
                continue;
            }
            let (Some(client_name), Some(client_id)) = (
                row.download_client.as_deref(),
                row.download_client_id.as_deref(),
            ) else {
                continue;
            };
            let Some(config) = configs.iter().find(|config| config.name == client_name) else {
                continue;
            };
            let adapter = adapter_for(config.client_type);
            match adapter
                .list_files(&self.downloads.adapter_config(config), client_id)
                .await
            {
                Ok(files) if !files.is_empty() => {
                    if files.iter().any(|path| importable_path(path)) {
                        checked.push(*id);
                    } else {
                        bad.push(*id);
                        checked.push(*id);
                    }
                }
                _ => {}
            }
        }
        (bad, checked)
    }

    async fn reject_bad_content(&self, id: Uuid) {
        let Ok(Some(row)) = self.downloads.get_download(id).await else {
            return;
        };
        if row.removal_requested_at.is_some() {
            return;
        }
        if self.auto_reject_exhausted(row.media_item_id).await {
            self.suppress_auto_reject(&row).await;
            return;
        }
        tracing::warn!(
            download_id = %row.id.0,
            title = %row.title,
            "Rejecting download before completion — no importable files in torrent"
        );
        match self
            .downloads
            .reject_release(
                row.clone(),
                "no_importable_files",
                None,
                "system",
                "download_monitor",
            )
            .await
        {
            Ok(()) => {
                self.record_auto_reject(row.media_item_id, "no_importable_files")
                    .await;
            }
            Err(error) => {
                tracing::warn!(
                    download_id = %row.id.0,
                    %error,
                    "Could not auto-reject bad-content download"
                );
            }
        }
    }

    async fn suppress_auto_reject(&self, row: &downloads::Model) {
        tracing::warn!(
            download_id = %row.id.0,
            title = %row.title,
            media_item_id = ?row.media_item_id,
            "Auto-reject limit reached, leaving download alone"
        );
        self.downloads
            .emit_download_event(
                "download.auto_reject_suppressed",
                row,
                "system",
                "download_monitor",
                Severity::Info,
                json!({}),
            )
            .await;
    }

    async fn suppress_stall_reject(&self, row: &downloads::Model, now: DateTime<Utc>) {
        tracing::warn!(
            download_id = %row.id.0,
            title = %row.title,
            media_item_id = ?row.media_item_id,
            "Auto-reject limit reached, leaving stalled download alone"
        );
        self.downloads
            .emit_download_event(
                "download.auto_reject_suppressed",
                row,
                "system",
                "download_monitor",
                Severity::Info,
                json!({}),
            )
            .await;
        let now_micros = mydia_db::types::UtcMicros::new(now);
        let _ = self
            .downloads
            .update_download(row.clone(), |active| {
                active.stalled_since = Set(Some(now_micros));
                active.last_observed_at = Set(Some(now_micros));
            })
            .await;
    }

    async fn auto_reject_exhausted(&self, media_item_id: Option<mydia_db::types::DbUuid>) -> bool {
        let Some(media_item_id) = media_item_id else {
            return false;
        };
        let limit = crate::settings::auto_reject_limit(&self.downloads.config.current());
        let backoffs = SearchBackoffs::new(self.downloads.db.clone());
        match backoffs.info("auto_reject", media_item_id.0, None).await {
            Ok(Some(info)) => i64::from(info.failure_count) >= limit,
            _ => false,
        }
    }

    async fn record_auto_reject(
        &self,
        media_item_id: Option<mydia_db::types::DbUuid>,
        reason: &str,
    ) {
        let Some(media_item_id) = media_item_id else {
            return;
        };
        let backoffs = SearchBackoffs::new(self.downloads.db.clone());
        if let Err(error) = backoffs
            .record_failure(
                "auto_reject",
                media_item_id.0,
                reason,
                None,
                self.downloads.now(),
            )
            .await
        {
            tracing::error!(%error, "Failed to record auto-reject failure");
        }
    }

    async fn reject_junk(&self, id: Uuid) {
        let Ok(Some(row)) = self.downloads.get_download(id).await else {
            return;
        };
        if row.removal_requested_at.is_some() || !junk_failure_row(&row) {
            return;
        }
        tracing::warn!(
            download_id = %row.id.0,
            title = %row.title,
            "Rejecting completed download: its import found nothing importable or salvageable"
        );
        if let Err(error) = self
            .downloads
            .reject_release(
                row.clone(),
                "no_importable_files",
                None,
                "system",
                "download_monitor",
            )
            .await
        {
            tracing::warn!(
                download_id = %row.id.0,
                %error,
                "Could not reject junk download"
            );
        }
    }

    async fn handle_stale_grab(&self, id: Uuid) {
        let Ok(Some(row)) = self.downloads.get_download(id).await else {
            return;
        };
        if row.removal_requested_at.is_some() || row.error_message.is_some() {
            return;
        }
        tracing::warn!(download_id = %row.id.0, "Grab timed out — persisting failure to release occupancy");
        let _ = self
            .downloads
            .update_download(row, |active| {
                active.error_message = Set(Some("Grab timed out".to_owned()));
            })
            .await;
    }

    async fn handle_stuck(&self, id: Uuid, now: DateTime<Utc>) {
        let Ok(Some(row)) = self.downloads.get_download(id).await else {
            return;
        };
        if row.removal_requested_at.is_some() {
            return;
        }
        // An import a stopped server left behind may carry the files the
        // operator matched by hand.
        let args = match self.downloads.jobs.stranded_jobs(MEDIA_IMPORT.name).await {
            Ok(jobs) => jobs
                .into_iter()
                .rfind(|job| is_for_download(job, id))
                .map_or_else(|| whole_import_args(id, None), |job| job.args),
            Err(error) => {
                tracing::warn!(download_id = %id, %error, "Could not look for a lost import");
                return;
            }
        };
        let retry_at = mydia_db::types::UtcSeconds::new(now);
        let failed_before = row.import_failed_at.is_some();
        let hours_stuck = row
            .completed_at
            .as_ref()
            .map_or(0, |completed| (now - completed.get()).num_hours());
        let message = format!(
            "Import stalled - download completed {hours_stuck} hour(s) ago but import never ran. This may indicate the import job failed silently or was never scheduled. A new import will be attempted automatically."
        );
        let queued = self
            .downloads
            .replace_download_job(row, &MEDIA_IMPORT, args, |active| {
                active.import_next_retry_at = Set(Some(retry_at));
                if !failed_before {
                    active.import_failed_at = Set(Some(retry_at));
                    active.import_last_error = Set(Some(message.clone()));
                }
            })
            .await;
        let updated = match queued {
            Ok(updated) => updated,
            Err(DownloadsError::Conflict(_)) => return,
            Err(error) => {
                tracing::error!(download_id = %id, %error, "Failed to restart a stuck import");
                return;
            }
        };
        if failed_before {
            tracing::warn!(download_id = %id, "Restarted an import whose retry was overdue");
            return;
        }
        self.downloads
            .emit_download_event(
                "download.failed",
                &updated,
                "system",
                "download_monitor",
                Severity::Error,
                json!({ "error_message": message }),
            )
            .await;
    }

    async fn update_progress(
        &self,
        row: &downloads::Model,
        apply: impl FnOnce(&mut downloads::ActiveModel),
    ) {
        let Ok(Some(fresh)) = self.downloads.get_download(row.id.0).await else {
            return;
        };
        let _ = self.downloads.update_download(fresh, apply).await;
    }

    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    async fn check_progress(
        &self,
        active: Vec<(Uuid, i64)>,
        grace_map: &HashMap<String, i64>,
        now: DateTime<Utc>,
    ) -> (usize, usize) {
        let mut stalled_count = 0usize;
        let mut failures = 0usize;
        for (id, downloaded) in active {
            let Ok(Some(row)) = self.downloads.get_download(id).await else {
                continue;
            };
            if row.removal_requested_at.is_some() {
                continue;
            }
            let grace = row
                .download_client
                .as_deref()
                .and_then(|name| grace_map.get(name).copied())
                .unwrap_or(crate::stalls::DEFAULT_GRACE_MINUTES);
            let escalation = crate::stalls::escalation_minutes(grace);
            let observed = downloaded.max(0);
            let last_progress_at = row.last_progress_at.as_ref().map(|v| v.get());
            let last_observed_at = row.last_observed_at.as_ref().map(|v| v.get());
            let stalled_since = row.stalled_since.as_ref().map(|v| v.get());
            let known = row.last_known_bytes.unwrap_or(0);
            let now_micros = mydia_db::types::UtcMicros::new(now);
            let observation_stale = last_observed_at.is_none_or(|observed_at| {
                (now - observed_at).num_seconds() > OBSERVATION_GAP_SECONDS / 2
            });

            if last_progress_at.is_none() {
                self.update_progress(&row, |active| {
                    active.last_progress_at = Set(Some(now_micros));
                    active.last_known_bytes = Set(Some(observed));
                    active.last_observed_at = Set(Some(now_micros));
                    active.stalled_since = Set(None);
                })
                .await;
                continue;
            }
            let last_progress_at = last_progress_at.unwrap_or(now);
            let gap = last_observed_at.is_none_or(|observed_at| {
                (now - observed_at).num_seconds() > OBSERVATION_GAP_SECONDS
            });
            if gap {
                let was_stalled = stalled_since.is_some();
                self.update_progress(&row, |active| {
                    active.last_progress_at = Set(Some(now_micros));
                    active.last_observed_at = Set(Some(now_micros));
                    active.stalled_since = Set(None);
                })
                .await;
                if was_stalled {
                    self.downloads
                        .emit_download_event(
                            "download.unstalled",
                            &row,
                            "system",
                            "download_monitor",
                            Severity::Info,
                            json!({}),
                        )
                        .await;
                }
                continue;
            }
            if observed != known {
                let was_stalled = stalled_since.is_some();
                self.update_progress(&row, |active| {
                    active.last_progress_at = Set(Some(now_micros));
                    active.last_known_bytes = Set(Some(observed));
                    active.last_observed_at = Set(Some(now_micros));
                    active.stalled_since = Set(None);
                })
                .await;
                if was_stalled {
                    self.downloads
                        .emit_download_event(
                            "download.unstalled",
                            &row,
                            "system",
                            "download_monitor",
                            Severity::Info,
                            json!({}),
                        )
                        .await;
                }
                continue;
            }
            if let Some(since) = stalled_since {
                if (now - since).num_seconds() > escalation * 60 {
                    if self.auto_reject_exhausted(row.media_item_id).await {
                        self.suppress_stall_reject(&row, now).await;
                        continue;
                    }
                    let message = format!("no progress for {}", format_window(grace + escalation));
                    match self
                        .downloads
                        .reject_release_with_event(
                            row.clone(),
                            "stalled",
                            Some(STALL_BLACKLIST_TTL_DAYS),
                            "system",
                            "download_monitor",
                            RejectEvent::None,
                        )
                        .await
                    {
                        Ok(()) => {
                            stalled_count += 1;
                            self.record_auto_reject(row.media_item_id, "stalled").await;
                            self.downloads
                                .emit_download_event(
                                    "download.failed",
                                    &row,
                                    "system",
                                    "download_monitor",
                                    Severity::Error,
                                    json!({
                                        "error_message": message,
                                        "failure_category": "stalled",
                                        "failure_detail": row.download_client,
                                    }),
                                )
                                .await;
                        }
                        Err(error) => {
                            failures += 1;
                            tracing::warn!(
                                download_id = %row.id.0,
                                %error,
                                "Could not clear stalled download"
                            );
                        }
                    }
                } else if observation_stale {
                    self.update_progress(&row, |active| {
                        active.last_observed_at = Set(Some(now_micros));
                    })
                    .await;
                }
                continue;
            }
            if (now - last_progress_at).num_seconds() > grace * 60 {
                let message = format!("stalled after {grace}m without progress");
                let Ok(Some(fresh)) = self.downloads.get_download(row.id.0).await else {
                    continue;
                };
                let Ok(updated) = self
                    .downloads
                    .update_download(fresh, |active| {
                        active.stalled_since = Set(Some(now_micros));
                        active.last_observed_at = Set(Some(now_micros));
                    })
                    .await
                else {
                    continue;
                };
                stalled_count += 1;
                tracing::warn!(
                    download_id = %row.id.0,
                    %message,
                    "Download soft-stalled — no progress within grace window"
                );
                self.downloads
                    .emit_download_event(
                        "download.stalled",
                        &updated,
                        "system",
                        "download_monitor",
                        Severity::Warning,
                        json!({ "message": message }),
                    )
                    .await;
            } else if observation_stale {
                self.update_progress(&row, |active| {
                    active.last_observed_at = Set(Some(now_micros));
                })
                .await;
            }
        }
        (stalled_count, failures)
    }

    async fn finish_pending_removals(&self) {
        let Ok((configs, pending)) = self.downloads.pending_client_removals().await else {
            return;
        };
        for row in pending {
            let Ok(Some(fresh)) = self.downloads.get_download(row.id.0).await else {
                continue;
            };
            if fresh.removal_requested_at.is_some() {
                continue;
            }
            match self
                .downloads
                .finish_pending_client_removal(&fresh, &configs)
                .await
            {
                Ok(RemovalResult::Removed) => {
                    tracing::info!(download_id = %fresh.id.0, "Finished deferred client removal");
                }
                Ok(
                    RemovalResult::StillSeeding | RemovalResult::Deferred | RemovalResult::Skipped,
                ) => {}
                Err(error) => {
                    tracing::warn!(
                        download_id = %fresh.id.0,
                        %error,
                        "Deferred client removal failed"
                    );
                }
            }
        }
    }

    async fn maybe_schedule_fast_followup(&self, has_active: bool, job: &Job) {
        if !has_active {
            return;
        }
        let position = job
            .arg("fast_chain_position")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if position >= FAST_FOLLOWUP_STEPS {
            return;
        }
        let next = DOWNLOAD_MONITOR
            .new_job(json!({ "fast_chain_position": position + 1 }))
            .schedule_in(FAST_FOLLOWUP_INTERVAL_SECONDS);
        if let Err(error) = self.downloads.jobs.insert(next).await {
            tracing::debug!(%error, "Could not schedule download monitor fast followup");
        }
    }
}

fn format_window(minutes: i64) -> String {
    if minutes < 60 {
        format!("{minutes}m")
    } else {
        let hours = minutes / 60;
        let rest = minutes % 60;
        if rest == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {rest}m")
        }
    }
}

fn resolve_now(job: &Job, fallback: DateTime<Utc>) -> DateTime<Utc> {
    job.arg("now")
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map_or(fallback, |parsed| parsed.with_timezone(&Utc))
}

fn collect_completed(view: &DownloadView) -> bool {
    view.db_completed_at.is_none()
        && (matches!(view.status.as_str(), "completed" | "seeding")
            || (view.status == "paused" && view.progress >= 100.0))
}

/// A failure the client reports that nothing has recorded yet. Once the
/// download completed, its import owns the row: the torrent may well be in
/// error because its files were moved into the library.
fn client_failed(view: &DownloadView) -> bool {
    view.status == "failed"
        && view.error_message.is_none()
        && view.db_completed_at.is_none()
        && view.imported_at.is_none()
}

#[mydia_jobs::async_trait]
impl Worker for DownloadMonitor {
    fn def(&self) -> &WorkerDef {
        &DOWNLOAD_MONITOR
    }

    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    async fn perform(&self, job: &Job) -> Outcome {
        let now = resolve_now(job, self.downloads.now());
        let views = match self
            .downloads
            .list_downloads_with_status(&ListDownloads {
                filter: Some("all".to_owned()),
                background: true,
                ..ListDownloads::default()
            })
            .await
        {
            Ok(views) => views,
            Err(error) => return Outcome::Error(error.to_string()),
        };
        let views: Vec<DownloadView> = views
            .into_iter()
            .filter(|view| view.removal_requested_at.is_none())
            .collect();
        let views = self.downloads.record_observed_seed_time(views, now).await;
        let views = self.downloads.record_observed_upload(views, now).await;
        self.downloads.run_built_in_policies(&views, now).await;
        for view in views.iter().filter(|view| view.adoptable_client.is_some()) {
            self.adopt_download(view).await;
        }
        for view in views.iter().filter(|view| legacy_orphan(view)) {
            self.tag_legacy_orphan(view).await;
        }
        let completed: Vec<(Uuid, Option<String>)> = views
            .iter()
            .filter(|view| collect_completed(view))
            .map(|view| (view.id, view.save_path.clone()))
            .collect();
        let failed: Vec<(Uuid, Option<String>, Option<String>)> = views
            .iter()
            .filter(|view| client_failed(view))
            .map(|view| {
                (
                    view.id,
                    view.client_failure_category.clone(),
                    view.client_error_detail.clone(),
                )
            })
            .collect();
        let missing: Vec<Uuid> = views
            .iter()
            .filter(|view| {
                view.status == "missing"
                    && view.db_completed_at.is_none()
                    && view.error_message.is_none()
            })
            .map(|view| view.id)
            .collect();
        let active: Vec<(Uuid, i64)> = views
            .iter()
            .filter(|view| {
                view.status == "downloading"
                    && view.import_failed_at.is_none()
                    && view.imported_at.is_none()
            })
            .map(|view| (view.id, view.downloaded))
            .collect();
        let active_ids: Vec<Uuid> = active.iter().map(|(id, _)| *id).collect();
        let (bad_content, content_checked) = self.evaluate_content(&active_ids).await;
        if !content_checked.is_empty() {
            let _ = self.downloads.mark_content_checked(&content_checked).await;
        }
        let bad_set: HashSet<Uuid> = bad_content.iter().copied().collect();
        let active: Vec<(Uuid, i64)> = active
            .into_iter()
            .filter(|(id, _)| !bad_set.contains(id))
            .collect();
        let junk: Vec<Uuid> = views
            .iter()
            .filter(|view| sweepable_junk(view))
            .map(|view| view.id)
            .collect();

        for (id, save_path) in completed {
            self.handle_completion(id, save_path, now).await;
        }
        for (id, category, detail) in failed {
            self.handle_failure(id, category, detail).await;
        }
        for id in missing {
            self.handle_missing(id).await;
        }
        for id in bad_content {
            self.reject_bad_content(id).await;
        }
        for id in junk {
            self.reject_junk(id).await;
        }
        let stale_grabs = self
            .downloads
            .list_stale_grabs(now)
            .await
            .unwrap_or_default();
        for grab in stale_grabs {
            self.handle_stale_grab(grab.id.0).await;
        }
        let stuck = self
            .downloads
            .list_stuck_downloads(STUCK_THRESHOLD_MINUTES)
            .await
            .unwrap_or_default();
        for download in stuck {
            self.handle_stuck(download.id.0, now).await;
        }
        let configs = self
            .downloads
            .list_client_configs()
            .await
            .unwrap_or_default();
        let grace_map: HashMap<String, i64> = configs
            .into_iter()
            .map(|config| {
                (
                    config.name,
                    i64::from(config.incomplete_grace_minutes.max(1)),
                )
            })
            .collect();
        let has_active = !active.is_empty();
        let (stalled, failures) = self.check_progress(active, &grace_map, now).await;
        let importing_early: Vec<&DownloadView> = views
            .iter()
            .filter(|view| active_ids.contains(&view.id) && !bad_set.contains(&view.id))
            .collect();
        self.downloads.run_early_imports(&importing_early).await;
        let untracked_matched = crate::untracked::find_and_match_untracked(
            &self.downloads,
            self.error_reporter.as_ref(),
        )
        .await;
        tracing::info!(
            count = untracked_matched.len(),
            "Matched untracked torrent(s) to library items"
        );
        // Refresh the derived view of torrents Mydia does not manage. Runs
        // after adoption so anything just adopted is already tracked and drops
        // out of the scan on this pass rather than the next one.
        let external_scan = self
            .downloads
            .refresh_external_torrents(self.error_reporter.as_ref())
            .await;
        self.finish_pending_removals().await;

        tracing::info!(
            completed_count = completed_len(&views),
            stalled_count = stalled,
            stall_update_failures = failures,
            untracked_matched = untracked_matched.len(),
            external_needs_matching = external_scan.needs_matching.len(),
            external_other = external_scan.external.len(),
            "Download monitoring completed"
        );
        self.maybe_schedule_fast_followup(has_active, job).await;
        Outcome::Ok
    }
}

fn legacy_orphan(view: &DownloadView) -> bool {
    view.import_failure_reason.is_none()
        && matches!(
            view.client_config_state.as_deref(),
            Some("removed" | "disabled")
        )
        && view.adoptable_client.is_none()
        && crate::client_adoption::orphan_state(None, view.error_message.as_deref())
}

fn importable_path(path: &str) -> bool {
    const VIDEO_EXTENSIONS: &[&str] = &[
        ".mkv", ".mp4", ".avi", ".mov", ".wmv", ".flv", ".webm", ".m4v", ".mpg", ".mpeg", ".m2ts",
    ];
    std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| format!(".{}", ext.to_ascii_lowercase()))
        .is_some_and(|ext| VIDEO_EXTENSIONS.contains(&ext.as_str()))
}

fn sweepable_junk(view: &DownloadView) -> bool {
    view.client_config_state.as_deref() == Some("present")
        && view.in_client.is_some()
        && view.imported_at.is_none()
        && view.import_failed_at.is_some()
        && view.import_next_retry_at.is_none()
        && view.import_failure_reason.as_deref() == Some("no_importable_files")
        && provably_junk(view.metadata.get("import_candidates"))
}

fn junk_failure_row(row: &downloads::Model) -> bool {
    let metadata = crate::blacklist::download_metadata(row);
    row.imported_at.is_none()
        && row.import_failed_at.is_some()
        && row.import_next_retry_at.is_none()
        && row.import_failure_reason.as_deref() == Some("no_importable_files")
        && provably_junk(metadata.get("import_candidates"))
}

/// `ImportCandidates.provably_junk?/1`: every candidate was dropped on its
/// extension and ruled out as media (ffprobe `not_media`, or under 10 MiB so
/// never probed).
fn provably_junk(candidates: Option<&Value>) -> bool {
    const PROBE_SIZE_FLOOR: i64 = 10_485_760;
    let Some(Value::Array(items)) = candidates else {
        return false;
    };
    if items.is_empty() {
        return false;
    }
    items.iter().all(|item| {
        let Some(candidate) = item.as_object() else {
            return false;
        };
        if candidate.get("skip_reason").and_then(Value::as_str) != Some("not_video_extension") {
            return false;
        }
        match candidate.get("probe") {
            Some(Value::Object(probe)) => {
                probe.get("status").and_then(Value::as_str) == Some("not_media")
            }
            Some(_) => false,
            None => candidate
                .get("size")
                .and_then(Value::as_i64)
                .is_some_and(|size| size < PROBE_SIZE_FLOOR),
        }
    })
}

fn completed_len(views: &[DownloadView]) -> usize {
    views.iter().filter(|view| collect_completed(view)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(skip_reason: &str, size: i64, probe: Option<Value>) -> Value {
        let mut value = json!({
            "path": "/downloads/X/file.bin",
            "name": "file.bin",
            "size": size,
            "skip_reason": skip_reason,
        });
        if let Some(probe) = probe {
            value["probe"] = probe;
        }
        value
    }

    #[test]
    fn importable_path_uses_video_extensions() {
        for path in ["/a/Movie.mkv", "/a/movie.MP4", "/a/ep.avi", "/a/x.m2ts"] {
            assert!(importable_path(path), "{path}");
        }
        for path in ["/a/Movie.exe", "/a/Release", "/a/sample.txt", "/a/sub.srt"] {
            assert!(!importable_path(path), "{path}");
        }
    }

    #[test]
    fn provably_junk_requires_every_candidate_ruled_out_as_media() {
        // Non-empty list, all extension-dropped and small (never probed).
        assert!(provably_junk(Some(&json!([candidate(
            "not_video_extension",
            100,
            None
        )]))));
        // ffprobe said not_media.
        assert!(provably_junk(Some(&json!([candidate(
            "not_video_extension",
            20_000_000,
            Some(json!({"status": "not_media"}))
        )]))));
        // A probed file with a media or unknown verdict is salvageable.
        assert!(!provably_junk(Some(&json!([candidate(
            "not_video_extension",
            20_000_000,
            Some(json!({"status": "media"}))
        )]))));
        assert!(!provably_junk(Some(&json!([candidate(
            "not_video_extension",
            20_000_000,
            Some(json!({"status": "unknown"}))
        )]))));
        // A large unprobed file (past probe_cap or old snapshot) is salvageable.
        assert!(!provably_junk(Some(&json!([candidate(
            "not_video_extension",
            20_000_000,
            None
        )]))));
        // A sample drop or video extension is not junk by this rule.
        assert!(!provably_junk(Some(&json!([candidate(
            "sample", 100, None
        )]))));
        assert!(!provably_junk(Some(&json!([
            candidate("not_video_extension", 100, None),
            candidate("sample", 100, None)
        ]))));
        // Empty/missing/non-list snapshots are not proven junk.
        assert!(!provably_junk(Some(&json!([]))));
        assert!(!provably_junk(None));
        assert!(!provably_junk(Some(&json!({"not": "a list"}))));
    }
}
