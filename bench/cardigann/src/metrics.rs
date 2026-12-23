//! What a run measured, and which engine each definition is verified on.

use std::collections::BTreeMap;
use std::time::Duration;

use mydia_indexers::cardigann::prowlarr::EngineKind;
use serde::{Serialize, Serializer};

use crate::matcher::jaccard;
use crate::release::Release;

/// Two engines agree on a query from this similarity of their results on.
pub const AGREEMENT: f64 = 0.95;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// The real one, which the other two are measured against.
    Prowlarr,
    Builtin,
    ProwlarrBased,
}

impl Engine {
    pub const ALL: [Self; 3] = [Self::Prowlarr, Self::Builtin, Self::ProwlarrBased];
    pub const OURS: [Self; 2] = [Self::Builtin, Self::ProwlarrBased];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Prowlarr => "Prowlarr",
            Self::Builtin => "Built-in",
            Self::ProwlarrBased => "Prowlarr-based",
        }
    }
}

/// Why a call gave no answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Failure {
    /// Groups failures in the report, such as `timeout` or `crash`.
    pub kind: String,
    pub detail: String,
}

impl Failure {
    pub fn new(kind: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            detail: detail.into(),
        }
    }
}

/// How one engine answered one query.
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub result: Result<Vec<Release>, Failure>,
    #[serde(rename = "wall_ms", serialize_with = "as_ms")]
    pub wall: Option<Duration>,
    /// Unknown for Prowlarr, which does not say.
    #[serde(rename = "network_ms", serialize_with = "as_ms")]
    pub network: Option<Duration>,
}

#[expect(clippy::ref_option, reason = "what serde passes")]
fn as_ms<S: Serializer>(time: &Option<Duration>, to: S) -> Result<S::Ok, S::Error> {
    time.map(|time| time.as_secs_f64() * 1000.0).serialize(to)
}

impl Outcome {
    /// The releases, unless there are none.
    fn found(&self) -> Option<&[Release]> {
        self.result
            .as_deref()
            .ok()
            .filter(|found| !found.is_empty())
    }
}

/// One definition and query.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub id: String,
    pub query: &'static str,
    /// The definition makes engines wait between requests, which would count as
    /// latency they add.
    pub delayed: bool,
    pub prowlarr: Outcome,
    pub builtin: Outcome,
    pub prowlarr_based: Outcome,
}

impl Row {
    #[must_use]
    pub fn outcome(&self, engine: Engine) -> &Outcome {
        match engine {
            Engine::Prowlarr => &self.prowlarr,
            Engine::Builtin => &self.builtin,
            Engine::ProwlarrBased => &self.prowlarr_based,
        }
    }

    /// How alike the engine's results are to Prowlarr's, or `None` when either
    /// failed or Prowlarr found nothing.
    #[must_use]
    pub fn similarity(&self, engine: Engine) -> Option<f64> {
        let theirs = self.prowlarr.found()?;
        let ours = self.outcome(engine).result.as_ref().ok()?;
        Some(jaccard(theirs, ours))
    }
}

/// The info hash each engine's grab of the same release led to.
#[derive(Debug, Clone, Serialize)]
pub struct DownloadRow {
    pub id: String,
    pub prowlarr: Result<String, Failure>,
    pub builtin: Result<String, Failure>,
    pub prowlarr_based: Result<String, Failure>,
}

