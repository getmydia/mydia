//! Switching between the Cardigann engines while the server runs, and what
//! searches and health checks do with the active one. Prowlarr's engine is a
//! fake here, stepped by the test; `prowlarr_adapter.rs` covers the real one.
//!
//! The switching tests pause tokio's clock, and let it run during database and
//! network work, whose own timeouts would fire otherwise.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::TimeDelta;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::Clock as _;
use mydia_db::Backend;
use mydia_db::harness::backends;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::{Audience, Event, EventBus};
use mydia_http::auth::Authenticator;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, api_router};
use mydia_indexers::IndexersFeature;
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
use mydia_indexers::configs::TrackerRuleInput;
use mydia_indexers::download::{CardigannDownloadResolution, ResolvedDownload};
use mydia_indexers::entities::{cardigann_definitions, indexer_search_events};
use mydia_indexers::error::IndexerError;
use mydia_indexers::model::SearchResult;
use mydia_indexers::service::{IndexersService, SearchAllOptions, SearchAllResult};
use mydia_indexers::settings::CARDIGANN_ENGINE;
use mydia_net::gate::AddressPolicy;
use mydia_settings::Settings;
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, Set};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::Instant;
use tokio_stream::StreamExt as _;
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::cardigann_guest::{guest_file, sha256_of};
use crate::common::{Env, FakeServer, capture_logs, test_env};
use crate::manual::StubAuth;

const LANTERN: &str = include_str!("fixtures/cardigann_wasm/lantern-public.yml");
const LANTERN_ROWS: &str = include_str!("fixtures/cardigann_wasm/lantern-search.html");
const MB: u64 = 1024 * 1024;

/// What the source does next.
enum Step {
    Progress(u64, Option<u64>),
    Delivered,
    Loaded(Arc<FakeEngine>),
    Fail(DeliveryError),
    Panic,
    /// Runs a function, then goes on to the next step without waiting.
    Then(Box<dyn FnOnce() + Send>, Box<Step>),
}

