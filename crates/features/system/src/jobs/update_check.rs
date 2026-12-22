//! `Mydia.Jobs.UpdateCheck`: runs `update_check` shortly after boot and weekly
//! with a 24-hour random spread.

use std::sync::Arc;

use mydia_config::ConfigHandle;
use mydia_db::Db;
use mydia_http::AppState;
use mydia_jobs::{Job, JobState, Jobs, Outcome, Unique, UniqueStates, Worker, WorkerDef};
use mydia_net::Client;
use rand::Rng as _;
use serde_json::{Value, json};

use crate::hooks::InstallIdStore;
use crate::update_check::{self, UpdateCheckSlot};

const SPREAD_SECONDS: i64 = 24 * 3600;
const BOOT_MIN_DELAY: i64 = 601;
const BOOT_MAX_DELAY: i64 = 3600;

/// `use Oban.Worker, queue: :maintenance, max_attempts: 1, unique: [period: 6 * 3600, states: [:available, :scheduled]]`.
pub const UPDATE_CHECK: WorkerDef = WorkerDef::new("Mydia.Jobs.UpdateCheck")
    .queue("maintenance")
    .max_attempts(1)
    .unique(Unique::new().period(6 * 3600).states(UniqueStates::List(&[
        JobState::Available,
        JobState::Scheduled,
    ])));

/// Worker executing `Mydia.Jobs.UpdateCheck`.
pub struct UpdateCheck {
    db: Db,
    config: ConfigHandle,
    jobs: Option<Arc<Jobs>>,
    slot: Option<Arc<UpdateCheckSlot>>,
    store: Option<Arc<dyn InstallIdStore>>,
}

impl UpdateCheck {
    pub fn from_state(state: &AppState) -> Self {
        Self {
            db: state.db.clone(),
            config: state.config.clone(),
            jobs: state.services.get::<Jobs>(),
            slot: state.services.get::<UpdateCheckSlot>(),
            store: state.services.get::<dyn InstallIdStore>(),
        }
    }

    pub fn new(
        db: Db,
        config: ConfigHandle,
        jobs: Option<Arc<Jobs>>,
        slot: Option<Arc<UpdateCheckSlot>>,
    ) -> Self {
        Self {
            db,
            config,
            jobs,
            slot,
            store: None,
        }
    }

    #[must_use]
    pub fn with_store(mut self, store: Arc<dyn InstallIdStore>) -> Self {
        self.store = Some(store);
        self
    }
}

/// Queues the after-boot check (10 to 60 minutes out). Never fails boot.
pub async fn enqueue_after_boot(jobs: &Jobs) {
    let delay = rand::rng().random_range(BOOT_MIN_DELAY..=BOOT_MAX_DELAY);
    if let Err(err) = jobs
        .insert(
            UPDATE_CHECK
                .new_job(json!({ "spread": true }))
                .schedule_in(delay),
        )
        .await
    {
        tracing::debug!(error = %err, "Update check: failed to enqueue on boot");
    }
}

#[mydia_jobs::async_trait]
impl Worker for UpdateCheck {
    fn def(&self) -> &WorkerDef {
        &UPDATE_CHECK
    }

    async fn perform(&self, job: &Job) -> Outcome {
        if job.arg("spread").and_then(Value::as_bool) == Some(true) {
            let cfg = self.config.current();
            let net = Client::new(&cfg);
            let _ = update_check::run_with_store(
                &self.db,
                &cfg,
                &net,
                self.slot.as_deref(),
                self.store.as_deref(),
            )
            .await;
            return Outcome::Ok;
        }

        let Some(jobs) = &self.jobs else {
            return Outcome::Error(
                "Jobs service unavailable for UpdateCheck reschedule".to_owned(),
            );
        };
        let delay = rand::rng().random_range(1..=SPREAD_SECONDS);
        match jobs
            .insert(
                UPDATE_CHECK
                    .new_job(json!({ "spread": true }))
                    .schedule_in(delay),
            )
            .await
        {
            Ok(_) => Outcome::Ok,
            Err(err) => Outcome::Error(err.to_string()),
        }
    }
}
