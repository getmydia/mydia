//! Which Cardigann engine serves library indexers, and switching between them
//! while the server runs (`Mydia.Indexers.Cardigann.EngineSwitcher`).
//!
//! The built-in engine is always there. Prowlarr's has to be downloaded and
//! loaded first, so the built-in one keeps serving until that is done, and
//! while it fails.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use mydia_config::{ConfigHandle, Source};
use mydia_core::auth::Role;
use mydia_core::clock::Clock;
use mydia_core::error_report::catch_panic;
use mydia_db::Db;
use mydia_events::{Audience, Event, EventBus};
use mydia_net::{Client, Egress, NetworkMeter};
use mydia_settings::ConfigReloaded;
use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tokio::task::{AbortHandle, spawn_blocking};
use tokio::time::{Instant, sleep, timeout, timeout_at};
use utoipa::ToSchema;

use super::parse_definition;
use super::prowlarr::{
    DeliveryError, ENGINE_PATH_VAR, EngineKind, EngineRequest, EngineRun, GrabFailure, LoadedEngine,
};
use super::scope;
use super::session::{SessionManager, parse_config};
use super::support::EngineSupport;
use crate::adapters::SearchOptions;
use crate::adapters::cardigann::{
    CardigannConfig, SearchOutcome, search_defined, search_defined_with_session,
};
use crate::admin::CardigannEngineStatus;
use crate::definitions::{cardigann_enabled, configured_cardigann_engine};
use crate::download::{self, CardigannDownloadResolution};
use crate::error::IndexerError;
use crate::model::SearchResult;
use crate::settings::CARDIGANN_ENGINE;

/// How long a health check's probe or a grab may take, since nothing else
/// limits them.
pub const CALL_TIMEOUT: Duration = Duration::from_mins(2);

/// How long past its deadline a health check may take to report the failure.
const PROBE_GRACE: Duration = Duration::from_secs(1);

/// What the Elixir server called its variable for a different kind of file.
const OLD_ENGINE_PATH_VAR: &str = "CARDIGANN_WASM_PATH";

/// Doubled after each failure in a row.
const FIRST_RETRY: Duration = Duration::from_secs(30);
const LONGEST_RETRY: Duration = Duration::from_mins(30);

/// A download reports every chunk. Watchers need no more than four a second.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// How long the status waits for the size of the cached engine.
const MEASURE_TIMEOUT: Duration = Duration::from_secs(1);

/// Shown for a panic, whose own text is not meant for people.
const PANICKED: &str = "Getting the Prowlarr-based engine ready failed unexpectedly.";

/// Delivery and loading, faked in tests.
#[async_trait]
pub trait EngineSource: Send + Sync {
    /// A verified file on disk. `progress` gets the bytes downloaded so far and
    /// their total, for every chunk. Dropping the future stops the download.
    async fn deliver(
        &self,
        progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<PathBuf, DeliveryError>;

    /// Loads the file and removes those of other versions.
    async fn load(&self, path: &Path) -> Result<Arc<dyn LoadedEngine>, DeliveryError>;

    /// What [`Self::delete_cache`] would free, without a download that is still
    /// running, or `None` when there is nothing to delete. Blocking.
    fn cache_bytes(&self) -> io::Result<Option<u64>>;

    /// Changes whenever file work that can change [`Self::cache_bytes`] ends.
    /// That can be long after the future that started it was dropped, since
    /// blocking work cannot be cancelled.
    fn cache_changes(&self) -> watch::Receiver<()>;

    /// Blocking.
    fn delete_cache(&self) -> io::Result<()>;
}

/// Mydia's own engine.
#[derive(Clone)]
pub struct BuiltinEngine {
    db: Db,
    config: ConfigHandle,
    meter: Option<NetworkMeter>,
}

impl BuiltinEngine {
    pub fn new(db: Db, config: ConfigHandle) -> Self {
        Self {
            db,
            config,
            meter: None,
        }
    }

