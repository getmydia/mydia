//! `/api/v1/library` through the full app on every backend: auth gating,
//! the listing and counts shapes, and the `downloads` slice's activity hook
//! wired through `Services`. The listing rules are tested on the service in
//! `mydia-library`; here because signing in needs `accounts` and the hook
//! needs `downloads`.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use mydia_library::GeneratedMediaBase;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
    _generated: tempfile::TempDir,
}

impl App {
    async fn new(backend: mydia_db::Backend, extra_env: &[(&str, &str)]) -> App {
        let test_db = TestDb::migrated(backend).await;
        let mut env = HashMap::from([
            // No p2p node in tests (Elixir's `start_remote_access: false`).
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
            (
                "METADATA_RELAY_URL".to_owned(),
                "http://127.0.0.1:9".to_owned(),
            ),
            ("MYDIA_TOOLS_AUTO_PROVISION".to_owned(), "false".to_owned()),
            ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
            ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
        ]);
        for (k, v) in extra_env {
            env.insert((*k).to_owned(), (*v).to_owned());
        }
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let features = mydia_server::features();
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(16),
            clock,
            config,
        };
        let generated = tempfile::tempdir().unwrap();
        let mut services = ServicesBuilder::default();
        services
            .insert(Arc::new(GeneratedMediaBase(generated.path().to_owned())))
            .unwrap();
        for f in &features {
            f.provide(&ctx, &mut services).unwrap();
        }
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: services.build(),
            settings: Arc::new(mydia_server::settings_registry(&features).unwrap()),
        };
        let router = mydia_server::app(state.clone(), &features);
        App {
            router,
            state,
            _db: test_db,
            _generated: generated,
        }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        cookie: &str,
    ) -> (StatusCode, Value, Option<String>) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("x-mydia-csrf", "1")
            .header(header::COOKIE, cookie);
        let body = match body {
            Some(b) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let res = self
            .router
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let cookie = res
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with("mydia_session="))
            .and_then(|c| c.split(';').next())
            .map(str::to_owned);
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body, cookie)
    }

    async fn session(&self, username: &str, role: Role) -> String {
        self.restricted_session(username, role, None).await
    }

    /// A signed-in user limited to `categories` when given.
    async fn restricted_session(
        &self,
        username: &str,
        role: Role,
        categories: Option<&[&str]>,
    ) -> String {
        let accounts = Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        );
        let user = accounts
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: None,
                role,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap();
        if let Some(categories) = categories {
            accounts
                .set_restrictions(
                    user.id,
                    categories.iter().map(|c| (*c).to_owned()).collect(),
                    None,
                )
                .await
                .unwrap();
        }
        let (status, body, cookie) = self
            .call(
                "POST",
                "/api/v1/accounts/session",
                Some(json!({"username": username, "password": "password1"})),
                "",
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        cookie.unwrap()
    }
}

const TS: &str = "2026-08-18T21:01:36Z";

