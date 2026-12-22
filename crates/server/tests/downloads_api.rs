//! The downloads slice through the full app on every backend: legacy client
//! routes, queue lifecycle, path mappings, release blacklist and role gating.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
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
use mydia_db::types::UtcSeconds;
use mydia_downloads::Downloads;
use mydia_downloads::history::NewDownload;
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use sea_orm::Set;
use serde_json::{Value, json};
use tower::ServiceExt as _;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
}

struct Reply {
    status: StatusCode,
    body: Value,
    cookie: Option<String>,
}

impl App {
    async fn new(backend: mydia_db::Backend) -> App {
        let test_db = TestDb::migrated(backend).await;
        let env = HashMap::from([
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
            ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
            ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
        ]);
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
            events: EventBus::new(64),
            clock: clock.clone(),
            config,
        };
        let mut services = ServicesBuilder::default();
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
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>, cookie: &str) -> Reply {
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
        Reply {
            status,
            body,
            cookie,
        }
    }

    async fn session(&self, username: &str, role: Role) -> String {
        Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        )
        .create_user(NewUser {
            username: username.to_owned(),
            email: format!("{username}@example.com"),
            display_name: None,
            role,
            password: Some("password1".to_owned()),
        })
        .await
        .unwrap();
        let reply = self
            .call(
                "POST",
                "/api/v1/accounts/session",
                Some(json!({"username": username, "password": "password1"})),
                "",
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        reply.cookie.unwrap()
    }

    fn downloads(&self) -> Downloads {
        Downloads::from_state(&self.state)
    }
}