    /// Adds the time of its requests to `meter`, for `cardigann-bench`.
    #[must_use]
    pub fn metered(mut self, meter: NetworkMeter) -> Self {
        self.meter = Some(meter);
        self
    }

    fn net(&self) -> Client {
        let net = Client::for_category(Egress::Indexers, &self.config.current());
        match &self.meter {
            Some(meter) => net.metered(meter.clone()),
            None => net,
        }
    }

    pub async fn search(
        &self,
        req: &EngineRequest<'_>,
        query: &str,
        opts: &SearchOptions,
        now: DateTime<Utc>,
    ) -> EngineRun<Vec<SearchResult>> {
        let config = CardigannConfig::for_stored_definition(req.model, &self.config, Vec::new());
        let net = self.net();
        let outcome = search_defined_with_session(
            &self.db, &net, req.parsed, req.model, &config, query, opts, now,
        );
        builtin_run(outcome.await)
    }

    /// Logs in first when no session is stored, and searches once: an answer
    /// to a logged-out visitor is not tried again. Stops at `req.deadline`.
    pub(crate) async fn probe(
        &self,
        net: &Client,
        req: &EngineRequest<'_>,
        query: &str,
        now: DateTime<Utc>,
    ) -> EngineRun<Vec<SearchResult>> {
        // FlareSolverr stops at the deadline itself and says what it was busy
        // with, so it gets a moment to do so.
        let limit = req.deadline + PROBE_GRACE;
        timeout_at(limit, self.run_probe(net, req, query, now))
            .await
            .unwrap_or_else(|_| builtin_run(Err(IndexerError::Timeout("Timed out".to_owned()))))
    }

    async fn run_probe(
        &self,
        net: &Client,
        req: &EngineRequest<'_>,
        query: &str,
        now: DateTime<Utc>,
    ) -> EngineRun<Vec<SearchResult>> {
        let sessions = SessionManager::new(&self.db, net, now);
        let cookies = match sessions.user_config(req.parsed, req.model).await {
            Ok(cookies) => cookies,
            Err(error @ IndexerError::LoginRequired(_)) => return builtin_run(Err(error)),
            // The error's kind is how a health check tells a failed login from
            // a failed search, so every failure up to here is one of login and
            // none after it is. The text says what happened.
            Err(error) => {
                return builtin_run(Err(IndexerError::AuthenticationFailed(error.to_string())));
            }
        };
        let config = CardigannConfig {
            deadline: Some(req.deadline),
            ..CardigannConfig::for_stored_definition(req.model, &self.config, cookies)
        };
        let outcome = search_defined(net, req.parsed, &config, query, &probe_options()).await;
        builtin_run(outcome.map_err(|error| match error {
            IndexerError::AuthenticationFailed(text) => IndexerError::search_failed(text),
            error => error,
        }))
    }

