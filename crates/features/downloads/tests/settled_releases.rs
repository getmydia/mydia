//! Automatic grabs of releases that cannot be grabbed, or were already
//! grabbed without giving the target its file: each is refused once, stays out
//! of the next searches, and a client that is down is never held against one.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use common::{Ctx, ctx, spawn_router};
use mydia_db::harness::{backends, execute_all};
use mydia_downloads::grab::DownloadsGrab;
use mydia_downloads::model::ClientConfigInput;
use mydia_indexers::hooks::{AutoGrabError, DownloadGrab as _, GrabTarget};
use mydia_indexers::model::SearchResult;
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-01-01T00:00:00Z";
const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
const TITLE: &str = "Glass Harbor 2021 1080p WEB-DL x264";

/// How the mock rqbit answers an add.
#[derive(Clone, Copy)]
enum Add {
    Accepts,
    FileOnDisk,
    NeverAnswers,
}

#[derive(Clone)]
struct MockRqbit {
    add: Add,
    adds: Arc<Mutex<usize>>,
}

impl MockRqbit {
    fn adds(&self) -> usize {
        *self.adds.lock().unwrap()
    }
}

async fn torrents(
    State(state): State<MockRqbit>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if query.contains_key("list_only") {
        if matches!(state.add, Add::NeverAnswers) {
            std::future::pending::<()>().await;
        }
        return Json(json!({
            "details": {"files": [{"name": "readme/readme.mkv", "length": 1000}]},
            "seen_peers": []
        }))
        .into_response();
    }
    *state.adds.lock().unwrap() += 1;
    match state.add {
        Add::Accepts => Json(json!({"details": {"info_hash": HASH}})).into_response(),
        Add::FileOnDisk => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error_kind": "internal_error",
                "human_readable": "error adding torrent: error creating a new file (because allow_overwrite = false) \"/downloads/readme.mkv\""
            })),
        )
            .into_response(),
        Add::NeverAnswers => std::future::pending().await,
    }
}

