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
use mydia_downloads::blacklist::BanOptions;
use mydia_downloads::grab::{DownloadsGrab, InitiateDownloadOptions};
use mydia_downloads::history::NewDownload;
use mydia_downloads::model::ClientConfigInput;
use mydia_downloads::{DownloadGrabCompleted, DownloadsError, DownloadsImporter};
use mydia_indexers::hooks::{AutoGrabError, DownloadGrab as _, GrabTarget};
use mydia_indexers::model::SearchResult;
use mydia_library::hooks::{DownloadImportComplete, DownloadImporter as _};
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-01-01T00:00:00Z";
const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
const NEXT_HASH: &str = "89abcdef0123456789abcdef0123456789abcdef";
const TITLE: &str = "Glass Harbor 2021 1080p WEB-DL x264";

/// How the mock rqbit answers an add.
#[derive(Clone, Copy)]
enum Add {
    Accepts,
    /// Always the torrent `HASH`, whatever hash the magnet names.
    AnswersHash,
    FileOnDisk,
    /// It cannot write to its download folder.
    DiskRefuses,
    /// Neither the file list nor the add of a magnet is answered.
    NeverAnswers,
    /// The file list is refused at once, and the add is never answered.
    ListFails,
    /// The file list is found, but the add is never answered.
    ListsOnly,
}

#[derive(Clone)]
struct MockRqbit {
    add: Add,
    adds: Arc<Mutex<usize>>,
    /// Paths of the other requests, such as a removal.
    others: Arc<Mutex<Vec<String>>>,
}

impl MockRqbit {
    fn adds(&self) -> usize {
        *self.adds.lock().unwrap()
    }

    fn removals(&self) -> Vec<String> {
        let mut paths = self.others.lock().unwrap().clone();
        paths.retain(|path| path.ends_with("/delete") || path.ends_with("/forget"));
        paths
    }
}

async fn torrents(
    State(state): State<MockRqbit>,
    Query(query): Query<HashMap<String, String>>,
    magnet: String,
) -> Response {
    if query.contains_key("list_only") {
        if matches!(state.add, Add::ListFails) {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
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
        Add::Accepts => {
            let hash = if magnet.contains(NEXT_HASH) {
                NEXT_HASH
            } else {
                HASH
            };
            Json(json!({"details": {"info_hash": hash}})).into_response()
        }
        Add::AnswersHash => Json(json!({"details": {"info_hash": HASH}})).into_response(),
        Add::FileOnDisk => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error_kind": "internal_error",
                "human_readable": "error adding torrent: error creating a new file (because allow_overwrite = false) \"/downloads/readme.mkv\": File exists (os error 17)"
            })),
        )
            .into_response(),
        Add::DiskRefuses => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error_kind": "internal_error",
                "human_readable": "error adding torrent: error creating a new file (because allow_overwrite = false) \"/downloads/readme.mkv\": Permission denied (os error 13)"
            })),
        )
            .into_response(),
        Add::NeverAnswers | Add::ListFails | Add::ListsOnly => std::future::pending().await,
    }
}

