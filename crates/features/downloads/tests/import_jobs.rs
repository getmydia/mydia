//! An import or a re-match the operator asks for takes the place of a waiting
//! job for the same download, and is refused while one runs.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::sync::Arc;

use common::{Ctx, ctx, job_rows};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_db::harness::{backends, execute_all};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_downloads::DownloadsError;
use mydia_downloads::entities::downloads;
use mydia_downloads::history::NewDownload;
use mydia_downloads::match_files::MatchFileChoice;
use mydia_jobs::{Engine, Job, Outcome, Worker, WorkerDef};
use mydia_library::Library;
use mydia_library::imports::{MEDIA_IMPORT, MEDIA_REMATCH};
use sea_orm::Set;
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-01-01T00:00:00Z";

async fn movie(ctx: &Ctx, title: &str) -> Uuid {
    let id = Uuid::new_v4();
    let sql = format!(
        "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
         VALUES ('{id}', 'movie', '{title}', 2021, TRUE, '{TS}', '{TS}')"
    );
    execute_all(ctx.db.db(), &[&sql]).await;
    id
}

/// A download whose import of `file` failed.
async fn failed_download(ctx: &Ctx, movie: Uuid, file: &str) -> downloads::Model {
    let row = ctx
        .service
        .create_download(NewDownload {
            media_item_id: Some(movie),
            title: "Paper.Lanterns.2021".to_owned(),
            metadata: Some(json!({"import_candidates": [{"path": file}]})),
            ..NewDownload::default()
        })
        .await
        .unwrap();
    let now = UtcSeconds::new(mydia_core::clock::Clock::now(ctx.clock.as_ref()));
    ctx.service
        .update_download(row, |active| {
            active.completed_at = Set(Some(now));
            active.import_failed_at = Set(Some(now));
            active.import_last_error = Set(Some("disk full".to_owned()));
        })
        .await
        .unwrap()
}

async fn queue(ctx: &Ctx, worker: &WorkerDef, args: Value) -> i64 {
    ctx.jobs.insert(worker.new_job(args)).await.unwrap().job.id
}

/// The arguments of the download's only unfinished job.
async fn the_waiting_job(ctx: &Ctx, worker: &WorkerDef) -> Value {
    let mut waiting: Vec<Value> = job_rows(&ctx.db)
        .await
        .into_iter()
        .filter(|(name, _, state, _)| name == worker.name && state == "available")
        .map(|(_, _, _, args)| args)
        .collect();
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    waiting.remove(0)
}

fn admin() -> Principal {
    Principal::new(
        Uuid::new_v4(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::Session,
    )
}

async fn match_file(
    ctx: &Ctx,
    row: &downloads::Model,
    path: &str,
) -> Result<usize, DownloadsError> {
    let library = Library::new(ctx.db.db().clone(), ctx.clock.clone(), ctx.events.clone());
    let choice = MatchFileChoice {
        path: path.to_owned(),
        episode_id: None,
    };
    ctx.service
        .import_matched_files(&library, &admin(), row, vec![choice])
        .await
}

#[tokio::test]
async fn an_action_takes_the_place_of_the_waiting_import() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lanterns.mkv").display().to_string();
        std::fs::write(&file, b"x").unwrap();
        let first = movie(&ctx, "Paper Kites").await;
        let second = movie(&ctx, "Paper Lanterns").await;
        let row = failed_download(&ctx, first, &file).await;
        // Queued by a version whose full imports had no `partial` key.
        let old = json!({"download_id": row.id.0, "save_path": "/old"});
        queue(&ctx, &MEDIA_IMPORT, old).await;

        assert_eq!(match_file(&ctx, &row, &file).await.unwrap(), 1);
        let args = the_waiting_job(&ctx, &MEDIA_IMPORT).await;
        assert_eq!(args["target_files"][0]["path"], json!(file), "{backend:?}");

        let matched = ctx.service.match_download(row, second, None).await.unwrap();
        assert_eq!(matched.media_item_id, Some(DbUuid(second)));
        let args = the_waiting_job(&ctx, &MEDIA_IMPORT).await;
        assert_eq!(args.get("target_files"), None, "{backend:?}");

        // A partial import of finished files runs next to the final one.
        let partial = json!({"download_id": matched.id.0, "partial": true});
        let partial = queue(&ctx, &MEDIA_IMPORT, partial).await;
        let retried = ctx
            .service
            .retry_download(matched.id.0, None)
            .await
            .unwrap();
        assert_eq!(retried.import_failed_at, None);
        let partial = ctx.jobs.get(partial).await.unwrap().unwrap();
        assert_eq!(partial.state.as_str(), "available", "{backend:?}");
        let states: Vec<String> = job_rows(&ctx.db)
            .await
            .into_iter()
            .map(|job| job.2)
            .collect();
        assert_eq!(
            states,
            [
                "cancelled",
                "cancelled",
                "cancelled",
                "available",
                "available"
            ],
            "{backend:?}"
        );
    }
}