async fn rqbit(ctx: &Ctx, add: Add) -> MockRqbit {
    let state = MockRqbit {
        add,
        adds: Arc::default(),
    };
    let app = Router::new()
        .route(
            "/torrents",
            post(torrents).get(|| async { Json(json!({"torrents": []})) }),
        )
        .fallback(|| async { StatusCode::NOT_FOUND })
        .with_state(state.clone());
    let url = url::Url::parse(&spawn_router(app).await).unwrap();
    ctx.service
        .create_client_config(ClientConfigInput {
            name: Some("rqbit-main".to_owned()),
            client_type: Some("rqbit".to_owned()),
            priority: Some(1),
            host: Some(url.host_str().unwrap().to_owned()),
            port: Some(i32::from(url.port().unwrap())),
            connection_settings: Some(json!({"metadata_wait_ms": 200})),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap();
    state
}

fn release() -> SearchResult {
    let mut result = SearchResult::new(
        TITLE,
        1_234,
        Some(20),
        Some(3),
        format!("magnet:?xt=urn:btih:{HASH}"),
        "TestIndexer",
    );
    result.guid = Some("guid-1".to_owned());
    result.download_protocol = Some("torrent".to_owned());
    result
}

async fn item(ctx: &Ctx, kind: &str) -> Uuid {
    let id = Uuid::new_v4();
    execute_all(
        ctx.db.db(),
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', 'Glass Harbor', 2021, true, '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

async fn episode(ctx: &Ctx, show: Uuid, number: i32) -> Uuid {
    let id = Uuid::new_v4();
    execute_all(
        ctx.db.db(),
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', 1, {number}, true, '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

/// A media file the download `row` imported. `extra` is its `extra_source`.
async fn imported_file(ctx: &Ctx, owner: (&str, Uuid), row: Uuid, extra: Option<&str>) {
    let id = Uuid::new_v4();
    let metadata = json!({
        "imported_from_download_id": row,
        "download_client": "rqbit-main",
        "download_client_id": HASH,
    });
    let (kind, source) = extra.map_or_else(
        || ("NULL".to_owned(), "NULL".to_owned()),
        |source| ("'other'".to_owned(), format!("'{source}'")),
    );
    let (column, owner) = owner;
    execute_all(
        ctx.db.db(),
        &[&format!(
            "INSERT INTO media_files (id, {column}, relative_path, extra_kind, extra_source, metadata, size, inserted_at, updated_at) \
             VALUES ('{id}', '{owner}', 'f/{id}.mkv', {kind}, {source}, '{metadata}', 100, '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn mark(ctx: &Ctx, row: Uuid, column: &str) {
    execute_all(
        ctx.db.db(),
        &[&format!(
            "UPDATE downloads SET {column} = '{TS}' WHERE id = '{row}'"
        )],
    )
    .await;
}

fn movie_target(movie: Uuid) -> GrabTarget {
    GrabTarget {
        media_item_id: Some(movie),
        episode_id: None,
        season_number: None,
        episode_ids: Vec::new(),
        manual: false,
        upgrade_target: None,
    }
}

async fn grab(ctx: &Ctx, target: &GrabTarget) -> Result<(), AutoGrabError> {
    DownloadsGrab::new(ctx.service.clone())
        .initiate(&release(), target)
        .await
}

async fn only_row(ctx: &Ctx) -> Uuid {
    let rows = ctx.service.list_downloads().await.unwrap();
    assert_eq!(rows.len(), 1);
    rows[0].id.0
}

/// The reason the release is banned for, if it is.
async fn ban(ctx: &Ctx) -> Option<String> {
    let bans = ctx.service.list_blacklist(None, 10, 0).await.unwrap();
    let banned = ctx
        .service
        .is_blacklisted("TestIndexer", "guid-1")
        .await
        .unwrap();
    assert_eq!(banned, !bans.is_empty());
    bans.into_iter().next().map(|ban| ban.failure_reason)
}

fn release_error(reason: &str) -> Result<(), AutoGrabError> {
    Err(AutoGrabError::Release(reason.to_owned()))
}

fn not_needed(reason: &str) -> Result<(), AutoGrabError> {
    Err(AutoGrabError::NotNeeded(reason.to_owned()))
}

#[tokio::test]
async fn a_release_whose_film_turned_out_an_extra_is_banned() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let client = rqbit(&ctx, Add::Accepts).await;
        let movie = item(&ctx, "movie").await;
        grab(&ctx, &movie_target(movie)).await.unwrap();
        let row = only_row(&ctx).await;
        mark(&ctx, row, "imported_at").await;
        imported_file(&ctx, ("media_item_id", movie), row, Some("duration")).await;

        assert_eq!(
            grab(&ctx, &movie_target(movie)).await,
            release_error("only_extras"),
            "{backend:?}"
        );
        assert_eq!(ban(&ctx).await.as_deref(), Some("only_extras"));
        assert_eq!(client.adds(), 1, "the client was not asked again");
        assert_eq!(only_row(&ctx).await, row, "the first download is kept");
    }
}

#[tokio::test]
async fn a_fake_release_is_still_known_once_its_download_was_cleared() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let client = rqbit(&ctx, Add::Accepts).await;
        let movie = item(&ctx, "movie").await;
        imported_file(
            &ctx,
            ("media_item_id", movie),
            Uuid::new_v4(),
            Some("duration"),
        )
        .await;

        assert_eq!(
            grab(&ctx, &movie_target(movie)).await,
            release_error("only_extras"),
            "{backend:?}"
        );
        assert_eq!(ban(&ctx).await.as_deref(), Some("only_extras"));
        assert_eq!(client.adds(), 0);
    }
}

#[tokio::test]
async fn a_release_whose_imported_file_was_deleted_is_grabbed_again() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        rqbit(&ctx, Add::Accepts).await;
        let movie = item(&ctx, "movie").await;
        grab(&ctx, &movie_target(movie)).await.unwrap();
        let row = only_row(&ctx).await;
        mark(&ctx, row, "imported_at").await;
        // A trailer the scanner found says nothing about the release.
        imported_file(&ctx, ("media_item_id", movie), Uuid::new_v4(), Some("path")).await;

        assert_eq!(
            grab(&ctx, &movie_target(movie)).await,
            Ok(()),
            "{backend:?}"
        );
        assert_ne!(only_row(&ctx).await, row, "the stale download is replaced");
        assert_eq!(ban(&ctx).await, None);
    }
}

#[tokio::test]
async fn an_episode_the_release_did_not_have_bans_it() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let client = rqbit(&ctx, Add::Accepts).await;
        let show = item(&ctx, "tv_show").await;
        let wanted = episode(&ctx, show, 1).await;
        let other = episode(&ctx, show, 2).await;
        let single = GrabTarget {
            episode_id: Some(wanted),
            season_number: Some(1),
            ..movie_target(show)
        };
        grab(&ctx, &single).await.unwrap();
        let row = only_row(&ctx).await;
        mark(&ctx, row, "imported_at").await;
        imported_file(&ctx, ("episode_id", other), row, None).await;

        assert_eq!(
            grab(&ctx, &single).await,
            release_error("already_imported"),
            "{backend:?}"
        );
        assert_eq!(ban(&ctx).await.as_deref(), Some("already_imported"));
        assert_eq!(client.adds(), 1);
    }
}

#[tokio::test]
async fn a_season_pack_is_refused_only_for_episodes_it_was_grabbed_for() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let client = rqbit(&ctx, Add::Accepts).await;
        let show = item(&ctx, "tv_show").await;
        let first = episode(&ctx, show, 1).await;
        let second = episode(&ctx, show, 2).await;
        let third = episode(&ctx, show, 3).await;
        let pack = |episode_ids: Vec<Uuid>| GrabTarget {
            season_number: Some(1),
            episode_ids,
            ..movie_target(show)
        };
        grab(&ctx, &pack(vec![first, second])).await.unwrap();
        let row = only_row(&ctx).await;
        mark(&ctx, row, "imported_at").await;
        imported_file(&ctx, ("episode_id", first), row, None).await;

        // The third episode was never asked of it, so the pack may have it.
        grab(&ctx, &pack(vec![third])).await.unwrap();
        assert_eq!(client.adds(), 2, "{backend:?}");
        let row = only_row(&ctx).await;
        mark(&ctx, row, "imported_at").await;
        imported_file(&ctx, ("episode_id", second), row, None).await;

        assert_eq!(
            grab(&ctx, &pack(vec![third])).await,
            release_error("already_imported"),
            "{backend:?}"
        );
        assert_eq!(client.adds(), 2);
    }
}

