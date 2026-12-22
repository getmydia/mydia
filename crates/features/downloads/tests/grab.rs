//! `Queue.initiate_download/2` and the registered `DownloadGrab` hook.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::significant_drop_tightening,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use common::{ctx, make_job, spawn_router};
use mydia_config::SettingsRegistry;
use mydia_db::harness::{backends, execute_all};
use mydia_downloads::built_in::Runtime;
use mydia_downloads::built_in::config::{BuiltInConfig, OtherClients, Section, SystemProbe};
use mydia_downloads::built_in::engine::Credentials;
use mydia_downloads::built_in::status::{EngineState, Status};
use mydia_downloads::grab::{DownloadsGrab, InitiateDownloadOptions};
use mydia_downloads::model::ClientConfigInput;
use mydia_downloads::{DownloadGrabCompleted, DownloadsError, DownloadsFeature, SeasonPack};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_indexers::IndexersFeature;
use mydia_indexers::configs::{ConfigStore, IndexerConfigInput};
use mydia_indexers::hooks::{DownloadGrab as _, FilePreviewError, GrabError};
use mydia_indexers::model::{FileChoice, ManualGrabInput, SearchResult, TrackerTerms};
use mydia_jobs::Outcome;
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-01-01T00:00:00Z";
const MAGNET: &str = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
const TORZNAB_XML: &str = r#"<?xml version="1.0"?>
<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item>
  <title>The Matrix 1999 1080p BluRay x264</title>
  <guid>guid-1</guid>
  <enclosure url="magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567" length="1000"/>
  <torznab:attr name="category" value="2040"/>
  <torznab:attr name="seeders" value="20"/>
  <torznab:attr name="peers" value="2"/>
</item></channel></rss>"#;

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

async fn insert_media_file(
    db: &mydia_db::Db,
    media_item_id: Option<Uuid>,
    episode_id: Option<Uuid>,
    extra_kind: Option<&str>,
    trashed: bool,
) {
    let id = Uuid::new_v4();
    let item = media_item_id.map_or_else(|| "NULL".to_owned(), |id| format!("'{id}'"));
    let episode = episode_id.map_or_else(|| "NULL".to_owned(), |id| format!("'{id}'"));
    let extra = extra_kind.map_or_else(|| "NULL".to_owned(), |kind| format!("'{kind}'"));
    let trashed = if trashed {
        format!("'{TS}'")
    } else {
        "NULL".to_owned()
    };
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, episode_id, relative_path, extra_kind, trashed_at, size, inserted_at, updated_at) \
             VALUES ('{id}', {item}, {episode}, 'f/{id}.mkv', {extra}, {trashed}, 100, '{TS}', '{TS}')"
        )],
    )
    .await;
}

fn search_result(title: &str, url: &str) -> SearchResult {
    SearchResult::new(title, 1_234, Some(20), Some(3), url, "TestIndexer")
}

