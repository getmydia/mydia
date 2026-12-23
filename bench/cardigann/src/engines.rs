//! The three engines, behind the interface that the runner drives.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use mydia_config::ConfigHandle;
use mydia_db::Db;
use mydia_indexers::adapters::SearchOptions;
use mydia_indexers::cardigann::engine::BuiltinEngine;
use mydia_indexers::cardigann::prowlarr::{EngineRequest, GrabFailure, LoadedEngine};
use mydia_indexers::cardigann::{ParsedDefinition, parse_definition};
use mydia_indexers::definitions::Definitions;
use mydia_indexers::download::{CardigannDownloadResolution, ResolvedDownload};
use mydia_indexers::entities::cardigann_definitions::{ActiveModel, Model};
use mydia_indexers::error::IndexerError;
use mydia_indexers::model::SearchResult;
use mydia_net::{Client, Egress, NetworkMeter};
use sea_orm::{ActiveModelTrait as _, Set};

use crate::corpus::Definition;
use crate::grab;
use crate::metrics::{Failure, Outcome};
use crate::oracle::{Oracle, RESULT_LIMIT};
use crate::release::Release;
use crate::runner::{Contestant, Tracker};

/// What a search or grab may take, as in the server.
pub const DEADLINE: Duration = Duration::from_mins(2);

/// The real one.
pub struct Prowlarr(pub Arc<Oracle>);

struct ProwlarrTracker {
    oracle: Arc<Oracle>,
    indexer: i64,
}

#[async_trait]
impl Contestant for Prowlarr {
    async fn open(&self, definition: &Definition) -> Result<Arc<dyn Tracker>, Failure> {
        let settings = &definition.settings;
        let indexer = self.0.ensure_indexer(&definition.id, settings).await?;
        Ok(Arc::new(ProwlarrTracker {
            oracle: Arc::clone(&self.0),
            indexer,
        }))
    }
}

#[async_trait]
impl Tracker for ProwlarrTracker {
    async fn search(&self, term: &str) -> Outcome {
        let started = Instant::now();
        let result = self.oracle.search(self.indexer, term).await;
        Outcome {
            result,
            wall: Some(started.elapsed()),
            network: None,
        }
    }

    async fn info_hash(&self, release: &Release) -> Result<String, Failure> {
        self.oracle.info_hash(release).await
    }
}

pub struct Builtin {
    pub db: Db,
    pub config: ConfigHandle,
}

struct BuiltinTracker {
    db: Db,
    config: ConfigHandle,
    local: Local,
}

#[async_trait]
impl Contestant for Builtin {
    async fn open(&self, definition: &Definition) -> Result<Arc<dyn Tracker>, Failure> {
        Ok(Arc::new(BuiltinTracker {
            db: self.db.clone(),
            config: self.config.clone(),
            local: Local::store(&self.db, definition).await?,
        }))
    }
}

#[async_trait]
impl Tracker for BuiltinTracker {
    async fn search(&self, term: &str) -> Outcome {
        let meter = NetworkMeter::default();
        let engine =
            BuiltinEngine::new(self.db.clone(), self.config.clone()).metered(meter.clone());
        let started = Instant::now();
        let run = engine
            .search(&self.local.request(), term, &options(), Utc::now())
            .await;
        Outcome {
            wall: Some(started.elapsed()),
            network: Some(meter.elapsed()),
            result: releases(run.result),
        }
    }

    async fn info_hash(&self, release: &Release) -> Result<String, Failure> {
        let link = release.link()?;
        let engine = BuiltinEngine::new(self.db.clone(), self.config.clone());
        let name = &self.local.model.name;
        let resolved = match engine.resolve_download(name, link).await {
            Ok(CardigannDownloadResolution::Resolved(resolved)) => resolved,
            Ok(CardigannDownloadResolution::NotApplicable) => {
                ResolvedDownload::Link(link.to_owned())
            }
            Ok(CardigannDownloadResolution::Failed(error)) | Err(error) => {
                return Err(failure(&error));
            }
        };
        hash_of(resolved, &self.config).await
    }
}

pub struct ProwlarrBased {
    pub db: Db,
    pub config: ConfigHandle,
    /// Loading it ran a first call already, whose start-up no search pays for.
    pub engine: Arc<dyn LoadedEngine>,
}