    pub async fn resolve_download(
        &self,
        name: &str,
        url: &str,
    ) -> Result<CardigannDownloadResolution, IndexerError> {
        download::resolve_download(&self.net(), &self.db, name, url).await
    }
}

/// A probe counts the parsed rows before Cardigann's validity rule, as Elixir's
/// `CardigannHealthCheck` does: a stale category mapping keeps the indexer
/// healthy while automatic searches come back empty.
fn probe_options() -> SearchOptions {
    SearchOptions {
        interactive: true,
        ..SearchOptions::default()
    }
}

fn builtin_run(outcome: Result<SearchOutcome, IndexerError>) -> EngineRun<Vec<SearchResult>> {
    let (result, promoted_link, flaresolverr_required) = match outcome {
        Ok(outcome) => (
            Ok(outcome.results),
            outcome.promoted_link,
            outcome.flaresolverr_required,
        ),
        Err(error) => (Err(error), None, false),
    };
    EngineRun {
        engine: EngineKind::Builtin,
        result,
        promoted_link,
        flaresolverr_required,
        http_requests: Some(1),
        network_ms: None,
        retry_after_ms: None,
        never_started: false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = CardigannTransitionState)]
pub enum TransitionState {
    Pending,
    Downloading,
    Loading,
    Failed,
}

/// Getting Prowlarr's engine ready, while the built-in one serves.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, ToSchema)]
#[schema(as = CardigannTransition)]
pub struct Transition {
    pub state: TransitionState,
    /// Downloaded so far, while downloading.
    pub bytes: Option<u64>,
    /// Of the whole download, when the server says it.
    pub total: Option<u64>,
    /// Set when the state is `failed`.
    pub error: Option<String>,
    /// When a failed attempt is repeated. `None` when only a person can help.
    pub retry_at: Option<DateTime<Utc>>,
}

impl Transition {
    fn new(state: TransitionState) -> Self {
        Self {
            state,
            bytes: None,
            total: None,
            error: None,
            retry_at: None,
        }
    }
}

/// The chosen or active engine changed, getting it ready moved on, or the
/// downloaded file came or went. Admins only.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct CardigannEngineChanged(pub CardigannEngineStatus);

impl Event for CardigannEngineChanged {
    const TOPIC: &'static str = "indexers.cardigann_engine";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// Runs searches and grabs on the active engine, and follows the
/// `cardigann.engine` setting. Clones share everything. Nothing is downloaded
/// before [`Self::start`].
#[derive(Clone)]
pub struct CardigannEngines(Arc<Inner>);

struct Inner {
    source: Arc<dyn EngineSource>,
    builtin: BuiltinEngine,
    config: ConfigHandle,
    events: EventBus,
    clock: Arc<dyn Clock>,
    /// Never held across an await.
    state: Mutex<State>,
    watcher: Mutex<Option<AbortHandle>>,
    /// The number of the last measurement that is done.
    measured: watch::Sender<u64>,
}

struct State {
    desired: EngineKind,
    /// The active engine when there is one. Each call takes its own reference,
    /// so one replaced meanwhile lives until its last call is done.
    loaded: Option<Arc<dyn LoadedEngine>>,
    transition: Option<Transition>,
    /// The task behind `transition`. It stays here after a permanent failure.
    task: Option<AbortHandle>,
    /// Which transition `task` belongs to. Aborting a task only takes effect at
    /// its next await, so it also has to find out that it was replaced.
    generation: u64,
    /// Failed attempts in a row.
    failures: u32,
    /// The cache is being deleted, so no download may start.
    removing: bool,
    /// The size of the cached engine when it was last measured. Measuring reads
    /// the disk, so nothing does that while it holds the state, and the events
    /// of a download repeat this.
    cache_bytes: Option<u64>,
    /// The number of the running measurement, and of the last one asked for,
    /// which is the next one when the cache changed since the running one began.
    /// There is never more than one at a time: on a disk that hangs, each holds
    /// a thread that nothing gives back.
    measuring: Option<u64>,
    measurements: u64,
}

impl State {
    fn active(&self) -> EngineKind {
        match self.loaded {
            Some(_) => EngineKind::Prowlarr,
            None => EngineKind::Builtin,
        }
    }

    /// Ends the running transition. What it still reports is ignored.
    fn cancel(&mut self) {
        self.generation += 1;
        self.transition = None;
        self.failures = 0;
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl CardigannEngines {
    pub fn new(
        source: Arc<dyn EngineSource>,
        builtin: BuiltinEngine,
        config: ConfigHandle,
        events: EventBus,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let state = Mutex::new(State {
            desired: desired(&config),
            loaded: None,
            transition: None,
            task: None,
            generation: 0,
            failures: 0,
            removing: false,
            cache_bytes: None,
            measuring: None,
            measurements: 0,
        });
        Self(Arc::new(Inner {
            source,
            builtin,
            config,
            events,
            clock,
            state,
            watcher: Mutex::default(),
            measured: watch::Sender::new(0),
        }))
    }

    /// Applies the setting now and on every change of the configuration. A
    /// second call does nothing.
    pub fn start(&self) {
        let mut watcher = lock(&self.0.watcher);
        if watcher.is_some() {
            return;
        }
        let config = self.0.config.current();
        if config
            .env_value(OLD_ENGINE_PATH_VAR)
            .is_some_and(|path| !path.is_empty())
        {
            tracing::warn!(
                "{OLD_ENGINE_PATH_VAR} is ignored. To use a Cardigann engine from a local file, \
                 set {ENGINE_PATH_VAR} to a compiled .cwasm file"
            );
        }
        // Before the setting is read, so no change is missed.
        let mut reloads = self.0.events.subscribe::<ConfigReloaded>();
        let mut cache_changes = self.0.source.cache_changes();
        self.request_measurement(true);
        self.reconcile();
        let engines = self.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    reload = reloads.recv() => match reload {
                        Err(RecvError::Closed) => return,
                        _ => engines.reconcile(),
                    },
                    Ok(()) = cache_changes.changed() => {
                        engines.request_measurement(true);
                    }
                }
            }
        });
        *watcher = Some(task.abort_handle());
    }

