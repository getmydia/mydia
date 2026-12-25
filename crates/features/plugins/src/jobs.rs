//! Plugin workers and cron entries: `PluginScheduler`, `PluginUpdateCheck`,
//! `PluginLogCleanup`, `ShelfFill`, `Mydia.Plugins.Notifier.Delivery`.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_http::AppState;
use mydia_jobs::{CronEntry, Job, Jobs, Outcome, Unique, Worker, WorkerDef};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::account_links;
use crate::configs;
use crate::error::PluginError;
use crate::instances::{self, InstanceChanges};
use crate::runtime::GuestCallResult;
use crate::service::PluginsService;
use crate::{logs, shelves};

pub const PLUGIN_SCHEDULER: WorkerDef = WorkerDef::new("Mydia.Jobs.PluginScheduler")
    .queue("plugins")
    .max_attempts(1)
    .unique(Unique::new().period(120));

pub const PLUGIN_UPDATE_CHECK: WorkerDef = WorkerDef::new("Mydia.Jobs.PluginUpdateCheck")
    .queue("maintenance")
    .max_attempts(3);

pub const PLUGIN_LOG_CLEANUP: WorkerDef = WorkerDef::new("Mydia.Jobs.PluginLogCleanup")
    .queue("maintenance")
    .max_attempts(3);

pub const SHELF_FILL: WorkerDef = WorkerDef::new("Mydia.Jobs.ShelfFill")
    .queue("shelves")
    .max_attempts(1)
    .unique(Unique::new().period(300).keys(&["shelf_id"]));

pub const NOTIFIER_DELIVERY: WorkerDef = WorkerDef::new("Mydia.Plugins.Notifier.Delivery")
    .queue("notifications")
    .max_attempts(5);

/// Enqueues a durable delivery for one instance (`Notifier.Delivery.enqueue/3`).
pub async fn enqueue_delivery(
    jobs: &Jobs,
    slug: &str,
    instance_id: Uuid,
    payload: Value,
) -> Result<(), PluginError> {
    jobs.insert(NOTIFIER_DELIVERY.new_job(json!({
        "slug": slug,
        "instance_id": instance_id.to_string(),
        "payload": payload,
    })))
    .await
    .map(|_| ())
    .map_err(|error| PluginError::internal(error.to_string()))
}

/// `PluginScheduler.effective_interval/2`: exponential backoff capped at
/// 2^4.
pub fn effective_interval(base_minutes: i64, failures: i32) -> i64 {
    let shift = failures.clamp(0, 4);
    base_minutes * (1_i64 << shift)
}