struct FakeSource {
    steps: tokio::sync::Mutex<UnboundedReceiver<Step>>,
    deliveries: AtomicUsize,
    loads: AtomicUsize,
    /// Deliveries dropped before they were done.
    cancelled: Arc<AtomicUsize>,
    deletions: AtomicUsize,
    /// The size of the cached engine. Only tests put one there.
    cached: Mutex<Option<u64>>,
    /// How often that size was looked up.
    measurements: AtomicUsize,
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
            finish_deleting: Mutex::default(),
        };
        (Arc::new(source), sender)
    }

    fn deliveries(&self) -> usize {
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

    fn cache_bytes(&self) -> Option<u64> {
        self.measurements.fetch_add(1, Ordering::SeqCst);
        *self.cached.lock().unwrap()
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

struct FakeEngine {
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

    fn empty() -> Self {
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

struct Bench {
    env: Env,
    source: Arc<FakeSource>,
    steps: UnboundedSender<Step>,
    engines: CardigannEngines,
    events: EventBus,
}

impl Bench {
    async fn new(backend: Backend, vars: &[(&str, &str)]) -> Self {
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
    fn with_artifact(mut self, artifact: Artifact) -> Self {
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

    async fn step(&self, step: Step) {
        self.steps.send(step).unwrap();
        settle().await;
    }

    /// Saves the setting as the settings page does.
    async fn save(&self, engine: &str) {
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

    fn service(&self) -> IndexersService {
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
        let parsed = parse_definition(&yaml).unwrap();
        let now = UtcSeconds::new(self.env.clock.now());
        cardigann_definitions::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            indexer_id: Set(parsed.id),
            name: Set(parsed.name),
            description: Set(None),
            language: Set(Some("en-US".to_owned())),
            r#type: Set("public".to_owned()),
            encoding: Set(Some("UTF-8".to_owned())),
            links: Set(json!({}).to_string()),
            capabilities: Set(json!({}).to_string()),
            definition: Set(yaml),
            schema_version: Set("v11".to_owned()),
            enabled: Set(true),
            config: Set(None),
            last_synced_at: Set(Some(now)),
            inserted_at: Set(now),
            updated_at: Set(now),
            health_status: Set(Some("unknown".to_owned())),
            last_health_check_at: Set(None),
            last_successful_query_at: Set(None),
            consecutive_failures: Set(Some(0)),
            flaresolverr_required: Set(Some(false)),
            flaresolverr_enabled: Set(Some(false)),
            active_link: Set(None),
            link_status: Set(None),
            in_library: Set(true),
        }
        .insert(self.env.db.db().conn())
        .await
        .unwrap()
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
async fn settle() {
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

fn offline() -> Step {
    Step::Fail(DeliveryError::Download("connection refused".to_owned()))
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
    }
}

fn artifact(base: &str, sha256: String) -> Artifact {
    Artifact {
        file_name: "cardigann-new-linux-x86_64.cwasm".to_owned(),
        url: format!("{base}/engine.gz"),
        sha256,
    }
}

async fn tracker(status: u16) -> FakeServer {
    FakeServer::start(FakeServer::handler(move |_| {
        FakeServer::text(status, LANTERN_ROWS)
    }))
    .await
}

fn requests(server: &FakeServer) -> usize {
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
            Some("could not download the Cardigann engine: connection refused")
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
    let text = "getting the Cardigann engine ready failed unexpectedly";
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
    *bench.source.cached.lock().unwrap() = Some(28 * MB);
    bench.steps.send(Step::Delivered).unwrap();
    // Undone while loading: the file is there already.
    let mut seen = changed().await;
    while seen.cache_bytes != Some(28 * MB) {
        seen = changed().await;
    }
    bench.save("builtin").await;
    while seen.desired != EngineKind::Builtin {
        seen = changed().await;
    }
    assert_eq!(seen.cache_bytes, Some(28 * MB));

    bench.engines.remove_cache().await.unwrap();
    let removed = changed().await;
    assert_eq!(removed, idle(EngineKind::Builtin, EngineKind::Builtin));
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
        let found = bench.service().search_all("harbor", &opts).await.unwrap();
        assert_eq!(found.indexer_errors.len(), 1);
        assert_eq!(found.indexer_errors[0].error_type, "deadline");
        let events = bench.search_events().await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].outcome, "deadline");
        assert_eq!(events[0].engine.as_deref(), Some(kind));
        assert_eq!(events[0].http_requests, None);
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

const ENGINE: &str = "/api/v1/indexers/cardigann/engine";
const RETRY: &str = "/api/v1/indexers/cardigann/engine/retry";
const CACHE: &str = "/api/v1/indexers/cardigann/engine/cache";

/// The routes, over a [`Bench`].
struct Api {
    bench: Bench,
    router: Router,
}

impl Api {
    async fn new(backend: Backend, vars: &[(&str, &str)]) -> Self {
        let bench = Bench::new(backend, vars).await;
        // The user behind every token of the stub, whom the setting's row names.
        let user = Uuid::from_u128(1);
        let sql = format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) \
             VALUES ('{user}', 'admin', '2026-01-01T12:00:00Z', '2026-01-01T12:00:00Z')"
        );
        sea_orm::ConnectionTrait::execute_unprepared(bench.env.db.db().conn(), &sql)
            .await
            .unwrap();
        let mut services = ServicesBuilder::default();
        services
            .insert::<dyn Authenticator>(Arc::new(StubAuth))
            .unwrap();
        services.insert(Arc::new(bench.service())).unwrap();
        let state = AppState {
            db: bench.env.db.db().clone(),
            events: bench.events.clone(),
            config: bench.env.config.clone(),
            clock: bench.env.clock.clone(),
            services: services.build(),
            settings: Arc::new(SettingsRegistry::new(vec![CARDIGANN_ENGINE]).unwrap()),
        };
        let features: Vec<Arc<dyn Feature>> = vec![Arc::new(IndexersFeature)];
        let router = api_router(state, &features);
        Self { bench, router }
    }

    async fn respond(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> axum::response::Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())));
        let router = self.router.clone();
        router.oneshot(request.unwrap()).await.unwrap()
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let response = self.respond("admin-token", method, path, body).await;
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await;
        (status, serde_json::from_slice(&body.unwrap()).unwrap())
    }

    /// A call that has to succeed.
    async fn ok(&self, method: &str, path: &str) -> Value {
        let (status, body) = self.call(method, path, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn choose(&self, engine: &str) -> (StatusCode, Value) {
        self.call("PUT", ENGINE, Some(json!({"engine": engine})))
            .await
    }

    /// The value and the author of the stored setting.
    async fn stored(&self) -> Option<(Option<String>, Option<Uuid>)> {
        let settings = Settings::new(
            self.bench.env.db.db().clone(),
            self.bench.env.config.clone(),
            Arc::new(SettingsRegistry::new(vec![CARDIGANN_ENGINE]).unwrap()),
            self.bench.events.clone(),
            self.bench.env.clock.clone(),
        );
        let row = settings.row("cardigann.engine").await.unwrap()?;
        Some((row.value, row.updated_by_id))
    }
}

fn error_code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap()
}

#[tokio::test]
async fn engine_status_has_the_documented_shape() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    let bench = &api.bench;
    assert_eq!(
        api.ok("GET", ENGINE).await,
        json!({
            "enabled": true,
            "locked": false,
            "desired": "builtin",
            "active": "builtin",
            "cache_bytes": null,
            "transition": null,
        })
    );

    *bench.source.cached.lock().unwrap() = Some(119);
    bench.save("prowlarr").await;
    bench.engines.reconcile();
    settle().await;
    bench.step(Step::Progress(3, Some(28))).await;
    assert_eq!(
        api.ok("GET", ENGINE).await,
        json!({
            "enabled": true,
            "locked": false,
            "desired": "prowlarr",
            "active": "builtin",
            "cache_bytes": 119,
            "transition": {
                "state": "downloading",
                "bytes": 3,
                "total": 28,
                "error": null,
                "retry_at": null,
            },
        })
    );

    bench.step(offline()).await;
    assert_eq!(
        api.ok("GET", ENGINE).await["transition"],
        json!({
            "state": "failed",
            "bytes": null,
            "total": null,
            "error": "could not download the Cardigann engine: connection refused",
            "retry_at": "2026-01-01T12:00:30Z",
        })
    );
}

#[tokio::test]
async fn choosing_an_engine_saves_and_starts_it() {
    for backend in backends() {
        let api = Api::new(backend, &[]).await;
        // The watcher of the configuration applies the setting as well.
        api.bench.engines.start();
        let (status, body) = api.choose("prowlarr").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["desired"], "prowlarr");
        assert_eq!(body["active"], "builtin");
        assert_eq!(body["transition"]["state"], "pending");
        let author = Some(Uuid::from_u128(1));
        assert_eq!(
            api.stored().await,
            Some((Some("prowlarr".to_owned()), author))
        );
        settle().await;
        assert_eq!(api.bench.source.deliveries(), 1);

        // Neither the same choice again nor a retry starts anything over.
        api.bench.step(Step::Progress(MB, None)).await;
        for again in [api.choose("prowlarr").await.1, api.ok("POST", RETRY).await] {
            assert_eq!(again["transition"]["state"], "downloading");
        }
        settle().await;
        assert_eq!(api.bench.source.deliveries(), 1);

        let (status, body) = api.choose("builtin").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["desired"], "builtin");
        assert_eq!(body["transition"], Value::Null);
    }
}

