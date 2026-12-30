//! Fatal health alerts (`Mydia.Health.Alerts`, `.Observations`, `.Evaluator`
//! and `.Alert`): a one-minute evaluator over the caches the health monitors
//! fill, with a 10-minute raise grace period and a 5-minute clear period.
//!
//! The alerts are served to admins by `GET /api/v1/system/health-alerts` and
//! pushed as [`HealthAlertsChanged`] (`system.health_alerts`, admins only)
//! whenever the list changes, as Elixir broadcasts `{:health_alerts, alerts}`
//! on `health:alerts`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use mydia_core::auth::Role;
use mydia_core::clock::Clock;
use mydia_events::built_in::BuiltInStatusChanged;
use mydia_events::vpn::VpnStatusChanged;
use mydia_events::{Audience, Event, EventBus};
use mydia_http::services::Services;
use serde::Serialize;
use tokio::task::JoinHandle;
use utoipa::ToSchema;

use crate::hooks::{
    BuiltInHealthSource, BuiltInObservations, CertificateHealthSource, DownloadClientHealthSource,
    IndexerHealthSource, LibraryRootHealthSource, LibraryRootObservation, LibraryRootState,
    VpnHealthSource, VpnObservation,
};

/// How often the watcher gathers (`Alerts.@interval_ms`).
pub const HEALTH_ALERTS_INTERVAL: Duration = Duration::from_mins(1);
/// A condition must keep failing this long before an alert appears.
pub const RAISE_AFTER: TimeDelta = TimeDelta::minutes(10);
/// A clear condition stays alerting this long before it drops.
pub const CLEAR_AFTER: TimeDelta = TimeDelta::minutes(5);
const LOG_EVERY: TimeDelta = TimeDelta::hours(1);

/// A fatal condition that has lasted long enough to show to admins
/// (`Mydia.Health.Alert`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HealthAlert {
    /// The condition: `built_in_blocked`, `vpn_down`, `vpn_config_moved`,
    /// `built_in_low_disk`, `all_download_clients_down`, `all_indexers_down`,
    /// `https_certificate` or `library_root_missing:<id>`.
    pub key: String,
    pub title: String,
    pub detail: Option<String>,
    /// When the condition was first observed failing in this run.
    pub since: DateTime<Utc>,
    /// The admin page that fixes it.
    pub fix_path: String,
}

/// The current alert list, published whenever it changes (Elixir's
/// `{:health_alerts, alerts}` on `health:alerts`). Admins only: Elixir never
/// subscribes anyone else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HealthAlertsChanged {
    pub alerts: Vec<HealthAlert>,
}

impl Event for HealthAlertsChanged {
    const TOPIC: &'static str = "system.health_alerts";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// One observed condition (`Evaluator.observation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub title: String,
    pub detail: Option<String>,
    pub fix_path: String,
    pub immediate: bool,
}

impl Observation {
    #[must_use]
    pub fn new(title: impl Into<String>, detail: Option<String>, fix_path: &str) -> Self {
        Self {
            title: title.into(),
            detail,
            fix_path: fix_path.to_owned(),
            immediate: false,
        }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    first_failing_at: DateTime<Utc>,
    last_failing_at: DateTime<Utc>,
    last_observation: Observation,
    immediate: bool,
}

/// Turns observations into a debounced alert list (`Evaluator`).
#[derive(Debug, Default)]
pub struct Evaluator {
    entries: HashMap<String, Entry>,
}

impl Evaluator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Folds `observations` into the state at `now`; a key missing from
    /// `observations` (or `None`) counts as clear.
    pub fn evaluate(
        &mut self,
        observations: &HashMap<String, Option<Observation>>,
        now: DateTime<Utc>,
    ) -> Vec<HealthAlert> {
        let mut keys: Vec<String> = self
            .entries
            .keys()
            .cloned()
            .chain(observations.keys().cloned())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        keys.sort_unstable();
        for key in &keys {
            match observations.get(key).and_then(Option::as_ref) {
                None => {
                    if let Some(entry) = self.entries.get(key)
                        && now - entry.last_failing_at >= CLEAR_AFTER
                    {
                        self.entries.remove(key);
                    }
                }
                Some(observation) => {
                    let immediate = observation.immediate;
                    self.entries
                        .entry(key.clone())
                        .and_modify(|entry| {
                            entry.last_failing_at = now;
                            entry.last_observation = observation.clone();
                            entry.immediate = entry.immediate || immediate;
                        })
                        .or_insert_with(|| Entry {
                            first_failing_at: now,
                            last_failing_at: now,
                            last_observation: observation.clone(),
                            immediate,
                        });
                }
            }
        }
        let mut alerts: Vec<HealthAlert> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry.immediate || entry.last_failing_at - entry.first_failing_at >= RAISE_AFTER
            })
            .map(|(key, entry)| HealthAlert {
                key: key.clone(),
                title: entry.last_observation.title.clone(),
                detail: entry.last_observation.detail.clone(),
                since: entry.first_failing_at,
                fix_path: entry.last_observation.fix_path.clone(),
            })
            .collect();
        alerts.sort_by(|a, b| a.since.cmp(&b.since).then_with(|| a.key.cmp(&b.key)));
        alerts
    }
}