impl PluginsService {
    /// One scheduler tick at `now` (`PluginScheduler.tick/2`).
    pub async fn scheduler_tick(&self, now: DateTime<Utc>) -> Result<(), PluginError> {
        let configs = configs::list_db_configs(&self.db).await?;
        for config in configs.into_iter().filter(|c| c.enabled) {
            if !scheduled(&config) {
                continue;
            }
            let Some(manifest_map) = config.manifest.as_ref() else {
                continue;
            };
            let base = manifest_map
                .get("schedule")
                .and_then(|s| s.get("interval_minutes"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if base <= 0 {
                continue;
            }
            for instance in instances::list_enabled(&self.db, &config.slug).await? {
                let due = match instance.last_scheduled_at {
                    None => true,
                    Some(last) => {
                        let effective = effective_interval(base, instance.schedule_failures);
                        (now - last).num_minutes() >= effective
                    }
                };
                if !due {
                    continue;
                }
                self.run_instance_schedule(&config.slug, &instance, now)
                    .await;
            }
        }
        Ok(())
    }

    /// Runs one instance's schedule and applies what it reports: links the
    /// guest found invalid need reconnecting, and the run's time and result
    /// drive the next one. A run already in flight leaves everything as it is.
    pub(crate) async fn run_instance_schedule(
        &self,
        slug: &str,
        instance: &instances::InstanceRecord,
        now: DateTime<Utc>,
    ) {
        let result = match self.invoke_plugin_schedule(slug, instance.id).await {
            Err(error) if error.kind == crate::error::PluginErrorType::Busy => return,
            Err(error) => {
                tracing::warn!(slug, instance = %instance.id, %error, "plugin schedule failed");
                self.mark_scheduled(instance, now, false).await;
                return;
            }
            Ok(result) => result,
        };
        if let GuestCallResult::Json(result) = &result
            && let Some(ids) = result.get("connections_invalid").and_then(Value::as_array)
        {
            let user_ids: Vec<Uuid> = ids
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect();
            let granted = self
                .registry
                .lookup(slug)
                .is_ok_and(|plugin| plugin.granted("users:connections"));
            if granted {
                let _ = account_links::mark_errored(&self.db, instance.id, &user_ids).await;
            } else if !user_ids.is_empty() {
                tracing::warn!(slug, "plugin reported user links without users:connections");
            }
        }
        self.mark_scheduled(instance, now, true).await;
    }

    async fn mark_scheduled(
        &self,
        instance: &instances::InstanceRecord,
        now: DateTime<Utc>,
        ok: bool,
    ) {
        let failures = if ok {
            0
        } else {
            instance.schedule_failures + 1
        };
        let _ = instances::update(
            &self.db,
            instance,
            InstanceChanges {
                last_scheduled_at: Some(Some(now)),
                schedule_failures: Some(failures),
                ..InstanceChanges::default()
            },
        )
        .await;
    }

    /// `Notifier.Delivery.perform/1`.
    pub async fn deliver_notification(
        &self,
        slug: &str,
        instance_id: Option<&str>,
        payload: Value,
    ) -> Outcome {
        let instance = match instance_id {
            Some(id) => {
                let parsed = Uuid::parse_str(id).ok();
                let found = match parsed {
                    Some(uuid) => instances::get(&self.db, uuid).await.ok().flatten(),
                    None => None,
                };
                match found {
                    Some(instance) => instance,
                    None => {
                        return Outcome::Cancel(format!(
                            "instance {id} of {slug} no longer exists"
                        ));
                    }
                }
            }
            None => match instances::default_instance(&self.db, slug).await {
                Ok(Some(instance)) => instance,
                _ => {
                    return Outcome::Cancel("no default instance".to_owned());
                }
            },
        };
        let config = instance.config_for();
        // Only a plugin that has a `webhook_url` setting needs one. Elixir asked
        // it of every durable plugin, so no event ever reached Plex.
        let configured = config
            .get("webhook_url")
            .and_then(Value::as_str)
            .is_some_and(|url| !url.trim().is_empty());
        if !configured && self.has_setting(slug, "webhook_url").await {
            return Outcome::Cancel("no webhook_url configured".to_owned());
        }
        let mut full = payload;
        if let Value::Object(map) = &mut full {
            map.insert("config".into(), Value::Object(config));
        }
        match self
            .call_guest(
                slug,
                crate::runtime::Handler::OnEvent,
                full,
                crate::service::GuestCallOptions {
                    instance_id: Some(instance.id),
                    ..crate::service::GuestCallOptions::default()
                },
            )
            .await
        {
            // A result without `delivered` is an event the guest had no use for.
            Ok(GuestCallResult::Json(result)) if !crate::runtime::undelivered(&result) => {
                Outcome::Ok
            }
            Ok(result) => Outcome::Error(format!("notifier delivery failed: {result:?}")),
            Err(error) => Outcome::Error(format!("notifier host error: {error}")),
        }
    }
}

impl PluginsService {
    async fn has_setting(&self, slug: &str, key: &str) -> bool {
        let config = configs::get_by_slug(&self.db, slug).await.ok().flatten();
        config
            .as_ref()
            .and_then(|config| config.manifest.as_ref()?.get("settings_schema")?.as_array())
            .is_some_and(|fields| {
                fields
                    .iter()
                    .any(|field| field.get("key").and_then(Value::as_str) == Some(key))
            })
    }
}

fn scheduled(config: &configs::ConfigRecord) -> bool {
    let manifest_map = match &config.manifest {
        Some(map) => map,
        None => return false,
    };
    let interval = manifest_map
        .get("schedule")
        .and_then(|s| s.get("interval_minutes"))
        .and_then(Value::as_i64);
    let granted = config
        .granted_capabilities
        .contains_key("schedule:interval");
    interval.is_some() && granted
}

pub struct PluginSchedulerWorker {
    state: AppState,
}

impl PluginSchedulerWorker {
    pub fn new(state: &AppState) -> Self {
        Self {
            state: state.clone(),
        }
    }
}

#[mydia_jobs::async_trait]
impl Worker for PluginSchedulerWorker {
    fn def(&self) -> &WorkerDef {
        &PLUGIN_SCHEDULER
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        let service = PluginsService::from_state(&self.state);
        match service.scheduler_tick(self.state.clock.now()).await {
            Ok(()) => Outcome::Ok,
            Err(error) => Outcome::Error(error.to_string()),
        }
    }
}

pub struct PluginUpdateCheckWorker {
    state: AppState,
}

impl PluginUpdateCheckWorker {
    pub fn new(state: &AppState) -> Self {
        Self {
            state: state.clone(),
        }
    }
}

#[mydia_jobs::async_trait]
impl Worker for PluginUpdateCheckWorker {
    fn def(&self) -> &WorkerDef {
        &PLUGIN_UPDATE_CHECK
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        let service = PluginsService::from_state(&self.state);
        let updates = service.check_for_updates().await;
        if !updates.is_empty() {
            tracing::info!(count = updates.len(), "plugin update check found updates");
        }
        Outcome::Ok
    }
}

pub struct PluginLogCleanupWorker {
    state: AppState,
}

impl PluginLogCleanupWorker {
    pub fn new(state: &AppState) -> Self {
        Self {
            state: state.clone(),
        }
    }
}

#[mydia_jobs::async_trait]
impl Worker for PluginLogCleanupWorker {
    fn def(&self) -> &WorkerDef {
        &PLUGIN_LOG_CLEANUP
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let max_age_days = job.arg("max_age_days").and_then(Value::as_i64).unwrap_or(7);
        let max_invocations = job
            .arg("max_invocations_per_plugin")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(200);
        match logs::prune(
            &self.state.db,
            self.state.clock.now(),
            max_age_days,
            max_invocations,
        )
        .await
        {
            Ok(deleted) => {
                tracing::info!(deleted, "plugin log cleanup completed");
                Outcome::Ok
            }
            Err(error) => Outcome::Error(error.to_string()),
        }
    }
}

pub struct ShelfFillWorker {
    state: AppState,
}

impl ShelfFillWorker {
    pub fn new(state: &AppState) -> Self {
        Self {
            state: state.clone(),
        }
    }
}

#[mydia_jobs::async_trait]
impl Worker for ShelfFillWorker {
    fn def(&self) -> &WorkerDef {
        &SHELF_FILL
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(shelf_id) = job
            .arg("shelf_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Outcome::Cancel("missing shelf_id".to_owned());
        };
        let service = PluginsService::from_state(&self.state);
        let now = self.state.clock.now();
        match shelves::get_shelf(&self.state.db, shelf_id).await {
            Ok(Some(shelf)) => {
                let declared =
                    shelves::get_declared(service.registry(), &shelf.plugin_slug, &shelf.shelf_key);
                let Some(declared) = declared else {
                    return Outcome::Ok;
                };
                if !shelves::is_stale(&shelf, now) {
                    return Outcome::Ok;
                }
                match service.fill_shelf(shelf_id).await {
                    Ok(_) => Outcome::Ok,
                    Err(error) => {
                        // A fill that crashed before claiming still records the
                        // failure so the shelf backs off instead of refilling
                        // on every visit.
                        let message = format!("fill crashed: {}", error.message);
                        let clipped: String = message.chars().take(300).collect();
                        if let Ok(Some(current)) =
                            shelves::get_shelf(&self.state.db, shelf_id).await
                        {
                            let _ = shelves::record_crash(&service, &current, &declared, &clipped)
                                .await;
                        }
                        Outcome::Ok
                    }
                }
            }
            Ok(None) => Outcome::Ok,
            Err(error) => Outcome::Error(error.to_string()),
        }
    }
}

pub struct NotifierDeliveryWorker {
    state: AppState,
}

impl NotifierDeliveryWorker {
    pub fn new(state: &AppState) -> Self {
        Self {
            state: state.clone(),
        }
    }
}

#[mydia_jobs::async_trait]
impl Worker for NotifierDeliveryWorker {
    fn def(&self) -> &WorkerDef {
        &NOTIFIER_DELIVERY
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(slug) = job.arg("slug").and_then(Value::as_str) else {
            return Outcome::Cancel("missing slug".to_owned());
        };
        let instance_id = job.arg("instance_id").and_then(Value::as_str);
        let payload = job.arg("payload").cloned().unwrap_or_else(|| json!({}));
        let service = PluginsService::from_state(&self.state);
        service
            .deliver_notification(slug, instance_id, payload)
            .await
    }
}

pub fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    vec![
        Arc::new(PluginSchedulerWorker::new(state)),
        Arc::new(PluginUpdateCheckWorker::new(state)),
        Arc::new(PluginLogCleanupWorker::new(state)),
        Arc::new(ShelfFillWorker::new(state)),
        Arc::new(NotifierDeliveryWorker::new(state)),
    ]
}

pub fn cron() -> Vec<CronEntry> {
    vec![
        CronEntry::new("* * * * *", PLUGIN_SCHEDULER),
        CronEntry::new("0 7 * * *", PLUGIN_UPDATE_CHECK),
        CronEntry::new("30 4 * * *", PLUGIN_LOG_CLEANUP),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_defs_and_cron_match_elixir() {
        assert_eq!(PLUGIN_SCHEDULER.name, "Mydia.Jobs.PluginScheduler");
        assert_eq!(PLUGIN_SCHEDULER.queue, "plugins");
        assert_eq!(PLUGIN_SCHEDULER.max_attempts, 1);
        let unique = PLUGIN_SCHEDULER.unique.unwrap();
        assert_eq!(unique.period, mydia_jobs::Period::Seconds(120));
        assert_eq!(PLUGIN_UPDATE_CHECK.name, "Mydia.Jobs.PluginUpdateCheck");
        assert_eq!(PLUGIN_UPDATE_CHECK.queue, "maintenance");
        assert_eq!(PLUGIN_UPDATE_CHECK.max_attempts, 3);
        assert_eq!(PLUGIN_LOG_CLEANUP.name, "Mydia.Jobs.PluginLogCleanup");
        assert_eq!(PLUGIN_LOG_CLEANUP.queue, "maintenance");
        assert_eq!(PLUGIN_LOG_CLEANUP.max_attempts, 3);
        assert_eq!(SHELF_FILL.name, "Mydia.Jobs.ShelfFill");
        assert_eq!(SHELF_FILL.queue, "shelves");
        assert_eq!(SHELF_FILL.max_attempts, 1);
        let unique = SHELF_FILL.unique.unwrap();
        assert_eq!(unique.period, mydia_jobs::Period::Seconds(300));
        assert_eq!(unique.keys, vec!["shelf_id"]);
        assert_eq!(NOTIFIER_DELIVERY.name, "Mydia.Plugins.Notifier.Delivery");
        assert_eq!(NOTIFIER_DELIVERY.queue, "notifications");
        assert_eq!(NOTIFIER_DELIVERY.max_attempts, 5);

        let entries = cron();
        let got: Vec<(&str, &str)> = entries
            .iter()
            .map(|e| (e.expr.as_str(), e.worker.name))
            .collect();
        assert_eq!(
            got,
            vec![
                ("* * * * *", "Mydia.Jobs.PluginScheduler"),
                ("0 7 * * *", "Mydia.Jobs.PluginUpdateCheck"),
                ("30 4 * * *", "Mydia.Jobs.PluginLogCleanup"),
            ]
        );
    }

    #[test]
    fn effective_interval_doubles_and_caps() {
        assert_eq!(effective_interval(5, 0), 5);
        assert_eq!(effective_interval(5, 2), 20);
        assert_eq!(effective_interval(5, 9), 80);
    }
}
