//! Asks the three engines the same questions, one engine at a time.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::task::JoinError;

use crate::corpus::{Corpus, Definition};
use crate::matcher::same;
use crate::metrics::{DownloadRow, Engine, Failure, Outcome, Row};
use crate::redact::Redactor;
use crate::release::Release;

/// The longest one call may take. The engines have [`crate::engines::DEADLINE`],
/// so only one that hangs gets here.
pub const CALL_LIMIT: Duration = Duration::from_secs(130);

/// One of the three engines.
#[async_trait]
pub trait Contestant: Send + Sync {
    /// Sets the engine up for one definition.
    async fn open(&self, definition: &Definition) -> Result<Arc<dyn Tracker>, Failure>;
}

/// A definition, as one engine runs it.
#[async_trait]
pub trait Tracker: Send + Sync {
    async fn search(&self, term: &str) -> Outcome;

    /// Of the torrent that this engine gets for a release it found.
    async fn info_hash(&self, release: &Release) -> Result<String, Failure>;
}

pub struct Contestants {
    pub prowlarr: Arc<dyn Contestant>,
    pub builtin: Arc<dyn Contestant>,
    pub prowlarr_based: Arc<dyn Contestant>,
}

impl Contestants {
    fn get(&self, engine: Engine) -> &Arc<dyn Contestant> {
        match engine {
            Engine::Prowlarr => &self.prowlarr,
            Engine::Builtin => &self.builtin,
            Engine::ProwlarrBased => &self.prowlarr_based,
        }
    }
}

/// One value per engine.
struct Each<T> {
    prowlarr: T,
    builtin: T,
    prowlarr_based: T,
}

impl<T> Each<T> {
    fn get(&self, engine: Engine) -> &T {
        match engine {
            Engine::Prowlarr => &self.prowlarr,
            Engine::Builtin => &self.builtin,
            Engine::ProwlarrBased => &self.prowlarr_based,
        }
    }

    /// Calls `make` for one engine after another, in `order`.
    #[expect(clippy::expect_used, reason = "a rotation has every engine")]
    async fn in_order<F: Future<Output = T>>(
        order: [Engine; 3],
        mut make: impl FnMut(Engine) -> F,
    ) -> Self {
        let (mut prowlarr, mut builtin, mut prowlarr_based) = (None, None, None);
        for engine in order {
            let value = Some(make(engine).await);
            match engine {
                Engine::Prowlarr => prowlarr = value,
                Engine::Builtin => builtin = value,
                Engine::ProwlarrBased => prowlarr_based = value,
            }
        }
        let missing = "a rotation has every engine";
        Self {
            prowlarr: prowlarr.expect(missing),
            builtin: builtin.expect(missing),
            prowlarr_based: prowlarr_based.expect(missing),
        }
    }
}

type Opened = Result<Arc<dyn Tracker>, Failure>;

/// The order the engines run in for the definition at `index`, so that a
/// tracker which tires of requests does so for each of them alike.
#[must_use]
pub fn rotation(index: usize) -> [Engine; 3] {
    let mut engines = Engine::ALL;
    engines.rotate_left(index % 3);
    engines
}

/// Runs every definition, one at a time: searches that shared the processor
/// would count as latency. A crash or a timeout is a result like any other.
pub async fn run(
    corpus: &Corpus,
    contestants: &Contestants,
    redactor: &Redactor,
    progress: impl Fn(&Row),
) -> (Vec<Row>, Vec<DownloadRow>) {
    let mut rows = Vec::new();
    let mut downloads = Vec::new();
    for (index, definition) in corpus.definitions.iter().enumerate() {
        let order = rotation(index);
        let opened = Each::in_order(order, |engine| {
            let contestant = Arc::clone(contestants.get(engine));
            let definition = definition.clone();
            guarded(async move { contestant.open(&definition).await })
        })
        .await;
        let mut found = Vec::new();
        for query in definition.queries {
            let results = Each::in_order(order, |engine| {
                let opened = opened.get(engine).clone();
                async move { search(opened, query.term, redactor).await }
            })
            .await;
            let row = Row {
                id: definition.id.clone(),
                query: query.label,
                delayed: definition.delayed,
                prowlarr: results.prowlarr,
                builtin: results.builtin,
                prowlarr_based: results.prowlarr_based,
            };
            progress(&row);
            found.push(row);
        }
        if let Some(row) = check_download(definition, order, &opened, &found, redactor).await {
            downloads.push(row);
        }
        rows.extend(found);
    }
    (rows, downloads)
}

async fn search(opened: Opened, term: &'static str, redactor: &Redactor) -> Outcome {
    let searched = match opened {
        Ok(tracker) => guarded(async move { Ok(tracker.search(term).await) }).await,
        Err(failure) => Err(failure),
    };
    let outcome = searched.unwrap_or_else(|failure| Outcome {
        result: Err(failure),
        wall: None,
        network: None,
    });
    let clean = |release: Release| Release {
        title: redactor.clean(&release.title),
        ..release
    };
    let result = outcome.result.map_err(|failure| redactor.failure(failure));
    Outcome {
        result: result.map(|releases| releases.into_iter().map(clean).collect()),
        ..outcome
    }
}

/// Grabs the first release that all three engines found, for one of the
/// queries.
async fn check_download(
    definition: &Definition,
    order: [Engine; 3],
    opened: &Each<Opened>,
    rows: &[Row],
    redactor: &Redactor,
) -> Option<DownloadRow> {
    let common = rows.iter().find_map(common_release)?;
    let hashes = Each::in_order(order, |engine| {
        let opened = opened.get(engine).clone();
        let release = common.get(engine).clone();
        async move {
            let tracker = opened?;
            let grabbed = guarded(async move { tracker.info_hash(&release).await }).await;
            grabbed.map_err(|failure| redactor.failure(failure))
        }
    })
    .await;
    Some(DownloadRow {
        id: definition.id.clone(),
        prowlarr: hashes.prowlarr,
        builtin: hashes.builtin,
        prowlarr_based: hashes.prowlarr_based,
    })
}

/// The same release as each engine found it.
fn common_release(row: &Row) -> Option<Each<Release>> {
    let found = |engine| row.outcome(engine).result.as_deref().unwrap_or_default();
    found(Engine::Prowlarr).iter().find_map(|release| {
        let like = |engine| {
            found(engine)
                .iter()
                .find(|other| same(release, other))
                .cloned()
        };
        Some(Each {
            prowlarr: release.clone(),
            builtin: like(Engine::Builtin)?,
            prowlarr_based: like(Engine::ProwlarrBased)?,
        })
    })
}

/// Runs a call in a task of its own, so that neither a crash nor a call that
/// never ends stops the run.
async fn guarded<T: Send + 'static>(
    call: impl Future<Output = Result<T, Failure>> + Send + 'static,
) -> Result<T, Failure> {
    let mut task = tokio::spawn(call);
    match tokio::time::timeout(CALL_LIMIT, &mut task).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(error)) => Err(Failure::new("crash", crash_message(error))),
        Err(_) => {
            task.abort();
            let detail = format!("no answer in {} s", CALL_LIMIT.as_secs());
            Err(Failure::new("timeout", detail))
        }
    }
}

fn crash_message(error: JoinError) -> String {
    match error.try_into_panic() {
        Ok(panic) => panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
            .unwrap_or_default(),
        Err(error) => error.to_string(),
    }
}