async fn rqbit(ctx: &Ctx, add: Add) -> MockRqbit {
    let state = MockRqbit {
        add,
        adds: Arc::default(),
        others: Arc::default(),
    };
    let app = Router::new()
        .route(
            "/torrents",
            post(torrents).get(|| async { Json(json!({"torrents": []})) }),
        )
        .fallback(
            |State(state): State<MockRqbit>, uri: axum::http::Uri| async move {
                state.others.lock().unwrap().push(uri.path().to_owned());
                StatusCode::NOT_FOUND
            },
        )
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

/// Another release of the same film, ranked below `release()`.
fn next_release() -> SearchResult {
    let mut result = release();
    result.guid = Some("guid-2".to_owned());
    result.download_url = format!("magnet:?xt=urn:btih:{NEXT_HASH}");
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
    imported_file_of(ctx, owner, (row, HASH), extra).await;
}

async fn imported_file_of(
    ctx: &Ctx,
    owner: (&str, Uuid),
    (row, client_id): (Uuid, &str),
    extra: Option<&str>,
) {
    let id = Uuid::new_v4();
    let metadata = json!({
        "imported_from_download_id": row,
        "download_client": "rqbit-main",
        "download_client_id": client_id,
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

/// The end of an import, which notes the episodes it left without a file.
async fn finish_import(ctx: &Ctx, row: Uuid, match_status: Option<&str>) {
    DownloadsImporter::new(ctx.service.clone())
        .record_import_success(
            row,
            DownloadImportComplete {
                imported_at: mydia_core::clock::Clock::now(&*ctx.clock),
                match_status: match_status.map(str::to_owned),
                metadata: None,
                clear_retry: true,
            },
        )
        .await
        .unwrap();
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

/// Moves a download out of the way of the client's torrents, as when its client
/// is renamed. What it was grabbed for stays known.
async fn release_torrent(ctx: &Ctx, row: Uuid) {
    execute_all(
        ctx.db.db(),
        &[&format!(
            "UPDATE downloads SET download_client = 'old-client-{row}' WHERE id = '{row}'"
        )],
    )
    .await;
}

/// The download that holds the torrent `HASH` in the client.
async fn tracked_row(ctx: &Ctx) -> Uuid {
    let mut rows = ctx.service.list_downloads().await.unwrap();
    rows.retain(|row| {
        row.download_client.as_deref() == Some("rqbit-main") && row.download_client_id.is_some()
    });
    assert_eq!(rows.len(), 1);
    rows[0].id.0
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

fn still_listed() -> Result<(), AutoGrabError> {
    Err(AutoGrabError::InUse("old_download_still_listed".to_owned()))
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
async fn a_listed_download_whose_file_was_deleted_makes_way_for_the_next_release() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let client = rqbit(&ctx, Add::Accepts).await;
        let movie = item(&ctx, "movie").await;
        let target = movie_target(movie);
        grab(&ctx, &target).await.unwrap();
        let row = only_row(&ctx).await;
        mark(&ctx, row, "imported_at").await;
        // A trailer the scanner found says nothing about the release, nor does
        // an extra another one left.
        imported_file(&ctx, ("media_item_id", movie), row, Some("path")).await;
        imported_file_of(
            &ctx,
            ("media_item_id", movie),
            (Uuid::new_v4(), "another-torrent"),
            Some("duration"),
        )
        .await;
        let before = ctx.service.get_download(row).await.unwrap();

        assert_eq!(grab(&ctx, &target).await, still_listed(), "{backend:?}");
        assert_eq!(client.adds(), 1);
        assert_eq!(ban(&ctx).await, None);
        DownloadsGrab::new(ctx.service.clone())
            .initiate(&next_release(), &target)
            .await
            .unwrap();
        assert_eq!(client.adds(), 2, "{backend:?}");
        assert_eq!(ctx.service.get_download(row).await.unwrap(), before);
        assert_eq!(ctx.service.list_downloads().await.unwrap().len(), 2);
        assert_eq!(client.removals(), Vec::<String>::new());
    }
}

#[tokio::test]
async fn a_release_is_grabbed_again_once_its_old_download_is_cleared() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let client = rqbit(&ctx, Add::Accepts).await;
        let movie = item(&ctx, "movie").await;
        let target = movie_target(movie);
        grab(&ctx, &target).await.unwrap();
        let row = only_row(&ctx).await;
        mark(&ctx, row, "imported_at").await;
        assert_eq!(grab(&ctx, &target).await, still_listed(), "{backend:?}");

        ctx.service.delete_download(row).await.unwrap();
        grab(&ctx, &target).await.unwrap();
        assert_eq!(client.adds(), 2, "{backend:?}");
    }
}

#[tokio::test]
async fn a_release_is_grabbed_again_once_its_torrent_left_the_client() {
    for backend in backends() {
        // The second client names a hash that was not known before the add.
        for (add, again) in [
            (Add::Accepts, release as fn() -> SearchResult),
            (Add::AnswersHash, next_release),
        ] {
            let ctx = ctx(backend).await;
            let client = rqbit(&ctx, add).await;
            let movie = item(&ctx, "movie").await;
            let target = movie_target(movie);
            grab(&ctx, &target).await.unwrap();
            let row = only_row(&ctx).await;
            mark(&ctx, row, "imported_at").await;
            mark(&ctx, row, "client_removed_at").await;

            DownloadsGrab::new(ctx.service.clone())
                .initiate(&again(), &target)
                .await
                .unwrap();
            assert_eq!(client.adds(), 2, "{backend:?}");
            let rows = ctx.service.list_downloads().await.unwrap();
            assert_eq!(rows.len(), 2, "{backend:?}");
            let record = ctx.service.get_download(row).await.unwrap().unwrap();
            assert!(record.imported_at.is_some(), "{backend:?}");
            assert_eq!(record.download_client_id, None, "{backend:?}");
        }
    }
}

#[tokio::test]
async fn a_torrent_found_out_after_the_add_stays_with_its_old_download() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let client = rqbit(&ctx, Add::AnswersHash).await;
        let movie = item(&ctx, "movie").await;
        let target = movie_target(movie);
        grab(&ctx, &target).await.unwrap();
        let row = only_row(&ctx).await;
        mark(&ctx, row, "imported_at").await;

        // Announced under another hash than the client reports.
        let refused = DownloadsGrab::new(ctx.service.clone())
            .initiate(&next_release(), &target)
            .await;
        assert_eq!(refused, still_listed(), "{backend:?}");
        assert_eq!(client.adds(), 2);
        assert_eq!(only_row(&ctx).await, row);
        assert_eq!(client.removals(), Vec::<String>::new());
        assert_eq!(ban(&ctx).await, None);
    }
}

#[tokio::test]
async fn a_release_without_the_episode_is_passed_over() {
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
        imported_file(&ctx, ("episode_id", other), row, None).await;
        finish_import(&ctx, row, Some("unresolved_files")).await;
        assert_eq!(
            grab(&ctx, &single).await,
            release_error("unresolved_files"),
            "{backend:?}"
        );
        assert_eq!(ban(&ctx).await, None, "the episode may be among them");
        finish_import(&ctx, row, None).await;
        assert_eq!(grab(&ctx, &single).await, still_listed(), "{backend:?}");

        // Its torrent is free, but the release still lacks the episode.
        release_torrent(&ctx, row).await;
        assert_eq!(
            grab(&ctx, &single).await,
            release_error("already_imported"),
            "{backend:?}"
        );
        assert_eq!(ban(&ctx).await, None, "it may bring back the other one");
        assert_eq!(client.adds(), 1);
    }
}