impl DownloadRow {
    pub fn hash(&self, engine: Engine) -> &Result<String, Failure> {
        match engine {
            Engine::Prowlarr => &self.prowlarr,
            Engine::Builtin => &self.builtin,
            Engine::ProwlarrBased => &self.prowlarr_based,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    pub matching: usize,
    pub different: usize,
    pub failed: usize,
}

/// Time per search minus the time its requests took.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Latency {
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub searches: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Metrics {
    pub definitions: usize,
    /// Definitions Prowlarr found something for on at least one query.
    pub judged: usize,
    /// Definitions with results, per engine.
    pub coverage: BTreeMap<Engine, usize>,
    /// Of the judged definitions, those the engine agreed with Prowlarr on.
    pub fidelity: BTreeMap<Engine, usize>,
    /// Definitions the built-in engine agrees on and the Prowlarr-based does not.
    pub regressions: Vec<String>,
    pub latency: BTreeMap<Engine, Latency>,
    pub downloads: BTreeMap<Engine, Tally>,
    /// Download checks where Prowlarr itself gave no hash.
    pub downloads_not_judged: usize,
    /// Definitions per engine and cause.
    pub errors: BTreeMap<Engine, BTreeMap<String, Vec<String>>>,
    pub verified: BTreeMap<String, Vec<EngineKind>>,
}

#[must_use]
pub fn compute(rows: &[Row], downloads: &[DownloadRow]) -> Metrics {
    let mut by_id: BTreeMap<&str, Vec<&Row>> = BTreeMap::new();
    for row in rows {
        by_id.entry(&row.id).or_default().push(row);
    }
    let mut metrics = Metrics {
        definitions: by_id.len(),
        coverage: Engine::ALL.map(|engine| (engine, 0)).into(),
        fidelity: Engine::OURS.map(|engine| (engine, 0)).into(),
        downloads: Engine::OURS.map(|engine| (engine, Tally::default())).into(),
        latency: latency(rows),
        ..Metrics::default()
    };
    for (id, rows) in by_id {
        for engine in Engine::ALL {
            if has_results(&rows, engine) {
                *metrics.coverage.entry(engine).or_default() += 1;
            }
        }
        if has_results(&rows, Engine::Prowlarr) {
            metrics.judged += 1;
            for engine in Engine::OURS {
                if agrees(&rows, engine) {
                    *metrics.fidelity.entry(engine).or_default() += 1;
                }
            }
            if agrees(&rows, Engine::Builtin) && !agrees(&rows, Engine::ProwlarrBased) {
                metrics.regressions.push(id.to_owned());
            }
        }
        let verified: Vec<EngineKind> = [
            (Engine::Builtin, EngineKind::Builtin),
            (Engine::ProwlarrBased, EngineKind::Prowlarr),
        ]
        .into_iter()
        .filter(|(engine, _)| is_verified(&rows, *engine))
        .map(|(_, kind)| kind)
        .collect();
        if !verified.is_empty() {
            metrics.verified.insert(id.to_owned(), verified);
        }
        for row in rows {
            for engine in Engine::ALL {
                if let Err(failure) = &row.outcome(engine).result {
                    let ids = metrics
                        .errors
                        .entry(engine)
                        .or_default()
                        .entry(failure.kind.clone())
                        .or_default();
                    if ids.last().is_none_or(|last| last != id) {
                        ids.push(id.to_owned());
                    }
                }
            }
        }
    }
    for row in downloads {
        let Ok(expected) = &row.prowlarr else {
            metrics.downloads_not_judged += 1;
            continue;
        };
        for engine in Engine::OURS {
            let tally = metrics.downloads.entry(engine).or_default();
            match row.hash(engine) {
                Ok(hash) if hash == expected => tally.matching += 1,
                Ok(_) => tally.different += 1,
                Err(_) => tally.failed += 1,
            }
        }
    }
    metrics
}

fn has_results(rows: &[&Row], engine: Engine) -> bool {
    rows.iter().any(|row| row.outcome(engine).found().is_some())
}

/// Whether the engine agrees with Prowlarr on every query Prowlarr found
/// something for. A query it found nothing for says nothing about an engine.
fn agrees(rows: &[&Row], engine: Engine) -> bool {
    rows.iter()
        .filter(|row| row.prowlarr.found().is_some())
        .all(|row| {
            row.similarity(engine)
                .is_some_and(|score| score >= AGREEMENT)
        })
}

/// What the badge says: the engine agreed with Prowlarr on every query that
/// Prowlarr answered, and there was at least one.
fn is_verified(rows: &[&Row], engine: Engine) -> bool {
    has_results(rows, Engine::Prowlarr) && has_results(rows, engine) && agrees(rows, engine)
}

fn latency(rows: &[Row]) -> BTreeMap<Engine, Latency> {
    let comparable = |row: &&Row| {
        !row.delayed
            && Engine::ALL
                .iter()
                .all(|engine| row.outcome(*engine).found().is_some())
    };
    Engine::OURS
        .into_iter()
        .filter_map(|engine| {
            let mut own: Vec<Duration> = rows
                .iter()
                .filter(comparable)
                .filter_map(|row| {
                    let outcome = row.outcome(engine);
                    Some(outcome.wall?.saturating_sub(outcome.network?))
                })
                .collect();
            own.sort_unstable();
            Some((
                engine,
                Latency {
                    p50_ms: percentile(&own, 50)?,
                    p95_ms: percentile(&own, 95)?,
                    searches: own.len(),
                },
            ))
        })
        .collect()
}

/// The nearest-rank percentile of sorted times.
fn percentile(sorted: &[Duration], percent: usize) -> Option<f64> {
    let rank = (sorted.len() * percent).div_ceil(100).max(1);
    sorted.get(rank - 1).map(|time| time.as_secs_f64() * 1000.0)
}