#[tokio::test]
async fn a_torrent_downloading_for_another_title_is_left_alone() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let client = rqbit(&ctx, Add::Accepts).await;
        let first = item(&ctx, "movie").await;
        let second = item(&ctx, "movie").await;
        grab(&ctx, &movie_target(first)).await.unwrap();
        let row = only_row(&ctx).await;

        assert_eq!(
            grab(&ctx, &movie_target(second)).await,
            not_needed("already_tracked"),
            "{backend:?}"
        );
        assert_eq!(only_row(&ctx).await, row);
        assert_eq!(client.adds(), 1);
        assert_eq!(ban(&ctx).await, None);
    }
}

#[tokio::test]
async fn a_failed_import_waits_for_the_operator() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let client = rqbit(&ctx, Add::Accepts).await;
        let movie = item(&ctx, "movie").await;
        grab(&ctx, &movie_target(movie)).await.unwrap();
        let row = only_row(&ctx).await;
        mark(&ctx, row, "import_failed_at").await;

        assert_eq!(
            grab(&ctx, &movie_target(movie)).await,
            not_needed("import_failed"),
            "{backend:?}"
        );
        assert_eq!(only_row(&ctx).await, row);
        assert_eq!(client.adds(), 1);
        assert_eq!(ban(&ctx).await, None);
    }
}

#[tokio::test]
async fn a_release_whose_files_are_already_on_disk_is_banned() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        rqbit(&ctx, Add::FileOnDisk).await;
        let movie = item(&ctx, "movie").await;
        let refused = grab(&ctx, &movie_target(movie)).await;
        assert!(
            matches!(&refused, Err(AutoGrabError::Release(reason)) if reason.contains("allow_overwrite")),
            "{backend:?}: {refused:?}"
        );
        assert_eq!(ban(&ctx).await.as_deref(), Some("files_already_on_disk"));
    }
}

#[tokio::test]
async fn a_magnet_nobody_shares_is_banned_for_a_day() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        rqbit(&ctx, Add::NeverAnswers).await;
        let movie = item(&ctx, "movie").await;
        let refused = grab(&ctx, &movie_target(movie)).await;
        assert!(
            matches!(&refused, Err(AutoGrabError::Release(reason)) if reason.starts_with("client_error: No metadata")),
            "{backend:?}: {refused:?}"
        );
        assert_eq!(ban(&ctx).await.as_deref(), Some("no_peers"));
        let bans = ctx.service.list_blacklist(None, 10, 0).await.unwrap();
        assert_eq!(
            bans[0].expires_at,
            Some(mydia_core::clock::Clock::now(&*ctx.clock) + chrono::Duration::days(1))
        );
    }
}

#[tokio::test]
async fn a_client_that_cannot_be_reached_bans_nothing() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let movie = item(&ctx, "movie").await;
        assert_eq!(
            grab(&ctx, &movie_target(movie)).await,
            Err(AutoGrabError::Unavailable(
                "no_clients_configured".to_owned()
            )),
            "{backend:?}"
        );
        // Bound then dropped: nothing listens on this port.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        // Managed without its engine: the VPN or the engine is not ready.
        for settings in [Value::Null, json!({"managed": true})] {
            let created = ctx
                .service
                .create_client_config(ClientConfigInput {
                    name: Some(format!("rqbit-{}", settings.is_null())),
                    client_type: Some("rqbit".to_owned()),
                    priority: Some(if settings.is_null() { 2 } else { 1 }),
                    host: Some("127.0.0.1".to_owned()),
                    port: Some(i32::from(port)),
                    connection_settings: settings.is_object().then_some(settings),
                    ..ClientConfigInput::default()
                })
                .await;
            created.unwrap();
            let refused = grab(&ctx, &movie_target(movie)).await;
            assert!(
                matches!(&refused, Err(AutoGrabError::Unavailable(reason)) if reason.starts_with("client_error: Connection failed")),
                "{backend:?}: {refused:?}"
            );
            assert_eq!(ban(&ctx).await, None);
        }
    }
}