struct ProwlarrBasedTracker {
    config: ConfigHandle,
    engine: Arc<dyn LoadedEngine>,
    local: Local,
}

#[async_trait]
impl Contestant for ProwlarrBased {
    async fn open(&self, definition: &Definition) -> Result<Arc<dyn Tracker>, Failure> {
        Ok(Arc::new(ProwlarrBasedTracker {
            config: self.config.clone(),
            engine: Arc::clone(&self.engine),
            local: Local::store(&self.db, definition).await?,
        }))
    }
}

#[async_trait]
impl Tracker for ProwlarrBasedTracker {
    async fn search(&self, term: &str) -> Outcome {
        let started = Instant::now();
        let request = self.local.request();
        let run = self.engine.search(request, term, &options()).await;
        let network = run.network_ms.and_then(|ms| u64::try_from(ms).ok());
        Outcome {
            wall: Some(started.elapsed()),
            network: network.map(Duration::from_millis),
            result: releases(run.result),
        }
    }

    /// Unlike the server, which leaves some failures to the built-in engine:
    /// that would hide them here.
    async fn info_hash(&self, release: &Release) -> Result<String, Failure> {
        let link = release.link()?;
        let resolved = if link.starts_with("magnet:") {
            ResolvedDownload::Magnet(link.to_owned())
        } else {
            let grabbed = self.engine.download(self.local.request(), link).await;
            grabbed.map_err(|error| match error {
                GrabFailure::Engine(reason) => Failure::new("engine", reason),
                GrabFailure::Tracker(error) => failure(&error),
            })?
        };
        hash_of(resolved, &self.config).await
    }
}

/// A definition as Mydia stores one that someone added and configured.
struct Local {
    model: Model,
    parsed: ParsedDefinition,
}

impl Local {
    async fn store(db: &Db, definition: &Definition) -> Result<Self, Failure> {
        let parsed = parse_definition(&definition.yaml).map_err(|error| failure(&error))?;
        let definitions = Definitions::new(db.clone());
        let filename = format!("{}.yml", definition.id);
        definitions
            .store(&definition.yaml, &filename, Utc::now())
            .await
            .map_err(|error| failure(&error))?;
        let model = definitions
            .get_by_indexer_id(&parsed.id)
            .await
            .map_err(|error| failure(&error))?
            .ok_or_else(|| Failure::new("internal", "the definition was not stored"))?;
        let settings = serde_json::to_string(&definition.settings)
            .map_err(|error| Failure::new("internal", error.to_string()))?;
        let mut model: ActiveModel = model.into();
        model.enabled = Set(true);
        model.in_library = Set(true);
        model.config = Set(Some(settings));
        let model = model
            .update(db.conn())
            .await
            .map_err(|error| Failure::new("internal", error.to_string()))?;
        Ok(Self { model, parsed })
    }

    fn request(&self) -> EngineRequest<'_> {
        EngineRequest {
            model: &self.model,
            parsed: &self.parsed,
            deadline: tokio::time::Instant::now() + DEADLINE,
        }
    }
}

/// As for an automatic search, which drops what Prowlarr's rule for valid
/// releases does.
fn options() -> SearchOptions {
    SearchOptions {
        limit: Some(RESULT_LIMIT.into()),
        interactive: false,
        ..SearchOptions::default()
    }
}

fn releases(result: Result<Vec<SearchResult>, IndexerError>) -> Result<Vec<Release>, Failure> {
    result
        .map(|found| found.into_iter().map(Release::from).collect())
        .map_err(|error| failure(&error))
}

fn failure(error: &IndexerError) -> Failure {
    Failure::new(error.kind_name(), error.message())
}

async fn hash_of(resolved: ResolvedDownload, config: &ConfigHandle) -> Result<String, Failure> {
    match resolved {
        ResolvedDownload::Magnet(link) | ResolvedDownload::Link(link) => {
            let net = Client::for_category(Egress::Indexers, &config.current());
            grab::info_hash(&net, &link).await
        }
        ResolvedDownload::Torrent(bytes) => grab::hash_of_file(&bytes),
    }
}