#[tokio::test]
async fn a_season_pack_is_refused_only_for_episodes_it_never_had() {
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
        let row = tracked_row(&ctx).await;
        imported_file(&ctx, ("episode_id", first), row, None).await;
        finish_import(&ctx, row, None).await;
        release_torrent(&ctx, row).await;

        // The third episode was never asked of it, so the pack may have it.
        grab(&ctx, &pack(vec![third])).await.unwrap();
        assert_eq!(client.adds(), 2, "{backend:?}");
        let row = tracked_row(&ctx).await;
        imported_file(&ctx, ("episode_id", third), row, None).await;
        finish_import(&ctx, row, None).await;
        release_torrent(&ctx, row).await;

        // It had the third; a deleted file is worth another grab, whatever
        // else the pack left in the library.
        execute_all(
            ctx.db.db(),
            &[&format!(
                "DELETE FROM media_files WHERE episode_id = '{third}'"
            )],
        )
        .await;
        grab(&ctx, &pack(vec![second, third])).await.unwrap();
        assert_eq!(client.adds(), 3, "{backend:?}");
        let row = tracked_row(&ctx).await;
        imported_file(&ctx, ("episode_id", third), row, None).await;
        finish_import(&ctx, row, None).await;
        release_torrent(&ctx, row).await;

        assert_eq!(
            grab(&ctx, &pack(vec![second])).await,
            release_error("already_imported"),
            "{backend:?}"
        );
        assert_eq!(client.adds(), 3);
    }
}