/// The running health-alert watcher (`Mydia.Health.Alerts`).
pub struct HealthAlerts {
    clock: Arc<dyn Clock>,
    services: OnceLock<Services>,
    events: OnceLock<EventBus>,
    alerts: RwLock<Vec<HealthAlert>>,
    evaluator: Mutex<Evaluator>,
    scheduler: Mutex<Option<JoinHandle<()>>>,
    last_logged: Mutex<HashMap<&'static str, DateTime<Utc>>>,
}

impl std::fmt::Debug for HealthAlerts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HealthAlerts")
            .field("alerts", &self.current().len())
            .finish_non_exhaustive()
    }
}

impl HealthAlerts {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            services: OnceLock::new(),
            events: OnceLock::new(),
            alerts: RwLock::new(Vec::new()),
            evaluator: Mutex::new(Evaluator::new()),
            scheduler: Mutex::new(None),
            last_logged: Mutex::new(HashMap::new()),
        }
    }

    /// Installs the services whose hooks provide the observations.
    pub fn configure(&self, services: Services) {
        let _ = self.services.set(services);
    }

    /// Publishes every change of the list on `events`.
    pub fn publish_on(&self, events: EventBus) {
        let _ = self.events.set(events);
    }

    /// The alerts to show right now (`Alerts.current/0`).
    #[must_use]
    pub fn current(&self) -> Vec<HealthAlert> {
        self.alerts
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Gathers and re-evaluates now (`Alerts.refresh/0`).
    pub async fn refresh(&self) -> Vec<HealthAlert> {
        let observations = self.gather().await;
        self.apply(&observations)
    }

    /// Applies observations at the clock's current time.
    pub fn apply(&self, observations: &HashMap<String, Option<Observation>>) -> Vec<HealthAlert> {
        let now = self.clock.now();
        let alerts = self
            .evaluator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .evaluate(observations, now);
        let changed = {
            let mut current = self.alerts.write().unwrap_or_else(PoisonError::into_inner);
            let changed = *current != alerts;
            if changed {
                current.clone_from(&alerts);
            }
            changed
        };
        // `since` is stable while an alert lasts, so this fires only when an
        // alert appears, clears or its text changes.
        if changed && let Some(events) = self.events.get() {
            events.publish(HealthAlertsChanged {
                alerts: alerts.clone(),
            });
        }
        alerts
    }

    async fn gather(&self) -> HashMap<String, Option<Observation>> {
        let mut observations: HashMap<String, Option<Observation>> = HashMap::new();
        let Some(services) = self.services.get().cloned() else {
            return observations;
        };
        let built_in = match services.get::<dyn BuiltInHealthSource>() {
            Some(source) => source.observations().await.unwrap_or_else(|error| {
                self.log_failure("built_in_status", &error);
                BuiltInObservations::default()
            }),
            None => BuiltInObservations::default(),
        };
        let only_built_in_blocked = built_in.blocked.is_some() && built_in.only_client;
        observations.insert("built_in_blocked".to_owned(), built_in.blocked);
        observations.insert("built_in_low_disk".to_owned(), built_in.low_disk);
        if let Some(source) = services.get::<dyn DownloadClientHealthSource>() {
            match source.statuses().await {
                Ok(statuses) => {
                    observations.insert(
                        "all_download_clients_down".to_owned(),
                        (all_down(&statuses) && !only_built_in_blocked).then(|| {
                            Observation::new(
                                "Every download client is unreachable",
                                None,
                                "/admin/clients",
                            )
                        }),
                    );
                }
                Err(error) => self.log_failure("client_status", &error),
            }
        }
        if let Some(source) = services.get::<dyn IndexerHealthSource>() {
            match source.statuses().await {
                Ok(statuses) => {
                    observations.insert(
                        "all_indexers_down".to_owned(),
                        all_down(&statuses).then(|| {
                            Observation::new("Every indexer is failing", None, "/admin/indexers")
                        }),
                    );
                }
                Err(error) => self.log_failure("indexer_status", &error),
            }
        }
        if let Some(source) = services.get::<dyn VpnHealthSource>() {
            match source.observations().await {
                Ok(vpn) => {
                    let down = vpn.down.filter(|_| !built_in.blocked_by_vpn);
                    observations.insert("vpn_down".to_owned(), down.map(vpn_observation));
                    observations.insert(
                        "vpn_config_moved".to_owned(),
                        vpn.config_moved.map(vpn_observation),
                    );
                }
                Err(error) => self.log_failure("vpn_status", &error),
            }
        }
        if let Some(source) = services.get::<dyn CertificateHealthSource>() {
            match source.observation().await {
                Ok(observation) => {
                    observations.insert("https_certificate".to_owned(), observation);
                }
                Err(error) => self.log_failure("https_certificate", &error),
            }
        }
        if let Some(source) = services.get::<dyn LibraryRootHealthSource>() {
            match source.failing_roots().await {
                Ok(roots) => {
                    for root in roots {
                        Self::observe_root(&mut observations, &root);
                    }
                }
                Err(error) => self.log_failure("library_paths", &error),
            }
        }
        observations
    }

    fn observe_root(
        observations: &mut HashMap<String, Option<Observation>>,
        root: &LibraryRootObservation,
    ) {
        let detail = match root.state {
            LibraryRootState::Timeout => format!(
                "{} is not responding. Its drive or network share may be hung.",
                root.path
            ),
            LibraryRootState::Missing => {
                format!("{} does not exist or is not a folder.", root.path)
            }
        };
        observations.insert(
            format!("library_root_missing:{}", root.key),
            Some(Observation::new(
                "A library folder is missing",
                Some(detail),
                "/admin/library-paths",
            )),
        );
    }

    fn log_failure(&self, name: &'static str, message: &str) {
        let now = self.clock.now();
        let mut logged = self
            .last_logged
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let due = logged.get(name).is_none_or(|last| now - *last >= LOG_EVERY);
        if due {
            logged.insert(name, now);
            tracing::warn!(
                source = name,
                error = message,
                "Health alerts could not read a source"
            );
        }
    }

    /// Starts the one-minute watcher (`Alerts.init/1`): the first gather
    /// waits one interval.
    pub fn spawn_scheduler(self: &Arc<Self>) {
        let mut slot = self
            .scheduler
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if slot.is_some() {
            return;
        }
        let this = Arc::clone(self);
        let mut vpn_changes = self
            .events
            .get()
            .map(EventBus::subscribe::<VpnStatusChanged>);
        let mut built_in_changes = self
            .events
            .get()
            .map(EventBus::subscribe::<BuiltInStatusChanged>);
        let handle = tokio::spawn(async move {
            let mut interval = tokio::time::interval(HEALTH_ALERTS_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            interval.tick().await;
            loop {
                tokio::select! {
                    _ = interval.tick() => {}
                    () = next_change(&mut vpn_changes) => {}
                    () = next_change(&mut built_in_changes) => {}
                }
                let alerts = this.refresh().await;
                tracing::debug!(count = alerts.len(), "Re-evaluated fatal health alerts");
            }
        });
        *slot = Some(handle);
    }

    /// Stops the watcher.
    pub fn stop_scheduler(&self) {
        if let Some(handle) = self
            .scheduler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }
}

/// Resolves on the next event, never once the bus is closed.
async fn next_change<T: Clone>(changes: &mut Option<tokio::sync::broadcast::Receiver<T>>) {
    if let Some(receiver) = changes {
        match receiver.recv().await {
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => return,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => *changes = None,
        }
    }
    std::future::pending::<()>().await;
}

fn vpn_observation(observation: VpnObservation) -> Observation {
    Observation {
        title: observation.title,
        detail: Some(observation.detail),
        fix_path: observation.fix_path,
        immediate: observation.immediate,
    }
}

/// `Observations.all_unhealthy?/1`: an empty list is clear, and `disabled`
/// entries do not count either way.
fn all_down(statuses: &[String]) -> bool {
    let active: Vec<&str> = statuses
        .iter()
        .map(String::as_str)
        .filter(|status| *status != "disabled")
        .collect();
    !active.is_empty() && active.iter().all(|status| *status == "unhealthy")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use chrono::TimeZone as _;

    use super::*;

    fn at(minute: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap() + TimeDelta::minutes(minute)
    }

    fn observation(title: &str) -> Observation {
        Observation::new(title, None, "/admin/clients")
    }

    #[test]
    fn example_from_elixirs_observations_cannot_raise_before_ten_minutes() {
        let mut evaluator = Evaluator::new();
        let mut obs = HashMap::new();
        obs.insert(
            "all_download_clients_down".to_owned(),
            Some(observation("A")),
        );
        let first = evaluator.evaluate(&obs, at(0));
        assert!(first.is_empty());
        let before = evaluator.evaluate(&obs, at(9));
        assert!(before.is_empty());
        let raised = evaluator.evaluate(&obs, at(10));
        assert_eq!(raised.len(), 1);
        assert_eq!(raised[0].key, "all_download_clients_down");
        assert_eq!(raised[0].title, "A");
        assert_eq!(raised[0].fix_path, "/admin/clients");
        assert_eq!(raised[0].since, at(0));
    }

    #[test]
    fn clear_needs_five_minutes_and_a_recovery_keeps_the_start() {
        let mut evaluator = Evaluator::new();
        let mut obs = HashMap::new();
        obs.insert("a".to_owned(), Some(observation("A")));
        evaluator.evaluate(&obs, at(0));
        let raised = evaluator.evaluate(&obs, at(10));
        assert_eq!(raised.len(), 1);
        // Recover for 4 minutes: the alert stays, and a failure inside the
        // clear window keeps the original start time.
        let still = evaluator.evaluate(&HashMap::new(), at(14));
        assert_eq!(still.len(), 1);
        assert_eq!(still[0].since, at(0));
        let again = evaluator.evaluate(&obs, at(15));
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].since, at(0));
        // Clear for the full 5 minutes: dropped.
        evaluator.evaluate(&HashMap::new(), at(20));
        let gone = evaluator.evaluate(&HashMap::new(), at(25));
        assert!(gone.is_empty());
        // A new outage starts over from the beginning.
        let new = evaluator.evaluate(&obs, at(26));
        assert!(new.is_empty());
        let new_raised = evaluator.evaluate(&obs, at(36));
        assert_eq!(new_raised.len(), 1);
        assert_eq!(new_raised[0].since, at(26));
    }

    #[test]
    fn immediate_observation_skips_the_grace_period_but_not_clearing() {
        let mut evaluator = Evaluator::new();
        let mut obs = HashMap::new();
        obs.insert(
            "vpn".to_owned(),
            Some(Observation {
                immediate: true,
                ..observation("VPN")
            }),
        );
        let raised = evaluator.evaluate(&obs, at(0));
        assert_eq!(raised.len(), 1);
        // A later non-immediate observation keeps the alert up.
        obs.insert("vpn".to_owned(), Some(observation("VPN still")));
        let still = evaluator.evaluate(&obs, at(1));
        assert_eq!(still.len(), 1);
        assert_eq!(still[0].title, "VPN still");
        evaluator.evaluate(&HashMap::new(), at(5));
        assert!(evaluator.evaluate(&HashMap::new(), at(6)).is_empty());
    }

    #[test]
    fn all_down_ignores_disabled_and_empty_is_clear() {
        assert!(!all_down(&[]));
        assert!(!all_down(&["disabled".to_owned()]));
        assert!(all_down(&["unhealthy".to_owned(), "unhealthy".to_owned()]));
        assert!(!all_down(&["unhealthy".to_owned(), "healthy".to_owned()]));
        assert!(all_down(&["unhealthy".to_owned(), "disabled".to_owned()]));
    }
}
