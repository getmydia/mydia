//! `Mydia.Jobs.DownloadMonitor`: polls clients, marks completions/failures,
//! flags missing/stuck/stalled downloads, triggers imports and finishes
//! deferred client removal.
//!
//! `SIMPLIFIED(download_monitor)`: the pre-completion content check, rqbit early
//! import, untracked-torrent matching, external-torrent scan, built-in client
//! policies, client adoption writes, stale-grab auto-reject cap and search
//! failure recording are not ported yet. Core completion, failure, missing,
//! stale-grab, stuck, stall and client-removal flows follow Elixir.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use mydia_events::activity::Severity;
use mydia_jobs::{Job, NewJob, Outcome, Unique, UniqueStates, Worker, WorkerDef};
use sea_orm::Set;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::client_removal::RemovalResult;
use crate::clients::helpers;
use crate::entities::downloads;
use crate::history::ListDownloads;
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
}

impl DownloadMonitor {
    pub fn new(downloads: Downloads) -> Self {
        Self { downloads }
    }

    async fn enqueue_media_import(&self, download: &downloads::Model, save_path: Option<&str>) {
        let save_path = save_path.map_or(Value::Null, |path| Value::String(path.to_owned()));
        let job = NewJob::new(
            "Mydia.Jobs.MediaImport",
            json!({
                "download_id": download.id.0,
                "save_path": save_path,
                "cleanup_client": true,
                "use_hardlinks": true,
                "partial": false,
            }),
        )
        .queue("default")
        .max_attempts(1000)
        .unique(
            Unique::new()
                .period(600)
                .keys(&["download_id", "partial"])
                .states(UniqueStates::Incomplete),
        );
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
        self.downloads.emit_download_event(
            "download.completed",
            &updated,
            "system",
            "download_monitor",
            Severity::Info,
            json!({}),
        );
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
        self.downloads.emit_download_event(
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
        );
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
        // Re-derive the client config state against the live configuration.
        let configs = self
            .downloads
            .list_client_configs()
            .await
            .unwrap_or_default();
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
        self.downloads.emit_download_event(
            "download.failed",
            &updated,
            "system",
            "download_monitor",
            Severity::Error,
            json!({}),
        );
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
        let hours_stuck = row
            .completed_at
            .as_ref()
            .map_or(0, |completed| (now - completed.get()).num_hours());
        let message = format!(
            "Import stalled - download completed {hours_stuck} hour(s) ago but import never ran. This may indicate the import job failed silently or was never scheduled. A new import will be attempted automatically."
        );
        let Ok(updated) = self
            .downloads
            .update_download(row.clone(), |active| {
                active.import_failed_at = Set(Some(mydia_db::types::UtcSeconds::new(now)));
                active.import_last_error = Set(Some(message.clone()));
            })
            .await
        else {
            return;
        };
        self.downloads.emit_download_event(
            "download.failed",
            &updated,
            "system",
            "download_monitor",
            Severity::Error,
            json!({ "error_message": message }),
        );
        self.enqueue_media_import(&updated, None).await;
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
                .unwrap_or(60);
            let escalation = grace * 3;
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
                    self.downloads.emit_download_event(
                        "download.unstalled",
                        &row,
                        "system",
                        "download_monitor",
                        Severity::Info,
                        json!({}),
                    );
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
                    self.downloads.emit_download_event(
                        "download.unstalled",
                        &row,
                        "system",
                        "download_monitor",
                        Severity::Info,
                        json!({}),
                    );
                }
                continue;
            }
            if let Some(since) = stalled_since {
                if (now - since).num_seconds() > escalation * 60 {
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
                            self.downloads.emit_download_event(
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
                            );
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
                self.downloads.emit_download_event(
                    "download.stalled",
                    &updated,
                    "system",
                    "download_monitor",
                    Severity::Warning,
                    json!({ "message": message }),
                );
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

#[mydia_jobs::async_trait]
impl Worker for DownloadMonitor {
    fn def(&self) -> &WorkerDef {
        &DOWNLOAD_MONITOR
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let now = resolve_now(job, self.downloads.now());
        let views = match self
            .downloads
            .list_downloads_with_status(&ListDownloads {
                filter: Some("all".to_owned()),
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
        let completed: Vec<(Uuid, Option<String>)> = views
            .iter()
            .filter(|view| collect_completed(view))
            .map(|view| (view.id, view.save_path.clone()))
            .collect();
        let failed: Vec<(Uuid, Option<String>, Option<String>)> = views
            .iter()
            .filter(|view| view.status == "failed" && view.error_message.is_none())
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

        for (id, save_path) in completed {
            self.handle_completion(id, save_path, now).await;
        }
        for (id, category, detail) in failed {
            self.handle_failure(id, category, detail).await;
        }
        for id in missing {
            self.handle_missing(id).await;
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
        self.finish_pending_removals().await;

        tracing::info!(
            completed_count = completed_len(&views),
            stalled_count = stalled,
            stall_update_failures = failures,
            "Download monitoring completed"
        );
        self.maybe_schedule_fast_followup(has_active, job).await;
        Outcome::Ok
    }
}

fn completed_len(views: &[DownloadView]) -> usize {
    views.iter().filter(|view| collect_completed(view)).count()
}