async fn create_blackhole(
    ctx: &common::Ctx,
    name: &str,
    priority: i32,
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
            priority: Some(priority),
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

fn magnet_hash_upper() -> String {
    "0123456789abcdef0123456789abcdef01234567".to_ascii_uppercase()
}

fn magnet_file_path(watch: &str, subfolder: Option<&str>) -> std::path::PathBuf {
    let folder = subfolder.map_or_else(
        || Path::new(watch).to_path_buf(),
        |name| Path::new(watch).join(name),
    );
    folder.join(format!("{}.magnet", magnet_hash_upper()))
}

#[derive(Clone, Default)]
struct MockTransmission {
    torrents: Arc<Mutex<Value>>,
    added: Arc<Mutex<Vec<String>>>,
    calls: Arc<Mutex<Vec<Value>>>,
}

async fn mock_transmission_rpc(
    State(state): State<MockTransmission>,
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
    state.calls.lock().unwrap().push(body.clone());
    let method = body["method"].as_str().unwrap_or("");
    let response = match method {
        "torrent-get" => json!({
            "result": "success",
            "arguments": {"torrents": state.torrents.lock().unwrap().clone()}
        }),
        "torrent-add" => {
            let url = body["arguments"]["filename"]
                .as_str()
                .unwrap_or("")
                .to_owned();
            state.added.lock().unwrap().push(url);
            json!({
                "result": "success",
                "arguments": {"torrent-added": {"hashString": "ABCDEF0123456789ABCDEF0123456789ABCDEF01"}}
            })
        }
        _ => json!({"result": "success", "arguments": {}}),
    };
    Json(response).into_response()
}

async fn spawn_mock_transmission() -> (String, MockTransmission) {
    let state = MockTransmission::default();
    let app = Router::new()
        .route("/transmission/rpc", post(mock_transmission_rpc))
        .with_state(state.clone());
    let url = spawn_router(app).await;
    (url, state)
}

async fn add_transmission_config(ctx: &common::Ctx, url: &str, name: &str) {
    add_transmission_config_with_profile(ctx, url, name, json!({})).await;
}

async fn add_transmission_config_with_profile(
    ctx: &common::Ctx,
    url: &str,
    name: &str,
    priority_profile: Value,
) {
    let parsed = url::Url::parse(url).unwrap();
    ctx.service
        .create_client_config(ClientConfigInput {
            name: Some(name.to_owned()),
            client_type: Some("transmission".to_owned()),
            host: Some(parsed.host_str().unwrap().to_owned()),
            port: Some(i32::from(parsed.port().unwrap())),
            priority_profile: Some(priority_profile),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap();
}

fn build_state(ctx: &common::Ctx) -> AppState {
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

#[tokio::test]
async fn initiate_download_rejects_active_duplicates_by_target_and_url() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;

        // A movie with an occupying download for the same item is a duplicate.
        let movie_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie_id, "movie", "The Matrix").await;
        let active = service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(movie_id),
                title: "The Matrix 1999 1080p".to_owned(),
                download_client: Some("test-client".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let result = search_result("The Matrix 1999 1080p", MAGNET);
        let error = service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(movie_id),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "duplicate_download", "{backend:?}");
        assert!(matches!(error, DownloadsError::Conflict(_)));

        // Failed and imported rows no longer occupy the movie.
        let failed = service
            .update_download(active, |active| {
                active.error_message = sea_orm::Set(Some("boom".to_owned()));
            })
            .await
            .unwrap();
        assert_eq!(failed.error_message.as_deref(), Some("boom"));

        // Without a media association, the same release URL is the duplicate key.
        let unscoped = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "The Matrix 1999 1080p".to_owned(),
                download_url: Some(MAGNET.to_owned()),
                download_client: Some("test-client".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let error = service
            .initiate_download(&result, &InitiateDownloadOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "duplicate_download", "{backend:?}");
        assert_eq!(unscoped.download_url.as_deref(), Some(MAGNET));

        // A TV show dedupes an unscoped grab by exact release URL, so a
        // concurrent download for another episode does not block it.
        let _dir = tempfile::tempdir().unwrap();
        let (_client_dir, _watch) =
            create_blackhole(&ctx, "blackhole-main", 1, json!({}), None).await;
        let show_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), show_id, "tv_show", "The Boys").await;
        let ep_a = Uuid::new_v4();
        let ep_b = Uuid::new_v4();
        insert_episode(ctx.db.db(), ep_a, show_id, 3, 1).await;
        insert_episode(ctx.db.db(), ep_b, show_id, 3, 2).await;
        service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(show_id),
                episode_id: Some(ep_a),
                title: "The Boys S03E01".to_owned(),
                download_client: Some("test-client".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let other = search_result("The Boys S03E02", MAGNET);
        let created = service
            .initiate_download(
                &other,
                &InitiateDownloadOptions {
                    media_item_id: Some(show_id),
                    episode_id: Some(ep_b),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(created.episode_id.as_ref().map(|id| id.0), Some(ep_b));

        // A season pack is compared by media item, season_pack flag and
        // season_number: another season does not block, the same one does.
        let pack_show = Uuid::new_v4();
        insert_media_item(ctx.db.db(), pack_show, "tv_show", "Pack Show").await;
        service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(pack_show),
                title: "Pack Show S02 COMPLETE".to_owned(),
                download_client: Some("test-client".to_owned()),
                metadata: Some(json!({"season_pack": true, "season_number": 2})),
                ..Default::default()
            })
            .await
            .unwrap();
        let pack = search_result(
            "Pack Show S03 COMPLETE",
            "magnet:?xt=urn:btih:abcdefabcdefabcdefabcdefabcdefabcdefabcd",
        );
        let created = service
            .initiate_download(
                &pack,
                &InitiateDownloadOptions {
                    media_item_id: Some(pack_show),
                    season_pack: Some(SeasonPack {
                        season_number: 3,
                        episode_count: Some(2),
                        episode_ids: vec![],
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            created.media_item_id.as_ref().map(|id| id.0),
            Some(pack_show)
        );

        let same_season = search_result(
            "Pack Show S02 COMPLETE",
            "magnet:?xt=urn:btih:1111111111111111111111111111111111111111",
        );
        let error = service
            .initiate_download(
                &same_season,
                &InitiateDownloadOptions {
                    media_item_id: Some(pack_show),
                    season_pack: Some(SeasonPack {
                        season_number: 2,
                        episode_count: Some(2),
                        episode_ids: vec![],
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "duplicate_download", "{backend:?}");
    }
}

#[tokio::test]
async fn initiate_download_verifies_active_rows_in_the_client() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let (url, mock) = spawn_mock_transmission().await;
        add_transmission_config(&ctx, &url, "test-client").await;
        let movie_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie_id, "movie", "The Matrix").await;
        let stale = ctx
            .service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(movie_id),
                title: "The Matrix 1999 1080p".to_owned(),
                download_client: Some("test-client".to_owned()),
                download_client_id: Some("OLDHASH".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let result = search_result("The Matrix 1999 1080p", MAGNET);
        let created = ctx
            .service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(movie_id),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let stale = ctx.service.get_download(stale.id.0).await.unwrap().unwrap();
        assert_eq!(
            stale.error_message.as_deref(),
            Some("Torrent no longer exists in download client"),
            "{backend:?}"
        );
        assert_eq!(
            created.media_item_id.as_ref().map(|id| id.0),
            Some(movie_id)
        );
        assert_eq!(
            created.download_client_id.as_deref(),
            Some("ABCDEF0123456789ABCDEF0123456789ABCDEF01")
        );
        let added = mock.added.lock().unwrap().clone();
        assert_eq!(added.len(), 1, "{backend:?}");
        assert!(added[0].starts_with(MAGNET), "{added:?}");
        assert!(
            added[0].contains("&tr="),
            "TorrentFetch appends public trackers"
        );
    }
}

#[tokio::test]
async fn initiate_download_checks_existing_media_files() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let (_dir, watch) = create_blackhole(&ctx, "blackhole-main", 1, json!({}), None).await;

        // Movie: a version file blocks; an extra or trashed file does not.
        let movie_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie_id, "movie", "The Matrix").await;
        insert_media_file(ctx.db.db(), Some(movie_id), None, Some("featurette"), false).await;
        insert_media_file(ctx.db.db(), Some(movie_id), None, None, true).await;
        let result = search_result(
            "The Matrix 1999 1080p",
            "magnet:?xt=urn:btih:2222222222222222222222222222222222222222",
        );
        let first = service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(movie_id),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        service.delete_download(first.id.0).await.unwrap();
        insert_media_file(ctx.db.db(), Some(movie_id), None, None, false).await;
        let error = service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(movie_id),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "already_have_files", "{backend:?}");

        // Episodes: an episode file blocks; manual grabs skip the check.
        let show_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), show_id, "tv_show", "Show").await;
        let episode_id = Uuid::new_v4();
        insert_episode(ctx.db.db(), episode_id, show_id, 1, 1).await;
        insert_media_file(ctx.db.db(), Some(show_id), Some(episode_id), None, false).await;
        let episode_result = search_result(
            "Show S01E01",
            "magnet:?xt=urn:btih:3333333333333333333333333333333333333333",
        );
        let error = service
            .initiate_download(
                &episode_result,
                &InitiateDownloadOptions {
                    media_item_id: Some(show_id),
                    episode_id: Some(episode_id),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "already_have_files", "{backend:?}");
        let manual = service
            .initiate_download(
                &episode_result,
                &InitiateDownloadOptions {
                    media_item_id: Some(show_id),
                    episode_id: Some(episode_id),
                    manual: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(manual.episode_id.as_ref().map(|id| id.0), Some(episode_id));
        service.delete_download(manual.id.0).await.unwrap();

        // Season pack: partial files allow the pack, every episode having a
        // file blocks it.
        let pack_show = Uuid::new_v4();
        insert_media_item(ctx.db.db(), pack_show, "tv_show", "Pack Show").await;
        let ep1 = Uuid::new_v4();
        let ep2 = Uuid::new_v4();
        insert_episode(ctx.db.db(), ep1, pack_show, 1, 1).await;
        insert_episode(ctx.db.db(), ep2, pack_show, 1, 2).await;
        insert_media_file(ctx.db.db(), Some(pack_show), Some(ep1), None, false).await;
        let pack_result = search_result(
            "Pack Show S01 COMPLETE",
            "magnet:?xt=urn:btih:4444444444444444444444444444444444444444",
        );
        let pack_options = InitiateDownloadOptions {
            media_item_id: Some(pack_show),
            season_pack: Some(SeasonPack {
                season_number: 1,
                episode_count: Some(2),
                episode_ids: vec![ep1, ep2],
            }),
            ..Default::default()
        };
        let pack_download = service
            .initiate_download(&pack_result, &pack_options)
            .await
            .unwrap();
        service.delete_download(pack_download.id.0).await.unwrap();
        insert_media_file(ctx.db.db(), Some(pack_show), Some(ep2), None, false).await;
        let error = service
            .initiate_download(&pack_result, &pack_options)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "already_have_files", "{backend:?}");
        assert!(watch.contains("watch"));
    }
}

#[tokio::test]
async fn initiate_download_adds_to_client_persists_metadata_and_emits_event() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let (_dir, watch) = create_blackhole(
            &ctx,
            "blackhole-main",
            1,
            json!({"movie": "movies"}),
            Some("legacy"),
        )
        .await;
        let movie_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie_id, "movie", "The Matrix").await;
        let mut result = search_result("The Matrix 1999 1080p BluRay x264", MAGNET);
        result = result.with_quality("The Matrix 1999 1080p BluRay x264");
        result.download_protocol = Some("torrent".to_owned());
        result.guid = Some("guid-1".to_owned());
        result.terms = Some(TrackerTerms {
            private: Some(true),
            minimum_ratio: Some(2.0),
            minimum_seed_time: Some(3600),
            download_volume_factor: None,
            upload_volume_factor: None,
        });

        let created = service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(movie_id),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(created.title, "The Matrix 1999 1080p BluRay x264");
        assert_eq!(created.indexer.as_deref(), Some("TestIndexer"));
        assert_eq!(created.download_url.as_deref(), Some(MAGNET));
        assert_eq!(created.download_client.as_deref(), Some("blackhole-main"));
        assert_eq!(
            created.download_client_id.as_deref(),
            Some(magnet_hash_upper().as_str())
        );
        assert_eq!(
            created.media_item_id.as_ref().map(|id| id.0),
            Some(movie_id)
        );
        assert_eq!(created.episode_id, None);
        let metadata: Value = serde_json::from_str(created.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(metadata["size"], json!(1_234));
        assert_eq!(metadata["seeders"], json!(20));
        assert_eq!(metadata["leechers"], json!(3));
        assert_eq!(metadata["indexer"], json!("TestIndexer"));
        assert_eq!(metadata["guid"], json!("guid-1"));
        assert_eq!(metadata["download_protocol"], json!("torrent"));
        assert_eq!(metadata["season_pack"], Value::Null);
        assert_eq!(metadata["season_number"], Value::Null);
        assert_eq!(metadata["quality"]["resolution"], json!("1080p"));
        assert_eq!(metadata["tracker_terms"]["private"], json!(true));
        assert_eq!(metadata["tracker_terms"]["minimum_ratio"], json!(2.0));
        assert_eq!(
            metadata["tracker_terms"]["minimum_seed_time"],
            json!(3600.0)
        );

        // The torch routed to the movie category subfolder and holds the magnet.
        let path = magnet_file_path(&watch, Some("movies"));
        assert!(path.is_file(), "{backend:?} missing {}", path.display());
        let written = std::fs::read_to_string(path).unwrap();
        assert!(written.starts_with(MAGNET), "{written}");
        assert!(
            written.contains("&tr="),
            "TorrentFetch appends public trackers"
        );

        // The download row is persisted once, and the activity record names
        // the media item.
        let rows = service.list_downloads().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, created.id);
    }
}

