//! Queue actor attribution (`Mydia.Downloads.Queue`'s `:actor_type` /
//! `:actor_id` options): user actions and the Library API environment key.
#![allow(
    clippy::float_cmp,
    clippy::match_same_arms,
    clippy::unnecessary_get_then_check,
    clippy::unused_async,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;
use common::{ctx, job_rows, spawn_router};
use mydia_db::harness::{backends, execute_all};
use mydia_downloads::history::NewDownload;
use mydia_downloads::model::ClientConfigInput;
use mydia_events::activity::ActivityRecord;
use tokio::sync::broadcast::Receiver;

async fn qbit_ok() -> StatusCode {
    StatusCode::OK
}

async fn spawn_qbit() -> String {
    let app = Router::new().route("/api/v2/torrents/delete", post(qbit_ok));
    spawn_router(app).await
}

async fn add_client(service: &mydia_downloads::Downloads, url: &str) -> String {
    let parsed = url::Url::parse(url).unwrap();
    service
        .create_client_config(ClientConfigInput {
            name: Some("qbit-queue".to_owned()),
            client_type: Some("qbittorrent".to_owned()),
            host: Some(parsed.host_str().unwrap().to_owned()),
            port: Some(i32::from(parsed.port().unwrap())),
            api_key: Some("test-key".to_owned()),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap()
        .name
}

fn drain(events: &mut Receiver<ActivityRecord>, kind: &str) -> Vec<ActivityRecord> {
    let mut out = Vec::new();
    while let Ok(event) = events.try_recv() {
        if event.kind == kind {
            out.push(event);
        }
    }
    out
}

#[tokio::test]
async fn cancel_and_reject_attribute_both_user_and_library_api_key() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let url = spawn_qbit().await;
        let client = add_client(&ctx.service, &url).await;
        let mut events = ctx.events.subscribe::<ActivityRecord>();

        for (actor_type, actor_id) in [("user", "user-42"), ("system", "library_api_key")] {
            let download = ctx
                .service
                .create_download(NewDownload {
                    title: format!("Cancel {actor_type}"),
                    download_client: Some(client.clone()),
                    download_client_id: Some("hash-cancel".to_owned()),
                    ..NewDownload::default()
                })
                .await
                .unwrap();
            ctx.service
                .cancel_download(download, false, actor_type, actor_id)
                .await
                .unwrap();
            let records = drain(&mut events, "download.cancelled");
            assert_eq!(records.len(), 1, "{backend:?} {actor_type}");
            assert_eq!(records[0].actor_type.as_deref(), Some(actor_type));
            assert_eq!(records[0].actor_id.as_deref(), Some(actor_id));
        }

        for (actor_type, actor_id) in [("user", "user-42"), ("system", "library_api_key")] {
            let download = ctx
                .service
                .create_download(NewDownload {
                    title: format!("Reject {actor_type}"),
                    ..NewDownload::default()
                })
                .await
                .unwrap();
            ctx.service
                .reject_release(download, "rejected_by_user", None, actor_type, actor_id)
                .await
                .unwrap();
            let records = drain(&mut events, "download.cancelled");
            assert_eq!(records.len(), 1, "{backend:?} {actor_type}");
            assert_eq!(records[0].actor_type.as_deref(), Some(actor_type));
            assert_eq!(records[0].actor_id.as_deref(), Some(actor_id));
        }
    }
}

const TS: &str = "2026-01-01T00:00:00Z";
const MAGNET: &str = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";