    /// Stops following the setting, and any download. The active engine keeps
    /// serving.
    pub fn stop(&self) {
        if let Some(watcher) = lock(&self.0.watcher).take() {
            watcher.abort();
        }
        self.state().cancel();
    }

    /// Makes the engine the setting names the active one: the built-in at once,
    /// Prowlarr's in the background. Does nothing when that is already so or
    /// under way. While library indexers are disabled nothing would use
    /// Prowlarr's, so the built-in one is active whatever the setting says.
    pub fn reconcile(&self) {
        // Dropped after the lock: this can free the engine.
        let _replaced = {
            let mut state = self.state();
            // Read under the lock. Before it, a caller that then had to wait for
            // another one would bring back what the setting was before that
            // one. Reading takes no lock and never waits.
            let desired = desired(&self.0.config);
            let chosen = std::mem::replace(&mut state.desired, desired) != desired;
            self.settle(&mut state, chosen)
        };
    }

    /// The engine that should be active.
    fn wanted(&self, state: &State) -> EngineKind {
        if cardigann_enabled(&self.0.config) {
            state.desired
        } else {
            EngineKind::Builtin
        }
    }

    /// `chosen` when the setting changed, which is published even when it
    /// changes nothing else.
    fn settle(&self, state: &mut State, chosen: bool) -> Option<Arc<dyn LoadedEngine>> {
        match self.wanted(state) {
            EngineKind::Builtin => {
                if state.loaded.is_none() && state.transition.is_none() {
                    if chosen {
                        self.publish(state);
                    }
                    return None;
                }
                state.cancel();
                let replaced = state.loaded.take();
                tracing::info!("Cardigann: using the built-in engine");
                self.publish(state);
                replaced
            }
            EngineKind::Prowlarr => {
                if state.loaded.is_none() && state.transition.is_none() {
                    state.transition = Some(Transition::new(TransitionState::Pending));
                    self.publish(state);
                }
                // While the cache is being deleted, the transition waits.
                if state.transition.is_some() && state.task.is_none() && !state.removing {
                    self.spawn_transition(state);
                }
                None
            }
        }
    }

    /// Repeats a failed attempt now, permanent failures included. Does nothing
    /// unless the transition failed.
    pub fn retry_now(&self) {
        let mut state = self.state();
        let failed = |transition: &Transition| transition.state == TransitionState::Failed;
        if !state.transition.as_ref().is_some_and(failed) {
            return;
        }
        let failures = state.failures;
        state.cancel();
        state.failures = failures;
        state.transition = Some(Transition::new(TransitionState::Pending));
        self.publish(&state);
        self.spawn_transition(&mut state);
    }