#[tokio::test]
async fn initiate_download_rejects_deleted_targets() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let (_dir, _watch) = create_blackhole(&ctx, "blackhole-main", 1, json!({}), None).await;
        let result = search_result("Deleted Movie 1080p", MAGNET);

        let error = ctx
            .service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(Uuid::new_v4()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "media_item_deleted", "{backend:?}");

        let show_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), show_id, "tv_show", "Show").await;
        let error = ctx
            .service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(show_id),
                    episode_id: Some(Uuid::new_v4()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "media_item_deleted", "{backend:?}");
    }
}

#[tokio::test]
async fn initiate_download_reports_selection_errors_and_uses_priority_order() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let movie_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie_id, "movie", "The Matrix").await;
        let result = search_result("The Matrix 1999 1080p", MAGNET);
        let options = InitiateDownloadOptions {
            media_item_id: Some(movie_id),
            ..Default::default()
        };

        let error = ctx
            .service
            .initiate_download(&result, &options)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "no_clients_configured", "{backend:?}");

        let error = ctx
            .service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    client_name: Some("missing".to_owned()),
                    ..options.clone()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "client_not_found: missing",
            "{backend:?}"
        );

        let (_dir2, _watch2) = create_blackhole(&ctx, "second", 2, json!({}), None).await;
        let (_dir1, watch1) = create_blackhole(&ctx, "first", 2, json!({}), None).await;
        // NZB-only clients are filtered out for a torrent result.
        ctx.service
            .create_client_config(ClientConfigInput {
                name: Some("usenet".to_owned()),
                client_type: Some("sabnzbd".to_owned()),
                priority: Some(1),
                host: Some("localhost".to_owned()),
                port: Some(8080),
                api_key: Some("key".to_owned()),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        // `first` and `second` tie on priority; the earlier name wins.
        let mut torrent_result = result.clone();
        torrent_result.download_protocol = Some("torrent".to_owned());
        let created = ctx
            .service
            .initiate_download(&torrent_result, &options)
            .await
            .unwrap();
        assert_eq!(created.download_client.as_deref(), Some("first"));
        assert!(magnet_file_path(&watch1, None).is_file(), "{backend:?}");
        ctx.service.delete_download(created.id.0).await.unwrap();
    }
}