async fn movie(db: &mydia_db::Db, title: &str, metadata: Option<&str>) -> Uuid {
    let id = Uuid::new_v4();
    let metadata = metadata.map_or_else(|| "NULL".to_owned(), |m| format!("'{m}'"));
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, category, content_rating_age, metadata, inserted_at, updated_at) \
             VALUES ('{id}', 'movie', '{title}', 2020, TRUE, 'movie', 12, {metadata}, '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

#[tokio::test]
async fn library_api_lists_counts_and_uses_the_download_hook() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        let grabbing = movie(
            &db,
            "Grabbing",
            Some(r#"{"poster_path":"/p.jpg","vote_average":7.5}"#),
        )
        .await;
        movie(&db, "Another", None).await;
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
                 VALUES ('{}', 'tv_show', 'Show', '{TS}', '{TS}')",
                Uuid::new_v4()
            )],
        )
        .await;
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO downloads (id, media_item_id, title, inserted_at, updated_at) \
                 VALUES ('{}', '{grabbing}', 'Release', '{TS}', '{TS}')",
                Uuid::new_v4()
            )],
        )
        .await;

        let (status, body, _) = app
            .call("GET", "/api/v1/library/items?type=movie", None, "")
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{backend:?}");
        assert_eq!(body["error"], "Unauthorized");
        let (status, _, _) = app.call("GET", "/api/v1/library/counts", None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let user = app.session("viewer", Role::Readonly).await;
        let (status, body, _) = app.call("GET", "/api/v1/library/counts", None, &user).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"movies": 2, "tv_shows": 1}));

        let (status, body, _) = app
            .call(
                "GET",
                "/api/v1/library/items?type=movie&sort=bogus&progress=nope&limit=1",
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["total"], 2, "{backend:?}");
        assert_eq!(body["rows"].as_array().unwrap().len(), 1);
        assert_eq!(body["rows"][0]["title"], "Another");
        assert_eq!(body["letter_offsets"], json!({"a": 0, "g": 1}));
        assert_eq!(body["description_match_start"], Value::Null);

        let (status, body, _) = app
            .call(
                "GET",
                "/api/v1/library/items?type=movie&progress=downloading",
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let row = &body["rows"][0];
        assert_eq!(body["total"], 1, "{backend:?} {body}");
        assert_eq!(row["id"], grabbing.to_string());
        assert_eq!(
            row["status"],
            json!({"state": "downloading", "monitored": true})
        );
        assert_eq!(row["poster_path"], "/p.jpg");
        assert_eq!(row["year"], 2020);
        assert_eq!(row["category"], "movie");
        assert_eq!(row["resolutions"], json!([]));
        assert_eq!(row["total_size"], 0);
        assert_eq!(row["episode_count"], Value::Null);
        assert_eq!(row["added_at"], "2026-08-18T21:01:36Z");

        let (status, body, _) = app
            .call(
                "GET",
                "/api/v1/library/items?type=tv_show&monitored=true",
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["total"], 1);
        assert_eq!(
            body["rows"][0]["episode_count"],
            json!({"downloaded": 0, "expected": 0})
        );

        let (status, _, _) = app.call("GET", "/api/v1/library/items", None, &user).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "type is required");
    }
}

#[tokio::test]
async fn legacy_media_show_404_body() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        let film = movie(&db, "Film", Some(r#"{"poster_path":"/p.jpg"}"#)).await;
        let path = format!("/api/v1/media/{film}");

        let (status, body, _) = app.call("GET", &path, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{backend:?}");
        assert_eq!(body["error"], "Unauthorized");

        let user = app.session("viewer", Role::Readonly).await;
        let (status, body, _) = app.call("GET", &path, None, &user).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["id"], film.to_string());
        assert_eq!(
            body["data"]["poster_url"],
            "https://image.tmdb.org/t/p/w500/p.jpg"
        );
        assert_eq!(body["data"]["episodes"], json!([]));

        let missing = format!("/api/v1/media/{}", Uuid::new_v4());
        for path in [missing.as_str(), "/api/v1/media/not-a-uuid"] {
            let (status, body, _) = app.call("GET", path, None, &user).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
            assert_eq!(body, json!({"error": "Media item not found"}));
        }

        let kid = app
            .restricted_session("kid", Role::User, Some(&["anime_movie"]))
            .await;
        let (status, body, _) = app.call("GET", &path, None, &kid).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, json!({"error": "Media item not found"}));
    }
}