    /// Deletes the cached engine. A conflict unless the built-in engine is
    /// active and nothing is under way; an engine chosen during the deletion
    /// is downloaded after it.
    pub async fn remove_cache(&self) -> Result<(), IndexerError> {
        {
            let mut state = self.state();
            let builtin = self.wanted(&state) == EngineKind::Builtin && state.loaded.is_none();
            if !builtin || state.transition.is_some() || state.removing {
                return Err(IndexerError::Conflict(
                    "Switch to the built-in engine before removing the cached one".to_owned(),
                ));
            }
            state.removing = true;
        }
        let engines = self.clone();
        let removal = Removal(self.clone());
        // Runs to its end even when the caller stops waiting.
        let removed = tokio::spawn(async move {
            let deleted = spawn_blocking(move || removal.0.0.source.delete_cache()).await;
            engines.measure_cache().await;
            deleted
        });
        match removed.await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(error))) => Err(IndexerError::Internal(format!(
                "Could not delete the cached engine: {}",
                error.kind()
            ))),
            Ok(Err(_)) | Err(_) => Err(IndexerError::Internal(
                "Could not delete the cached engine".to_owned(),
            )),
        }
    }

    /// Looks up the size of the cached engine for [`Self::snapshot`], after
    /// whatever the caller did to the cache, and publishes it when it changed.
    pub async fn measure_cache(&self) {
        self.measurement(self.request_measurement(true)).await;
    }

    /// Returns the number of the measurement that answers this request. A
    /// running one does, unless the cache `changed` after it began: then
    /// another follows it, however many changes there were.
    fn request_measurement(&self, changed: bool) -> u64 {
        let mut state = self.state();
        if let Some(running) = state.measuring {
            if changed {
                state.measurements = running + 1;
            }
        } else {
            state.measurements += 1;
            state.measuring = Some(state.measurements);
            // In the background, so a slow disk holds up nothing.
            tokio::spawn(self.clone().run_measurements(state.measurements));
        }
        state.measurements
    }

    /// Waits until that measurement is done.
    async fn measurement(&self, number: u64) {
        let mut measured = self.0.measured.subscribe();
        // Only fails when the sender is gone, which `self` has.
        let _ = measured.wait_for(|done| *done >= number).await;
    }

    /// When the size cannot be told, the last one stays: "none" would take away
    /// the way to remove the engine.
    async fn run_measurements(self, mut number: u64) {
        loop {
            let source = self.0.source.clone();
            let measured = spawn_blocking(move || source.cache_bytes()).await;
            if let Ok(Err(error)) = &measured {
                // The kind alone, which cannot name the directory.
                let kind = error.kind();
                tracing::warn!(%kind, "Cardigann: could not read the cached engine's size");
            }
            let next = {
                let mut state = self.state();
                if let Ok(Ok(bytes)) = measured
                    && state.cache_bytes != bytes
                {
                    state.cache_bytes = bytes;
                    self.publish(&state);
                }
                state.measuring = Some(state.measurements).filter(|last| *last > number);
                state.measuring
            };
            self.measured_up_to(number);
            let Some(next) = next else {
                return;
            };
            number = next;
        }
    }

    /// Never goes back: the state is free by now, so a later measurement may have
    /// been here first.
    fn measured_up_to(&self, number: u64) {
        let forward = |done: &mut u64| {
            let later = number > *done;
            if later {
                *done = number;
            }
            later
        };
        self.0.measured.send_if_modified(forward);
    }

    /// The state with the size of the cached engine as it is now, or as last
    /// measured when the disk does not answer soon.
    pub async fn measured_snapshot(&self) -> CardigannEngineStatus {
        let number = self.request_measurement(false);
        // Goes on after that, and publishes what it finds.
        let _ = timeout(MEASURE_TIMEOUT, self.measurement(number)).await;
        self.snapshot()
    }

    /// The state now, with the size of the cached engine as last measured.
    pub fn snapshot(&self) -> CardigannEngineStatus {
        self.status_of(&self.state())
    }

    fn status_of(&self, state: &State) -> CardigannEngineStatus {
        let config = &self.0.config;
        let source = config.current().resolve_def(&CARDIGANN_ENGINE).source;
        CardigannEngineStatus {
            enabled: cardigann_enabled(config),
            locked: source == Source::Env,
            desired: state.desired,
            active: state.active(),
            cache_bytes: state.cache_bytes,
            transition: state.transition.clone(),
            verified_on: EngineSupport::bundled().verified_on,
        }
    }

    pub fn active(&self) -> EngineKind {
        self.state().active()
    }

    /// Searches with the engine that is active now, until `req.deadline`.
    pub async fn search(
        &self,
        req: EngineRequest<'_>,
        query: &str,
        opts: &SearchOptions,
    ) -> EngineRun<Vec<SearchResult>> {
        let loaded = self.loaded();
        let deadline = req.deadline;
        let engine = if loaded.is_some() {
            EngineKind::Prowlarr
        } else {
            EngineKind::Builtin
        };
        let run = async {
            if let Some(loaded) = loaded {
                return loaded.search(req, query, opts).await;
            }
            let now = self.0.clock.now();
            self.0.builtin.search(&req, query, opts, now).await
        };
        timeout_at(deadline, run).await.unwrap_or(EngineRun {
            engine,
            result: Err(IndexerError::Timeout("Timed out".to_owned())),
            promoted_link: None,
            flaresolverr_required: false,
            http_requests: None,
            network_ms: None,
            retry_after_ms: None,
            never_started: false,
        })
    }

    /// Searches for a health check.
    pub async fn probe(&self, req: EngineRequest<'_>, query: &str) -> EngineRun<Vec<SearchResult>> {
        if let Some(loaded) = self.loaded() {
            return loaded.search(req, query, &probe_options()).await;
        }
        let builtin = &self.0.builtin;
        let now = self.0.clock.now();
        builtin.probe(&builtin.net(), &req, query, now).await
    }

    /// Resolves the link of the release that `name` listed, with the engine
    /// that is active now. The built-in engine takes over when the other one
    /// breaks or is busy for too long, but not when the tracker refuses.
    ///
    /// An error means that nobody found out what the link leads to.
    pub async fn resolve_download(
        &self,
        name: &str,
        url: &str,
    ) -> Result<CardigannDownloadResolution, IndexerError> {
        if url.starts_with("magnet:") {
            return Ok(CardigannDownloadResolution::NotApplicable);
        }
        if let Some(loaded) = self.loaded()
            && let Some(resolution) = self.resolve_with(&*loaded, name, url).await?
        {
            return Ok(resolution);
        }
        self.0.builtin.resolve_download(name, url).await
    }

    /// `None` leaves it to the built-in engine.
    async fn resolve_with(
        &self,
        engine: &dyn LoadedEngine,
        name: &str,
        url: &str,
    ) -> Result<Option<CardigannDownloadResolution>, IndexerError> {
        let deadline = Instant::now() + CALL_TIMEOUT;
        let db = &self.0.builtin.db;
        let Some(model) = download::enabled_definition(db, name).await? else {
            return Ok(None);
        };
        // The built-in engine logs this, and has the link fetched as it is.
        let Ok(parsed) = parse_definition(&model.definition) else {
            return Ok(None);
        };
        // The engine sends the tracker's session to the link, and refuses
        // private addresses. Links to anywhere else come from Prowlarr, Jackett
        // or a feed that names the same tracker. The https form of a listed http
        // site counts: that is where its pages link to once it redirects there,
        // and the built-in engine would send no session.
        let own = scope::guest_origins(&parsed, &parse_config(&model));
        if !scope::allows(&own, url) {
            return Ok(None);
        }
        let request = EngineRequest {
            model: &model,
            parsed: &parsed,
            deadline,
        };
        let answer = timeout_at(deadline, engine.download(request, url)).await;
        Ok(match answer {
            Ok(Ok(resolved)) => Some(CardigannDownloadResolution::Resolved(resolved)),
            Ok(Err(GrabFailure::Engine(reason))) => {
                tracing::warn!(
                    indexer = %model.indexer_id,
                    "The Prowlarr engine could not grab, using the built-in one: {reason}"
                );
                None
            }
            Ok(Err(GrabFailure::Tracker(error))) => {
                Some(CardigannDownloadResolution::Failed(error))
            }
            Err(_) => Some(CardigannDownloadResolution::Failed(IndexerError::Timeout(
                "Timed out".to_owned(),
            ))),
        })
    }

    fn loaded(&self) -> Option<Arc<dyn LoadedEngine>> {
        self.state().loaded.clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.0.state)
    }

    /// Called with the lock held, so events arrive in the order of the changes.
    fn publish(&self, state: &State) {
        let event = CardigannEngineChanged(self.status_of(state));
        self.0.events.publish(event);
    }

    fn spawn_transition(&self, state: &mut State) {
        let transition = self.clone().run_transition(state.generation);
        state.task = Some(tokio::spawn(transition).abort_handle());
    }

    /// Tries until the engine is active, a failure is permanent, or another
    /// transition replaces this one.
    async fn run_transition(self, generation: u64) {
        loop {
            let attempt = catch_panic(self.attempt(generation)).await;
            let failed = match attempt {
                Ok(Ok(())) => return,
                Ok(Err(error)) => self.fail(
                    generation,
                    error.to_string(),
                    error.cause(),
                    error.permanent(),
                ),
                // Without this the switch would stay where it was for good,
                // with nothing to retry.
                Err(_) => self.fail(generation, PANICKED.to_owned(), None, false),
            };
            let Some(wait) = failed else {
                return;
            };
            sleep(wait).await;
            if !self.advance(generation, Transition::new(TransitionState::Pending)) {
                return;
            }
        }
    }

    /// Ends well when the engine is active, or when another transition replaced
    /// this one.
    async fn attempt(&self, generation: u64) -> Result<(), DeliveryError> {
        let published = Mutex::new(None);
        let progress = |bytes, total| self.progress(generation, &published, bytes, total);
        let path = self.0.source.deliver(&progress).await?;
        if !self.advance(generation, Transition::new(TransitionState::Loading)) {
            return Ok(());
        }
        let engine = self.0.source.load(&path).await?;
        self.cut_over(generation, engine);
        Ok(())
    }

    fn progress(
        &self,
        generation: u64,
        published: &Mutex<Option<Instant>>,
        bytes: u64,
        total: Option<u64>,
    ) {
        let mut state = self.state();
        if state.generation != generation {
            return;
        }
        state.transition = Some(Transition {
            bytes: Some(bytes),
            total,
            ..Transition::new(TransitionState::Downloading)
        });
        let mut published = lock(published);
        if published.is_none_or(|at| at.elapsed() >= PROGRESS_INTERVAL) {
            *published = Some(Instant::now());
            self.publish(&state);
        }
    }

    /// Whether `generation` is still the current transition.
    fn advance(&self, generation: u64, transition: Transition) -> bool {
        let mut state = self.state();
        if state.generation != generation {
            return false;
        }
        state.transition = Some(transition);
        self.publish(&state);
        true
    }

    fn cut_over(&self, generation: u64, engine: Arc<dyn LoadedEngine>) {
        let mut state = self.state();
        if state.generation != generation {
            return;
        }
        state.loaded = Some(engine);
        state.transition = None;
        state.task = None;
        state.failures = 0;
        tracing::info!("Cardigann: using the Prowlarr engine");
        self.publish(&state);
    }

    /// `error` is shown to people, `cause` only logged. Returns how long to
    /// wait before the next attempt, or `None` for no attempt.
    fn fail(
        &self,
        generation: u64,
        error: String,
        cause: Option<&str>,
        permanent: bool,
    ) -> Option<Duration> {
        let mut state = self.state();
        if state.generation != generation {
            return None;
        }
        let wait = (!permanent).then(|| retry_wait(state.failures));
        state.failures = state.failures.saturating_add(1);
        tracing::warn!(
            %error,
            cause,
            retry_in_seconds = wait.map(|wait| wait.as_secs()),
            "Cardigann: the Prowlarr engine is not available, the built-in one keeps serving"
        );
        let retry_at =
            wait.map(|wait| self.0.clock.now() + TimeDelta::seconds(wait.as_secs() as i64));
        state.transition = Some(Transition {
            error: Some(error),
            retry_at,
            ..Transition::new(TransitionState::Failed)
        });
        self.publish(&state);
        wait
    }
}

