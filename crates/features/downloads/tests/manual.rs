//! The downloads side of manual search with grab: the `ManualSearchDownloads`
//! hook (blocking downloads + prior attempts) and `DownloadGrab::initiate_manual`
//! (manual `Queue.initiate_download/2` semantics).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::significant_drop_tightening,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::Duration;
use common::{Ctx, ctx};
use mydia_config::SettingsRegistry;
use mydia_core::clock::Clock as _;
use mydia_db::harness::{backends, execute_all};
use mydia_downloads::history::NewDownload;
use mydia_downloads::model::ClientConfigInput;
use mydia_downloads::{DownloadGrabCompleted, DownloadGrabFailed, DownloadsFeature};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_indexers::IndexersFeature;
use mydia_indexers::hooks::{DownloadGrab, ManualSearchDownloads};
use mydia_indexers::model::{
    ManualGrabInput, ManualSearchContext, PriorAttempt, SearchResult, SearchResultMetadata,
};
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-01-01T00:00:00Z";

async fn insert_media_item(db: &mydia_db::Db, id: Uuid, kind: &str, title: &str) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', 1999, true, '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_episode(
    db: &mydia_db::Db,
    id: Uuid,
    media_item_id: Uuid,
    season: i32,
    episode: i32,
) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, air_date, inserted_at, updated_at) \
             VALUES ('{id}', '{media_item_id}', {season}, {episode}, true, '2025-01-01', '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_episode_file(db: &mydia_db::Db, show_id: Uuid, episode_id: Uuid) {
    let file_id = Uuid::new_v4();
    let link_id = Uuid::new_v4();
    execute_all(
        db,
        &[
            &format!(
                "INSERT INTO media_files (id, media_item_id, episode_id, relative_path, size, inserted_at, updated_at) \
                 VALUES ('{file_id}', '{show_id}', '{episode_id}', 'Show/Season 01/S01E01.mkv', 100, '{TS}', '{TS}')"
            ),
            &format!(
                "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at) \
                 VALUES ('{link_id}', '{file_id}', '{episode_id}', '{TS}', '{TS}')"
            ),
        ],
    )
    .await;
}

fn build_state(ctx: &Ctx) -> AppState {
    let mut services = ServicesBuilder::default();
    let provide_ctx = ProvideCtx {
        db: ctx.db.db().clone(),
        events: EventBus::new(64),
        clock: ctx.clock.clone(),
        config: ctx.config.clone(),
    };
    DownloadsFeature
        .provide(&provide_ctx, &mut services)
        .unwrap();
    IndexersFeature
        .provide(&provide_ctx, &mut services)
        .unwrap();
    AppState {
        db: provide_ctx.db,
        events: provide_ctx.events,
        config: provide_ctx.config,
        clock: provide_ctx.clock,
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    }
}

async fn create_blackhole(
    ctx: &Ctx,
    name: &str,
    categories: Value,
    category: Option<&str>,
) -> (tempfile::TempDir, String) {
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
            connection_settings: Some(json!({
                "watch_folder": watch.to_string_lossy(),
                "completed_folder": completed.to_string_lossy(),
                "use_category_subfolders": true,
            })),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap();
    (dir, watch.to_string_lossy().into_owned())
}

fn magnet(hash_char: char) -> String {
    format!("magnet:?xt=urn:btih:{}", hash_char.to_string().repeat(40))
}

fn torrent_result(title: &str, url: &str) -> SearchResult {
    let mut result = SearchResult::new(title, 2_000_000, Some(30), Some(2), url, "TestIndexer");
    result.download_protocol = Some("torrent".to_owned());
    result.guid = Some("guid-1".to_owned());
    result
}

fn release_file(watch: &str, category: &str, hash_char: char) -> std::path::PathBuf {
    let name = format!(
        "{}.magnet",
        hash_char.to_string().repeat(40).to_ascii_uppercase()
    );
    if category.is_empty() {
        Path::new(watch).join(name)
    } else {
        Path::new(watch).join(category).join(name)
    }
}

#[derive(Clone, Default)]
struct DelayedTransmission {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    added: Arc<Mutex<Vec<String>>>,
}

