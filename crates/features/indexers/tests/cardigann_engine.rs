//! Switching between the Cardigann engines while the server runs, and what
//! searches and health checks do with the active one. Prowlarr's engine is a
//! fake here, stepped by the test; `prowlarr_adapter.rs` covers the real one,
//! and `cardigann_engine_api.rs` the routes.
//!
//! The switching tests pause tokio's clock, and let it run during database and
//! network work, whose own timeouts would fire otherwise.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::future::poll_fn;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use async_trait::async_trait;
use chrono::TimeDelta;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::Clock as _;
use mydia_db::Backend;
use mydia_db::harness::backends;
use mydia_events::EventBus;
use mydia_indexers::adapters::SearchOptions;
use mydia_indexers::admin::CardigannEngineStatus;
use mydia_indexers::cardigann::engine::{
    BuiltinEngine, CardigannEngineChanged, CardigannEngines, EngineSource, Transition,
    TransitionState,
};
use mydia_indexers::cardigann::parse_definition;
use mydia_indexers::cardigann::prowlarr::{
    Artifact, DeliveryError, EngineKind, EngineRequest, EngineRun, GrabFailure, LoadedEngine,
    ProwlarrSource,
};
use mydia_indexers::cardigann::support::EngineSupport;
use mydia_indexers::configs::TrackerRuleInput;
use mydia_indexers::download::{CardigannDownloadResolution, ResolvedDownload};
use mydia_indexers::entities::{cardigann_definitions, indexer_search_events};
use mydia_indexers::error::IndexerError;
use mydia_indexers::model::SearchResult;
use mydia_indexers::service::{IndexersService, SearchAllOptions, SearchAllResult};
use mydia_indexers::settings::CARDIGANN_ENGINE;
use mydia_net::NetworkMeter;
use mydia_net::gate::AddressPolicy;
use mydia_settings::Settings;
use mydia_system::hooks::IndexerMetricsSource as _;
use sea_orm::{
    ActiveModelTrait as _, ConnectionTrait as _, EntityTrait as _, Set, TransactionTrait as _,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{Notify, watch};
use tokio::time::Instant;

use crate::cardigann_guest::{guest_file, sha256_of};
use crate::common::{Env, FakeServer, alone, capture_logs, insert_definition, test_env};

const LANTERN: &str = include_str!("fixtures/cardigann_wasm/lantern-public.yml");
const LANTERN_ROWS: &str = include_str!("fixtures/cardigann_wasm/lantern-search.html");
pub(crate) const MB: u64 = 1024 * 1024;

/// What the source does next.
pub(crate) enum Step {
    Progress(u64, Option<u64>),
    Delivered,
    Loaded(Arc<FakeEngine>),
    Fail(DeliveryError),
    Panic,
    /// Runs a function, then goes on to the next step without waiting.
    Then(Box<dyn FnOnce() + Send>, Box<Step>),
}

pub(crate) struct FakeSource {
    steps: tokio::sync::Mutex<UnboundedReceiver<Step>>,
    deliveries: AtomicUsize,
    loads: AtomicUsize,
    /// Deliveries dropped before they were done.
    cancelled: Arc<AtomicUsize>,
    pub(crate) deletions: AtomicUsize,
    /// The size of the cached engine. Only tests put one there.
    pub(crate) cached: Mutex<Option<u64>>,
    /// How often that size was looked up.
    measurements: AtomicUsize,
    /// While this is set, looking it up waits for the sender to be dropped.
    pub(crate) finish_measuring: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    cache_changed: watch::Sender<()>,
    /// A deletion waits for this when it is set.
    finish_deleting: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl FakeSource {
    fn new() -> (Arc<Self>, UnboundedSender<Step>) {
        let (sender, steps) = unbounded_channel();
        let source = Self {
            steps: tokio::sync::Mutex::new(steps),
            deliveries: AtomicUsize::new(0),
            loads: AtomicUsize::new(0),
            cancelled: Arc::default(),
            deletions: AtomicUsize::new(0),
            cached: Mutex::default(),
            measurements: AtomicUsize::new(0),
            finish_measuring: Mutex::default(),
            cache_changed: watch::Sender::new(()),
            finish_deleting: Mutex::default(),
        };
        (Arc::new(source), sender)
    }

    pub(crate) fn deliveries(&self) -> usize {
        self.deliveries.load(Ordering::SeqCst)
    }

    async fn step(&self) -> Step {
        let mut step = self.steps.lock().await.recv().await.unwrap();
        while let Step::Then(run, next) = step {
            run();
            step = *next;
        }
        assert!(!matches!(step, Step::Panic), "secret {}", "detail");
        step
    }
}

struct Unfinished(Arc<AtomicUsize>, bool);

impl Drop for Unfinished {
    fn drop(&mut self) {
        if self.1 {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[async_trait]
impl EngineSource for FakeSource {
    async fn deliver(
        &self,
        progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<PathBuf, DeliveryError> {
        self.deliveries.fetch_add(1, Ordering::SeqCst);
        let mut unfinished = Unfinished(self.cancelled.clone(), true);
        let delivered = loop {
            match self.step().await {
                Step::Progress(bytes, total) => progress(bytes, total),
                Step::Delivered => break Ok(PathBuf::from("engine")),
                Step::Fail(error) => break Err(error),
                Step::Loaded(_) | Step::Panic | Step::Then(..) => panic!("nothing was delivered"),
            }
        };
        unfinished.1 = false;
        delivered
    }

    async fn load(&self, path: &Path) -> Result<Arc<dyn LoadedEngine>, DeliveryError> {
        assert_eq!(path, Path::new("engine"));
        self.loads.fetch_add(1, Ordering::SeqCst);
        match self.step().await {
            Step::Loaded(engine) => Ok(engine),
            Step::Fail(error) => Err(error),
            Step::Progress(..) | Step::Delivered | Step::Panic | Step::Then(..) => {
                panic!("already delivered")
            }
        }
    }

    fn cache_bytes(&self) -> io::Result<Option<u64>> {
        self.measurements.fetch_add(1, Ordering::SeqCst);
        if let Some(finish) = &*self.finish_measuring.lock().unwrap() {
            let _ = finish.recv();
        }
        Ok(*self.cached.lock().unwrap())
    }

    fn cache_changes(&self) -> watch::Receiver<()> {
        self.cache_changed.subscribe()
    }

    fn delete_cache(&self) -> io::Result<()> {
        self.deletions.fetch_add(1, Ordering::SeqCst);
        if let Some(finish) = self.finish_deleting.lock().unwrap().take() {
            finish.recv().unwrap();
        }
        *self.cached.lock().unwrap() = None;
        Ok(())
    }
}

/// A search the engine was asked for.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    query: String,
    interactive: bool,
    left: Duration,
}

type Answer = Box<dyn Fn() -> EngineRun<Vec<SearchResult>> + Send + Sync>;
type Grab = Box<dyn Fn() -> Result<ResolvedDownload, GrabFailure> + Send + Sync>;

pub(crate) struct FakeEngine {
    answer: Answer,
    grab: Grab,
    /// The links it was asked to grab, and the time it had for each.
    grabbed: Arc<Mutex<Vec<(String, Duration)>>>,
    /// Calls wait for this when it is set.
    gate: Option<Arc<Notify>>,
    seen: Arc<Mutex<Vec<Seen>>>,
    dropped: Arc<AtomicBool>,
}

impl FakeEngine {
    fn new(answer: impl Fn() -> EngineRun<Vec<SearchResult>> + Send + Sync + 'static) -> Self {
        Self {
            answer: Box::new(answer),
            grab: Box::new(|| panic!("this test does not grab")),
            grabbed: Arc::default(),
            gate: None,
            seen: Arc::default(),
            dropped: Arc::default(),
        }
    }

    pub(crate) fn empty() -> Self {
        Self::new(|| run(Ok(Vec::new())))
    }

    fn grabbing(
        grab: impl Fn() -> Result<ResolvedDownload, GrabFailure> + Send + Sync + 'static,
    ) -> Self {
        let mut engine = Self::empty();
        engine.grab = Box::new(grab);
        engine
    }
}

impl Drop for FakeEngine {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl LoadedEngine for FakeEngine {
    async fn search(
        &self,
        req: EngineRequest<'_>,
        query: &str,
        opts: &SearchOptions,
    ) -> EngineRun<Vec<SearchResult>> {
        self.seen.lock().unwrap().push(Seen {
            query: query.to_owned(),
            interactive: opts.interactive,
            left: req.deadline - Instant::now(),
        });
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        (self.answer)()
    }

    async fn download(
        &self,
        req: EngineRequest<'_>,
        url: &str,
    ) -> Result<ResolvedDownload, GrabFailure> {
        let left = req.deadline - Instant::now();
        self.grabbed.lock().unwrap().push((url.to_owned(), left));
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        (self.grab)()
    }
}

fn run(result: Result<Vec<SearchResult>, IndexerError>) -> EngineRun<Vec<SearchResult>> {
    EngineRun {
        engine: EngineKind::Prowlarr,
        result,
        promoted_link: None,
        flaresolverr_required: false,
        http_requests: Some(3),
        network_ms: Some(420),
        retry_after_ms: None,
        never_started: false,
    }
}

/// Answers 429. The wait is only in what the engine measured, as when a login
/// was refused before the search.
fn limited_engine() -> FakeEngine {
    FakeEngine::new(|| EngineRun {
        retry_after_ms: Some(900_000),
        ..run(Err(IndexerError::rate_limited(
            "Rate limit exceeded",
            None,
            None,
            None,
        )))
    })
}

pub(crate) struct Bench {
    pub(crate) env: Env,
    pub(crate) source: Arc<FakeSource>,
    steps: UnboundedSender<Step>,
    pub(crate) engines: CardigannEngines,
    pub(crate) events: EventBus,
}

impl Bench {
    pub(crate) async fn new(backend: Backend, vars: &[(&str, &str)]) -> Self {
        let env = test_env(backend, vars, "").await;
        let (source, steps) = FakeSource::new();
        let events = EventBus::new(4096);
        let engines = CardigannEngines::new(
            source.clone(),
            BuiltinEngine::new(env.db.db().clone(), env.config.clone()),
            env.config.clone(),
            events.clone(),
            env.clock.clone(),
        );
        Self {
            env,
            source,
            steps,
            engines,
            events,
        }
    }

    /// With the clock paused, and Prowlarr chosen and on its way.
    async fn switching() -> Self {
        let bench = Self::new(Backend::Sqlite, &[]).await;
        bench.save("prowlarr").await;
        tokio::time::pause();
        bench.engines.start();
        settle().await;
        assert_eq!(bench.source.deliveries(), 1);
        bench
    }

    /// With the real source for `artifact`.
    pub(crate) fn with_artifact(mut self, artifact: Artifact) -> Self {
        let (db, config) = (self.env.db.db().clone(), self.env.config.clone());
        let clock = self.env.clock.clone();
        let source = ProwlarrSource::new(Ok(artifact), db.clone(), config.clone(), clock.clone())
            .with_address_policy(AddressPolicy::Approved);
        let builtin = BuiltinEngine::new(db, config.clone());
        let events = self.events.clone();
        self.engines = CardigannEngines::new(Arc::new(source), builtin, config, events, clock);
        self
    }

    /// With `engine` active.
    async fn active(backend: Backend, engine: FakeEngine) -> Self {
        let bench = Self::new(backend, &[("CARDIGANN_ENGINE", "prowlarr")]).await;
        bench.engines.reconcile();
        bench.step(Step::Delivered).await;
        bench.step(Step::Loaded(Arc::new(engine))).await;
        assert_eq!(bench.engines.active(), EngineKind::Prowlarr);
        bench
    }

    pub(crate) async fn step(&self, step: Step) {
        self.steps.send(step).unwrap();
        settle().await;
    }

    /// Saves the setting as the settings page does.
    pub(crate) async fn save(&self, engine: &str) {
        save(&self.env, &self.env.config, &self.events, engine).await;
    }

    /// [`Self::save`] while the clock is paused.
    async fn choose(&self, engine: &str) {
        tokio::time::resume();
        self.save(engine).await;
        tokio::time::pause();
        settle().await;
    }

    fn transition(&self) -> Transition {
        self.engines.snapshot().transition.unwrap()
    }

    /// Seconds until the next attempt.
    fn retry_in(&self) -> Option<i64> {
        let transition = self.transition();
        assert_eq!(transition.state, TransitionState::Failed);
        assert_eq!(self.engines.active(), EngineKind::Builtin);
        let wait = transition.retry_at? - self.env.clock.now();
        Some(wait.num_seconds())
    }

    pub(crate) fn service(&self) -> IndexersService {
        IndexersService::new(
            self.env.db.db().clone(),
            self.env.config.clone(),
            self.env.clock.clone(),
            self.events.clone(),
        )
        .with_cardigann_engines(self.engines.clone())
    }

    async fn insert(&self, base: &str) -> cardigann_definitions::Model {
        let yaml = LANTERN
            .lines()
            .map(|line| {
                if line.trim_start().starts_with("- https://") {
                    format!("  - {base}/")
                } else {
                    line.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        insert_definition(&self.env, &yaml, None, None).await
    }

    async fn reload(&self, model: &cardigann_definitions::Model) -> cardigann_definitions::Model {
        cardigann_definitions::Entity::find_by_id(model.id)
            .one(self.env.db.db().conn())
            .await
            .unwrap()
            .unwrap()
    }

    async fn search_events(&self) -> Vec<indexer_search_events::Model> {
        indexer_search_events::Entity::find()
            .all(self.env.db.db().conn())
            .await
            .unwrap()
    }
}

/// `(engine, kind, outcome, calls)` of every indexer call the metrics count.
fn counted(service: &IndexersService) -> Vec<(String, String, String, u64)> {
    let calls = service.indexer_calls();
    let durations: u64 = calls.durations.values().map(|series| series.count).sum();
    assert_eq!(durations, calls.totals.values().sum::<u64>());
    calls
        .totals
        .into_iter()
        .map(|((labels, outcome), count)| (labels.engine, labels.kind, outcome, count))
        .collect()
}

async fn save(env: &Env, config: &ConfigHandle, events: &EventBus, engine: &str) {
    let registry = SettingsRegistry::new(vec![CARDIGANN_ENGINE]).unwrap();
    Settings::new(
        env.db.db().clone(),
        config.clone(),
        Arc::new(registry),
        events.clone(),
        env.clock.clone(),
    )
    .put_legacy("cardigann.engine", engine, None, "cardigann")
    .await
    .unwrap();
}

/// Lets every task run until it waits for something.
pub(crate) async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

/// A little more than `seconds`, since tokio rounds its timers up to the next
/// millisecond.
async fn advance(seconds: u64) {
    tokio::time::advance(Duration::from_secs(seconds) + Duration::from_millis(2)).await;
    settle().await;
}

pub(crate) fn offline() -> Step {
    Step::Fail(DeliveryError::Unreachable("connection refused".to_owned()))
}

fn in_state(state: TransitionState) -> Transition {
    Transition {
        state,
        bytes: None,
        total: None,
        error: None,
        retry_at: None,
    }
}

/// The status without a transition, a lock or a cached engine.
fn idle(desired: EngineKind, active: EngineKind) -> CardigannEngineStatus {
    CardigannEngineStatus {
        enabled: true,
        locked: false,
        desired,
        active,
        cache_bytes: None,
        transition: None,
        verified_on: EngineSupport::bundled().verified_on,
    }
}

pub(crate) fn artifact(base: &str, sha256: String) -> Artifact {
    Artifact {
        file_name: "cardigann-new-linux-x86_64.cwasm".to_owned(),
        url: format!("{base}/engine.gz"),
        sha256,
    }
}

pub(crate) async fn tracker(status: u16) -> FakeServer {
    FakeServer::start(FakeServer::handler(move |_| {
        FakeServer::text(status, LANTERN_ROWS)
    }))
    .await
}

pub(crate) fn requests(server: &FakeServer) -> usize {
    server.requests.lock().unwrap().len()
}

async fn search(service: &IndexersService) -> SearchAllResult {
    let opts = SearchAllOptions::default();
    service.search_all("harbor", &opts).await.unwrap()
}

/// Searches with the active engine, outside the service.
async fn direct(
    engines: &CardigannEngines,
    model: &cardigann_definitions::Model,
    limit: Duration,
) -> EngineRun<Vec<SearchResult>> {
    let parsed = parse_definition(&model.definition).unwrap();
    let request = EngineRequest {
        model,
        parsed: &parsed,
        deadline: Instant::now() + limit,
    };
    engines
        .search(request, "harbor", &SearchOptions::default())
        .await
}

#[tokio::test]
async fn boots_on_the_builtin_engine_without_waiting() {
    let bench = Bench::switching().await;
    let snapshot = bench.engines.snapshot();
    assert_eq!(
        snapshot,
        CardigannEngineStatus {
            transition: Some(in_state(TransitionState::Pending)),
            ..idle(EngineKind::Prowlarr, EngineKind::Builtin)
        }
    );
    assert_eq!(
        serde_json::to_value(snapshot).unwrap()["transition"]["state"],
        "pending"
    );
}

#[tokio::test]
async fn the_default_downloads_nothing() {
    let bench = Bench::new(Backend::Sqlite, &[]).await;
    bench.engines.start();
    bench.engines.retry_now();
    settle().await;
    assert_eq!(bench.source.deliveries(), 0);
    let snapshot = bench.engines.snapshot();
    assert_eq!(snapshot.desired, EngineKind::Builtin);
    assert_eq!(snapshot.transition, None);
}

#[tokio::test]
async fn the_default_leaves_the_network_and_the_disk_alone() {
    let root = tempfile::tempdir().unwrap();
    let vars = [("MYDIA_DATA_DIR", root.path().to_str().unwrap())];
    let server = tracker(404).await;
    let bench = Bench::new(Backend::Sqlite, &vars).await;
    let bench = bench.with_artifact(artifact(&server.base, "0".repeat(64)));
    bench.engines.start();
    bench.engines.reconcile();
    bench.engines.retry_now();
    // Enough for a request to a server on this machine.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(requests(&server), 0);
    assert!(!root.path().join("cardigann").exists());
    assert_eq!(bench.engines.snapshot().transition, None);
}

#[tokio::test]
async fn nothing_is_downloaded_before_the_start() {
    let bench = Bench::new(Backend::Sqlite, &[("CARDIGANN_ENGINE", "prowlarr")]).await;
    settle().await;
    assert_eq!(bench.source.deliveries(), 0);
    assert_eq!(bench.engines.active(), EngineKind::Builtin);
}

#[tokio::test]
async fn cuts_over_only_once_loaded() {
    let bench = Bench::switching().await;
    let mut events = bench.events.subscribe::<CardigannEngineChanged>();
    bench.step(Step::Progress(3 * MB, Some(28 * MB))).await;
    let downloading = Transition {
        bytes: Some(3 * MB),
        total: Some(28 * MB),
        ..in_state(TransitionState::Downloading)
    };
    assert_eq!(bench.transition(), downloading);
    assert_eq!(bench.engines.active(), EngineKind::Builtin);

    bench.step(Step::Delivered).await;
    assert_eq!(bench.transition(), in_state(TransitionState::Loading));
    assert_eq!(bench.engines.active(), EngineKind::Builtin);

    bench
        .step(Step::Loaded(Arc::new(FakeEngine::empty())))
        .await;
    let done = idle(EngineKind::Prowlarr, EngineKind::Prowlarr);
    assert_eq!(bench.engines.snapshot(), done);
    assert_eq!(bench.source.loads.load(Ordering::SeqCst), 1);

    let mut published = Vec::new();
    while let Ok(CardigannEngineChanged(snapshot)) = events.try_recv() {
        published.push(snapshot);
    }
    let states: Vec<_> = published
        .iter()
        .map(|snapshot| snapshot.transition.clone())
        .collect();
    let loading = in_state(TransitionState::Loading);
    assert_eq!(states, [Some(downloading), Some(loading), None]);
    assert_eq!(published.last(), Some(&done));

    // A change of some other setting starts nothing over.
    bench.engines.reconcile();
    settle().await;
    assert_eq!(bench.source.deliveries(), 1);
}

#[tokio::test]
async fn progress_events_are_limited() {
    let bench = Bench::switching().await;
    let mut events = bench.events.subscribe::<CardigannEngineChanged>();
    for chunk in 1..=100 {
        bench.step(Step::Progress(chunk * MB, None)).await;
        tokio::time::advance(Duration::from_millis(10)).await;
    }
    // Each lookup of the cached size reads the disk.
    let measurements = bench.source.measurements.load(Ordering::SeqCst);
    assert!(measurements <= 1, "{measurements}");
    // The snapshot is never behind.
    assert_eq!(bench.transition().bytes, Some(100 * MB));
    bench.step(Step::Delivered).await;
    let mut published = Vec::new();
    while let Ok(CardigannEngineChanged(snapshot)) = events.try_recv() {
        published.push(snapshot.transition.unwrap().state);
    }
    assert_eq!(published.pop(), Some(TransitionState::Loading));
    assert!((3..=5).contains(&published.len()), "{published:?}");
}

#[tokio::test]
async fn network_failures_back_off() {
    let bench = Bench::switching().await;
    tokio::time::resume();
    let server = tracker(200).await;
    let model = bench.insert(&server.base).await;
    tokio::time::pause();
    let waits = [30, 60, 120, 240, 480, 960, 1800, 1800];
    for (failures, wait) in (1..).zip(waits) {
        bench.step(offline()).await;
        assert_eq!(bench.retry_in(), i64::try_from(wait).ok());
        assert_eq!(
            bench.transition().error.as_deref(),
            Some("The server that has the Prowlarr-based engine could not be reached.")
        );
        tokio::time::resume();
        let run = direct(&bench.engines, &model, Duration::from_mins(1)).await;
        tokio::time::pause();
        assert_eq!(run.engine, EngineKind::Builtin);
        assert_eq!(run.result.unwrap().len(), 2);

        assert_eq!(bench.source.deliveries(), failures);
        // The searches let some real time pass, so stop well short.
        advance(wait - 10).await;
        assert_eq!(bench.source.deliveries(), failures);
        advance(10).await;
        assert_eq!(bench.source.deliveries(), failures + 1);
        assert_eq!(bench.transition(), in_state(TransitionState::Pending));
    }

    // A success starts the count over.
    bench.step(Step::Delivered).await;
    bench
        .step(Step::Loaded(Arc::new(FakeEngine::empty())))
        .await;
    bench.choose("builtin").await;
    bench.choose("prowlarr").await;
    bench.step(offline()).await;
    assert_eq!(bench.retry_in(), Some(30));
}

#[tokio::test]
async fn the_technical_cause_goes_to_the_log() {
    let bench = Bench::switching().await;
    let ((), log) = capture_logs(bench.step(offline())).await;
    assert!(log.contains("could not be reached"), "{log}");
    assert!(log.contains("connection refused"), "{log}");
}

#[tokio::test]
async fn write_failures_are_shown_and_retried() {
    let bench = Bench::switching().await;
    let full = || Step::Fail(DeliveryError::Write("no space left on device".to_owned()));
    bench.step(full()).await;
    assert_eq!(bench.retry_in(), Some(30));
    let error = bench.transition().error.unwrap();
    assert!(error.contains("no space left on device"), "{error}");

    // The same goes for a file that cannot be read back.
    advance(30).await;
    bench.step(Step::Delivered).await;
    bench.step(full()).await;
    assert_eq!(bench.retry_in(), Some(60));
    advance(59).await;
    assert_eq!(bench.source.deliveries(), 2);
    advance(1).await;
    assert_eq!(bench.source.deliveries(), 3);
}

#[tokio::test]
async fn permanent_failures_wait_for_a_person() {
    let bench = Bench::switching().await;
    let errors = [
        DeliveryError::NoPin,
        DeliveryError::UnsupportedPlatform("riscv64".to_owned()),
        DeliveryError::ChecksumMismatch("cardigann-new.cwasm".to_owned()),
        DeliveryError::Incompatible("wrong wasmtime".to_owned()),
    ];
    for (attempts, error) in (1..).zip(errors) {
        // Only loading can find that a file does not run here.
        if matches!(error, DeliveryError::Incompatible(_)) {
            bench.step(Step::Delivered).await;
        }
        let text = error.to_string();
        bench.step(Step::Fail(error)).await;
        assert_eq!(bench.retry_in(), None);
        assert_eq!(bench.transition().error, Some(text));

        advance(3600).await;
        bench.engines.reconcile();
        settle().await;
        assert_eq!(bench.source.deliveries(), attempts);

        bench.engines.retry_now();
        settle().await;
        assert_eq!(bench.source.deliveries(), attempts + 1);
        assert_eq!(bench.transition(), in_state(TransitionState::Pending));
        // Nothing failed now, so there is nothing to repeat.
        bench.engines.retry_now();
        settle().await;
        assert_eq!(bench.source.deliveries(), attempts + 1);
    }
}

#[tokio::test]
async fn a_panic_is_a_failure_like_any_other() {
    let bench = Bench::switching().await;
    let text = "Getting the Prowlarr-based engine ready failed unexpectedly.";
    bench.step(Step::Panic).await;
    assert_eq!(bench.retry_in(), Some(30));
    assert_eq!(bench.transition().error.as_deref(), Some(text));

    advance(30).await;
    assert_eq!(bench.source.deliveries(), 2);
    bench.step(Step::Delivered).await;
    bench.step(Step::Panic).await;
    assert_eq!(bench.retry_in(), Some(60));
    assert_eq!(bench.transition().error.as_deref(), Some(text));

    bench.engines.retry_now();
    settle().await;
    assert_eq!(bench.source.deliveries(), 3);
    bench.step(Step::Panic).await;
    bench.choose("builtin").await;
    assert_eq!(bench.engines.snapshot().transition, None);
    bench.choose("prowlarr").await;
    bench.step(Step::Delivered).await;
    bench
        .step(Step::Loaded(Arc::new(FakeEngine::empty())))
        .await;
    assert_eq!(bench.engines.active(), EngineKind::Prowlarr);
}

#[tokio::test]
async fn retrying_now_replaces_the_wait() {
    let bench = Bench::switching().await;
    bench.step(offline()).await;
    bench.engines.retry_now();
    settle().await;
    assert_eq!(bench.source.deliveries(), 2);
    advance(40).await;
    assert_eq!(bench.source.deliveries(), 2);
    // Still failing, so the waits keep growing.
    bench.step(offline()).await;
    assert_eq!(bench.retry_in(), Some(60));
}

#[tokio::test]
async fn switching_back_mid_download_cancels_it() {
    let bench = Bench::switching().await;
    bench.step(Step::Progress(MB, None)).await;
    bench.choose("builtin").await;
    assert_eq!(bench.source.cancelled.load(Ordering::SeqCst), 1);
    let snapshot = bench.engines.snapshot();
    assert_eq!(snapshot.desired, EngineKind::Builtin);
    assert_eq!(snapshot.transition, None);
    advance(7200).await;
    assert_eq!(bench.source.deliveries(), 1);

    // During the load too, and the next switch starts from the beginning.
    bench.choose("prowlarr").await;
    bench.step(Step::Delivered).await;
    assert_eq!(bench.transition().state, TransitionState::Loading);
    bench.choose("builtin").await;
    bench.choose("prowlarr").await;
    assert_eq!(bench.source.deliveries(), 3);
    assert_eq!(bench.transition(), in_state(TransitionState::Pending));
}

/// Aborting a task only works at its next await. What one reports before that,
/// about a switch that was undone, must not count.
#[tokio::test]
async fn an_undone_switch_reports_nothing_more() {
    /// Undoes a switch that got `before`, right before the source goes on to
    /// `last`. Neither the source nor the switcher waits in between.
    async fn undo(before: Vec<Step>, last: Step) -> Bench {
        let bench = Bench::new(Backend::Sqlite, &[]).await;
        bench.save("prowlarr").await;
        bench.engines.reconcile();
        settle().await;
        for step in before {
            bench.step(step).await;
        }
        assert!(bench.engines.snapshot().transition.is_some());
        // Not applied yet, since nothing here watches the setting.
        bench.save("builtin").await;
        assert_eq!(bench.engines.snapshot().desired, EngineKind::Prowlarr);
        let mut events = bench.events.subscribe::<CardigannEngineChanged>();
        let engines = bench.engines.clone();
        let undo = Box::new(move || engines.reconcile());
        bench.step(Step::Then(undo, Box::new(last))).await;
        let undone = idle(EngineKind::Builtin, EngineKind::Builtin);
        assert_eq!(bench.engines.snapshot(), undone);
        assert_eq!(events.try_recv().unwrap(), CardigannEngineChanged(undone));
        assert!(events.try_recv().is_err());
        bench
    }

    undo(vec![], Step::Progress(MB, None)).await;
    let bench = undo(vec![], Step::Delivered).await;
    assert_eq!(bench.source.loads.load(Ordering::SeqCst), 0);
    undo(vec![], offline()).await;
    undo(
        vec![Step::Delivered],
        Step::Fail(DeliveryError::Incompatible("wrong wasmtime".to_owned())),
    )
    .await;
    let engine = FakeEngine::empty();
    let dropped = engine.dropped.clone();
    undo(vec![Step::Delivered], Step::Loaded(Arc::new(engine))).await;
    assert!(dropped.load(Ordering::SeqCst));
}

#[tokio::test]
async fn switching_back_lets_running_calls_finish() {
    let mut engine = FakeEngine::empty();
    let gate = Arc::new(Notify::new());
    engine.gate = Some(gate.clone());
    let (seen, dropped) = (engine.seen.clone(), engine.dropped.clone());
    let bench = Bench::new(Backend::Sqlite, &[]).await;
    bench.save("prowlarr").await;
    let model = bench.insert("http://127.0.0.1:9").await;
    bench.engines.start();
    settle().await;
    bench.step(Step::Delivered).await;
    bench.step(Step::Loaded(Arc::new(engine))).await;

    let engines = bench.engines.clone();
    let call = tokio::spawn(async move { direct(&engines, &model, Duration::from_mins(1)).await });
    settle().await;
    assert_eq!(seen.lock().unwrap().len(), 1);
    bench.save("builtin").await;
    settle().await;
    assert_eq!(bench.engines.active(), EngineKind::Builtin);
    assert!(!dropped.load(Ordering::SeqCst));

    gate.notify_one();
    let run = call.await.unwrap();
    assert_eq!(run.engine, EngineKind::Prowlarr);
    assert_eq!(run.result, Ok(Vec::new()));
    assert!(dropped.load(Ordering::SeqCst));
}

#[tokio::test]
async fn stopping_ends_the_download_and_the_watching() {
    let bench = Bench::switching().await;
    bench.engines.stop();
    settle().await;
    assert_eq!(bench.source.cancelled.load(Ordering::SeqCst), 1);
    bench.choose("prowlarr").await;
    advance(3600).await;
    assert_eq!(bench.source.deliveries(), 1);
}

#[tokio::test]
async fn the_cache_is_only_removed_when_idle() {
    let bench = Bench::switching().await;
    let conflict = async || {
        let error = bench.engines.remove_cache().await.unwrap_err();
        assert_eq!(error.kind_name(), "conflict");
        assert_eq!(bench.source.deletions.load(Ordering::SeqCst), 0);
    };
    conflict().await;
    bench.step(offline()).await;
    conflict().await;
    advance(30).await;
    bench.step(Step::Delivered).await;
    bench
        .step(Step::Loaded(Arc::new(FakeEngine::empty())))
        .await;
    conflict().await;
    bench.choose("builtin").await;
    bench.engines.remove_cache().await.unwrap();
    assert_eq!(bench.source.deletions.load(Ordering::SeqCst), 1);
}

/// The size follows the switches in its own time, since the disk may be slow.
#[tokio::test]
async fn the_cached_size_is_published_when_it_changes() {
    let bench = Bench::new(Backend::Sqlite, &[]).await;
    let mut events = bench.events.subscribe::<CardigannEngineChanged>();
    let mut changed = async || events.recv().await.unwrap().0;
    *bench.source.cached.lock().unwrap() = Some(5);
    bench.engines.start();
    let found = changed().await;
    assert_eq!(found.cache_bytes, Some(5));
    assert_eq!(found.transition, None);

    bench.save("prowlarr").await;
    assert_eq!(
        changed().await.transition.unwrap().state,
        TransitionState::Pending
    );
    // Undone while the last of the file is written, which nothing stops.
    bench.save("builtin").await;
    assert_eq!(changed().await.desired, EngineKind::Builtin);
    *bench.source.cached.lock().unwrap() = Some(28 * MB);
    bench.source.cache_changed.send_replace(());
    let written = CardigannEngineStatus {
        cache_bytes: Some(28 * MB),
        ..idle(EngineKind::Builtin, EngineKind::Builtin)
    };
    let seen = tokio::time::timeout(Duration::from_secs(5), changed()).await;
    assert_eq!(seen.unwrap(), written);

    bench.engines.remove_cache().await.unwrap();
    let removed = changed().await;
    assert_eq!(removed, idle(EngineKind::Builtin, EngineKind::Builtin));
}

/// The file can change between the check and the load. With the real source.
#[tokio::test]
async fn a_load_that_fails_blames_the_operators_own_file() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("by-hand.cwasm");
    let vars = [
        ("MYDIA_DATA_DIR", root.path().to_str().unwrap()),
        ("CARDIGANN_ENGINE_PATH", file.to_str().unwrap()),
    ];
    let env = test_env(Backend::Sqlite, &vars, "").await;
    let (db, config, clock) = (env.db.db().clone(), env.config.clone(), env.clock.clone());
    let artifact = artifact("http://127.0.0.1:9", "0".repeat(64));
    let source = ProwlarrSource::new(Ok(artifact), db, config, clock);

    let missing = source.load(&file).await.err().unwrap();
    std::fs::write(&file, b"another engine").unwrap();
    let wrong = source.load(&file).await.err().unwrap();
    for error in [&missing, &wrong] {
        let text = error.to_string();
        assert!(
            text.starts_with("The file set in CARDIGANN_ENGINE_PATH "),
            "{text}"
        );
        assert!(!text.contains(root.path().to_str().unwrap()), "{text}");
    }
    assert!(!missing.permanent());
    assert!(wrong.permanent());
}

/// Dropping the future that started it does not stop work on the disk, so the
/// source has to say when that is over. With the real source.
#[tokio::test]
async fn dropped_steps_still_report_the_cache_they_leave() {
    async fn changed(changes: &mut watch::Receiver<()>) {
        let limit = Duration::from_secs(30);
        let change = tokio::time::timeout(limit, changes.changed());
        change.await.unwrap().unwrap();
    }
    let Some(file) = guest_file() else { return };
    let root = tempfile::tempdir().unwrap();
    let vars = [("MYDIA_DATA_DIR", root.path().to_str().unwrap())];
    let env = test_env(Backend::Sqlite, &vars, "").await;
    let source = |artifact| {
        let db = env.db.db().clone();
        ProwlarrSource::new(Ok(artifact), db, env.config.clone(), env.clock.clone())
    };

    // Dropped once all of it has arrived, before it has its final name.
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(b"engine").unwrap();
    let gzip = gzip.finish().unwrap();
    let server = FakeServer::start(FakeServer::handler(move |_| {
        (200, Vec::new(), gzip.clone())
    }))
    .await;
    let sha256 = "ed9f6f25068608efd412958da4dfc19328ca3511251fa6d5f9c42baf230e32f8";
    let small = source(artifact(&server.base, sha256.to_owned()));
    let mut changes = small.cache_changes();
    // The end of the answer can still be on its way when the last byte is here,
    // and a drop at that point does stop the writing. So more than one try.
    for _ in 0..50 {
        let arrived = AtomicBool::new(false);
        let progress = |_, _| arrived.store(true, Ordering::SeqCst);
        let mut deliver = small.deliver(&progress);
        poll_fn(|context| {
            let polled = deliver.as_mut().poll(context);
            if polled.is_ready() || arrived.load(Ordering::SeqCst) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
        drop(deliver);
        changed(&mut changes).await;
        if small.cache_bytes().unwrap().is_some() {
            break;
        }
    }
    assert_eq!(small.cache_bytes().unwrap(), Some(6));

    // A dropped load removes that version all the same.
    let newer = Artifact {
        file_name: "cardigann-newer-linux-x86_64.cwasm".to_owned(),
        ..artifact(&server.base, sha256_of(&file))
    };
    let newer = source(newer);
    let mut changes = newer.cache_changes();
    let mut load = newer.load(&file);
    poll_fn(|context| {
        assert!(load.as_mut().poll(context).is_pending());
        Poll::Ready(())
    })
    .await;
    drop(load);
    changed(&mut changes).await;
    assert_eq!(newer.cache_bytes().unwrap(), None);
}

/// A removal must stay on offer while nobody can tell how much there is.
#[tokio::test]
async fn an_unreadable_cache_keeps_its_last_size() {
    let root = tempfile::tempdir().unwrap();
    let vars = [("MYDIA_DATA_DIR", root.path().to_str().unwrap())];
    let bench = Bench::new(Backend::Sqlite, &vars).await;
    let bench = bench.with_artifact(artifact("http://127.0.0.1:9", "0".repeat(64)));
    let dir = root.path().join("cardigann");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("cardigann-old-linux-x86_64.cwasm"), b"12345").unwrap();
    bench.engines.measure_cache().await;
    assert_eq!(bench.engines.snapshot().cache_bytes, Some(5));

    std::fs::remove_dir_all(&dir).unwrap();
    // Not a directory, which even root cannot read as one.
    std::fs::write(&dir, b"in its place").unwrap();
    let ((), logs) = capture_logs(bench.engines.measure_cache()).await;
    assert_eq!(bench.engines.snapshot().cache_bytes, Some(5));
    assert!(logs.contains("not a directory"), "{logs}");
    assert!(!logs.contains(root.path().to_str().unwrap()), "{logs}");

    std::fs::remove_file(&dir).unwrap();
    bench.engines.measure_cache().await;
    assert_eq!(bench.engines.snapshot().cache_bytes, None);
}

/// Each look at the size takes a thread, which a disk that hangs does not give
/// back. However often it is asked for, one look waits, and one more follows
/// when something changed after that one began.
#[tokio::test]
async fn a_hung_disk_is_not_asked_again_and_again() {
    let looks = |bench: &Bench| bench.source.measurements.load(Ordering::SeqCst);
    for (changes, expected) in [(0, 1), (3, 2)] {
        let bench = Bench::new(Backend::Sqlite, &[]).await;
        let (disk, hung) = std::sync::mpsc::channel::<()>();
        *bench.source.finish_measuring.lock().unwrap() = Some(hung);
        bench.engines.start();
        while looks(&bench) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        for _ in 0..changes {
            bench.source.cache_changed.send_replace(());
            settle().await;
        }
        *bench.source.cached.lock().unwrap() = Some(5);
        let engines = &bench.engines;
        let asked = std::time::Instant::now();
        let (one, two, three) = tokio::join!(
            engines.measured_snapshot(),
            engines.measured_snapshot(),
            engines.measured_snapshot(),
        );
        assert!(asked.elapsed() < Duration::from_secs(5));
        for status in [one, two, three] {
            assert_eq!(status.cache_bytes, None);
        }
        assert_eq!(looks(&bench), 1);

        drop(disk);
        while engines.snapshot().cache_bytes.is_none() || looks(&bench) < expected {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        settle().await;
        assert_eq!(looks(&bench), expected);
        // The next one looks again.
        *bench.source.cached.lock().unwrap() = Some(6);
        assert_eq!(engines.measured_snapshot().await.cache_bytes, Some(6));
        assert_eq!(looks(&bench), expected + 1);
    }
}

/// A look that began before the deletion may still have seen the file.
#[tokio::test]
async fn a_removal_waits_for_a_look_that_began_after_it() {
    let bench = Bench::new(Backend::Sqlite, &[]).await;
    *bench.source.cached.lock().unwrap() = Some(5);
    let (disk, hung) = std::sync::mpsc::channel::<()>();
    *bench.source.finish_measuring.lock().unwrap() = Some(hung);
    let engines = bench.engines.clone();
    let early = tokio::spawn(async move { engines.measure_cache().await });
    while bench.source.measurements.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let engines = bench.engines.clone();
    let removal = tokio::spawn(async move { engines.remove_cache().await });
    while bench.source.deletions.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!removal.is_finished());
    drop(disk);
    removal.await.unwrap().unwrap();
    early.await.unwrap();
    assert_eq!(bench.source.measurements.load(Ordering::SeqCst), 2);
    assert_eq!(bench.engines.snapshot().cache_bytes, None);
}

/// A download that started during the deletion would lose its file.
#[tokio::test]
async fn a_switch_during_the_removal_starts_after_it() {
    let bench = Bench::new(Backend::Sqlite, &[]).await;
    bench.engines.start();
    let (finish, wait) = std::sync::mpsc::channel();
    *bench.source.finish_deleting.lock().unwrap() = Some(wait);
    let engines = bench.engines.clone();
    let removal = tokio::spawn(async move { engines.remove_cache().await });
    while bench.source.deletions.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    bench.save("prowlarr").await;
    settle().await;
    assert_eq!(bench.transition(), in_state(TransitionState::Pending));
    assert_eq!(bench.source.deliveries(), 0);
    finish.send(()).unwrap();
    removal.await.unwrap().unwrap();
    settle().await;
    assert_eq!(bench.source.deliveries(), 1);
}

#[tokio::test]
async fn an_upgrade_offline_keeps_the_old_file() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("cardigann");
    std::fs::create_dir(&dir).unwrap();
    let old = dir.join("cardigann-old-linux-x86_64.cwasm");
    std::fs::write(&old, b"the previous version").unwrap();
    let data_dir = root.path().to_str().unwrap();
    let vars = [
        ("CARDIGANN_ENGINE", "prowlarr"),
        ("MYDIA_DATA_DIR", data_dir),
    ];
    let bench = Bench::new(Backend::Sqlite, &vars).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let bench = bench.with_artifact(artifact(&base, "0".repeat(64)));
    let engines = &bench.engines;
    engines.start();
    let failed = async {
        loop {
            let transition = engines.snapshot().transition.unwrap();
            if transition.state == TransitionState::Failed {
                break transition;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let failed = tokio::time::timeout(Duration::from_secs(20), failed);
    let failed = failed.await.unwrap();
    assert!(failed.retry_at.is_some());
    let error = failed.error.unwrap();
    assert!(!error.contains("engine.gz"), "{error}");
    assert!(!error.contains(data_dir), "{error}");
    assert_eq!(engines.active(), EngineKind::Builtin);
    assert_eq!(std::fs::read(&old).unwrap(), b"the previous version");
    engines.stop();
}

/// The real engine, from the operator's file to a search.
#[tokio::test]
async fn an_offline_file_is_loaded_and_searches() {
    let _alone = alone().await;
    let Some(file) = guest_file() else { return };
    let root = tempfile::tempdir().unwrap();
    let vars = [
        ("CARDIGANN_ENGINE", "prowlarr"),
        ("CARDIGANN_ENGINE_PATH", file.to_str().unwrap()),
        ("MYDIA_DATA_DIR", root.path().to_str().unwrap()),
    ];
    let bench = Bench::new(Backend::Sqlite, &vars).await;
    let bench = bench.with_artifact(artifact("http://127.0.0.1:9", sha256_of(&file)));
    bench.engines.start();
    let loaded = async {
        while bench.engines.active() == EngineKind::Builtin {
            let state = bench.transition().state;
            assert_ne!(state, TransitionState::Failed, "{:?}", bench.transition());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let loaded = tokio::time::timeout(Duration::from_mins(1), loaded);
    loaded.await.unwrap();

    let server = tracker(200).await;
    bench.insert(&server.base).await;
    let found = search(&bench.service()).await;
    assert!(!found.results.is_empty(), "{:?}", found.indexer_errors);
    let events = bench.search_events().await;
    assert_eq!(events[0].engine.as_deref(), Some("prowlarr"));
    assert_eq!(events[0].http_requests, Some(1));
    assert!(file.is_file());
    assert!(!root.path().join("cardigann").exists());
}

#[tokio::test]
async fn the_environment_wins() {
    let bench = Bench::new(Backend::Sqlite, &[("CARDIGANN_ENGINE", "prowlarr")]).await;
    // Saved before the variable was set.
    let empty = tempfile::tempdir().unwrap();
    let opts = LoadOptions {
        config_file: empty.path().join("config.yml"),
        env: std::collections::HashMap::new(),
    };
    let db = bench.env.db.db();
    let without = ConfigHandle::new(load(&opts, db).await.unwrap(), opts);
    save(&bench.env, &without, &bench.events, "builtin").await;
    bench.env.config.reload(db).await.unwrap();

    bench.engines.start();
    settle().await;
    assert_eq!(bench.engines.snapshot().desired, EngineKind::Prowlarr);
    assert_eq!(bench.source.deliveries(), 1);
}

#[tokio::test]
async fn the_old_path_variable_is_ignored_with_a_warning() {
    for (value, warned) in [("/srv/cardigann.wasm", true), ("", false)] {
        let bench = Bench::new(Backend::Sqlite, &[("CARDIGANN_WASM_PATH", value)]).await;
        let ((), log) = capture_logs(async {
            bench.engines.start();
            bench.engines.start();
        })
        .await;
        let lines = log.matches("CARDIGANN_ENGINE_PATH").count();
        assert_eq!(lines, usize::from(warned), "{log}");
        assert!(!log.contains("/srv"), "{log}");
        assert_eq!(bench.engines.snapshot().desired, EngineKind::Builtin);
    }
}

#[tokio::test]
async fn searches_and_probes_use_the_active_engine() {
    for backend in backends() {
        let engine = FakeEngine::new(|| EngineRun {
            promoted_link: Some("https://second.invalid/".to_owned()),
            flaresolverr_required: true,
            ..run(Ok(Vec::new()))
        });
        let seen = engine.seen.clone();
        let bench = Bench::active(backend, engine).await;
        let server = tracker(200).await;
        let model = bench.insert(&server.base).await;
        let service = bench.service();
        let found = search(&service).await;
        assert!(
            found.indexer_errors.is_empty(),
            "{:?}",
            found.indexer_errors
        );
        let after = bench.reload(&model).await;
        assert_eq!(
            after.active_link.as_deref(),
            Some("https://second.invalid/")
        );
        assert_eq!(after.flaresolverr_required, Some(true));
        let events = bench.search_events().await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].engine.as_deref(), Some("prowlarr"));
        assert_eq!(events[0].outcome, "ok");
        assert_eq!(events[0].http_requests, Some(3));
        assert_eq!(events[0].network_ms, Some(420));

        let id = model.id.0.to_string();
        let health = service.test_cardigann_definition(&id).await.unwrap();
        assert!(health.success, "{health:?}");
        assert_eq!(health.message, "Search parsed no rows");
        assert_eq!(health.network_ms, Some(420));
        // A probe counts apart from searches, by the health it found.
        assert_eq!(
            counted(&service),
            [
                ("prowlarr", "health", "degraded", 1),
                ("prowlarr", "search", "ok", 1),
            ]
            .map(|(engine, kind, outcome, count)| {
                (
                    engine.to_owned(),
                    kind.to_owned(),
                    outcome.to_owned(),
                    count,
                )
            })
        );

        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].query, "harbor");
        assert!(!seen[0].interactive);
        // `search_all` gives every indexer the same two minutes.
        assert!(seen[1].interactive);
        for call in &seen {
            let limit = Duration::from_mins(2);
            assert!(call.left <= limit && call.left > limit / 2, "{call:?}");
        }
        assert_eq!(requests(&server), 0);
    }
}

#[tokio::test]
async fn a_probe_alone_stores_what_it_learned() {
    let engine = FakeEngine::new(|| EngineRun {
        promoted_link: Some("https://second.invalid/".to_owned()),
        flaresolverr_required: true,
        ..run(Ok(Vec::new()))
    });
    let bench = Bench::active(Backend::Sqlite, engine).await;
    let model = bench.insert("http://127.0.0.1:9").await;
    let id = model.id.0.to_string();
    let service = bench.service();
    service.test_cardigann_definition(&id).await.unwrap();
    let after = bench.reload(&model).await;
    assert_eq!(
        after.active_link.as_deref(),
        Some("https://second.invalid/")
    );
    assert_eq!(after.flaresolverr_required, Some(true));
}

#[tokio::test]
async fn a_rate_limited_probe_starts_the_cooldown() {
    let engine = limited_engine();
    let seen = engine.seen.clone();
    let bench = Bench::active(Backend::Sqlite, engine).await;
    let model = bench.insert("http://127.0.0.1:9").await;
    let id = model.id.0.to_string();
    let service = bench.service();
    let health = service.test_cardigann_definition(&id).await.unwrap();
    assert_eq!(health.rate_limited, Some(true));
    assert_eq!(health.status, "degraded");
    let calls = || seen.lock().unwrap().len();
    assert_eq!(calls(), 1);
    bench.env.clock.advance(TimeDelta::seconds(899));
    search(&service).await;
    assert_eq!(calls(), 1);
    bench.env.clock.advance(TimeDelta::seconds(2));
    search(&service).await;
    assert_eq!(calls(), 2);
}

/// Other searches held the engine for the whole two minutes. That is no failure
/// of the tracker's, and the person who pressed Test is told so.
#[tokio::test]
async fn a_probe_that_never_started_leaves_the_health_alone() {
    for backend in backends() {
        let engine = FakeEngine::new(|| EngineRun {
            http_requests: Some(0),
            never_started: true,
            ..run(Err(IndexerError::Timeout("Timed out".to_owned())))
        });
        let bench = Bench::active(backend, engine).await;
        let model = bench.insert("http://127.0.0.1:9").await;
        let mut sick: cardigann_definitions::ActiveModel = model.clone().into();
        sick.health_status = Set(Some("degraded".to_owned()));
        sick.consecutive_failures = Set(Some(2));
        let before = sick.update(bench.env.db.db().conn()).await.unwrap();
        let id = model.id.0.to_string();
        let service = bench.service();
        let health = service.test_cardigann_definition(&id).await.unwrap();
        assert!(!health.success);
        assert_eq!(health.status, "degraded");
        assert_eq!(health.message, "Not tested");
        assert_eq!(
            health.error.as_deref(),
            Some("Mydia was busy with other searches and did not ask the tracker. Try again.")
        );
        service.check_all_cardigann_definitions().await.unwrap();
        assert_eq!(bench.reload(&model).await, before);
    }
}

#[tokio::test]
async fn a_failed_probe_reads_like_the_builtin_ones() {
    let failures: [(IndexerError, &str, &str); 3] = [
        (
            IndexerError::LoginRequired("sign in".to_owned()),
            "needs_login",
            "",
        ),
        (
            IndexerError::AuthenticationFailed("wrong password".to_owned()),
            "degraded",
            "Login failed",
        ),
        (
            IndexerError::search_failed("no rows element"),
            "degraded",
            "Search failed",
        ),
    ];
    for (error, status, message) in failures {
        let text = error.to_string();
        let parked = matches!(error, IndexerError::LoginRequired(_));
        let engine = FakeEngine::new(move || EngineRun {
            flaresolverr_required: true,
            ..run(Err(error.clone()))
        });
        let bench = Bench::active(Backend::Sqlite, engine).await;
        let model = bench.insert("http://127.0.0.1:9").await;
        let id = model.id.0.to_string();
        let health = bench.service().test_cardigann_definition(&id).await;
        let health = health.unwrap();
        assert!(!health.success);
        assert_eq!(health.status, status);
        let after = bench.reload(&model).await;
        assert_eq!(after.flaresolverr_required, Some(true));
        if parked {
            // The engine parks the definition itself.
            assert_eq!(after.health_status.as_deref(), Some("unknown"));
            assert_eq!(after.consecutive_failures, Some(0));
        } else {
            assert_eq!(health.message, message);
            assert_eq!(health.error, Some(text));
            assert_eq!(after.health_status.as_deref(), Some(status));
            assert_eq!(after.consecutive_failures, Some(1));
        }
    }
}

#[tokio::test]
async fn a_tracker_failure_is_not_retried_on_the_other_engine() {
    let engine = FakeEngine::new(|| run(Err(IndexerError::search_failed_status("HTTP 503", 503))));
    let bench = Bench::active(Backend::Sqlite, engine).await;
    let server = tracker(200).await;
    bench.insert(&server.base).await;
    let found = search(&bench.service()).await;
    assert!(found.results.is_empty());
    assert_eq!(found.indexer_errors.len(), 1);
    assert_eq!(found.indexer_errors[0].error, "HTTP 503");
    assert_eq!(requests(&server), 0);
    let events = bench.search_events().await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].engine.as_deref(), Some("prowlarr"));
    assert_eq!(events[0].http_requests, Some(3));
}

#[tokio::test]
async fn a_deadline_is_recorded_for_the_engine_that_ran() {
    let mut engine = FakeEngine::empty();
    engine.gate = Some(Arc::default());
    let prowlarr = Bench::active(Backend::Sqlite, engine).await;
    let builtin = Bench::new(Backend::Sqlite, &[]).await;
    let answer = FakeServer::handler(|_| FakeServer::text(200, LANTERN_ROWS));
    let slow = FakeServer::start_delayed(Duration::from_secs(20), answer).await;
    for (bench, kind) in [(prowlarr, "prowlarr"), (builtin, "builtin")] {
        bench.insert(&slow.base).await;
        let opts = SearchAllOptions {
            deadline_ms: 300,
            ..SearchAllOptions::default()
        };
        let service = bench.service();
        let found = service.search_all("harbor", &opts).await.unwrap();
        assert_eq!(found.indexer_errors.len(), 1);
        assert_eq!(found.indexer_errors[0].error_type, "deadline");
        assert_eq!(
            counted(&service),
            [(
                kind.to_owned(),
                "search".to_owned(),
                "deadline".to_owned(),
                1
            )]
        );
        let events = bench.search_events().await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].outcome, "deadline");
        assert_eq!(events[0].engine.as_deref(), Some(kind));
        assert_eq!(events[0].http_requests, None);
    }
}

/// The next indexer's search waits for this one to end, so a database that
/// takes no writes must not hold it, nor cost what the tracker answered.
#[tokio::test]
async fn a_stuck_database_does_not_hold_up_a_search() {
    for backend in backends() {
        for (timed_out, expected) in [(false, "HTTP 404"), (true, "Timed out")] {
            let gate = Arc::new(Notify::new());
            let mut engine = FakeEngine::new(|| EngineRun {
                promoted_link: Some("https://second.invalid/".to_owned()),
                flaresolverr_required: true,
                ..run(Err(IndexerError::search_failed_status("HTTP 404", 404)))
            });
            engine.gate = Some(gate.clone());
            let seen = engine.seen.clone();
            let bench = Bench::active(backend, engine).await;
            bench.insert("https://first.invalid").await;
            let service = bench.service();
            let limit = Duration::from_millis(1500);
            let opts = SearchAllOptions {
                deadline_ms: 1500,
                ..SearchAllOptions::default()
            };
            let writes = async {
                while seen.lock().unwrap().is_empty() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let conn = bench.env.db.db().conn();
                let stuck = conn.begin().await.unwrap();
                let lock = match backend {
                    Backend::Sqlite => "UPDATE cardigann_definitions SET name = name",
                    Backend::Postgres => {
                        "LOCK TABLE cardigann_definitions, indexer_search_events IN SHARE MODE"
                    }
                };
                stuck.execute_unprepared(lock).await.unwrap();
                if timed_out {
                    tokio::time::sleep(limit).await;
                } else {
                    gate.notify_one();
                }
                // Until it is at the writes, whose wait then passes.
                tokio::time::sleep(Duration::from_millis(500)).await;
                tokio::time::pause();
                tokio::time::advance(Duration::from_secs(11)).await;
                tokio::time::resume();
                // The search has to end before this does.
                tokio::time::sleep(Duration::from_secs(3)).await;
                stuck.rollback().await.unwrap();
            };
            let (found, log) = capture_logs(async {
                tokio::select! {
                    biased;
                    found = service.search_all("harbor", &opts) => found.unwrap(),
                    () = writes => panic!("{backend:?}: the search waited for the database"),
                }
            })
            .await;
            assert_eq!(found.indexer_errors.len(), 1);
            assert_eq!(found.indexer_errors[0].error, expected);
            let kind = &found.indexer_errors[0].error_type;
            assert_eq!(kind == "deadline", timed_out, "{kind}");
            assert!(log.contains("WARN"), "{log}");
            assert!(log.contains("The database did not take"), "{log}");
        }
    }
}

#[tokio::test]
async fn cooldowns_and_query_limits_still_apply() {
    let engine = limited_engine();
    let seen = engine.seen.clone();
    let bench = Bench::active(Backend::Sqlite, engine).await;
    bench.insert("http://127.0.0.1:9").await;
    let service = bench.service();
    let calls = || seen.lock().unwrap().len();
    search(&service).await;
    assert_eq!(calls(), 1);
    bench.env.clock.advance(TimeDelta::seconds(899));
    search(&service).await;
    assert_eq!(calls(), 1);
    let events = bench.search_events().await;
    let skipped = events
        .iter()
        .find(|event| event.outcome == "skipped_cooldown")
        .unwrap();
    assert_eq!(skipped.engine.as_deref(), Some("prowlarr"));
    assert_eq!(skipped.http_requests, Some(0));
    bench.env.clock.advance(TimeDelta::seconds(2));
    search(&service).await;
    assert_eq!(calls(), 2);

    // An absurd wait counts as a day.
    let runtime = service.runtime();
    runtime.note_retry_after("other", i64::MAX);
    let until = runtime.record_rate_limited("other", None);
    assert_eq!(until - bench.env.clock.now(), TimeDelta::days(1));

    let engine = FakeEngine::empty();
    let seen = engine.seen.clone();
    let bench = Bench::active(Backend::Sqlite, engine).await;
    let model = bench.insert("http://127.0.0.1:9").await;
    let service = bench.service();
    let rule = TrackerRuleInput {
        tracker: Some(model.name),
        query_limit: Some(1),
        ..TrackerRuleInput::default()
    };
    service.configs().create_tracker_rule(rule).await.unwrap();
    search(&service).await;
    search(&service).await;
    assert_eq!(seen.lock().unwrap().len(), 1);
}

fn engine_magnet() -> ResolvedDownload {
    ResolvedDownload::Magnet("magnet:?xt=urn:btih:engine".to_owned())
}

/// The name of [`LANTERN`].
const LANTERN_NAME: &str = "Lantern";

#[tokio::test]
async fn a_grab_uses_the_active_engine() {
    for backend in backends() {
        let engine = FakeEngine::grabbing(|| Ok(engine_magnet()));
        let grabbed = engine.grabbed.clone();
        let bench = Bench::active(backend, engine).await;
        let server = tracker(200).await;
        let model = bench.insert(&server.base).await;
        assert_eq!(model.name, LANTERN_NAME);
        let link = format!("{}/dl/1", server.base);
        let service = bench.service();
        let answer = service.resolve_cardigann_download(LANTERN_NAME, &link);
        assert_eq!(
            answer.await.unwrap(),
            CardigannDownloadResolution::Resolved(engine_magnet())
        );
        assert_eq!(requests(&server), 0);
        let grabbed = grabbed.lock().unwrap().clone();
        assert_eq!(grabbed.len(), 1);
        assert_eq!(grabbed[0].0, link);
        assert!(grabbed[0].1 <= Duration::from_mins(2), "{grabbed:?}");
        assert!(grabbed[0].1 > Duration::from_secs(110), "{grabbed:?}");
    }
}

#[tokio::test]
async fn a_magnet_skips_the_engine() {
    let engine = FakeEngine::grabbing(|| Ok(engine_magnet()));
    let grabbed = engine.grabbed.clone();
    let bench = Bench::active(Backend::Sqlite, engine).await;
    bench.insert("https://lantern.invalid").await;
    let answer = bench
        .engines
        .resolve_download(LANTERN_NAME, "magnet:?xt=urn:btih:given")
        .await;
    assert_eq!(answer.unwrap(), CardigannDownloadResolution::NotApplicable);
    assert_eq!(grabbed.lock().unwrap().len(), 0);
}

/// A site listed as http links to its files over https once it redirects there.
#[tokio::test]
async fn an_https_link_of_a_listed_http_site_is_grabbed_by_the_engine() {
    let engine = FakeEngine::grabbing(|| Ok(engine_magnet()));
    let grabbed = engine.grabbed.clone();
    let bench = Bench::active(Backend::Sqlite, engine).await;
    bench.insert("http://lantern.invalid").await;
    let link = "https://lantern.invalid/dl/1";
    let answer = bench.engines.resolve_download(LANTERN_NAME, link).await;
    assert_eq!(
        answer.unwrap(),
        CardigannDownloadResolution::Resolved(engine_magnet())
    );
    assert_eq!(grabbed.lock().unwrap().len(), 1);
}

/// Prowlarr and Jackett put the tracker's name on their releases, and the
/// library lists the same trackers. Only the link tells where one came from.
#[tokio::test]
async fn releases_of_other_indexers_skip_the_engine() {
    for backend in backends() {
        let engine = FakeEngine::grabbing(|| Ok(engine_magnet()));
        let grabbed = engine.grabbed.clone();
        let bench = Bench::active(backend, engine).await;
        let model = bench.insert("https://lantern.invalid").await;
        let resolve = async |name: &str, url: &str| {
            let answer = bench.engines.resolve_download(name, url).await;
            answer.unwrap()
        };
        let skipped = CardigannDownloadResolution::NotApplicable;
        let own = "https://lantern.invalid/dl/1";
        assert_eq!(resolve("Some Torznab", own).await, skipped);
        for foreign in [
            "http://prowlarr.invalid:9696/1/download?link=x",
            "https://files.invalid/dl/1",
            "http://lantern.invalid/dl/1",
            "https://lantern.invalid:8443/dl/1",
        ] {
            assert_eq!(resolve(LANTERN_NAME, foreign).await, skipped, "{foreign}");
        }
        assert_eq!(grabbed.lock().unwrap().len(), 0);

        let resolved = CardigannDownloadResolution::Resolved(engine_magnet());
        assert_eq!(resolve(LANTERN_NAME, own).await, resolved);

        // Every known tracker has a definition, most of them never enabled.
        let mut disabled: cardigann_definitions::ActiveModel = model.into();
        disabled.enabled = Set(false);
        disabled.update(bench.env.db.db().conn()).await.unwrap();
        assert_eq!(resolve(LANTERN_NAME, own).await, skipped);
        assert_eq!(grabbed.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_grab_failure_is_final_only_when_the_tracker_failed() {
    let refused = || IndexerError::rate_limited("Rate limit exceeded", Some(60_000), None, None);
    let engine = FakeEngine::grabbing(move || Err(GrabFailure::Tracker(refused())));
    let bench = Bench::active(Backend::Sqlite, engine).await;
    bench.insert("https://lantern.invalid").await;
    let link = "https://lantern.invalid/dl/1";
    let answer = bench.engines.resolve_download(LANTERN_NAME, link).await;
    assert_eq!(
        answer.unwrap(),
        CardigannDownloadResolution::Failed(refused())
    );

    // The definition has no `download:` block, so the built-in engine leaves
    // the link as it is.
    let engine = FakeEngine::grabbing(|| Err(GrabFailure::Engine("it trapped".to_owned())));
    let bench = Bench::active(Backend::Sqlite, engine).await;
    bench.insert("https://lantern.invalid").await;
    let answer = bench.engines.resolve_download(LANTERN_NAME, link).await;
    assert_eq!(answer.unwrap(), CardigannDownloadResolution::NotApplicable);
}

#[tokio::test]
async fn a_grab_ends_after_two_minutes() {
    let mut engine = FakeEngine::grabbing(|| Ok(engine_magnet()));
    engine.gate = Some(Arc::default());
    let grabbed = engine.grabbed.clone();
    let bench = Bench::active(Backend::Sqlite, engine).await;
    bench.insert("https://lantern.invalid").await;
    let engines = bench.engines.clone();
    let grab = tokio::spawn(async move {
        let link = "https://lantern.invalid/dl/1";
        engines.resolve_download(LANTERN_NAME, link).await
    });
    while grabbed.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::pause();
    advance(100).await;
    assert!(!grab.is_finished());
    advance(20).await;
    assert!(grab.is_finished());
    assert_eq!(
        grab.await.unwrap().unwrap(),
        CardigannDownloadResolution::Failed(IndexerError::Timeout("Timed out".to_owned()))
    );
}

#[tokio::test]
async fn the_builtin_engine_reports_network_time_only_to_a_meter() {
    let bench = Bench::new(Backend::Sqlite, &[]).await;
    let server = tracker(200).await;
    let model = bench.insert(&server.base).await;
    let parsed = parse_definition(&model.definition).unwrap();
    let request = EngineRequest {
        model: &model,
        parsed: &parsed,
        deadline: Instant::now() + Duration::from_secs(5),
    };
    let meter = NetworkMeter::default();
    let plain = BuiltinEngine::new(bench.env.db.db().clone(), bench.env.config.clone());
    let opts = SearchOptions::default();
    let now = bench.env.clock.now();
    let run = plain.search(&request, "harbor", &opts, now).await;
    assert!(!run.result.unwrap().is_empty());
    assert_eq!(meter.elapsed(), Duration::ZERO);
    let run = plain
        .metered(meter.clone())
        .search(&request, "harbor", &opts, now)
        .await;
    assert!(!run.result.unwrap().is_empty());
    assert_eq!(run.network_ms, None);
    assert!(meter.elapsed() > Duration::ZERO);
}