#[tokio::test]
async fn an_unblocked_release_is_grabbed_once_more() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let client = rqbit(&ctx, Add::Accepts).await;
        let movie = item(&ctx, "movie").await;
        let earlier = Uuid::new_v4();
        imported_file(&ctx, ("media_item_id", movie), earlier, Some("duration")).await;
        let target = movie_target(movie);
        assert_eq!(grab(&ctx, &target).await, release_error("only_extras"));
        let banned = ctx.service.list_blacklist(None, 10, 0).await.unwrap();

        ctx.service.remove_blacklist(banned[0].id).await.unwrap();
        assert_eq!(ban(&ctx).await, None, "{backend:?}");
        assert_eq!(ctx.service.count_blacklist(None).await.unwrap(), 0);
        let reasons = ctx.service.list_blacklist_failure_reasons().await.unwrap();
        assert_eq!(reasons, Vec::<String>::new());
        assert!(ctx.service.remove_blacklist(banned[0].id).await.is_err());
        // Nor can a page opened earlier turn it into a hidden permanent block.
        let forever = ctx.service.block_blacklist_forever(banned[0].id).await;
        assert!(forever.is_err(), "{backend:?}");
        // Nor can anyone write a block that would not be listed.
        let hidden = ctx
            .service
            .add_blacklist(
                "TestIndexer",
                "guid-2",
                TITLE,
                "unblocked",
                &BanOptions::default(),
            )
            .await;
        assert!(hidden.is_err(), "{backend:?}");
        // The nightly cleanup does not take the permission away.
        ctx.service.cleanup_expired_blacklist().await.unwrap();
        grab(&ctx, &target).await.unwrap();
        assert_eq!(client.adds(), 1, "{backend:?}");

        // The film is an extra again, so the release is banned again.
        mark(&ctx, only_row(&ctx).await, "imported_at").await;
        assert_eq!(grab(&ctx, &target).await, release_error("only_extras"));
        assert_eq!(ban(&ctx).await.as_deref(), Some("only_extras"));
        assert_eq!(client.adds(), 1);
    }
}

#[tokio::test]
async fn an_automatic_ban_never_shortens_a_longer_one() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        rqbit(&ctx, Add::FileOnDisk).await;
        let movie = item(&ctx, "movie").await;
        let _ = grab(&ctx, &movie_target(movie)).await;
        let first = ctx.service.list_blacklist(None, 10, 0).await.unwrap();
        ctx.service
            .block_blacklist_forever(first[0].id)
            .await
            .unwrap();

        // Automatic writes under the same key: the download of the release is
        // given up after the admin blocked it.
        let row = ctx
            .service
            .create_download(NewDownload {
                indexer: Some("TestIndexer".to_owned()),
                title: TITLE.to_owned(),
                metadata: Some(json!({"guid": "guid-1"})),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        ctx.service
            .blacklist_download(&row, "no_peers", Some(1))
            .await;
        let kept = ctx.service.list_blacklist(None, 10, 0).await.unwrap();
        assert_eq!(kept.len(), 1, "{backend:?}");
        assert_eq!(kept[0].expires_at, None, "{backend:?}");
        assert_eq!(kept[0].failure_reason, "files_already_on_disk");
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
            Err(AutoGrabError::InUse(
                "downloading_for_another_title".to_owned()
            )),
            "{backend:?}"
        );
        assert_eq!(only_row(&ctx).await, row);
        assert_eq!(client.adds(), 1);
        assert_eq!(ban(&ctx).await, None);
    }
}