#[tokio::test]
async fn library_detail_and_edit_routes() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        let film = movie(&db, "Film", Some(r#"{"overview":"O"}"#)).await;
        let show = Uuid::new_v4();
        let ep = Uuid::new_v4();
        execute_all(
            &db,
            &[
                &format!(
                    "INSERT INTO media_items (id, type, title, category, monitored, inserted_at, updated_at) \
                     VALUES ('{show}', 'tv_show', 'Show', 'tv_show', TRUE, '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO episodes (id, media_item_id, season_number, episode_number, air_date, monitored, inserted_at, updated_at) \
                     VALUES ('{ep}', '{show}', 1, 1, '2020-01-01', TRUE, '{TS}', '{TS}')"
                ),
            ],
        )
        .await;
        let item = format!("/api/v1/library/items/{film}");

        let (status, _, _) = app.call("GET", &item, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let viewer = app.session("viewer", Role::Readonly).await;
        let (status, body, _) = app.call("GET", &item, None, &viewer).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["title"], "Film");
        assert_eq!(body["type"], "movie");
        assert_eq!(body["overview"], "O");
        assert_eq!(body["seasons"], json!([]));
        let (status, body, _) = app
            .call("PATCH", &item, Some(json!({"monitored": false})), &viewer)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(
            body,
            json!({"error": "Forbidden", "message": "You do not have permission to access this resource"})
        );
        let (status, _, _) = app
            .call("GET", "/api/v1/library/items/nope", None, &viewer)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let editor = app.session("editor", Role::User).await;
        let mut events = app.state.events.subscribe::<mydia_library::ItemUpdated>();
        let (status, body, _) = app
            .call(
                "PATCH",
                &item,
                Some(json!({"monitored": false, "category": "anime_movie"})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["monitored"], false);
        assert_eq!(body["category"], "anime_movie");
        assert_eq!(body["category_override"], true);
        assert_eq!(events.try_recv().unwrap().id, film);
        let (status, body, _) = app
            .call("PATCH", &item, Some(json!({"category": "music"})), &editor)
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

        // Download settings: a value is stored, a null clears it, an unknown one is refused.
        let (status, body, _) = app
            .call(
                "PATCH",
                &item,
                Some(json!({"minimum_availability": "released", "download_audio_language": "ja"})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["minimum_availability"], "released");
        assert_eq!(body["download_audio_language"], "ja");
        let (status, body, _) = app
            .call(
                "PATCH",
                &item,
                Some(json!({"minimum_availability": null})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["minimum_availability"], Value::Null);
        assert_eq!(body["download_audio_language"], "ja");
        let (status, body, _) = app
            .call(
                "PATCH",
                &item,
                Some(json!({"minimum_availability": "someday"})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let options = format!("{item}/options");
        let (status, _, _) = app.call("GET", &options, None, &viewer).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, body, _) = app.call("GET", &options, None, &editor).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["quality_profiles"].is_array(), "{body}");
        assert!(body["libraries"].is_array(), "{body}");
        let (status, body, _) = app
            .call("POST", &format!("{item}/category/reset"), None, &editor)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["category_override"], false);
        assert_eq!(body["category"], "movie");

        let (status, body, _) = app
            .call(
                "POST",
                &format!("/api/v1/library/items/{show}/episode-monitoring"),
                Some(json!({"preset": "none"})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"updated": 1}));
        let (status, body, _) = app
            .call(
                "POST",
                &format!("/api/v1/library/items/{show}/seasons/1/monitoring"),
                Some(json!({"monitored": true})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"updated": 1}));
        let (status, body, _) = app
            .call(
                "PATCH",
                &format!("/api/v1/library/episodes/{ep}"),
                Some(json!({"monitored": false})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let (_, body, _) = app
            .call(
                "GET",
                &format!("/api/v1/library/items/{show}"),
                None,
                &editor,
            )
            .await;
        assert_eq!(body["seasons"][0]["episodes"][0]["monitored"], false);
        assert_eq!(body["seasons"][0]["episodes"][0]["status"], "missing");

        // A restricted editor: hidden items are not found, the batch skips them.
        let kid = app
            .restricted_session("kid", Role::User, Some(&["tv_show"]))
            .await;
        let (status, _, _) = app.call("GET", &item, None, &kid).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = app
            .call("PATCH", &item, Some(json!({"monitored": true})), &kid)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, body, _) = app
            .call(
                "POST",
                "/api/v1/library/items/batch/monitored",
                Some(json!({"ids": [film, show], "monitored": false})),
                &kid,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"updated": 1}));

        // Like Elixir, a restricted editor may move a visible item to a
        // category they cannot see; the item is then hidden, so the change
        // answers 204 instead of the item.
        let show_path = format!("/api/v1/library/items/{show}");
        let (status, body, _) = app
            .call(
                "PATCH",
                &show_path,
                Some(json!({"category": "anime_series"})),
                &kid,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let (status, _, _) = app.call("GET", &show_path, None, &kid).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, body, _) = app.call("GET", &show_path, None, &editor).await;
        assert_eq!(body["category"], "anime_series");
    }
}