#[tokio::test]
async fn movie_search_job_grabs_through_the_registered_downloads_hook() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = build_state(&ctx);
        let watch_dir = tempfile::tempdir().unwrap();
        let watch = watch_dir.path().join("watch");
        let completed = watch_dir.path().join("completed");
        std::fs::create_dir_all(&watch).unwrap();
        std::fs::create_dir_all(&completed).unwrap();
        let downloads = mydia_downloads::Downloads::from_state(&state);
        downloads
            .create_client_config(ClientConfigInput {
                name: Some("blackhole-main".to_owned()),
                client_type: Some("blackhole".to_owned()),
                connection_settings: Some(json!({
                    "watch_folder": watch.to_string_lossy(),
                    "completed_folder": completed.to_string_lossy(),
                })),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        let movie_id = Uuid::new_v4();
        insert_media_item(&state.db, movie_id, "movie", "The Matrix").await;

        let server = Router::new().fallback(|| async {
            (
                [(axum::http::header::CONTENT_TYPE, "application/xml")],
                TORZNAB_XML,
            )
        });
        let base = spawn_router(server).await;
        ConfigStore::new(state.db.clone(), state.config.clone())
            .create_indexer(IndexerConfigInput {
                name: Some("Test".to_owned()),
                kind: Some("jackett".to_owned()),
                base_url: Some(base),
                api_key: Some("key".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();

        let worker = mydia_indexers::jobs::workers(&state)
            .into_iter()
            .find(|worker| worker.def().name == "Mydia.Jobs.MovieSearch")
            .unwrap();
        let outcome = worker
            .perform(&make_job(
                "Mydia.Jobs.MovieSearch",
                json!({"mode": "all_monitored"}),
                1,
                3,
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        let rows = downloads.list_downloads().await.unwrap();
        assert_eq!(rows.len(), 1, "{backend:?}");
        assert_eq!(
            rows[0].media_item_id.as_ref().map(|id| id.0),
            Some(movie_id)
        );
        assert_eq!(rows[0].download_client.as_deref(), Some("blackhole-main"));
        assert_eq!(rows[0].title, "The Matrix 1999 1080p BluRay x264");
        assert!(
            watch
                .join(format!("{}.magnet", magnet_hash_upper()))
                .is_file()
        );
    }
}

const TORZNAB_TV_PACK_XML: &str = r#"<?xml version="1.0"?>
<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item>
  <title>Test Show S01 1080p WEB-DL x264</title>
  <guid>guid-season-1</guid>
  <enclosure url="magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567" length="1000"/>
  <torznab:attr name="category" value="5040"/>
  <torznab:attr name="seeders" value="20"/>
  <torznab:attr name="peers" value="2"/>
</item></channel></rss>"#;

#[tokio::test]
async fn tv_season_pack_search_job_persists_the_targeted_episode_list() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = build_state(&ctx);
        let watch_dir = tempfile::tempdir().unwrap();
        let watch = watch_dir.path().join("watch");
        let completed = watch_dir.path().join("completed");
        std::fs::create_dir_all(&watch).unwrap();
        std::fs::create_dir_all(&completed).unwrap();
        let downloads = mydia_downloads::Downloads::from_state(&state);
        downloads
            .create_client_config(ClientConfigInput {
                name: Some("blackhole-main".to_owned()),
                client_type: Some("blackhole".to_owned()),
                connection_settings: Some(json!({
                    "watch_folder": watch.to_string_lossy(),
                    "completed_folder": completed.to_string_lossy(),
                })),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        let show_id = Uuid::new_v4();
        insert_media_item(&state.db, show_id, "tv_show", "Test Show").await;
        let ep1 = Uuid::new_v4();
        insert_episode(&state.db, ep1, show_id, 1, 1).await;

        let server = Router::new().fallback(|| async {
            (
                [(axum::http::header::CONTENT_TYPE, "application/xml")],
                TORZNAB_TV_PACK_XML,
            )
        });
        let base = spawn_router(server).await;
        ConfigStore::new(state.db.clone(), state.config.clone())
            .create_indexer(IndexerConfigInput {
                name: Some("Test".to_owned()),
                kind: Some("jackett".to_owned()),
                base_url: Some(base),
                api_key: Some("key".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();

        let worker = mydia_indexers::jobs::workers(&state)
            .into_iter()
            .find(|worker| worker.def().name == "Mydia.Jobs.TVShowSearch")
            .unwrap();
        let outcome = worker
            .perform(&make_job(
                "Mydia.Jobs.TVShowSearch",
                json!({"mode": "all_monitored"}),
                1,
                3,
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        let rows = downloads.list_downloads().await.unwrap();
        assert_eq!(rows.len(), 1, "{backend:?}");
        assert_eq!(rows[0].media_item_id.as_ref().map(|id| id.0), Some(show_id));
        let metadata = rows[0].metadata.as_deref().unwrap();
        let metadata: Value = serde_json::from_str(metadata).unwrap();
        assert_eq!(metadata["season_pack"], true);
        assert_eq!(metadata["season_number"], 1);
        assert_eq!(metadata["episode_count"], 1);
        assert_eq!(metadata["episode_ids"], json!([ep1]));
        assert!(
            watch
                .join(format!("{}.magnet", magnet_hash_upper()))
                .is_file()
        );
    }
}

#[tokio::test]
async fn upgrade_grab_is_manual_and_stamps_target_and_reason() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let (_dir, _watch) = create_blackhole(&ctx, "blackhole-main", 1, json!({}), None).await;
        let movie_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie_id, "movie", "The Matrix").await;
        let file_id = Uuid::new_v4();
        execute_all(
            ctx.db.db(),
            &[&format!(
                "INSERT INTO media_files (id, media_item_id, relative_path, size, inserted_at, updated_at) \
                 VALUES ('{file_id}', '{movie_id}', 'f/old.mkv', 100, '{TS}', '{TS}')"
            )],
        )
        .await;
        let mut result = search_result("The Matrix 1999 1080p BluRay x264", MAGNET);
        result = result.with_quality("The Matrix 1999 1080p BluRay x264");
        result.download_protocol = Some("torrent".to_owned());
        result.guid = Some("guid-upgrade".to_owned());

        let grab = DownloadsGrab::new(ctx.service.clone());
        let target = mydia_indexers::hooks::GrabTarget {
            media_item_id: Some(movie_id),
            episode_id: None,
            season_number: None,
            episode_ids: Vec::new(),
            manual: true,
            upgrade_target: Some(mydia_indexers::hooks::UpgradeGrabTarget {
                media_file_id: file_id,
                reason: "language".to_owned(),
            }),
        };
        grab.initiate(&result, &target).await.unwrap();
        let rows = ctx.service.list_downloads().await.unwrap();
        assert_eq!(rows.len(), 1, "{backend:?}");
        let metadata: Value = serde_json::from_str(rows[0].metadata.as_deref().unwrap()).unwrap();
        assert_eq!(
            metadata["upgrade_target_media_file_id"],
            json!(file_id.to_string())
        );
        assert_eq!(metadata["upgrade_reason"], json!("language"));
        assert_eq!(
            rows[0].media_item_id.as_ref().map(|id| id.0),
            Some(movie_id)
        );
    }
}

type RqbitRequests = Arc<Mutex<Vec<(HashMap<String, String>, String)>>>;

#[derive(Clone, Default)]
struct MockRqbit {
    requests: RqbitRequests,
}

async fn mock_rqbit_torrents(
    State(state): State<MockRqbit>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let body = String::from_utf8_lossy(&body).into_owned();
    state.requests.lock().unwrap().push((query.clone(), body));
    if query.get("list_only").map(String::as_str) == Some("true") {
        return Json(json!({
            "details": {"files": [
                {"name": "Show.S01E01.1080p.mkv", "length": 1000},
                {"name": "Show.S01E02.1080p.mkv", "length": 2000},
                {"name": "Show.S01E02.1080p.srt", "length": 10},
                {"name": "Sample/sample.mkv", "length": 50},
                {"name": "Show.S01E03.1080p.mkv", "length": 3000},
                {"name": "release.nfo", "length": 1}
            ]},
            "seen_peers": ["1.2.3.4:6881"]
        }))
        .into_response();
    }
    Json(json!({
        "details": {"info_hash": "0123456789abcdef0123456789abcdef01234567"}
    }))
    .into_response()
}

async fn mock_rqbit_not_found() -> StatusCode {
    StatusCode::NOT_FOUND
}

fn rqbit_config_input(name: &str, url: &str) -> ClientConfigInput {
    let parsed = url::Url::parse(url).unwrap();
    ClientConfigInput {
        name: Some(name.to_owned()),
        client_type: Some("rqbit".to_owned()),
        priority: Some(1),
        host: Some(parsed.host_str().unwrap().to_owned()),
        port: Some(i32::from(parsed.port().unwrap())),
        ..ClientConfigInput::default()
    }
}

#[tokio::test]
async fn initiate_download_adds_only_wanted_files_and_records_the_selection() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = MockRqbit::default();
        let app = Router::new()
            .route("/torrents", post(mock_rqbit_torrents))
            .fallback(mock_rqbit_not_found)
            .with_state(state.clone());
        let url = spawn_router(app).await;
        ctx.service
            .create_client_config(rqbit_config_input("rqbit-main", &url))
            .await
            .unwrap();
        let show_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), show_id, "tv_show", "Show").await;
        let ep1 = Uuid::new_v4();
        let ep2 = Uuid::new_v4();
        insert_episode(ctx.db.db(), ep1, show_id, 1, 1).await;
        insert_episode(ctx.db.db(), ep2, show_id, 1, 2).await;
        insert_media_file(ctx.db.db(), Some(show_id), Some(ep1), None, false).await;
        let mut result = search_result("Show S01 COMPLETE 1080p", MAGNET);
        result.download_protocol = Some("torrent".to_owned());
        result.guid = Some("guid-pack".to_owned());

        let created = ctx
            .service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(show_id),
                    season_pack: Some(SeasonPack {
                        season_number: 1,
                        episode_count: Some(1),
                        episode_ids: vec![ep2],
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let requests = state.requests.lock().unwrap().clone();
        let listing = requests
            .iter()
            .find(|(query, _)| query.get("list_only").map(String::as_str) == Some("true"))
            .expect("torrent listing requested");
        assert!(listing.1.starts_with(MAGNET), "{backend:?}: {}", listing.1);
        let add = requests
            .iter()
            .find(|(query, _)| !query.contains_key("list_only"))
            .expect("torrent add requested");
        // E01 is owned and untargeted, the sample and nfo are junk; E02, its
        // subtitle and the unmapped E03 are kept.
        assert_eq!(
            add.0.get("only_files").map(String::as_str),
            Some("1,2,4"),
            "{backend:?}"
        );
        assert_eq!(
            add.0.get("initial_peers").map(String::as_str),
            Some("1.2.3.4:6881"),
            "{backend:?}"
        );

        let metadata: Value = serde_json::from_str(created.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(metadata["selected_files"], json!([1, 2, 4]));
        assert_eq!(metadata["file_episodes"], json!({"1": ep2}));
        assert_eq!(metadata["skipped_owned_episode_ids"], json!([ep1]));
        assert_eq!(
            metadata["file_selection"],
            json!({"source": "auto", "skipped": 3})
        );
    }
}

fn manual_input(result: &SearchResult, media_item_id: Uuid) -> ManualGrabInput {
    ManualGrabInput {
        result: result.clone(),
        media_item_id: Some(media_item_id),
        episode_id: None,
        season_number: Some(1),
        library_path_id: None,
        client_name: None,
        category: None,
        actor_type: None,
        actor_id: None,
        file_choice: None,
    }
}

#[tokio::test]
async fn a_file_preview_adds_nothing_and_its_choice_is_what_gets_downloaded() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = MockRqbit::default();
        let app = Router::new()
            .route("/torrents", post(mock_rqbit_torrents))
            // A client that cannot answer: the added torrent counts as active.
            .route(
                "/torrents/{id}",
                get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .fallback(mock_rqbit_not_found)
            .with_state(state.clone());
        let url = spawn_router(app).await;
        let grab = DownloadsGrab::new(ctx.service.clone());
        assert!(!grab.file_choice_available().await, "no client yet");
        ctx.service
            .create_client_config(rqbit_config_input("rqbit-main", &url))
            .await
            .unwrap();
        assert!(grab.file_choice_available().await);
        let show_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), show_id, "tv_show", "Show").await;
        let [ep1, ep2] = [Uuid::new_v4(), Uuid::new_v4()];
        insert_episode(ctx.db.db(), ep1, show_id, 1, 1).await;
        insert_episode(ctx.db.db(), ep2, show_id, 1, 2).await;
        insert_media_file(ctx.db.db(), Some(show_id), Some(ep1), None, false).await;
        let mut result = search_result("Show S01 COMPLETE 1080p", MAGNET);
        result.download_protocol = Some("torrent".to_owned());
        let mut input = manual_input(&result, show_id);

        let preview = grab.preview_files(&input).await.unwrap();
        // The owned E01, the sample and the nfo are left out of the picks.
        let included: Vec<bool> = preview.files.iter().map(|file| file.included).collect();
        assert_eq!(included, [false, true, true, false, true, false]);
        assert_eq!(preview.files[3].path, "Sample/sample.mkv");
        assert!(ctx.service.list_downloads().await.unwrap().is_empty());

        // Only an nfo: refused before a row exists.
        input.file_choice = Some(FileChoice {
            preview_id: preview.id,
            indexes: vec![5],
        });
        assert!(matches!(
            grab.initiate_manual(&input).await,
            Err(GrabError::Invalid(message)) if message == "no_importable_file"
        ));
        assert!(ctx.service.list_downloads().await.unwrap().is_empty());

        // The owned E01 is chosen on purpose; E02 is left out but not owned.
        input.file_choice = Some(FileChoice {
            preview_id: preview.id,
            indexes: vec![4, 0],
        });
        let mut completed = ctx.events.subscribe::<DownloadGrabCompleted>();
        let outcome = grab.initiate_manual(&input).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), completed.recv())
            .await
            .unwrap()
            .unwrap();
        let requests = state.requests.lock().unwrap().clone();
        let (listings, adds): (Vec<_>, Vec<_>) = requests
            .iter()
            .partition(|(query, _)| query.contains_key("list_only"));
        assert_eq!((listings.len(), adds.len()), (1, 1), "listed once");
        assert_eq!(adds[0].0["only_files"], "0,4");
        assert_eq!(adds[0].0["initial_peers"], "1.2.3.4:6881");
        let row = ctx
            .service
            .get_download(outcome.download.id)
            .await
            .unwrap()
            .unwrap();
        let metadata: Value = serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(metadata["selected_files"], json!([0, 4]));
        assert_eq!(metadata["file_episodes"], json!({"0": ep1}));
        assert_eq!(metadata["skipped_owned_episode_ids"], json!([]));
        assert_eq!(metadata["file_selection"], json!({"source": "manual"}));

        // The show's season is downloading now.
        assert_eq!(
            grab.preview_files(&input).await,
            Err(FilePreviewError::DuplicateDownload)
        );
    }
}

#[tokio::test]
async fn a_choice_whose_preview_is_gone_is_prepared_again() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = MockRqbit::default();
        let app = Router::new()
            .route("/torrents", post(mock_rqbit_torrents))
            .with_state(state.clone());
        let url = spawn_router(app).await;
        ctx.service
            .create_client_config(rqbit_config_input("rqbit-main", &url))
            .await
            .unwrap();
        let grab = DownloadsGrab::new(ctx.service.clone());
        let show_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), show_id, "tv_show", "Show").await;
        let mut result = search_result("Show S01 COMPLETE 1080p", MAGNET);
        result.download_protocol = Some("torrent".to_owned());
        let mut input = manual_input(&result, show_id);
        input.file_choice = Some(FileChoice {
            preview_id: Uuid::new_v4(),
            indexes: vec![1],
        });
        let mut completed = ctx.events.subscribe::<DownloadGrabCompleted>();
        grab.initiate_manual(&input).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), completed.recv())
            .await
            .unwrap()
            .unwrap();
        let requests = state.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].0["only_files"], "1");

        // An NZB has no files to choose from.
        let mut nzb = manual_input(&search_result("Show S02 1080p", MAGNET), show_id);
        nzb.result.download_protocol = Some("nzb".to_owned());
        nzb.season_number = Some(2);
        assert!(grab.preview_files(&nzb).await.is_err());
    }
}