#[tokio::test]
async fn only_a_retry_repeats_a_failed_switch() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    api.choose("prowlarr").await;
    settle().await;
    api.bench.step(Step::Fail(DeliveryError::NoPin)).await;
    let (status, body) = api.choose("prowlarr").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["transition"]["state"], "failed");
    assert_eq!(body["transition"]["retry_at"], Value::Null);
    assert_eq!(api.bench.source.deliveries(), 1);

    let body = api.ok("POST", RETRY).await;
    assert_eq!(body["transition"]["state"], "pending");
    settle().await;
    assert_eq!(api.bench.source.deliveries(), 2);
}

#[tokio::test]
async fn a_locked_engine_answers_409() {
    let api = Api::new(Backend::Sqlite, &[("CARDIGANN_ENGINE", "builtin")]).await;
    assert_eq!(api.ok("GET", ENGINE).await["locked"], true);
    for engine in ["prowlarr", "builtin"] {
        let (status, body) = api.choose(engine).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(error_code(&body), "conflict");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains("CARDIGANN_ENGINE"), "{message}");
    }
    assert_eq!(api.stored().await, None);
    assert_eq!(api.bench.source.deliveries(), 0);
}

#[tokio::test]
async fn an_unknown_engine_answers_422() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    for engine in ["jackett", ""] {
        let (status, body) = api.choose(engine).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(error_code(&body), "invalid");
    }
    assert_eq!(api.stored().await, None);
}

