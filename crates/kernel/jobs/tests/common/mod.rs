//! Shared test setup: a migrated database per backend, a fixed clock and
//! scriptable workers.
#![allow(dead_code, reason = "each test binary uses a subset")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_jobs::{Job, Jobs, Outcome, Worker, WorkerDef};

pub struct Env {
    pub db: TestDb,
    pub clock: Arc<FixedClock>,
    pub jobs: Jobs,
}

pub fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 16, 10, 0, 0).unwrap()
}

pub async fn env(backend: Backend) -> Env {
    let db = TestDb::migrated(backend).await;
    let clock = Arc::new(FixedClock::new(t0()));
    let jobs = Jobs::new(db.db().clone(), clock.clone());
    Env { db, clock, jobs }
}

type Script = dyn Fn(&Job) -> Outcome + Send + Sync;

/// A worker whose outcome is a closure; counts and records its calls.
pub struct TestWorker {
    pub def: WorkerDef,
    script: Box<Script>,
    pub calls: AtomicUsize,
    pub seen: Mutex<Vec<Job>>,
    pub backoff: Option<u64>,
}

impl TestWorker {
    pub fn new(
        def: WorkerDef,
        script: impl Fn(&Job) -> Outcome + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(TestWorker {
            def,
            script: Box::new(script),
            calls: AtomicUsize::new(0),
            seen: Mutex::new(Vec::new()),
            backoff: None,
        })
    }

    pub fn with_backoff(
        def: WorkerDef,
        seconds: u64,
        script: impl Fn(&Job) -> Outcome + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(TestWorker {
            def,
            script: Box::new(script),
            calls: AtomicUsize::new(0),
            seen: Mutex::new(Vec::new()),
            backoff: Some(seconds),
        })
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[mydia_jobs::async_trait]
impl Worker for TestWorker {
    fn def(&self) -> &WorkerDef {
        &self.def
    }

    async fn perform(&self, job: &Job) -> Outcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen.lock().unwrap().push(job.clone());
        (self.script)(job)
    }

    fn backoff(&self, job: &Job) -> u64 {
        self.backoff
            .unwrap_or_else(|| mydia_jobs::default_backoff(job.attempt, job.max_attempts))
    }
}