#[tokio::test]
async fn an_automatic_grab_never_takes_over_a_listed_download() {
    for backend in backends() {
        for (columns, same_film) in [
            ("imported_at = '2026-01-01T00:00:00Z'", still_listed()),
            // About to be removed, with its torrent and files.
            (
                "imported_at = '2026-01-01T00:00:00Z', removal_requested_at = '2026-01-01T00:00:00Z'",
                still_listed(),
            ),
            // Lost by its client; an import may still be running.
            ("error_message = 'boom'", still_listed()),
            (
                "import_failed_at = '2026-01-01T00:00:00Z'",
                not_needed("import_failed"),
            ),
            (
                "imported_at = '2026-01-01T00:00:00Z', match_status = 'unresolved_files'",
                release_error("unresolved_files"),
            ),
        ] {
            let ctx = ctx(backend).await;
            let client = rqbit(&ctx, Add::Accepts).await;
            let first = item(&ctx, "movie").await;
            let second = item(&ctx, "movie").await;
            grab(&ctx, &movie_target(first)).await.unwrap();
            let row = only_row(&ctx).await;
            let update = format!("UPDATE downloads SET {columns}");
            execute_all(ctx.db.db(), &[&update]).await;

            assert_eq!(
                grab(&ctx, &movie_target(first)).await,
                same_film,
                "{backend:?}: {columns}"
            );
            assert_eq!(
                grab(&ctx, &movie_target(second)).await,
                still_listed(),
                "{backend:?}: {columns}"
            );
            assert_eq!(only_row(&ctx).await, row);
            assert_eq!(client.adds(), 1);
            assert_eq!(client.removals(), Vec::<String>::new());
            assert_eq!(ban(&ctx).await, None);
        }
    }
}

#[tokio::test]
async fn a_reject_with_the_reserved_reason_changes_nothing() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        rqbit(&ctx, Add::Accepts).await;
        let movie = item(&ctx, "movie").await;
        grab(&ctx, &movie_target(movie)).await.unwrap();
        let row = only_row(&ctx).await;
        let download = ctx.service.get_download(row).await.unwrap().unwrap();
        let error = ctx
            .service
            .reject_release(download, "unblocked", None, "user", "editor")
            .await
            .unwrap_err();
        assert!(matches!(error, DownloadsError::Invalid(_)), "{error:?}");
        assert_eq!(only_row(&ctx).await, row, "{backend:?}");
        assert!(
            !ctx.service
                .is_blacklisted("TestIndexer", "guid-1")
                .await
                .unwrap()
        );
    }
}

#[tokio::test]
async fn an_episode_its_season_pack_is_downloading_needs_nothing() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        rqbit(&ctx, Add::Accepts).await;
        let show = item(&ctx, "tv_show").await;
        let first = episode(&ctx, show, 1).await;
        let other = episode(&ctx, show, 2).await;
        // An active row the duplicate check does not look at: no pack flag.
        let row = ctx
            .service
            .create_download(NewDownload {
                media_item_id: Some(show),
                title: TITLE.to_owned(),
                download_client: Some("rqbit-main".to_owned()),
                download_client_id: Some(HASH.to_owned()),
                metadata: Some(json!({"episode_ids": [first]})),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let single = |episode_id| GrabTarget {
            episode_id: Some(episode_id),
            season_number: Some(1),
            ..movie_target(show)
        };
        assert_eq!(
            grab(&ctx, &single(first)).await,
            not_needed("already_tracked"),
            "{backend:?}"
        );
        assert_eq!(
            grab(&ctx, &single(other)).await,
            Err(AutoGrabError::InUse(
                "downloading_for_another_title".to_owned()
            )),
            "{backend:?}"
        );
        assert_eq!(only_row(&ctx).await, row.id.0);
    }
}

#[tokio::test]
async fn a_release_that_had_the_film_and_a_bonus_clip_is_grabbed_again() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        rqbit(&ctx, Add::Accepts).await;
        let movie = item(&ctx, "movie").await;
        let earlier = Uuid::new_v4();
        imported_file(&ctx, ("media_item_id", movie), earlier, Some("duration")).await;
        imported_file(&ctx, ("media_item_id", movie), earlier, None).await;
        execute_all(
            ctx.db.db(),
            &[&format!(
                "UPDATE media_files SET trashed_at = '{TS}' WHERE extra_kind IS NULL"
            )],
        )
        .await;
        assert_eq!(
            grab(&ctx, &movie_target(movie)).await,
            Ok(()),
            "{backend:?}"
        );
        assert_eq!(ban(&ctx).await, None);
    }
}

