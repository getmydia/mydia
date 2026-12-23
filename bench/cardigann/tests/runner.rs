use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mydia_cardigann_bench::corpus::{Corpus, Definition};
use mydia_cardigann_bench::metrics::{Engine, Failure, Outcome, Row};
use mydia_cardigann_bench::redact::Redactor;
use mydia_cardigann_bench::release::Release;
use mydia_cardigann_bench::runner::{CALL_LIMIT, Contestant, Contestants, Tracker, rotation, run};

use crate::common::definition;
use crate::metrics::{failed, ok};

/// What an engine does with one definition and query.
type Script = fn(&str, &str) -> Outcome;
type Log = Arc<Mutex<Vec<(Engine, String)>>>;

struct Fake {
    engine: Engine,
    script: Script,
    log: Log,
}

struct FakeTracker {
    id: String,
    script: Script,
    log: Log,
    engine: Engine,
}

#[async_trait]
impl Contestant for Fake {
    async fn open(&self, definition: &Definition) -> Result<Arc<dyn Tracker>, Failure> {
        if definition.id == "closed" && self.engine == Engine::Prowlarr {
            return Err(Failure::new("not_in_prowlarr", "secret-key"));
        }
        Ok(Arc::new(FakeTracker {
            id: definition.id.clone(),
            script: self.script,
            log: Arc::clone(&self.log),
            engine: self.engine,
        }))
    }
}

#[async_trait]
impl Tracker for FakeTracker {
    async fn search(&self, term: &str) -> Outcome {
        self.log
            .lock()
            .unwrap()
            .push((self.engine, self.id.clone()));
        let outcome = (self.script)(&self.id, term);
        if matches!(&outcome.result, Err(failure) if failure.kind == "hang") {
            tokio::time::sleep(CALL_LIMIT * 2).await;
        }
        outcome
    }

    async fn info_hash(&self, release: &Release) -> Result<String, Failure> {
        assert!(
            !release.title.contains("unlucky"),
            "the grab of {}",
            self.id
        );
        Ok(format!("hash of {}", release.title))
    }
}

fn corpus(ids: &[&str]) -> Corpus {
    Corpus {
        commit: String::new(),
        definitions: ids.iter().map(|id| definition(id, String::new())).collect(),
        skipped: Vec::new(),
    }
}

fn contestants(scripts: [Script; 3]) -> (Contestants, Log) {
    let log = Log::default();
    let fake = |engine, script| {
        Arc::new(Fake {
            engine,
            script,
            log: Arc::clone(&log),
        }) as Arc<dyn Contestant>
    };
    let contestants = Contestants {
        prowlarr: fake(Engine::Prowlarr, scripts[0]),
        builtin: fake(Engine::Builtin, scripts[1]),
        prowlarr_based: fake(Engine::ProwlarrBased, scripts[2]),
    };
    (contestants, log)
}

fn kind(row: &Row, engine: Engine) -> &str {
    row.outcome(engine)
        .result
        .as_ref()
        .map_or_else(|failure| failure.kind.as_str(), |_| "ok")
}

const FINDS: Script = |_, _| ok(&["Tin Meadow"]);

#[test]
fn rotation_gives_each_engine_each_place() {
    for place in 0..3 {
        let mut engines = [0, 1, 2].map(|index| rotation(index)[place]);
        engines.sort_unstable();
        assert_eq!(engines, Engine::ALL);
    }
    assert_eq!(rotation(3), rotation(0));
}

#[tokio::test]
async fn definitions_run_one_after_another_in_rotated_order() {
    let (contestants, log) = contestants([FINDS; 3]);
    let seen = Mutex::new(0);
    let (rows, _) = run(
        &corpus(&["a", "b"]),
        &contestants,
        &Redactor::default(),
        |_| {
            *seen.lock().unwrap() += 1;
        },
    )
    .await;
    assert_eq!(rows.len(), 4);
    assert_eq!(*seen.lock().unwrap(), 4);
    let queries: Vec<_> = rows
        .iter()
        .map(|row| (row.id.as_str(), row.query))
        .collect();
    assert_eq!(
        queries,
        [("a", "movie"), ("a", "rss"), ("b", "movie"), ("b", "rss")]
    );
    let expected: Vec<(Engine, String)> = [("a", 0), ("a", 0), ("b", 1), ("b", 1)]
        .iter()
        .flat_map(|(id, index)| rotation(*index).map(|engine| (engine, (*id).to_owned())))
        .collect();
    assert_eq!(*log.lock().unwrap(), expected);
}