#[tokio::test]
async fn client_routes_legacy_shape_and_gating() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("bob", Role::User).await;

        let watch = tempfile::tempdir().unwrap();
        let completed = tempfile::tempdir().unwrap();
        let reply = app
            .call(
                "POST",
                "/api/v1/downloads/clients",
                Some(json!({
                    "name": "blackhole-main",
                    "type": "blackhole",
                    "priority": 1,
                    "connection_settings": {
                        "watch_folder": watch.path().to_string_lossy(),
                        "completed_folder": completed.path().to_string_lossy()
                    }
                })),
                &admin,
            )
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
        let id = reply.body["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(reply.body["data"]["type"], "blackhole");
        assert_eq!(reply.body["data"]["enabled"], true);
        assert!(reply.body["data"]["web_ui_url"].is_null());
        assert_eq!(reply.body["data"]["has_api_key"], false);

        // Legacy endpoints are available to any signed-in user.
        let anonymous = app.call("GET", "/api/v1/downloads/clients", None, "").await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
        let list = app
            .call("GET", "/api/v1/downloads/clients", None, &user)
            .await;
        assert_eq!(list.status, StatusCode::OK, "{}", list.body);
        assert_eq!(list.body["data"][0]["id"], json!(id));
        assert_eq!(list.body["data"][0]["health"]["status"], "healthy");

        let show = app
            .call(
                "GET",
                &format!("/api/v1/downloads/clients/{id}"),
                None,
                &user,
            )
            .await;
        assert_eq!(show.status, StatusCode::OK, "{}", show.body);
        assert_eq!(show.body["data"]["name"], "blackhole-main");
        assert_eq!(show.body["data"]["health"]["details"]["version"], "1.0.0");
        assert_eq!(show.body["data"]["connection_settings"], json!({}));
        let show = app
            .call(
                "GET",
                &format!("/api/v1/downloads/clients/{id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(
            show.body["data"]["connection_settings"]["watch_folder"],
            json!(watch.path().to_string_lossy())
        );

        let test = app
            .call(
                "POST",
                &format!("/api/v1/downloads/clients/{id}/test"),
                None,
                &user,
            )
            .await;
        assert_eq!(test.status, StatusCode::OK, "{}", test.body);
        assert_eq!(test.body["data"]["status"], "healthy");

        let refresh = app
            .call("POST", "/api/v1/downloads/clients/refresh", None, &user)
            .await;
        assert_eq!(refresh.status, StatusCode::ACCEPTED);
        assert_eq!(refresh.body["message"], "Health check refresh initiated");

        let unknown = uuid::Uuid::new_v4();
        let missing = app
            .call(
                "GET",
                &format!("/api/v1/downloads/clients/{unknown}"),
                None,
                &user,
            )
            .await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
        assert_eq!(missing.body, json!({"error": "Download client not found"}));
        let missing_test = app
            .call(
                "POST",
                &format!("/api/v1/downloads/clients/{unknown}/test"),
                None,
                &user,
            )
            .await;
        assert_eq!(missing_test.status, StatusCode::NOT_FOUND);
        assert_eq!(missing_test.body, missing.body);

        // Mutations are admin-only.
        for (method, path, body) in [
            (
                "POST",
                "/api/v1/downloads/clients".to_owned(),
                Some(json!({"name": "x", "type": "blackhole"})),
            ),
            (
                "PATCH",
                format!("/api/v1/downloads/clients/{id}"),
                Some(json!({"enabled": false})),
            ),
            ("DELETE", format!("/api/v1/downloads/clients/{id}"), None),
        ] {
            let reply = app.call(method, &path, body, &user).await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{method} {path}");
        }

        let updated = app
            .call(
                "PATCH",
                &format!("/api/v1/downloads/clients/{id}"),
                Some(json!({"enabled": false, "priority": 5})),
                &admin,
            )
            .await;
        assert_eq!(updated.status, StatusCode::OK, "{}", updated.body);
        assert_eq!(updated.body["data"]["enabled"], false);
        assert_eq!(updated.body["data"]["priority"], 5);

        let deleted = app
            .call(
                "DELETE",
                &format!("/api/v1/downloads/clients/{id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(deleted.status, StatusCode::NO_CONTENT);
        let gone = app
            .call(
                "GET",
                &format!("/api/v1/downloads/clients/{id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(gone.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn download_queue_routes_lifecycle() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.session("bob", Role::User).await;
        let service = app.downloads();

        let row = service
            .create_download(NewDownload {
                title: "Queue Movie".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = UtcSeconds::new(app.state.clock.now());
        service
            .update_download(row.clone(), |active| {
                active.import_failed_at = Set(Some(now));
                active.import_last_error = Set(Some("boom".to_owned()));
            })
            .await
            .unwrap();

        let list = app.call("GET", "/api/v1/downloads", None, &user).await;
        assert_eq!(list.status, StatusCode::OK, "{}", list.body);
        // The generated SPA client asks for the trailing slash.
        let slashed = app.call("GET", "/api/v1/downloads/", None, &user).await;
        assert_eq!(slashed.status, StatusCode::OK, "{}", slashed.body);
        assert_eq!(slashed.body, list.body);
        let anonymous = app.call("GET", "/api/v1/downloads/", None, "").await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
        assert_eq!(list.body["data"][0]["id"], json!(row.id.0));
        assert_eq!(list.body["data"][0]["title"], "Queue Movie");
        let history = app
            .call("GET", "/api/v1/downloads/history", None, &user)
            .await;
        assert_eq!(history.status, StatusCode::OK);
        assert_eq!(history.body["data"].as_array().unwrap().len(), 1);
        let show = app
            .call(
                "GET",
                &format!("/api/v1/downloads/{}", row.id.0),
                None,
                &user,
            )
            .await;
        assert_eq!(show.status, StatusCode::OK, "{}", show.body);
        assert_eq!(show.body["data"]["import_last_error"], "boom");

        let invalid = app
            .call("GET", "/api/v1/downloads?filter=bogus", None, &user)
            .await;
        assert_eq!(invalid.status, StatusCode::UNPROCESSABLE_ENTITY);

        let retried = app
            .call(
                "POST",
                &format!("/api/v1/downloads/{}/retry", row.id.0),
                Some(json!({"kind": "import"})),
                &user,
            )
            .await;
        assert_eq!(retried.status, StatusCode::OK, "{}", retried.body);
        assert!(retried.body["data"]["import_failed_at"].is_null());

        let queued = app
            .call(
                "POST",
                &format!("/api/v1/downloads/{}/remove", row.id.0),
                Some(json!({"kind": "clear", "delete_files": true})),
                &user,
            )
            .await;
        assert_eq!(queued.status, StatusCode::ACCEPTED, "{}", queued.body);
        assert_eq!(queued.body["data"]["removal_kind"], "clear");
        assert_eq!(queued.body["data"]["removal_delete_files"], true);
        assert!(!queued.body["data"]["removal_requested_at"].is_null());

        let retry_removal = app
            .call(
                "POST",
                &format!("/api/v1/downloads/{}/retry-removal", row.id.0),
                None,
                &user,
            )
            .await;
        assert_eq!(retry_removal.status, StatusCode::ACCEPTED);

        let dismissed = app
            .call(
                "DELETE",
                &format!("/api/v1/downloads/{}", row.id.0),
                None,
                &user,
            )
            .await;
        assert_eq!(dismissed.status, StatusCode::NO_CONTENT);
        assert!(service.get_download(row.id.0).await.unwrap().is_none());
        let missing = app
            .call(
                "GET",
                &format!("/api/v1/downloads/{}", row.id.0),
                None,
                &user,
            )
            .await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);

        // Clear completed works with an empty or absent body.
        let imported = service
            .create_download(NewDownload {
                title: "Imported".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        service
            .update_download(imported.clone(), |active| {
                active.imported_at = Set(Some(now));
            })
            .await
            .unwrap();
        let cleared = app
            .call("POST", "/api/v1/downloads/clear-completed", None, &user)
            .await;
        assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);
        assert_eq!(cleared.body["cleared"], 1);
    }
}

#[tokio::test]
async fn path_mapping_and_blacklist_routes() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("bob", Role::User).await;
        let service = app.downloads();

        assert_eq!(
            app.call("GET", "/api/v1/downloads/path-mappings", None, &user)
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        let created = app
            .call(
                "POST",
                "/api/v1/downloads/path-mappings",
                Some(json!({
                    "remote_prefix": "/downloads/complete/",
                    "local_prefix": "/data/torrents/"
                })),
                &admin,
            )
            .await;
        assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
        let id = created.body["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(created.body["data"]["remote_prefix"], "/downloads/complete");

        let list = app
            .call("GET", "/api/v1/downloads/path-mappings", None, &admin)
            .await;
        assert_eq!(list.status, StatusCode::OK);
        assert_eq!(list.body["data"].as_array().unwrap().len(), 1);
        let show = app
            .call(
                "GET",
                &format!("/api/v1/downloads/path-mappings/{id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(show.status, StatusCode::OK);
        let updated = app
            .call(
                "PATCH",
                &format!("/api/v1/downloads/path-mappings/{id}"),
                Some(json!({"local_prefix": "/mnt/torrents"})),
                &admin,
            )
            .await;
        assert_eq!(updated.status, StatusCode::OK);
        assert_eq!(updated.body["data"]["local_prefix"], "/mnt/torrents");
        assert_eq!(
            app.call(
                "POST",
                "/api/v1/downloads/path-mappings",
                Some(json!({"remote_prefix": "/a/b", "local_prefix": "/c"})),
                &user
            )
            .await
            .status,
            StatusCode::FORBIDDEN
        );
        // Suggestions come from failed mismatch downloads.
        let failed = service
            .create_download(NewDownload {
                title: "Mismatch".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = UtcSeconds::new(app.state.clock.now());
        service
            .update_download(failed, |active| {
                active.import_failure_reason = Set(Some("path_mapping_mismatch".to_owned()));
                active.import_failed_at = Set(Some(now));
                active.import_reported_path = Set(Some(
                    "/remote/downloads/complete/Release/file.mkv".to_owned(),
                ));
            })
            .await
            .unwrap();
        let suggestions = app
            .call(
                "GET",
                "/api/v1/downloads/path-mappings/suggestions",
                None,
                &admin,
            )
            .await;
        assert_eq!(suggestions.status, StatusCode::OK, "{}", suggestions.body);
        assert_eq!(
            suggestions.body["data"][0],
            "/remote/downloads/complete/Release/file.mkv"
        );
        assert_eq!(
            app.call(
                "DELETE",
                &format!("/api/v1/downloads/path-mappings/{id}"),
                None,
                &admin
            )
            .await
            .status,
            StatusCode::NO_CONTENT
        );

        // Release blacklist.
        assert_eq!(
            app.call("GET", "/api/v1/downloads/release-blacklist", None, &user)
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        let empty = app
            .call("GET", "/api/v1/downloads/release-blacklist", None, &admin)
            .await;
        assert_eq!(empty.status, StatusCode::OK);
        assert_eq!(empty.body["total"], 0);
        assert_eq!(empty.body["failure_reasons"], json!([]));

        let added = app
            .call(
                "POST",
                "/api/v1/downloads/release-blacklist",
                Some(json!({
                    "indexer": "Prowlarr",
                    "guid": "guid-1",
                    "title": "Bad Release",
                    "failure_reason": "no_peers"
                })),
                &admin,
            )
            .await;
        assert_eq!(added.status, StatusCode::CREATED, "{}", added.body);
        let row_id = added.body["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(added.body["data"]["indexer"], "prowlarr");
        assert!(added.body["data"]["expires_at"].is_string());

        let filtered = app
            .call(
                "GET",
                "/api/v1/downloads/release-blacklist?failure_reason=no_peers&limit=10&offset=0",
                None,
                &admin,
            )
            .await;
        assert_eq!(filtered.status, StatusCode::OK);
        assert_eq!(filtered.body["total"], 1);
        assert_eq!(filtered.body["data"][0]["guid"], "guid-1");
        assert_eq!(filtered.body["data"][0]["redacted_guid"], "guid-1");
        assert_eq!(filtered.body["failure_reasons"], json!(["no_peers"]));

        let forever = app
            .call(
                "POST",
                &format!("/api/v1/downloads/release-blacklist/{row_id}/block-forever"),
                None,
                &admin,
            )
            .await;
        assert_eq!(forever.status, StatusCode::OK);
        assert!(forever.body["data"]["expires_at"].is_null());

        let cleanup = app
            .call(
                "POST",
                "/api/v1/downloads/release-blacklist/cleanup",
                None,
                &admin,
            )
            .await;
        assert_eq!(cleanup.status, StatusCode::OK);
        assert_eq!(cleanup.body["deleted"], 0);

        assert_eq!(
            app.call(
                "DELETE",
                &format!("/api/v1/downloads/release-blacklist/{row_id}"),
                None,
                &admin
            )
            .await
            .status,
            StatusCode::NO_CONTENT
        );
        let after = app
            .call("GET", "/api/v1/downloads/release-blacklist", None, &admin)
            .await;
        assert_eq!(after.body["total"], 0);
    }
}

const TS: &str = "2026-12-16T10:00:00Z";

/// The Issues tab's support routes: library titles on the rows, the orphan
/// clear, the built-in panel and the client summary's new fields.
#[tokio::test]
async fn queue_issue_support_routes() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("bob", Role::User).await;
        let service = app.downloads();
        let db = app.state.db.clone();

        // A movie and an episode of a show: the rows carry the library title and a link target.
        let movie = uuid::Uuid::new_v4();
        let show = uuid::Uuid::new_v4();
        let episode = uuid::Uuid::new_v4();
        execute_all(
            &db,
            &[
                &format!(
                    "INSERT INTO media_items (id, type, title, monitored, category, inserted_at, updated_at) \
                     VALUES ('{movie}', 'movie', 'Dune', TRUE, 'movie', '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO media_items (id, type, title, monitored, category, inserted_at, updated_at) \
                     VALUES ('{show}', 'tv_show', 'Severance', TRUE, 'tv_show', '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, monitored, inserted_at, updated_at) \
                     VALUES ('{episode}', '{show}', 2, 1, 'Hello, Ms. Cobel', TRUE, '{TS}', '{TS}')"
                ),
            ],
        )
        .await;
        let movie_row = service
            .create_download(NewDownload {
                title: "Dune.2024.1080p".to_owned(),
                media_item_id: Some(movie),
                ..Default::default()
            })
            .await
            .unwrap();
        let episode_row = service
            .create_download(NewDownload {
                title: "Severance.S02E01.1080p".to_owned(),
                episode_id: Some(episode),
                ..Default::default()
            })
            .await
            .unwrap();
        let loose = service
            .create_download(NewDownload {
                title: "Unmatched.Release".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();

        let list = app.call("GET", "/api/v1/downloads/", None, &user).await;
        assert_eq!(list.status, StatusCode::OK, "{}", list.body);
        let rows = list.body["data"].as_array().unwrap();
        let find = |id: uuid::Uuid| {
            rows.iter()
                .find(|row| row["id"] == json!(id))
                .unwrap_or_else(|| panic!("row {id} missing from {rows:?}"))
        };
        let dune = find(movie_row.id.0);
        assert_eq!(dune["media_title"], "Dune");
        assert_eq!(dune["media_type"], "movie");
        assert_eq!(dune["library_item_id"], json!(movie));
        let severance = find(episode_row.id.0);
        assert_eq!(severance["media_title"], "Severance");
        assert_eq!(severance["media_type"], "tv_show");
        assert_eq!(severance["library_item_id"], json!(show));
        assert_eq!(severance["episode_season"], 2);
        assert_eq!(severance["episode_number"], 1);
        assert_eq!(severance["episode_title"], "Hello, Ms. Cobel");
        let unmatched = find(loose.id.0);
        assert!(unmatched["media_title"].is_null());
        assert!(unmatched["library_item_id"].is_null());

        // Orphans of a client Mydia no longer tracks are cleared per client, and only those.
        let orphan = |client: &str, reason: Option<&str>| {
            let service = service.clone();
            let client = client.to_owned();
            let reason = reason.map(str::to_owned);
            async move {
                let row = service
                    .create_download(NewDownload {
                        title: format!("Orphan of {client}"),
                        download_client: Some(client),
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                service
                    .update_download(row.clone(), |active| {
                        active.import_failure_reason = Set(reason);
                    })
                    .await
                    .unwrap();
                row.id.0
            }
        };
        let gone = orphan("old-client", Some("no_client")).await;
        let other_orphan = orphan("other-client", Some("no_client")).await;
        let live = orphan("old-client", None).await;

        let anonymous = app
            .call(
                "POST",
                "/api/v1/downloads/removed-clients/clear",
                Some(json!({"client": "old-client"})),
                "",
            )
            .await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
        let cleared = app
            .call(
                "POST",
                "/api/v1/downloads/removed-clients/clear",
                Some(json!({"client": "old-client"})),
                &user,
            )
            .await;
        assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);
        assert_eq!(cleared.body["cleared"], 1);
        assert!(service.get_download(gone).await.unwrap().is_none());
        assert!(service.get_download(other_orphan).await.unwrap().is_some());
        assert!(service.get_download(live).await.unwrap().is_some());

        // The built-in panel is admin-only and reports the engine as not running.
        assert_eq!(
            app.call("GET", "/api/v1/downloads/built-in", None, &user)
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        let panel = app
            .call("GET", "/api/v1/downloads/built-in", None, &admin)
            .await;
        assert_eq!(panel.status, StatusCode::OK, "{}", panel.body);
        assert_eq!(panel.body["data"]["running"], false);
        assert!(panel.body["data"]["off_reason"].is_string());
    }
}

/// The built-in torrent client's routes. No feature is started here, so the
/// client never runs.
#[tokio::test]
async fn built_in_torrent_client_routes() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("bob", Role::User).await;
        let path = "/api/v1/downloads/built-in";
        let save = |values: Value| json!({ "values": values });

        // Every signed-in user sees the low-disk banner; the rest is admin-only.
        let disk = app.call("GET", &format!("{path}/disk"), None, &user).await;
        assert_eq!(disk.status, StatusCode::OK, "{}", disk.body);
        assert_eq!(disk.body["data"]["low_disk"], Value::Null);
        for (method, path, body) in [
            ("PUT", path.to_owned(), Some(save(json!({})))),
            ("POST", format!("{path}/restart"), None),
        ] {
            assert_eq!(
                app.call(method, &path, body, &user).await.status,
                StatusCode::FORBIDDEN
            );
        }

        // One wrong field keeps the whole form from being written.
        let refused = app
            .call(
                "PUT",
                path,
                Some(save(json!({ "priority": "3", "listen_port": "70000" }))),
                &admin,
            )
            .await;
        assert_eq!(refused.status, StatusCode::OK, "{}", refused.body);
        assert_eq!(refused.body["saved"], false);
        assert!(refused.body["errors"]["listen_port"].is_string());
        let field = |panel: &Value, name: &str| {
            panel["data"]["fields"]
                .as_array()
                .unwrap()
                .iter()
                .find(|field| field["name"] == name)
                .unwrap()
                .clone()
        };
        let panel = app.call("GET", path, None, &admin).await.body;
        assert_eq!(field(&panel, "priority")["source"], "default");

        let saved = app
            .call(
                "PUT",
                path,
                Some(save(json!({ "priority": "3", "seed_ratio": "1.5" }))),
                &admin,
            )
            .await;
        assert_eq!(saved.body["saved"], true, "{}", saved.body);
        let panel = app.call("GET", path, None, &admin).await.body;
        assert_eq!(field(&panel, "priority")["source"], "database");
        assert_eq!(field(&panel, "priority")["value"], "3");
        assert_eq!(field(&panel, "seed_ratio")["value"], "1.5");

        // Nothing to restart, and no built-in torrent whose files to choose.
        let restart = app
            .call("POST", &format!("{path}/restart"), None, &admin)
            .await;
        assert_eq!(restart.status, StatusCode::CONFLICT);
        let row = app
            .downloads()
            .create_download(NewDownload {
                title: "Dune.2024.1080p".to_owned(),
                download_client: Some("qbit".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let files = app
            .call(
                "GET",
                &format!("/api/v1/downloads/{}/files", row.id.0),
                None,
                &user,
            )
            .await;
        assert_eq!(files.status, StatusCode::CONFLICT, "{}", files.body);
    }
}

/// The client list reports what the Clients page shows without a second request per client.
/// The client form tests the values it holds, saved or not; for a stored
/// client it only sends what it shows, and the rest comes from the row.
#[tokio::test]
async fn client_form_values_can_be_tested_before_saving() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("bob", Role::User).await;
        let watch = tempfile::tempdir().unwrap();
        let completed = tempfile::tempdir().unwrap();
        let folders = json!({
            "watch_folder": watch.path().to_string_lossy(),
            "completed_folder": completed.path().to_string_lossy()
        });
        let test = async |body: Value, cookie: &str| {
            app.call("POST", "/api/v1/downloads/clients/test", Some(body), cookie)
                .await
        };

        let unsaved = json!({"config": {"type": "blackhole", "connection_settings": folders}});
        let ok = test(unsaved.clone(), &admin).await;
        assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
        assert_eq!(ok.body["data"]["status"], "healthy");
        assert_eq!(test(unsaved, &user).await.status, StatusCode::FORBIDDEN);
        let list = app
            .call("GET", "/api/v1/downloads/clients", None, &admin)
            .await;
        assert_eq!(list.body["data"], json!([]), "a test stores nothing");

        let broken = json!({"config": {
            "type": "blackhole",
            "connection_settings": {"watch_folder": "/nonexistent/a", "completed_folder": "/nonexistent/b"}
        }});
        let bad = test(broken, &admin).await;
        assert_eq!(bad.status, StatusCode::OK, "{}", bad.body);
        assert_eq!(bad.body["data"]["status"], "unhealthy");

        let created = app
            .call(
                "POST",
                "/api/v1/downloads/clients",
                Some(json!({"name": "hole", "type": "blackhole", "connection_settings": folders})),
                &admin,
            )
            .await;
        let id = created.body["data"]["id"].as_str().unwrap();
        let stored = test(json!({"id": id, "config": {}}), &admin).await;
        assert_eq!(stored.body["data"]["status"], "healthy", "{}", stored.body);
        let missing = test(
            json!({"id": uuid::Uuid::new_v4().to_string(), "config": {}}),
            &admin,
        )
        .await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);

        let seedbox = app
            .call(
                "POST",
                "/api/v1/downloads/clients/test-seedbox",
                Some(json!({"remote_fetch": {"auth_method": "password", "username": "me"}})),
                &admin,
            )
            .await;
        assert_eq!(seedbox.status, StatusCode::OK, "{}", seedbox.body);
        assert_eq!(seedbox.body["ok"], false);
        assert!(seedbox.body["error"].as_str().unwrap().contains("host"));
    }
}

#[tokio::test]
async fn client_summary_reports_page_fields() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("admin", Role::Admin).await;
        let watch = tempfile::tempdir().unwrap();
        let completed = tempfile::tempdir().unwrap();
        let created = app
            .call(
                "POST",
                "/api/v1/downloads/clients",
                Some(json!({
                    "name": "qbit",
                    "type": "qbittorrent",
                    "host": "qbit.local",
                    "port": 8080,
                    "category": "movies",
                    "external_torrents": "adopt",
                    "web_ui_url": "https://qbit.example/ui"
                })),
                &admin,
            )
            .await;
        assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
        let hole = app
            .call(
                "POST",
                "/api/v1/downloads/clients",
                Some(json!({
                    "name": "hole",
                    "type": "blackhole",
                    "priority": 2,
                    "connection_settings": {
                        "watch_folder": watch.path().to_string_lossy(),
                        "completed_folder": completed.path().to_string_lossy()
                    }
                })),
                &admin,
            )
            .await;
        assert_eq!(hole.status, StatusCode::CREATED, "{}", hole.body);

        let list = app
            .call("GET", "/api/v1/downloads/clients", None, &admin)
            .await;
        assert_eq!(list.status, StatusCode::OK, "{}", list.body);
        let rows = list.body["data"].as_array().unwrap();
        let qbit = rows.iter().find(|row| row["name"] == "qbit").unwrap();
        assert_eq!(qbit["runtime"], false);
        assert_eq!(qbit["category"], "movies");
        assert_eq!(qbit["external_torrents"], "adopt");
        assert_eq!(qbit["web_ui_url"], "https://qbit.example/ui");
        assert_eq!(qbit["remote_fetch_enabled"], false);
        let hole = rows.iter().find(|row| row["name"] == "hole").unwrap();
        assert_eq!(hole["watch_folder"], json!(watch.path().to_string_lossy()));
        assert!(hole["web_ui_url"].is_null());
    }
}

/// Elixir's `authorize_manage_downloads` (`can_update_media?`) admits only the
/// `user` and `admin` roles: guests and readonly users get 403 on every queue
/// mutation, and the row is untouched.
#[tokio::test]
async fn queue_mutations_refuse_guest_and_readonly() {
    for backend in backends() {
        let app = App::new(backend).await;
        let guest = app.session("gina", Role::Guest).await;
        let readonly = app.session("rita", Role::Readonly).await;
        let service = app.downloads();
        let row = service
            .create_download(NewDownload {
                title: "Guarded".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let id = row.id.0;
        let routes: Vec<(&str, String, Option<Value>)> = vec![
            ("POST", format!("/api/v1/downloads/{id}/pause"), None),
            ("POST", format!("/api/v1/downloads/{id}/resume"), None),
            ("POST", format!("/api/v1/downloads/{id}/cancel"), None),
            ("POST", format!("/api/v1/downloads/{id}/reject"), None),
            (
                "POST",
                format!("/api/v1/downloads/{id}/retry"),
                Some(json!({"kind": "import"})),
            ),
            (
                "POST",
                format!("/api/v1/downloads/{id}/remove"),
                Some(json!({"kind": "clear"})),
            ),
            (
                "POST",
                format!("/api/v1/downloads/{id}/retry-removal"),
                None,
            ),
            ("DELETE", format!("/api/v1/downloads/{id}"), None),
            (
                "POST",
                "/api/v1/downloads/clear-completed".to_owned(),
                Some(json!({})),
            ),
            (
                "POST",
                "/api/v1/downloads/removed-clients/clear".to_owned(),
                Some(json!({"client": "gone"})),
            ),
        ];
        for (name, cookie) in [("guest", &guest), ("readonly", &readonly)] {
            for (method, path, body) in &routes {
                let reply = app.call(method, path, body.clone(), cookie).await;
                assert_eq!(
                    reply.status,
                    StatusCode::FORBIDDEN,
                    "{name} {method} {path}: {}",
                    reply.body
                );
            }
        }
        assert!(
            service.get_download(id).await.unwrap().is_some(),
            "the row survives the refused mutations"
        );
    }
}
