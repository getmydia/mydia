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
use mydia_cardigann_engine::{Guest, LoadError};
use mydia_config::ConfigHandle;
use mydia_core::auth::Role;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_events::{Audience, Event, EventBus};
use mydia_net::gate::AddressPolicy;
use mydia_net::{Client, Egress};
use mydia_settings::ConfigReloaded;
use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::{AbortHandle, spawn_blocking};
use tokio::time::{Instant, sleep, timeout_at};
use utoipa::ToSchema;

use super::prowlarr::{
    Artifact, Delivery, DeliveryError, EngineKind, EngineRequest, EngineRun, LoadedEngine,
    ProwlarrAdapter,
};
use super::session::SessionManager;
use crate::adapters::SearchOptions;
use crate::adapters::cardigann::{
    CardigannConfig, SearchOutcome, search_defined, search_defined_with_session,
};
use crate::definitions::configured_cardigann_engine;
use crate::error::IndexerError;
use crate::model::SearchResult;

/// How long a health check's probe or a grab may take, since nothing else
/// limits them.
pub const CALL_TIMEOUT: Duration = Duration::from_mins(2);

/// A compiled engine the operator put in place, for servers that cannot reach
/// GitHub.
const ENGINE_PATH_VAR: &str = "CARDIGANN_ENGINE_PATH";

/// What the Elixir server called its variable for a different kind of file.
const OLD_ENGINE_PATH_VAR: &str = "CARDIGANN_WASM_PATH";

/// Doubled after each failure in a row.
const FIRST_RETRY: Duration = Duration::from_secs(30);
const LONGEST_RETRY: Duration = Duration::from_mins(30);

/// A download reports every chunk. Watchers need no more than four a second.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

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

    /// What [`Self::delete_cache`] would free, or `None` when there is nothing
    /// to delete. Blocking.
    fn cache_bytes(&self) -> Option<u64>;

    /// Blocking.
    fn delete_cache(&self) -> io::Result<()>;
}

/// The published engine this build is pinned to.
pub struct ProwlarrSource {
    artifact: Result<Artifact, DeliveryError>,
    db: Db,
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    policy: AddressPolicy,
}

impl ProwlarrSource {
    pub fn new(
        artifact: Result<Artifact, DeliveryError>,
        db: Db,
        config: ConfigHandle,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            artifact,
            db,
            config,
            clock,
            policy: AddressPolicy::PublicOnly,
        }
    }

    /// Lets tests reach a tracker on this machine.
    #[doc(hidden)]
    #[must_use]
    pub fn with_address_policy(mut self, policy: AddressPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Built per use, so a changed proxy applies to the next download.
    fn delivery(&self) -> Result<Delivery, DeliveryError> {
        let artifact = self.artifact.clone()?;
        let config = self.config.current();
        let offline = config.env_value(ENGINE_PATH_VAR);
        let offline = offline.filter(|path| !path.is_empty()).map(PathBuf::from);
        let dir = config.data_root().join("cardigann");
        Ok(Delivery::new(Client::new(&config), artifact, dir, offline))
    }
}

#[async_trait]
impl EngineSource for ProwlarrSource {
    async fn deliver(
        &self,
        progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<PathBuf, DeliveryError> {
        self.delivery()?.ensure(progress).await
    }

    async fn load(&self, path: &Path) -> Result<Arc<dyn LoadedEngine>, DeliveryError> {
        let delivery = self.delivery()?;
        let artifact = self.artifact.clone()?;
        let path = path.to_owned();
        let guest = spawn_blocking(move || {
            let guest = Guest::load(&path, &artifact.sha256);
            if guest.is_ok() {
                delivery.prune();
            }
            guest.map_err(|error| match error {
                LoadError::Io(error) => DeliveryError::Write(error.to_string()),
                LoadError::ChecksumMismatch => DeliveryError::ChecksumMismatch(artifact.file_name),
                LoadError::Incompatible(reason) => DeliveryError::Incompatible(reason),
            })
        });
        let guest = guest
            .await
            .map_err(|_| DeliveryError::Write("loading it stopped".to_owned()))??;
        Ok(Arc::new(
            ProwlarrAdapter::new(
                guest,
                self.db.clone(),
                self.config.clone(),
                self.clock.clone(),
            )
            .with_address_policy(self.policy),
        ))
    }

    fn cache_bytes(&self) -> Option<u64> {
        self.delivery().ok()?.cache_bytes()
    }

    fn delete_cache(&self) -> io::Result<()> {
        self.delivery()
            .map_or(Ok(()), |delivery| delivery.delete_cache())
    }
}

/// Mydia's own engine.
#[derive(Clone)]
pub struct BuiltinEngine {
    db: Db,
    config: ConfigHandle,
}

impl BuiltinEngine {
    pub fn new(db: Db, config: ConfigHandle) -> Self {
        Self { db, config }
    }

    fn net(&self) -> Client {
        Client::for_category(Egress::Indexers, &self.config.current())
    }