/// A deletion under way. Its end, a panic included, lets downloads start again
/// and starts the one that waited for it.
struct Removal(CardigannEngines);

impl Drop for Removal {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.removing = false;
        if state.transition.is_some() {
            self.0.settle(&mut state, false);
        }
    }
}

fn desired(config: &ConfigHandle) -> EngineKind {
    if configured_cardigann_engine(config) == EngineKind::Prowlarr.as_str() {
        EngineKind::Prowlarr
    } else {
        EngineKind::Builtin
    }
}

fn retry_wait(earlier_failures: u32) -> Duration {
    let factor = 2_u32.saturating_pow(earlier_failures);
    FIRST_RETRY.saturating_mul(factor).min(LONGEST_RETRY)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {

    use std::collections::HashMap;
    use std::thread;

    use mydia_config::{LoadOptions, load};
    use mydia_core::clock::SystemClock;
    use mydia_db::Backend;
    use mydia_db::harness::TestDb;
    use tokio::runtime::Runtime;

    use super::*;

    struct NoSource;

    #[async_trait]
    impl EngineSource for NoSource {
        async fn deliver(
            &self,
            _progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
        ) -> Result<PathBuf, DeliveryError> {
            std::future::pending().await
        }

        async fn load(&self, _path: &Path) -> Result<Arc<dyn LoadedEngine>, DeliveryError> {
            std::future::pending().await
        }

        fn cache_bytes(&self) -> io::Result<Option<u64>> {
            Ok(None)
        }

        fn cache_changes(&self) -> watch::Receiver<()> {
            watch::channel(()).1
        }

        fn delete_cache(&self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The next measurement can start as soon as one has let go of the state, and
    /// be the first to say that it is done. Whoever waits for it must not wait
    /// for yet another one.
    #[tokio::test]
    async fn a_measurement_that_reports_late_takes_nothing_back() {
        let dir = tempfile::tempdir().unwrap();
        let test_db = TestDb::migrated(Backend::Sqlite).await;
        let engines = engines(&dir.path().join("config.yml"), &test_db).await;
        engines.measured_up_to(2);
        engines.measured_up_to(1);
        let waiting = engines.measurement(2);
        timeout(Duration::from_secs(5), waiting).await.unwrap();
    }

    async fn engines(config_file: &Path, test_db: &TestDb) -> CardigannEngines {
        let opts = LoadOptions {
            config_file: config_file.to_owned(),
            env: HashMap::new(),
        };
        let db = test_db.db();
        let config = load(&opts, db).await.unwrap();
        let config = ConfigHandle::new(config, opts);
        CardigannEngines::new(
            Arc::new(NoSource),
            BuiltinEngine::new(db.clone(), config.clone()),
            config,
            EventBus::new(16),
            Arc::new(SystemClock),
        )
    }

    /// A caller that had to wait for another one must not bring back the
    /// setting from before that one.
    #[test]
    fn a_late_caller_applies_the_setting_as_it_is_by_then() {
        let runtime = Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.yml");
        let write = |engine: &str| {
            std::fs::write(&file, format!("cardigann:\n  engine: {engine}\n")).unwrap();
        };
        write("prowlarr");
        let test_db = runtime.block_on(TestDb::migrated(Backend::Sqlite));
        let engines = runtime.block_on(engines(&file, &test_db));
        assert_eq!(engines.snapshot().desired, EngineKind::Prowlarr);

        thread::scope(|scope| {
            let state = engines.state();
            let late = scope.spawn(|| {
                let _runtime = runtime.enter();
                engines.reconcile();
            });
            // Long enough to reach the lock. Being slower than that cannot
            // fail the test, only make it prove less.
            thread::sleep(Duration::from_millis(200));
            write("builtin");
            runtime
                .block_on(engines.0.config.reload(test_db.db()))
                .unwrap();
            drop(state);
            late.join().unwrap();
        });
        assert_eq!(engines.snapshot().desired, EngineKind::Builtin);
        assert_eq!(engines.snapshot().transition, None);
    }
}