async fn insert_item(db: &mydia_db::Db, id: uuid::Uuid, kind: &str, title: &str) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', 1999, true, '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_episode(db: &mydia_db::Db, id: uuid::Uuid, show: uuid::Uuid, season: i32, ep: i32) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, air_date, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', {season}, {ep}, true, '2025-01-01', '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn create_blackhole(
    ctx: &common::Ctx,
    name: &str,
    categories: serde_json::Value,
    category: Option<&str>,
) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let watch = dir.path().join("watch");
    let completed = dir.path().join("completed");
    std::fs::create_dir_all(&watch).unwrap();
    std::fs::create_dir_all(&completed).unwrap();
    ctx.service
        .create_client_config(ClientConfigInput {
            name: Some(name.to_owned()),
            client_type: Some("blackhole".to_owned()),
            priority: Some(1),
            category: category.map(str::to_owned),
            categories: Some(categories),
            connection_settings: Some(serde_json::json!({
                "watch_folder": watch.to_string_lossy(),
                "completed_folder": completed.to_string_lossy(),
                "use_category_subfolders": true,
            })),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap();
    (dir, watch)
}

#[tokio::test]
async fn reject_queues_replacement_search_by_media_type_and_skips_deleted_items() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;

        let movie = uuid::Uuid::new_v4();
        insert_item(ctx.db.db(), movie, "movie", "Movie").await;
        let movie_row = service
            .create_download(NewDownload {
                media_item_id: Some(movie),
                title: "Movie.1999.1080p".to_owned(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        service
            .reject_release(movie_row, "rejected_by_user", None, "user", "u")
            .await
            .unwrap();
        let jobs = job_rows(&ctx.db).await;
        let movie_job = jobs
            .iter()
            .find(|(_, _, _, args)| args["media_item_id"] == serde_json::json!(movie))
            .expect("movie replacement search queued");
        assert_eq!(movie_job.0, "Mydia.Jobs.MovieSearch", "{backend:?}");
        assert_eq!(movie_job.3["mode"], "specific");

        // A TV-show download queues TVShowSearch show, even with no season
        // metadata that could be mistaken for a movie.
        let show = uuid::Uuid::new_v4();
        insert_item(ctx.db.db(), show, "tv_show", "Show").await;
        let show_row = service
            .create_download(NewDownload {
                media_item_id: Some(show),
                title: "Show.S01.1080p".to_owned(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        service
            .reject_release(show_row, "rejected_by_user", None, "user", "u")
            .await
            .unwrap();
        let jobs = job_rows(&ctx.db).await;
        let show_job = jobs
            .iter()
            .find(|(_, _, _, args)| {
                args["media_item_id"] == serde_json::json!(show) && args["mode"] == "show"
            })
            .expect("show replacement search queued");
        assert_eq!(show_job.0, "Mydia.Jobs.TVShowSearch", "{backend:?}");

        let episode = uuid::Uuid::new_v4();
        insert_episode(ctx.db.db(), episode, show, 1, 1).await;
        let ep_row = service
            .create_download(NewDownload {
                media_item_id: Some(show),
                episode_id: Some(episode),
                title: "Show.S01E01".to_owned(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        service
            .reject_release(ep_row, "rejected_by_user", None, "user", "u")
            .await
            .unwrap();
        let jobs = job_rows(&ctx.db).await;
        let ep_job = jobs
            .iter()
            .find(|(_, _, _, args)| args["episode_id"] == serde_json::json!(episode))
            .expect("episode replacement search queued");
        assert_eq!(ep_job.0, "Mydia.Jobs.TVShowSearch", "{backend:?}");
        assert_eq!(ep_job.3["mode"], "specific");

        // No resolvable media item queues nothing (a missing/deleted item's
        // association is nil in Elixir).
        let unscoped_row = service
            .create_download(NewDownload {
                title: "Unscoped".to_owned(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let before = job_rows(&ctx.db).await.len();
        service
            .reject_release(unscoped_row, "rejected_by_user", None, "user", "u")
            .await
            .unwrap();
        assert_eq!(job_rows(&ctx.db).await.len(), before, "{backend:?}");
    }
}

#[tokio::test]
async fn regrab_goes_through_initiate_with_duplicate_and_client_semantics() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;

        // Duplicate checks run: an occupying download for the same item blocks
        // the re-grab after the old row is deleted.
        let movie = uuid::Uuid::new_v4();
        insert_item(ctx.db.db(), movie, "movie", "Movie").await;
        let other = service
            .create_download(NewDownload {
                media_item_id: Some(movie),
                title: "Movie other".to_owned(),
                download_client: Some("test-client".to_owned()),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let target = service
            .create_download(NewDownload {
                media_item_id: Some(movie),
                title: "Movie".to_owned(),
                download_url: Some(MAGNET.to_owned()),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let error = service.regrab_download(target.clone()).await.unwrap_err();
        assert_eq!(error.to_string(), "duplicate_download", "{backend:?}");
        assert!(service.get_download(target.id.0).await.unwrap().is_none());
        assert!(service.get_download(other.id.0).await.unwrap().is_some());
        service.delete_download(other.id.0).await.unwrap();

        // A missing named client is an error, never a silent fallback to
        // another configured client.
        let (_dir, watch) = create_blackhole(&ctx, "available", serde_json::json!({}), None).await;
        let gone_row = service
            .create_download(NewDownload {
                title: "Gone".to_owned(),
                download_url: Some(MAGNET.to_owned()),
                download_client: Some("gone".to_owned()),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let error = service.regrab_download(gone_row).await.unwrap_err();
        assert_eq!(error.to_string(), "client_not_found: gone", "{backend:?}");
        assert!(service.list_downloads().await.unwrap().is_empty());
        assert!(std::fs::read_dir(&watch).unwrap().next().is_none());

        // Per-content-type category resolution applies (not the legacy single
        // category), and the same client receives the release.
        let (_dir2, watch2) = create_blackhole(
            &ctx,
            "categorized",
            serde_json::json!({"movie": "movies"}),
            Some("legacy"),
        )
        .await;
        let categorized_movie = uuid::Uuid::new_v4();
        insert_item(ctx.db.db(), categorized_movie, "movie", "Categorized").await;
        let row = service
            .create_download(NewDownload {
                media_item_id: Some(categorized_movie),
                title: "Categorized.1999.1080p".to_owned(),
                download_url: Some(MAGNET.to_owned()),
                download_client: Some("categorized".to_owned()),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let created = service.regrab_download(row).await.unwrap();
        assert_eq!(created.download_client.as_deref(), Some("categorized"));
        assert_eq!(
            created.media_item_id.as_ref().map(|id| id.0),
            Some(categorized_movie)
        );
        let movies = watch2.join("movies");
        assert!(movies.is_dir(), "{backend:?} missing {}", movies.display());
        assert!(std::fs::read_dir(&movies).unwrap().next().is_some());
        assert!(!watch2.join("legacy").exists(), "{backend:?}");
    }
}