#[tokio::test]
async fn only_admins_may_use_the_engine_routes() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    *api.bench.source.cached.lock().unwrap() = Some(1);
    for (method, path) in [
        ("GET", ENGINE),
        ("PUT", ENGINE),
        ("POST", RETRY),
        ("DELETE", CACHE),
    ] {
        for (token, expected) in [
            ("user-token", StatusCode::FORBIDDEN),
            ("guest-token", StatusCode::FORBIDDEN),
            ("wrong", StatusCode::UNAUTHORIZED),
        ] {
            let body = Some(json!({"engine": "prowlarr"}));
            let response = api.respond(token, method, path, body).await;
            assert_eq!(response.status(), expected, "{token} {method} {path}");
        }
    }
    assert_eq!(api.stored().await, None);
    assert_eq!(api.bench.source.deletions.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cache_removal_needs_an_idle_builtin() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    let bench = &api.bench;
    *bench.source.cached.lock().unwrap() = Some(28 * MB);
    let refused = async || {
        let (status, body) = api.call("DELETE", CACHE, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(error_code(&body), "conflict");
        assert_eq!(bench.source.deletions.load(Ordering::SeqCst), 0);
    };
    api.choose("prowlarr").await;
    refused().await;
    settle().await;
    bench.step(Step::Delivered).await;
    refused().await;
    let engine = Arc::new(FakeEngine::empty());
    bench.step(Step::Loaded(engine)).await;
    assert_eq!(bench.engines.active(), EngineKind::Prowlarr);
    refused().await;

    let (_, body) = api.choose("builtin").await;
    assert_eq!(body["cache_bytes"], 28 * MB);
    let body = api.ok("DELETE", CACHE).await;
    assert_eq!(body["cache_bytes"], Value::Null);
    assert_eq!(bench.source.deletions.load(Ordering::SeqCst), 1);
}

/// Published after the engine's own event, for a stream that must not have got
/// that one.
#[derive(Clone, serde::Serialize)]
struct Marker;

impl Event for Marker {
    const TOPIC: &'static str = "test.marker";

    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

/// A download's error can name the network Mydia runs in.
#[tokio::test]
async fn engine_events_reach_admins_only() {
    let api = Api::new(Backend::Sqlite, &[]).await;
    let received = async |token: &str| {
        let response = api.respond(token, "GET", "/api/v1/events", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut stream = response.into_body().into_data_stream();
        api.choose("prowlarr").await;
        api.choose("builtin").await;
        api.bench.events.publish(Marker);
        let mut received = String::new();
        while !received.contains("event: test.marker") {
            let chunk = stream.next().await.unwrap().unwrap();
            received.push_str(std::str::from_utf8(&chunk).unwrap());
        }
        received.contains("indexers.cardigann_engine")
    };
    assert!(!received("user-token").await);
    assert!(!received("guest-token").await);
    assert!(received("admin-token").await);
}
