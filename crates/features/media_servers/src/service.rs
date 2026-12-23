//! The `MediaServers` service: configs, user links, sync runs and the watch
//! sync engine. Cheap to clone; handlers build it per request.

use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, SubsecRound as _, Utc};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_events::EventBus;
use mydia_http::AppState;
use mydia_jobs::Jobs;

/// The media server slice's service API. The rules live in the modules
/// implementing its methods (`config`, `links`, `sync_runs`, `watch_sync`).
#[derive(Clone)]
pub struct MediaServers {
    pub(crate) db: Db,
    pub(crate) config: ConfigHandle,
    pub(crate) events: EventBus,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) jobs: Arc<Jobs>,
}

impl std::fmt::Debug for MediaServers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaServers").finish_non_exhaustive()
    }
}

impl MediaServers {
    pub fn new(
        db: Db,
        config: ConfigHandle,
        events: EventBus,
        clock: Arc<dyn Clock>,
        jobs: Arc<Jobs>,
    ) -> Self {
        Self {
            db,
            config,
            events,
            clock,
            jobs,
        }
    }

    /// The service over the server's shared state, using the engine's shared
    /// `Jobs` handle when present.
    pub fn from_state(state: &AppState) -> Self {
        let jobs = state
            .services
            .get::<Jobs>()
            .unwrap_or_else(|| Arc::new(Jobs::new(state.db.clone(), state.clock.clone())));
        Self::new(
            state.db.clone(),
            state.config.clone(),
            state.events.clone(),
            state.clock.clone(),
            jobs,
        )
    }

    /// The clock's current instant truncated to whole seconds (the
    /// precision of `utc_datetime` columns).
    pub(crate) fn now_seconds(&self) -> DateTime<Utc> {
        self.clock.now().trunc_subsecs(0)
    }

    /// `DateTime.utc_now() |> DateTime.truncate(:second) |> DateTime.to_iso8601()`.
    pub(crate) fn iso_now(&self) -> String {
        self.now_seconds()
            .to_rfc3339_opts(SecondsFormat::Secs, true)
    }
}

/// `DateTime.from_iso8601/1` without requiring the offset to be `Z`.
pub(crate) fn parse_iso(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc).trunc_subsecs(0))
}
