//! The `system` feature slice. See `AGENTS.md` for what it owns.

pub mod activity;
mod api;
mod browser;
pub mod changelog;
pub mod compat;
pub mod crash_reporter;
pub mod entities;
pub mod errors;
pub mod event_feed;
pub mod feedback;
pub mod graphql;
pub mod health;
pub mod hooks;
pub mod jobs;
pub mod jobs_admin;
pub mod metrics;
pub mod recorder;
pub mod relay;
pub mod resource_decisions;
pub mod self_update;
mod service;
pub mod settings;
pub mod stats;
pub mod status;
pub mod tools;
pub mod update_check;
pub mod visibility;

pub use activity::{
    ActivityCategory, ActivityCreated, ActivityPage, ActivityQuery, ActivityView, DatePreset,
};
pub use crash_reporter::{CrashReport, CrashReporter, CrashStats};
pub use health::{HealthAlert, HealthAlerts, HealthAlertsChanged};
pub use resource_decisions::ResourceDecision;
pub use service::{System, SystemError};
pub use tools::{
    ArchiveKind, PinnedArtifact, ToolStatus, ToolsProvisioner, ToolsStatus, apply_lookup,
    boot_provision, lookup_from_config,
};

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::Router;
use mydia_config::SettingDef;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use utoipa::OpenApi as _;

/// The `system` slice, mounted at `/api/v1/system`: the activity feed and
/// status routes, `/health` and `/admin`, the activity recorder, and its
/// setting definitions.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemFeature;

impl Feature for SystemFeature {
    fn name(&self) -> &'static str {
        "system"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    /// `GET /health` and `GET /admin`.
    fn browser_routes(&self) -> Router<AppState> {
        browser::routes()
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    /// Registers the slot that keeps the running activity recorder and the
    /// update-check cache.
    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        services.insert(Arc::new(RecorderSlot::default()))?;
        services.insert(Arc::new(update_check::UpdateCheckSlot::default()))?;
        let crash_reporter = Arc::new(CrashReporter::new(
            ctx.config.clone(),
            ctx.db.clone(),
            ctx.clock.clone(),
        ));
        services.insert(Arc::clone(&crash_reporter))?;
        // `ErrorTracker.report/3` for every crate (jobs, workers, HTTP),
        // forwarding sanitized crashes to the metadata relay when opted in.
        services.insert::<dyn mydia_core::error_report::ErrorReporter>(Arc::new(
            errors::SystemErrorReporter::new(System::new(ctx.db.clone(), ctx.clock.clone()))
                .with_crash_reporter(crash_reporter),
        ))?;
        services.insert(Arc::new(HealthAlerts::new(ctx.clock.clone())))?;
        let restart = Arc::new(self_update::RestartRequest::default());
        services.insert(Arc::clone(&restart))?;
        services.insert(Arc::new(self_update::SelfUpdater::new(
            ctx.config.clone(),
            restart,
        )))?;
        // Downloads the pinned media tools when they are missing at boot.
        services.insert(Arc::new(ToolsProvisioner::new(
            ctx.config.clone(),
            ctx.events.clone(),
        )))?;
        Ok(())
    }

    /// Starts the uptime clock and the activity recorder.
    fn start(&self, state: &AppState) {
        status::mark_started();
        let recorder = recorder::spawn(state.db.clone(), state.events.clone(), state.clock.clone());
        if let Some(slot) = state.services.get::<RecorderSlot>() {
            *slot.lock() = Some(recorder);
        }
        if let Some(alerts) = state.services.get::<HealthAlerts>() {
            alerts.configure(state.services.clone());
            alerts.publish_on(state.events.clone());
            alerts.spawn_scheduler();
        }
        if let Some(crash) = state.services.get::<CrashReporter>() {
            crash.start_queue();
        }
        if let Some(updater) = state.services.get::<self_update::SelfUpdater>() {
            updater.spawn_scheduler(state.services.clone());
        }
    }

    /// Schedules the boot-time update check (10 to 60 minutes out).
    fn after_start(&self, state: &AppState) -> BoxedFuture {
        let jobs = state.services.get::<mydia_jobs::Jobs>();
        Box::pin(async move {
            if let Some(jobs) = jobs {
                jobs::enqueue_after_boot(&jobs).await;
            }
        })
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn mydia_jobs::Worker>> {
        jobs::workers(state)
    }

    fn cron(&self) -> Vec<mydia_jobs::CronEntry> {
        jobs::cron()
    }

    /// Stores the activity records still pending.
    fn stop(&self, state: &AppState) -> BoxedFuture {
        if let Some(alerts) = state.services.get::<HealthAlerts>() {
            alerts.stop_scheduler();
        }
        if let Some(crash) = state.services.get::<CrashReporter>() {
            crash.stop_queue();
        }
        if let Some(updater) = state.services.get::<self_update::SelfUpdater>() {
            updater.stop_scheduler();
        }
        let recorder = state
            .services
            .get::<RecorderSlot>()
            .and_then(|slot| slot.lock().take());
        Box::pin(async move {
            if let Some(recorder) = recorder {
                recorder.shutdown().await;
            }
        })
    }
}

/// The running recorder, between `start` and `stop`.
#[derive(Debug, Default)]
struct RecorderSlot(Mutex<Option<recorder::Recorder>>);

impl RecorderSlot {
    fn lock(&self) -> MutexGuard<'_, Option<recorder::Recorder>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