struct Busy {
    def: WorkerDef,
    started: tokio::sync::mpsc::UnboundedSender<i64>,
}

#[mydia_jobs::async_trait]
impl Worker for Busy {
    fn def(&self) -> &WorkerDef {
        &self.def
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let _ = self.started.send(job.id);
        std::future::pending().await
    }
}

/// Runs a job of `worker` that never ends.
async fn run_forever(ctx: &Ctx, worker: WorkerDef, args: Value) -> tokio::task::JoinHandle<()> {
    queue(ctx, &worker, args).await;
    let (started, mut starts) = tokio::sync::mpsc::unbounded_channel();
    let engine = Engine::builder(ctx.jobs.clone())
        .worker(Arc::new(Busy {
            def: worker,
            started,
        }))
        .manual()
        .build()
        .unwrap();
    let run = tokio::spawn(async move {
        engine.run_once("default").await.unwrap();
    });
    starts.recv().await.unwrap();
    run
}

fn is_conflict<T>(result: Result<T, DownloadsError>, code: &str) -> bool {
    matches!(result, Err(DownloadsError::Conflict(message)) if message == code)
}

#[tokio::test]
async fn an_action_is_refused_while_the_import_runs() {
    // Full imports queued by an earlier version have no `partial` key.
    let forms = [json!({"partial": false}), json!({})];
    for (backend, mut args) in backends()
        .into_iter()
        .flat_map(|backend| forms.clone().map(|args| (backend, args)))
    {
        let ctx = ctx(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lanterns.mkv").display().to_string();
        std::fs::write(&file, b"x").unwrap();
        let first = movie(&ctx, "Paper Kites").await;
        let second = movie(&ctx, "Paper Lanterns").await;
        let row = failed_download(&ctx, first, &file).await;
        args["download_id"] = json!(row.id.0);
        let run = run_forever(&ctx, MEDIA_IMPORT, args).await;

        let service = &ctx.service;
        let result = match_file(&ctx, &row, &file).await;
        assert!(is_conflict(result, "import_running"), "{backend:?}");
        let result = service.match_download(row.clone(), second, None).await;
        assert!(is_conflict(result, "import_running"), "{backend:?}");
        let result = service.retry_download(row.id.0, None).await;
        assert!(is_conflict(result, "import_running"), "{backend:?}");
        // Nothing of the refused actions stays behind.
        let after = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(after, row, "{backend:?}");
        assert_eq!(job_rows(&ctx.db).await.len(), 1, "{backend:?}");
        run.abort();
    }
}

#[tokio::test]
async fn retrying_a_failed_rematch_runs_the_rematch() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let title = movie(&ctx, "Paper Lanterns").await;
        let row = failed_download(&ctx, title, "/dl/lanterns.mkv").await;
        let now = row.completed_at;
        let row = ctx
            .service
            .update_download(row, |active| active.imported_at = Set(now))
            .await
            .unwrap();

        let retried = ctx.service.retry_download(row.id.0, None).await.unwrap();
        assert_eq!(retried.import_failed_at, None, "{backend:?}");
        assert_eq!(retried.import_last_error, None, "{backend:?}");
        let args = the_waiting_job(&ctx, &MEDIA_REMATCH).await;
        assert_eq!(args, json!({"download_id": row.id.0}), "{backend:?}");
        assert_eq!(job_rows(&ctx.db).await.len(), 1, "{backend:?}: no import");

        // Without a failure there is nothing to retry.
        let kind = Some(mydia_downloads::model::RetryKind::Import);
        let result = ctx.service.retry_download(row.id.0, kind).await;
        assert!(is_conflict(result, "already_imported"), "{backend:?}");
    }
}