#[tokio::test]
async fn a_crash_is_a_result_and_the_run_goes_on() {
    let crash: Script = |id, _| {
        assert!(id != "a", "secret-key broke it");
        ok(&["Tin Meadow"])
    };
    let (contestants, _) = contestants([FINDS, crash, FINDS]);
    let redactor = Redactor::new(["secret-key".to_owned()]);
    let (rows, _) = run(&corpus(&["a", "b"]), &contestants, &redactor, |_| {}).await;
    assert_eq!(kind(&rows[0], Engine::Builtin), "crash");
    let failure = rows[0].builtin.result.as_ref().unwrap_err();
    assert_eq!(failure.detail, "[removed] broke it");
    assert_eq!(kind(&rows[0], Engine::ProwlarrBased), "ok");
    assert_eq!(kind(&rows[2], Engine::Builtin), "ok");
}

#[tokio::test(start_paused = true)]
async fn a_timeout_is_a_result_and_the_run_goes_on() {
    let hang: Script = |id, _| {
        if id == "a" {
            failed("hang")
        } else {
            ok(&["Tin Meadow"])
        }
    };
    let (contestants, _) = contestants([FINDS, FINDS, hang]);
    let started = tokio::time::Instant::now();
    let (rows, _) = run(
        &corpus(&["a", "b"]),
        &contestants,
        &Redactor::default(),
        |_| {},
    )
    .await;
    assert_eq!(kind(&rows[0], Engine::ProwlarrBased), "timeout");
    assert_eq!(kind(&rows[2], Engine::ProwlarrBased), "ok");
    let took = started.elapsed();
    assert!(took >= CALL_LIMIT * 2 && took < CALL_LIMIT * 2 + Duration::from_secs(1));
}

#[tokio::test]
async fn an_engine_that_cannot_open_a_definition_fails_every_query_of_it() {
    let (contestants, log) = contestants([FINDS; 3]);
    let redactor = Redactor::new(["secret-key".to_owned()]);
    let (rows, downloads) = run(&corpus(&["closed"]), &contestants, &redactor, |_| {}).await;
    for row in &rows {
        assert_eq!(kind(row, Engine::Prowlarr), "not_in_prowlarr");
        let failure = row.prowlarr.result.as_ref().unwrap_err();
        assert_eq!(failure.detail, "[removed]");
        assert_eq!(kind(row, Engine::Builtin), "ok");
    }
    assert_eq!(log.lock().unwrap().len(), 4);
    assert!(downloads.is_empty());
}

#[tokio::test]
async fn no_common_release_skips_the_download_check() {
    let other: Script = |_, _| ok(&["Iron Meadow"]);
    let (contestants, _) = contestants([FINDS, FINDS, other]);
    let (_, downloads) = run(&corpus(&["a"]), &contestants, &Redactor::default(), |_| {}).await;
    assert!(downloads.is_empty());
}

#[tokio::test]
async fn the_first_common_release_of_either_query_is_grabbed_once() {
    let late: Script = |_, term| {
        if term.is_empty() {
            ok(&["Iron Meadow", "Tin Meadow"])
        } else {
            ok(&[])
        }
    };
    let (contestants, _) = contestants([late, late, FINDS]);
    let (_, downloads) = run(&corpus(&["a"]), &contestants, &Redactor::default(), |_| {}).await;
    assert_eq!(downloads.len(), 1);
    for engine in Engine::ALL {
        assert_eq!(
            downloads[0].hash(engine),
            &Ok("hash of Tin Meadow".to_owned())
        );
    }
}

#[tokio::test]
async fn a_grab_that_crashes_is_a_failed_download() {
    let unlucky: Script = |_, _| ok(&["unlucky"]);
    let (contestants, _) = contestants([unlucky; 3]);
    let (_, downloads) = run(&corpus(&["a"]), &contestants, &Redactor::default(), |_| {}).await;
    assert_eq!(downloads[0].builtin.as_ref().unwrap_err().kind, "crash");
}

#[tokio::test]
async fn a_secret_in_a_title_is_removed() {
    let (contestants, _) = contestants([|_, _| ok(&["Tin secret-key Meadow"]); 3]);
    let redactor = Redactor::new(["secret-key".to_owned()]);
    let (rows, _) = run(&corpus(&["a"]), &contestants, &redactor, |_| {}).await;
    assert_eq!(
        rows[0].builtin.result.as_ref().unwrap()[0].title,
        "Tin [removed] Meadow"
    );
}