#[tokio::test]
async fn initiate_download_refuses_a_managed_grab_when_disk_space_is_low() {
    for backend in backends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        let ctx = common::ctx_with_env(backend, &[]).await;
        let section = Section {
            enabled: Some(true),
            download_path: Some(path),
            min_free_space_gb: Some(1_000_000_000),
            priority: Some(1),
            ..Section::default()
        };
        let probe = SystemProbe {
            rqbit_path: "rqbit".to_owned(),
        };
        ctx.service.built_in().put_runtime(Some(Runtime {
            credentials: Credentials {
                username: "mydia".to_owned(),
                password: "secret".to_owned(),
            },
            config: Arc::new(BuiltInConfig::from_section(
                &section,
                &HashMap::new(),
                OtherClients::NONE,
                None,
                &probe,
            )),
        }));
        ctx.service.built_in().status_cell().set(Some(Status {
            engine: EngineState::Running,
            ..Status::default()
        }));
        create_blackhole(&ctx, "plain", 2, json!({}), None).await;
        let movie_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie_id, "movie", "The Matrix").await;
        let result = search_result("The Matrix 1999 1080p", MAGNET);

        let error = ctx
            .service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(movie_id),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Not enough space on the download volume"),
            "{backend:?}: {error}"
        );
        assert!(ctx.service.list_downloads().await.unwrap().is_empty());

        // Another client is never guarded, so the same grab goes through.
        let created = ctx
            .service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(movie_id),
                    client_name: Some("plain".to_owned()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(created.download_client.as_deref(), Some("plain"));
    }
}