    async fn search(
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
    /// to a logged-out visitor is not tried again. Ignores the deadline, since
    /// each of its requests has a limit of its own.
    pub(crate) async fn probe(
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
        let config = CardigannConfig::for_stored_definition(req.model, &self.config, cookies);
        let outcome = search_defined(net, req.parsed, &config, query, &probe_options()).await;
        builtin_run(outcome.map_err(|error| match error {
            IndexerError::AuthenticationFailed(text) => IndexerError::search_failed(text),
            error => error,
        }))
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

#[derive(Clone, PartialEq, Eq, Debug, Serialize, ToSchema)]
#[schema(as = CardigannEngineSnapshot)]
pub struct EngineSnapshot {
    pub desired: EngineKind,
    pub active: EngineKind,
    pub transition: Option<Transition>,
}

/// The chosen or active engine changed, or getting it ready moved on. Admins
/// only.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct CardigannEngineChanged(pub EngineSnapshot);

impl Event for CardigannEngineChanged {
    const TOPIC: &'static str = "indexers.cardigann_engine";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// Runs searches on the active engine, and follows the `cardigann.engine`
/// setting. Clones share everything. Nothing is downloaded before
/// [`Self::start`].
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
}

impl State {
    fn active(&self) -> EngineKind {
        match self.loaded {
            Some(_) => EngineKind::Prowlarr,
            None => EngineKind::Builtin,
        }
    }

    fn snapshot(&self) -> EngineSnapshot {
        EngineSnapshot {
            desired: self.desired,
            active: self.active(),
            transition: self.transition.clone(),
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
        });
        Self(Arc::new(Inner {
            source,
            builtin,
            config,
            events,
            clock,
            state,
            watcher: Mutex::default(),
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
        self.reconcile();
        let engines = self.clone();
        let task = tokio::spawn(async move {
            while !matches!(reloads.recv().await, Err(RecvError::Closed)) {
                engines.reconcile();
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
    /// under way.
    pub fn reconcile(&self) {
        let desired = desired(&self.0.config);
        // Dropped after the lock: this can free the engine.
        let _replaced = {
            let mut state = self.state();
            state.desired = desired;
            self.settle(&mut state)
        };
    }

    fn settle(&self, state: &mut State) -> Option<Arc<dyn LoadedEngine>> {
        match state.desired {
            EngineKind::Builtin => {
                if state.loaded.is_none() && state.transition.is_none() {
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
            let builtin = state.desired == EngineKind::Builtin && state.loaded.is_none();
            if !builtin || state.transition.is_some() || state.removing {
                return Err(IndexerError::Conflict(
                    "Switch to the built-in engine before removing the cached one".to_owned(),
                ));
            }
            state.removing = true;
        }
        let removal = Removal(self.clone());
        // Runs to its end even when the caller stops waiting.
        let deleted = spawn_blocking(move || removal.0.0.source.delete_cache()).await;
        match deleted {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(IndexerError::Internal(format!(
                "Could not delete the cached engine: {}",
                error.kind()
            ))),
            Err(_) => Err(IndexerError::Internal(
                "Could not delete the cached engine".to_owned(),
            )),
        }
    }

    /// The size of the cached engine, or `None` when there is none.
    pub async fn cache_bytes(&self) -> Option<u64> {
        let source = self.0.source.clone();
        spawn_blocking(move || source.cache_bytes())
            .await
            .unwrap_or_default()
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        self.state().snapshot()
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

    fn loaded(&self) -> Option<Arc<dyn LoadedEngine>> {
        self.state().loaded.clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.0.state)
    }

    /// Called with the lock held, so events arrive in the order of the changes.
    fn publish(&self, state: &State) {
        let event = CardigannEngineChanged(state.snapshot());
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
            let error = match self.attempt(generation).await {
                Ok(Some(engine)) => {
                    self.cut_over(generation, engine);
                    return;
                }
                Ok(None) => return,
                Err(error) => error,
            };
            let Some(wait) = self.fail(generation, &error) else {
                return;
            };
            sleep(wait).await;
            if !self.advance(generation, Transition::new(TransitionState::Pending)) {
                return;
            }
        }
    }

    /// `None` when another transition replaced this one.
    async fn attempt(
        &self,
        generation: u64,
    ) -> Result<Option<Arc<dyn LoadedEngine>>, DeliveryError> {
        let published = Mutex::new(None);
        let progress = |bytes, total| self.progress(generation, &published, bytes, total);
        let path = self.0.source.deliver(&progress).await?;
        if !self.advance(generation, Transition::new(TransitionState::Loading)) {
            return Ok(None);
        }
        self.0.source.load(&path).await.map(Some)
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

    /// How long to wait before the next attempt, or `None` for no attempt.
    fn fail(&self, generation: u64, error: &DeliveryError) -> Option<Duration> {
        let mut state = self.state();
        if state.generation != generation {
            return None;
        }
        let wait = (!error.permanent()).then(|| retry_wait(state.failures));
        state.failures = state.failures.saturating_add(1);
        tracing::warn!(
            %error,
            retry_in_seconds = wait.map(|wait| wait.as_secs()),
            "Cardigann: the Prowlarr engine is not available, the built-in one keeps serving"
        );
        let retry_at =
            wait.map(|wait| self.0.clock.now() + TimeDelta::seconds(wait.as_secs() as i64));
        state.transition = Some(Transition {
            error: Some(error.to_string()),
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
            self.0.settle(&mut state);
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