#[cfg(unix)]
/// A library path rooted at `root` and a movie in it, for the delete routes.
async fn movie_in_library(db: &mydia_db::Db, root: &str) -> (Uuid, Uuid) {
    let lp = Uuid::new_v4();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{lp}', '{root}', 'movies', '{TS}', '{TS}')"
        )],
    )
    .await;
    (movie(db, "Film", None).await, lp)
}

#[cfg(unix)]
async fn file_row(db: &mydia_db::Db, lp: Uuid, item: Uuid, relative_path: &str) -> Uuid {
    let id = Uuid::new_v4();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, size, \
             inserted_at, updated_at) \
             VALUES ('{id}', '{item}', '{lp}', '{relative_path}', 5, '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

#[cfg(unix)]
fn read_only(path: &std::path::Path, locked: bool) {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = if locked { 0o555 } else { 0o755 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Whether a read-only directory still lets this process delete (root).
#[cfg(unix)]
fn permissions_are_ignored(dir: &std::path::Path) -> bool {
    let probe = dir.join("probe");
    let ignored = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(probe);
    ignored
}

// Locks a directory with Unix mode bits, which Windows does not have.
#[cfg(unix)]
#[tokio::test]
async fn delete_item_route_reports_the_disk_removal_outcome() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().display().to_string();
        let (item, lp) = movie_in_library(&db, &root_path).await;
        let folder = root.path().join("Film (2020)");
        let locked = folder.join("Locked");
        std::fs::create_dir_all(&locked).unwrap();
        for name in ["film.mkv", "Other Movie.mkv", "Locked/film-b.mkv"] {
            std::fs::write(folder.join(name), b"video").unwrap();
        }
        read_only(&locked, true);
        if permissions_are_ignored(&locked) {
            read_only(&locked, false);
            return;
        }
        file_row(&db, lp, item, "Film (2020)/film.mkv").await;
        file_row(&db, lp, item, "Film (2020)/Locked/film-b.mkv").await;
        let admin = app.session("admin", Role::Admin).await;

        let (status, body, _) = app
            .call(
                "DELETE",
                &format!("/api/v1/library/items/{item}?delete_files=true"),
                None,
                &admin,
            )
            .await;
        read_only(&locked, false);
        assert_eq!(status, StatusCode::OK, "{backend:?}: {body}");
        assert_eq!(body["files_deleted"], json!(1), "{backend:?}");
        assert_eq!(body["files_failed"], json!(1), "{backend:?}");
        assert_eq!(body["folders_removed"], json!([]), "{backend:?}");
        assert_eq!(
            body["folders_kept"],
            json!([{"path": folder.display().to_string(), "reason": "blocked"}]),
            "{backend:?}"
        );
        assert!(!folder.join("film.mkv").exists());
        assert!(folder.join("Other Movie.mkv").exists());
    }
}

#[tokio::test]
async fn delete_item_route_without_files_has_an_empty_outcome() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        let item = movie(&db, "Kept", None).await;
        let admin = app.session("admin", Role::Admin).await;
        let (status, body, _) = app
            .call(
                "DELETE",
                &format!("/api/v1/library/items/{item}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?}: {body}");
        assert_eq!(
            body,
            json!({"files_deleted": 0, "files_failed": 0, "folders_removed": [], "folders_kept": []}),
            "{backend:?}"
        );
    }
}