async fn delayed_transmission_rpc(
    State(state): State<DelayedTransmission>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if headers.get("x-transmission-session-id").is_none() {
        return (
            StatusCode::CONFLICT,
            [("x-transmission-session-id", "session-1")],
            "",
        )
            .into_response();
    }
    let method = body["method"].as_str().unwrap_or("");
    let response = match method {
        "torrent-add" => {
            let url = body["arguments"]["filename"]
                .as_str()
                .unwrap_or("")
                .to_owned();
            state.added.lock().unwrap().push(url);
            state.entered.notify_one();
            state.release.notified().await;
            json!({
                "result": "success",
                "arguments": {"torrent-added": {"hashString": "ABCDEF0123456789ABCDEF0123456789ABCDEF01"}}
            })
        }
        "torrent-get" => json!({"result": "success", "arguments": {"torrents": []}}),
        _ => json!({"result": "success", "arguments": {}}),
    };
    Json(response).into_response()
}

async fn add_transmission_config(ctx: &Ctx, url: &str, name: &str) {
    let parsed = url::Url::parse(url).unwrap();
    ctx.service
        .create_client_config(ClientConfigInput {
            name: Some(name.to_owned()),
            client_type: Some("transmission".to_owned()),
            host: Some(parsed.host_str().unwrap().to_owned()),
            port: Some(i32::from(parsed.port().unwrap())),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap();
}

async fn recv_event<T: Clone>(rx: &mut tokio::sync::broadcast::Receiver<T>) -> T {
    tokio::time::timeout(StdDuration::from_secs(10), rx.recv())
        .await
        .expect("grab event timed out")
        .expect("grab event channel closed")
}

#[tokio::test]
async fn manual_grab_skips_existing_files_and_blacklist_and_files_season_packs() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = build_state(&ctx);
        let (_dir, watch) = create_blackhole(
            &ctx,
            "blackhole-main",
            json!({"tv": "tv-cat", "movie": "movie-cat"}),
            Some("legacy"),
        )
        .await;
        let show_id = Uuid::new_v4();
        insert_media_item(&state.db, show_id, "tv_show", "Test Show").await;
        let episode_id = Uuid::new_v4();
        insert_episode(&state.db, episode_id, show_id, 1, 1).await;
        // The episode already has a file: manual grabs skip the existing-file
        // check.
        insert_episode_file(&state.db, show_id, episode_id).await;
        // An active ban on the season pack's hash does not block a manual grab.
        let pack_hash = "b".repeat(40);
        execute_all(
            &state.db,
            &[&format!(
                "INSERT INTO release_blacklist (id, indexer, guid, title, failure_reason, info_hash, inserted_at) \
                 VALUES ('{}', 'testindexer', 'guid-pack', 'Test Show S01', 'stalled', '{pack_hash}', '{TS}')",
                Uuid::new_v4()
            )],
        )
        .await;

        let grab = state
            .services
            .get::<dyn DownloadGrab>()
            .expect("downloads provides DownloadGrab");
        let mut completed = state.events.subscribe::<DownloadGrabCompleted>();
        let mut duplicate = state
            .events
            .subscribe::<mydia_downloads::DownloadGrabDuplicate>();

        // Episode context: metadata cleared, existing file ignored, category tv-cat.
        let episode_url = magnet('a');
        let mut episode_result = torrent_result("Test Show S01E01 1080p WEB-DL x264", &episode_url);
        episode_result.metadata = Some(SearchResultMetadata {
            source_download_url: Some("http://old.example/download".to_owned()),
            ..SearchResultMetadata::default()
        });
        let outcome = grab
            .initiate_manual(&ManualGrabInput {
                result: episode_result,
                media_item_id: Some(show_id),
                episode_id: Some(episode_id),
                season_number: None,
                library_path_id: None,
                client_name: None,
                category: None,
                actor_type: Some("user".to_owned()),
                actor_id: Some("manual_search".to_owned()),
                file_choice: None,
            })
            .await
            .unwrap();
        // The hook answers with the optimistic client-less row.
        assert_eq!(outcome.download.media_item_id, Some(show_id));
        assert_eq!(outcome.download.episode_id, Some(episode_id));
        assert_eq!(outcome.download.download_client, None);
        assert_eq!(outcome.download.download_client_id, None);
        assert_eq!(outcome.download.metadata["season_pack"], Value::Null);
        assert_eq!(outcome.download.metadata["season_number"], Value::Null);
        assert!(!outcome.target.season_pack);
        assert_eq!(outcome.target.season_number, None);
        assert_eq!(outcome.target.media_item_id, Some(show_id));
        let event = recv_event(&mut completed).await;
        assert_eq!(event.download_id, outcome.download.id);
        let row = ctx
            .service
            .get_download(outcome.download.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.download_client.as_deref(), Some("blackhole-main"));
        let persisted: Value =
            serde_json::from_str(row.metadata.as_deref().expect("metadata persisted")).unwrap();
        assert_eq!(persisted, outcome.download.metadata);
        assert!(
            release_file(&watch, "tv-cat", 'a').is_file(),
            "{backend:?} expected tv-cat blackhole file"
        );

        // Season pack context: metadata season_pack + season_number, blacklisted
        // hash still grabbed, existing episode files ignored.
        let pack_url = magnet('b');
        let pack_result = torrent_result("Test Show S01 1080p WEB-DL x264", &pack_url);
        let outcome = grab
            .initiate_manual(&ManualGrabInput {
                result: pack_result,
                media_item_id: Some(show_id),
                episode_id: None,
                season_number: Some(1),
                library_path_id: None,
                client_name: None,
                category: None,
                actor_type: Some("user".to_owned()),
                actor_id: Some("manual_search".to_owned()),
                file_choice: None,
            })
            .await
            .unwrap();
        assert_eq!(outcome.download.episode_id, None);
        assert_eq!(outcome.download.download_client, None);
        assert_eq!(outcome.download.metadata["season_pack"], true);
        assert_eq!(outcome.download.metadata["season_number"], 1);
        assert_eq!(outcome.download.metadata["episode_ids"], Value::Null);
        assert_eq!(outcome.target.season_number, Some(1));
        assert!(outcome.target.season_pack);
        let event = recv_event(&mut completed).await;
        assert_eq!(event.download_id, outcome.download.id);
        assert!(release_file(&watch, "tv-cat", 'b').is_file(), "{backend:?}");

        // Active duplicate downloads still block: the background task deletes
        // the optimistic row and publishes grab_duplicate.
        let movie_id = Uuid::new_v4();
        insert_media_item(&state.db, movie_id, "movie", "The Matrix").await;
        ctx.service
            .create_download(NewDownload {
                media_item_id: Some(movie_id),
                title: "The Matrix 1999 1080p".to_owned(),
                download_client: Some("blackhole-main".to_owned()),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let outcome = grab
            .initiate_manual(&ManualGrabInput {
                result: torrent_result("The Matrix 1999 1080p", &magnet('c')),
                media_item_id: Some(movie_id),
                episode_id: None,
                season_number: None,
                library_path_id: None,
                client_name: None,
                category: None,
                actor_type: None,
                actor_id: None,
                file_choice: None,
            })
            .await
            .unwrap();
        assert_eq!(outcome.download.download_client, None);
        let event = recv_event(&mut duplicate).await;
        assert_eq!(event.download_id, outcome.download.id);
        assert_eq!(event.reason, "duplicate_download");
        assert!(
            ctx.service
                .get_download(outcome.download.id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(completed.try_recv().is_err());
    }
}

#[tokio::test]
async fn manual_grab_returns_before_the_client_answers_and_publishes_success() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = build_state(&ctx);
        let mock = DelayedTransmission::default();
        let app = Router::new()
            .route("/transmission/rpc", post(delayed_transmission_rpc))
            .with_state(mock.clone());
        let url = common::spawn_router(app).await;
        add_transmission_config(&ctx, &url, "delayed-transmission").await;
        let movie_id = Uuid::new_v4();
        insert_media_item(&state.db, movie_id, "movie", "The Matrix").await;

        let grab = state
            .services
            .get::<dyn DownloadGrab>()
            .expect("downloads provides DownloadGrab");
        let mut completed = state.events.subscribe::<DownloadGrabCompleted>();
        let mut failed = state.events.subscribe::<DownloadGrabFailed>();
        let mut duplicate = state
            .events
            .subscribe::<mydia_downloads::DownloadGrabDuplicate>();

        let outcome = grab
            .initiate_manual(&ManualGrabInput {
                result: torrent_result("The Matrix 1999 1080p", &magnet('d')),
                media_item_id: Some(movie_id),
                episode_id: None,
                season_number: None,
                library_path_id: None,
                client_name: None,
                category: None,
                actor_type: Some("user".to_owned()),
                actor_id: Some("manual_search".to_owned()),
                file_choice: None,
            })
            .await
            .unwrap();
        assert_eq!(outcome.download.download_client, None);
        assert_eq!(outcome.download.download_client_id, None);

        // The background task has reached the client and is waiting for its
        // answer while the caller already holds the optimistic row.
        tokio::time::timeout(StdDuration::from_secs(10), mock.entered.notified())
            .await
            .expect("the grab task should reach the client");
        let row = ctx
            .service
            .get_download(outcome.download.id)
            .await
            .unwrap()
            .expect("the optimistic row exists");
        assert!(row.download_client.is_none());
        assert!(row.download_client_id.is_none());
        assert!(row.error_message.is_none());
        assert!(completed.try_recv().is_err());
        assert!(failed.try_recv().is_err());
        assert!(duplicate.try_recv().is_err());

        mock.release.notify_one();
        let event = recv_event(&mut completed).await;
        assert_eq!(event.download_id, outcome.download.id);
        let row = ctx
            .service
            .get_download(outcome.download.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.download_client.as_deref(), Some("delayed-transmission"));
        assert_eq!(
            row.download_client_id.as_deref(),
            Some("ABCDEF0123456789ABCDEF0123456789ABCDEF01")
        );
        assert!(failed.try_recv().is_err());
        assert!(duplicate.try_recv().is_err());
        assert_eq!(mock.added.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn manual_grab_publishes_failure_when_the_client_cannot_be_selected() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = build_state(&ctx);
        let movie_id = Uuid::new_v4();
        insert_media_item(&state.db, movie_id, "movie", "The Matrix").await;

        let grab = state
            .services
            .get::<dyn DownloadGrab>()
            .expect("downloads provides DownloadGrab");
        let mut completed = state.events.subscribe::<DownloadGrabCompleted>();
        let mut failed = state.events.subscribe::<DownloadGrabFailed>();

        let outcome = grab
            .initiate_manual(&ManualGrabInput {
                result: torrent_result("The Matrix 1999 1080p", &magnet('e')),
                media_item_id: Some(movie_id),
                episode_id: None,
                season_number: None,
                library_path_id: None,
                client_name: None,
                category: None,
                actor_type: Some("user".to_owned()),
                actor_id: Some("manual_search".to_owned()),
                file_choice: None,
            })
            .await
            .unwrap();
        assert_eq!(outcome.download.download_client, None);
        assert_eq!(outcome.download.download_client_id, None);

        let event = recv_event(&mut failed).await;
        assert_eq!(event.download_id, outcome.download.id);
        assert_eq!(event.reason, "No download clients are configured");
        let row = ctx
            .service
            .get_download(outcome.download.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.error_message.as_deref(), Some(event.reason.as_str()));
        assert!(row.download_client.is_none());
        assert!(completed.try_recv().is_err());
    }
}

async fn occupying_download(
    ctx: &Ctx,
    media_item_id: Option<Uuid>,
    episode_id: Option<Uuid>,
    title: &str,
    metadata: Option<Value>,
) -> Uuid {
    let row = ctx
        .service
        .create_download(NewDownload {
            media_item_id,
            episode_id,
            title: title.to_owned(),
            download_client: Some("blackhole-main".to_owned()),
            metadata,
            ..NewDownload::default()
        })
        .await
        .unwrap();
    row.id.0
}

async fn failed_download(
    ctx: &Ctx,
    media_item_id: Option<Uuid>,
    episode_id: Option<Uuid>,
    url: &str,
    metadata: Option<Value>,
    error: &str,
    age_seconds: i64,
) -> Uuid {
    let row = ctx
        .service
        .create_download(NewDownload {
            media_item_id,
            episode_id,
            title: "Failed release".to_owned(),
            download_url: Some(url.to_owned()),
            download_client: Some("blackhole-main".to_owned()),
            metadata,
            ..NewDownload::default()
        })
        .await
        .unwrap();
    let updated = ctx.clock.now() - Duration::seconds(age_seconds);
    execute_all(
        ctx.db.db(),
        &[&format!(
            "UPDATE downloads SET error_message = '{error}', updated_at = '{}' WHERE id = '{}'",
            updated.format("%Y-%m-%dT%H:%M:%SZ"),
            row.id.0
        )],
    )
    .await;
    row.id.0
}

async fn ban(
    ctx: &Ctx,
    indexer: &str,
    guid: &str,
    reason: &str,
    info_hash: Option<&str>,
    fallback_guid: Option<&str>,
    expires_at: Option<String>,
) -> Uuid {
    let id = Uuid::new_v4();
    let hash = info_hash.map_or_else(|| "NULL".to_owned(), |hash| format!("'{hash}'"));
    let fallback = fallback_guid.map_or_else(|| "NULL".to_owned(), |guid| format!("'{guid}'"));
    let expires = expires_at.map_or_else(|| "NULL".to_owned(), |at| format!("'{at}'"));
    execute_all(
        ctx.db.db(),
        &[&format!(
            "INSERT INTO release_blacklist (id, indexer, guid, title, failure_reason, info_hash, fallback_guid, expires_at, inserted_at) \
             VALUES ('{id}', '{indexer}', '{guid}', 'Release', '{reason}', {hash}, {fallback}, {expires}, '{TS}')"
        )],
    )
    .await;
    id
}

fn result(title: &str, url: &str, indexer: &str, guid: Option<&str>) -> SearchResult {
    let mut result = SearchResult::new(title, 1000, Some(5), Some(1), url, indexer);
    result.guid = guid.map(str::to_owned);
    result
}

#[tokio::test]
async fn manual_search_hook_reports_blocking_downloads_and_prior_attempts() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = build_state(&ctx);
        let hook = state
            .services
            .get::<dyn ManualSearchDownloads>()
            .expect("downloads provides ManualSearchDownloads");

        // ---- Blocking downloads ----
        let movie_id = Uuid::new_v4();
        insert_media_item(&state.db, movie_id, "movie", "The Matrix").await;
        let movie_dl = occupying_download(&ctx, Some(movie_id), None, "Matrix active", None).await;
        // Failed and imported rows do not occupy their target.
        let failed_id = failed_download(&ctx, Some(movie_id), None, "u", None, "boom", 10).await;
        assert_ne!(movie_dl, failed_id);
        let imported = ctx
            .service
            .create_download(NewDownload {
                media_item_id: Some(movie_id),
                title: "Matrix imported".to_owned(),
                download_client: Some("blackhole-main".to_owned()),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        execute_all(
            ctx.db.db(),
            &[&format!(
                "UPDATE downloads SET imported_at = '{TS}' WHERE id = '{}'",
                imported.id.0
            )],
        )
        .await;

        let blocking = hook
            .blocking_downloads(&ManualSearchContext {
                media_item_id: Some(movie_id),
                episode_id: None,
                season_number: None,
                media_kind: Some("movie".to_owned()),
            })
            .await
            .unwrap();
        assert_eq!(blocking.len(), 1, "{backend:?}");
        assert_eq!(blocking[0].id, movie_dl);
        assert_eq!(blocking[0].status, "downloading");

        // Episode context scopes by episode.
        let show_id = Uuid::new_v4();
        insert_media_item(&state.db, show_id, "tv_show", "The Boys").await;
        let ep1 = Uuid::new_v4();
        let ep2 = Uuid::new_v4();
        insert_episode(&state.db, ep1, show_id, 3, 1).await;
        insert_episode(&state.db, ep2, show_id, 3, 2).await;
        let ep_dl =
            occupying_download(&ctx, Some(show_id), Some(ep1), "The Boys S03E01", None).await;
        let ep_blocking = hook
            .blocking_downloads(&ManualSearchContext {
                media_item_id: Some(show_id),
                episode_id: Some(ep1),
                season_number: None,
                media_kind: Some("tv_show".to_owned()),
            })
            .await
            .unwrap();
        assert_eq!(ep_blocking.len(), 1);
        assert_eq!(ep_blocking[0].id, ep_dl);
        assert_eq!(ep_blocking[0].episode_id, Some(ep1));
        let other_ep = hook
            .blocking_downloads(&ManualSearchContext {
                media_item_id: Some(show_id),
                episode_id: Some(ep2),
                season_number: None,
                media_kind: Some("tv_show".to_owned()),
            })
            .await
            .unwrap();
        assert!(other_ep.is_empty());

        // Season context matches season packs for that season only.
        let pack_dl = occupying_download(
            &ctx,
            Some(show_id),
            None,
            "The Boys S03 COMPLETE",
            Some(json!({"season_pack": true, "season_number": 3})),
        )
        .await;
        occupying_download(
            &ctx,
            Some(show_id),
            None,
            "The Boys S02 COMPLETE",
            Some(json!({"season_pack": true, "season_number": 2})),
        )
        .await;
        occupying_download(&ctx, Some(show_id), None, "The Boys plain", Some(json!({}))).await;
        let season_blocking = hook
            .blocking_downloads(&ManualSearchContext {
                media_item_id: Some(show_id),
                episode_id: None,
                season_number: Some(3),
                media_kind: Some("tv_show".to_owned()),
            })
            .await
            .unwrap();
        assert_eq!(season_blocking.len(), 1, "{season_blocking:?}");
        assert_eq!(season_blocking[0].id, pack_dl);
        assert_eq!(season_blocking[0].metadata["season_pack"], true);
        // A whole-show context has no blocking target.
        let whole_show = hook
            .blocking_downloads(&ManualSearchContext {
                media_item_id: Some(show_id),
                episode_id: None,
                season_number: None,
                media_kind: Some("tv_show".to_owned()),
            })
            .await
            .unwrap();
        assert!(whole_show.is_empty());

        // ---- Prior attempts ----
        let prior_movie = Uuid::new_v4();
        insert_media_item(&state.db, prior_movie, "movie", "Prior Movie").await;
        let failed_url = "http://example.test/failed.torrent";
        failed_download(
            &ctx,
            Some(prior_movie),
            None,
            failed_url,
            None,
            "older",
            600,
        )
        .await;
        let newer =
            failed_download(&ctx, Some(prior_movie), None, failed_url, None, "newer", 60).await;
        let newer_row = ctx.service.get_download(newer).await.unwrap().unwrap();
        let newer_at = newer_row.updated_at.get();
        failed_download(
            &ctx,
            Some(prior_movie),
            None,
            "http://example.test/other-item.torrent",
            None,
            "unrelated",
            30,
        )
        .await;
        let attempts = hook
            .prior_attempts(
                &ManualSearchContext {
                    media_item_id: Some(prior_movie),
                    episode_id: None,
                    season_number: None,
                    media_kind: Some("movie".to_owned()),
                },
                &[
                    result("Failed release", failed_url, "TestIndexer", Some("g1")),
                    result(
                        "Never tried",
                        "http://example.test/untried.torrent",
                        "TestIndexer",
                        Some("g2"),
                    ),
                ],
            )
            .await
            .unwrap();
        let prior: &PriorAttempt = attempts.get(failed_url).expect("failed attempt");
        assert_eq!(prior.kind, "failed");
        assert_eq!(prior.reason.as_deref(), Some("newer"));
        assert_eq!(prior.at, newer_at);
        assert!(!attempts.contains_key("http://example.test/untried.torrent"));

        // Episode context does not leak another episode's failure.
        failed_download(
            &ctx,
            Some(show_id),
            Some(ep1),
            "http://example.test/ep.torrent",
            None,
            "bad ep",
            30,
        )
        .await;
        let ep_attempts = hook
            .prior_attempts(
                &ManualSearchContext {
                    media_item_id: Some(show_id),
                    episode_id: Some(ep2),
                    season_number: None,
                    media_kind: Some("tv_show".to_owned()),
                },
                &[result(
                    "Bad ep",
                    "http://example.test/ep.torrent",
                    "TestIndexer",
                    None,
                )],
            )
            .await
            .unwrap();
        assert!(ep_attempts.is_empty());
        let ep_attempts = hook
            .prior_attempts(
                &ManualSearchContext {
                    media_item_id: Some(show_id),
                    episode_id: Some(ep1),
                    season_number: None,
                    media_kind: Some("tv_show".to_owned()),
                },
                &[result(
                    "Bad ep",
                    "http://example.test/ep.torrent",
                    "TestIndexer",
                    None,
                )],
            )
            .await
            .unwrap();
        assert_eq!(ep_attempts["http://example.test/ep.torrent"].kind, "failed");

        // Season context matches only that season's pack failures.
        failed_download(
            &ctx,
            Some(show_id),
            None,
            "http://example.test/s2.torrent",
            Some(json!({"season_pack": true, "season_number": 2})),
            "bad season",
            30,
        )
        .await;
        failed_download(
            &ctx,
            Some(show_id),
            None,
            "http://example.test/s3.torrent",
            Some(json!({"season_pack": true, "season_number": 3})),
            "bad season",
            30,
        )
        .await;
        let season_attempts = hook
            .prior_attempts(
                &ManualSearchContext {
                    media_item_id: Some(show_id),
                    episode_id: None,
                    season_number: Some(2),
                    media_kind: Some("tv_show".to_owned()),
                },
                &[
                    result(
                        "S2 pack",
                        "http://example.test/s2.torrent",
                        "TestIndexer",
                        None,
                    ),
                    result(
                        "S3 pack",
                        "http://example.test/s3.torrent",
                        "TestIndexer",
                        None,
                    ),
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            season_attempts.keys().collect::<Vec<_>>(),
            vec!["http://example.test/s2.torrent"]
        );

        // Blacklist keys: (indexer, guid), the legacy sha256 fallback key,
        // another mirror's fallback key, and the infohash across indexers.
        let ban_movie = Uuid::new_v4();
        insert_media_item(&state.db, ban_movie, "movie", "Banned Movie").await;
        ban(&ctx, "myindexer", "abc", "stalled", None, None, None).await;
        let hash = "a".repeat(40);
        ban(&ctx, "elsewhere", "g1", "par fail", Some(&hash), None, None).await;
        let fallback = mydia_downloads::blacklist::fallback_guid(
            Some("LanternTracker"),
            Some("Legacy release"),
            Some(1000),
        );
        ban(
            &ctx,
            "lanterntracker",
            &fallback,
            "rejected_by_user",
            None,
            None,
            None,
        )
        .await;
        let mirror_fallback = mydia_downloads::blacklist::fallback_guid(
            Some("LanternTracker"),
            Some("Mirror release"),
            Some(1000),
        );
        ban(
            &ctx,
            "lanterntracker",
            "https://mirror-a.example/dl/7.torrent",
            "stalled",
            None,
            Some(&mirror_fallback),
            None,
        )
        .await;
        // Expired ban is ignored.
        ban(
            &ctx,
            "myindexer",
            "expired",
            "old",
            None,
            None,
            Some("2020-01-01T00:00:00Z".to_owned()),
        )
        .await;
        let magnet_url = format!("magnet:?xt=urn:btih:{hash}");
        let banned_results = vec![
            result(
                "By guid",
                "http://example.test/by-guid.torrent",
                "MyIndexer",
                Some("abc"),
            ),
            result("By hash", &magnet_url, "OtherIndexer", Some("other-guid")),
            result(
                "Legacy release",
                "http://example.test/legacy.torrent",
                "LanternTracker",
                None,
            ),
            result(
                "Mirror release",
                "http://example.test/mirror.torrent",
                "LanternTracker",
                Some("https://mirror-b.example/dl/7.torrent"),
            ),
            result(
                "Expired",
                "http://example.test/expired.torrent",
                "MyIndexer",
                Some("expired"),
            ),
        ];
        let attempts = hook
            .prior_attempts(
                &ManualSearchContext {
                    media_item_id: Some(ban_movie),
                    episode_id: None,
                    season_number: None,
                    media_kind: Some("movie".to_owned()),
                },
                &banned_results,
            )
            .await
            .unwrap();
        assert_eq!(
            attempts["http://example.test/by-guid.torrent"].kind,
            "blacklisted"
        );
        assert_eq!(
            attempts["http://example.test/by-guid.torrent"]
                .reason
                .as_deref(),
            Some("stalled")
        );
        assert_eq!(attempts[magnet_url.as_str()].kind, "blacklisted");
        assert_eq!(
            attempts["http://example.test/legacy.torrent"].kind,
            "blacklisted"
        );
        assert_eq!(
            attempts["http://example.test/legacy.torrent"]
                .reason
                .as_deref(),
            Some("rejected_by_user")
        );
        assert_eq!(
            attempts["http://example.test/mirror.torrent"].kind,
            "blacklisted"
        );
        assert!(!attempts.contains_key("http://example.test/expired.torrent"));

        // A blacklist entry beats a failed download for the same URL.
        let both_url = "http://example.test/both.torrent";
        failed_download(&ctx, Some(ban_movie), None, both_url, None, "failed", 30).await;
        ban(&ctx, "myindexer", "both", "banned", None, None, None).await;
        let attempts = hook
            .prior_attempts(
                &ManualSearchContext {
                    media_item_id: Some(ban_movie),
                    episode_id: None,
                    season_number: None,
                    media_kind: Some("movie".to_owned()),
                },
                &[result("Both", both_url, "MyIndexer", Some("both"))],
            )
            .await
            .unwrap();
        assert_eq!(attempts[both_url].kind, "blacklisted");
        assert_eq!(attempts[both_url].reason.as_deref(), Some("banned"));
    }
}