#[tokio::test]
async fn a_failed_lookup_keeps_the_note_of_an_earlier_import() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let show = item(&ctx, "tv_show").await;
        let wanted = episode(&ctx, show, 1).await;
        let note = json!({"episodes_without_file": [wanted]});
        let row = ctx
            .service
            .create_download(NewDownload {
                media_item_id: Some(show),
                episode_id: Some(wanted),
                title: TITLE.to_owned(),
                metadata: Some(note.clone()),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        execute_all(ctx.db.db(), &["DROP TABLE media_file_episodes"]).await;
        finish_import(&ctx, row.id.0, None).await;
        let row = ctx.service.get_download(row.id.0).await.unwrap().unwrap();
        assert!(row.imported_at.is_some());
        let stored: Value = serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(stored, note, "{backend:?}");
    }
}

#[tokio::test]
async fn an_unblock_is_found_by_the_fallback_key_and_used_up_by_a_manual_grab() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let client = rqbit(&ctx, Add::Accepts).await;
        let movie = item(&ctx, "movie").await;
        let earlier = Uuid::new_v4();
        imported_file(&ctx, ("media_item_id", movie), earlier, Some("duration")).await;
        let target = movie_target(movie);
        let unblock = async || {
            assert_eq!(grab(&ctx, &target).await, release_error("only_extras"));
            let banned = ctx.service.list_blacklist(None, 10, 0).await.unwrap();
            ctx.service.remove_blacklist(banned[0].id).await.unwrap();
        };
        unblock().await;
        // The same listing under a new guid, known by its fallback key only.
        execute_all(
            ctx.db.db(),
            &["UPDATE release_blacklist SET guid = 'old-guid', info_hash = NULL"],
        )
        .await;
        grab(&ctx, &target).await.unwrap();
        assert_eq!(client.adds(), 1, "{backend:?}");
        mark(&ctx, only_row(&ctx).await, "imported_at").await;

        unblock().await;
        let mut completed = ctx.events.subscribe::<DownloadGrabCompleted>();
        ctx.service
            .grab_async(
                &release(),
                &InitiateDownloadOptions {
                    media_item_id: Some(movie),
                    manual: true,
                    ..InitiateDownloadOptions::default()
                },
            )
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), completed.recv())
            .await
            .expect("the manual grab completes")
            .unwrap();
        assert_eq!(client.adds(), 2);
        // The first import let go of the torrent and keeps its record.
        assert_eq!(ctx.service.list_downloads().await.unwrap().len(), 2);
        mark(&ctx, tracked_row(&ctx).await, "imported_at").await;
        assert_eq!(
            grab(&ctx, &target).await,
            release_error("only_extras"),
            "{backend:?}"
        );
        assert_eq!(client.adds(), 2);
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
async fn a_client_that_cannot_write_to_its_disk_bans_nothing() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        rqbit(&ctx, Add::DiskRefuses).await;
        let movie = item(&ctx, "movie").await;
        let refused = grab(&ctx, &movie_target(movie)).await;
        assert!(
            matches!(&refused, Err(AutoGrabError::Unavailable(reason)) if reason.contains("os error 13")),
            "{backend:?}: {refused:?}"
        );
        assert_eq!(ban(&ctx).await, None);
    }
}

#[tokio::test]
async fn a_slow_add_does_not_ban_a_magnet_the_client_answered_for() {
    for (backend, add) in backends()
        .into_iter()
        .flat_map(|backend| [(backend, Add::ListsOnly), (backend, Add::ListFails)])
    {
        let ctx = ctx(backend).await;
        rqbit(&ctx, add).await;
        let movie = item(&ctx, "movie").await;
        let refused = grab(&ctx, &movie_target(movie)).await;
        assert!(
            matches!(&refused, Err(AutoGrabError::Unavailable(reason)) if reason.starts_with("client_error: Timeout")),
            "{backend:?}: {refused:?}"
        );
        assert_eq!(ban(&ctx).await, None);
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
        let port = mydia_core::test_support::refused_addr().port();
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