#[tokio::test]
async fn initiate_download_pushes_tracker_seeding_limits() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let (url, mock) = spawn_mock_transmission().await;
        add_transmission_config(&ctx, &url, "test-client").await;
        let movie_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie_id, "movie", "The Matrix").await;
        let mut result = search_result("The Matrix 1999 1080p", MAGNET);
        result.download_protocol = Some("torrent".to_owned());
        result.terms = Some(TrackerTerms {
            private: Some(true),
            minimum_ratio: Some(2.0),
            minimum_seed_time: Some(3600),
            download_volume_factor: None,
            upload_volume_factor: None,
        });

        ctx.service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(movie_id),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let calls = mock.calls.lock().unwrap().clone();
        let limits = calls
            .iter()
            .find(|body| body["method"] == "torrent-set")
            .unwrap_or_else(|| panic!("no share limits pushed on {backend:?}"));
        assert_eq!(limits["arguments"]["seedRatioLimit"], json!(2.0));
        assert_eq!(limits["arguments"]["seedRatioMode"], json!(1));
    }
}

#[tokio::test]
async fn initiate_download_passes_the_default_priority() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let (url, mock) = spawn_mock_transmission().await;
        add_transmission_config_with_profile(&ctx, &url, "test-client", json!({"normal": 1})).await;
        let movie_id = Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie_id, "movie", "The Matrix").await;
        let mut result = search_result("The Matrix 1999 1080p", MAGNET);
        result.download_protocol = Some("torrent".to_owned());

        ctx.service
            .initiate_download(
                &result,
                &InitiateDownloadOptions {
                    media_item_id: Some(movie_id),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let calls = mock.calls.lock().unwrap().clone();
        let add = calls
            .iter()
            .find(|body| body["method"] == "torrent-add")
            .unwrap_or_else(|| panic!("no torrent added on {backend:?}"));
        assert_eq!(
            add["arguments"]["bandwidthPriority"],
            json!(1),
            "Priority.default/0 (`normal`) reaches the adapter"
        );
    }
}