// Locks a directory with Unix mode bits, which Windows does not have.
#[cfg(unix)]
#[tokio::test]
async fn delete_file_route_reports_a_file_that_stayed_on_disk() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().display().to_string();
        let (item, lp) = movie_in_library(&db, &root_path).await;
        let folder = root.path().join("Film (2020)");
        let locked = folder.join("Locked");
        std::fs::create_dir_all(&locked).unwrap();
        for name in ["a.mkv", "b.mkv", "c.mkv", "Locked/d.mkv"] {
            std::fs::write(folder.join(name), b"video").unwrap();
        }
        let admin = app.session("admin", Role::Admin).await;
        let delete = async |id: Uuid, mode: &str| {
            app.call(
                "DELETE",
                &format!("/api/v1/library/files/{id}?mode={mode}"),
                None,
                &admin,
            )
            .await
        };

        // Permanent: the row and the file go.
        let a = file_row(&db, lp, item, "Film (2020)/a.mkv").await;
        let (status, body, _) = delete(a, "permanent").await;
        assert_eq!(status, StatusCode::OK, "{backend:?}: {body}");
        assert_eq!(body, json!({"file_delete_failed": false}), "{backend:?}");
        assert!(!folder.join("a.mkv").exists());

        // Library only: the row goes, the file stays, and that is not a failure.
        let b = file_row(&db, lp, item, "Film (2020)/b.mkv").await;
        let (status, body, _) = delete(b, "library_only").await;
        assert_eq!(status, StatusCode::OK, "{backend:?}: {body}");
        assert_eq!(body, json!({"file_delete_failed": false}), "{backend:?}");
        assert!(folder.join("b.mkv").exists());

        // Trash (the default mode): moved, not failed.
        let c = file_row(&db, lp, item, "Film (2020)/c.mkv").await;
        let (status, body, _) = delete(c, "trash").await;
        assert_eq!(status, StatusCode::OK, "{backend:?}: {body}");
        assert_eq!(body, json!({"file_delete_failed": false}), "{backend:?}");

        // Permanent with a file that cannot be removed: the row went anyway.
        read_only(&locked, true);
        if permissions_are_ignored(&locked) {
            read_only(&locked, false);
            continue;
        }
        let d = file_row(&db, lp, item, "Film (2020)/Locked/d.mkv").await;
        let (status, body, _) = delete(d, "permanent").await;
        read_only(&locked, false);
        assert_eq!(status, StatusCode::OK, "{backend:?}: {body}");
        assert_eq!(body, json!({"file_delete_failed": true}), "{backend:?}");
        assert!(locked.join("d.mkv").exists());
    }
}

#[tokio::test]
async fn an_uploaded_poster_is_hosted_until_it_is_reset() {
    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let item = movie(&app.state.db, "Film", None).await;
        let admin = app.session("admin", Role::Admin).await;
        let guest = app.session("guest", Role::Guest).await;
        let upload = async |bytes: &'static [u8], cookie: &str| {
            let request = Request::put(format!("/api/v1/library/items/{item}/poster/upload"))
                .header("x-mydia-csrf", "1")
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(bytes))
                .unwrap();
            app.router.clone().oneshot(request).await.unwrap().status()
        };
        assert_eq!(upload(PNG, &guest).await, StatusCode::FORBIDDEN);
        assert_eq!(
            upload(b"not an image", &admin).await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(upload(PNG, &admin).await, StatusCode::NO_CONTENT);

        let path = format!("/api/v1/library/items/{item}");
        let (_, body, _) = app.call("GET", &path, None, &admin).await;
        assert_eq!(body["poster_override"], true, "{backend:?}: {body}");
        let poster = body["poster_path"].as_str().unwrap().to_owned();
        assert!(poster.starts_with("/generated/posters/"), "{poster}");
        let get = async |path: &str| {
            let request = Request::get(path).body(Body::empty()).unwrap();
            app.router.clone().oneshot(request).await.unwrap()
        };
        let image = get(&poster).await;
        assert_eq!(image.status(), StatusCode::OK, "{backend:?}");
        assert_eq!(image.headers()[header::CONTENT_TYPE], "image/png");

        let (status, _, _) = app
            .call("DELETE", &format!("{path}/poster"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, body, _) = app.call("GET", &path, None, &admin).await;
        assert_eq!(body["poster_override"], false, "{backend:?}: {body}");
        assert_eq!(get(&poster).await.status(), StatusCode::NOT_FOUND);
    }
}
