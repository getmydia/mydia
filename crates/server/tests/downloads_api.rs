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
use mydia_db::types::{UtcMicros, UtcSeconds};
use mydia_downloads::Downloads;
use mydia_downloads::history::NewDownload;
use mydia_downloads::model::DownloadState;
use mydia_downloads::torrent_matcher::CandidateSuggestion;
use mydia_downloads::unmatched::{UnmatchedScan, UnmatchedTorrent};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use sea_orm::Set;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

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
            (
                "METADATA_RELAY_URL".to_owned(),
                "http://127.0.0.1:9".to_owned(),
            ),
            ("MYDIA_TOOLS_AUTO_PROVISION".to_owned(), "false".to_owned()),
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
            clock,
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
            email: Some(format!("{username}@example.com")),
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

        let unknown = Uuid::new_v4();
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
async fn grab_status_is_read_from_the_row() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.session("bob", Role::User).await;
        let service = app.downloads();
        let row = service
            .create_download(NewDownload {
                title: "Harbor Lights".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let path = format!("/api/v1/downloads/{}/grab", row.id.0);

        let anonymous = app.call("GET", &path, None, "").await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
        let pending = app.call("GET", &path, None, &user).await;
        assert_eq!(pending.body, json!({"status": "pending", "reason": null}));

        let row = service
            .update_download(row, |active| {
                active.error_message = Set(Some("Client is offline".to_owned()));
            })
            .await
            .unwrap();
        let failed = app.call("GET", &path, None, &user).await;
        assert_eq!(
            failed.body,
            json!({"status": "failed", "reason": "Client is offline"})
        );

        // The client need not exist, let alone answer.
        service
            .update_download(row, |active| {
                active.error_message = Set(None);
                active.download_client = Set(Some("Gone".to_owned()));
                active.download_client_id = Set(Some("1".to_owned()));
            })
            .await
            .unwrap();
        let completed = app.call("GET", &path, None, &user).await;
        assert_eq!(
            completed.body,
            json!({"status": "completed", "reason": null})
        );

        let unknown = format!("/api/v1/downloads/{}/grab", Uuid::nil());
        let gone = app.call("GET", &unknown, None, &user).await;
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
        // Not imported, so not in the history.
        let history = app
            .call("GET", "/api/v1/downloads/history", None, &user)
            .await;
        assert_eq!(history.status, StatusCode::OK);
        assert_eq!(
            history.body,
            json!({"data": [], "has_more": false, "clients": []})
        );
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
        // The import is in no client, so there is nothing to clear.
        assert_eq!(cleared.body, json!({"cleared": 0, "failed": 0}));
    }
}

#[tokio::test]
async fn the_history_pages_and_searches_past_imports() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.session("bob", Role::User).await;
        let service = app.downloads();
        let movie = Uuid::new_v4();
        execute_all(
            &app.state.db,
            &[&format!(
                "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Glass Harbor', 2021, true, \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
            )],
        )
        .await;
        let now = app.state.clock.now();
        let mut ids = Vec::new();
        for number in 0..52_i64 {
            let row = service
                .create_download(NewDownload {
                    title: format!("Release.{number:02}"),
                    media_item_id: (number == 3).then_some(movie),
                    download_client: Some(if number == 5 { "sab" } else { "qbit" }.to_owned()),
                    download_client_id: Some(format!("id-{number}")),
                    ..Default::default()
                })
                .await
                .unwrap();
            let imported = UtcSeconds::new(now - chrono::Duration::minutes(number));
            service
                .update_download(row.clone(), |active| {
                    active.imported_at = Set(Some(imported));
                    active.client_removed_at = Set(Some(UtcSeconds::new(now)));
                })
                .await
                .unwrap();
            ids.push(row.id.0);
        }
        let get = async |query: &str| {
            let path = format!("/api/v1/downloads/history{query}");
            let reply = app.call("GET", &path, None, &user).await;
            assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
            reply.body
        };
        let titles = |body: &Value| -> Vec<String> {
            let rows = body["data"].as_array().unwrap();
            rows.iter()
                .map(|row| row["title"].as_str().unwrap().to_owned())
                .collect()
        };

        let first = get("").await;
        assert_eq!(titles(&first).len(), 50, "{backend:?}");
        assert_eq!(titles(&first)[0], "Release.00", "{backend:?}");
        assert_eq!(first["has_more"], true);
        assert_eq!(first["clients"], json!(["qbit", "sab"]));
        assert_eq!(first["data"][0]["in_client"], false);
        assert_eq!(first["data"][3]["media_title"], "Glass Harbor");
        let second = get("?offset=50").await;
        assert_eq!(titles(&second), ["Release.50", "Release.51"]);
        assert_eq!(second["has_more"], false);

        assert_eq!(titles(&get("?search=glass%20harbor").await), ["Release.03"]);
        assert_eq!(titles(&get("?search=release.51").await), ["Release.51"]);
        assert_eq!(titles(&get("?client=sab").await), ["Release.05"]);
        assert_eq!(titles(&get("?client=sab&search=51").await).len(), 0);

        // The Downloads page gets none of them but the one with a problem.
        service
            .update_download(
                service.get_download(ids[7]).await.unwrap().unwrap(),
                |active| active.import_failed_at = Set(Some(UtcSeconds::new(now))),
            )
            .await
            .unwrap();
        let current = app
            .call("GET", "/api/v1/downloads?filter=current", None, &user)
            .await;
        assert_eq!(titles(&current.body), ["Release.07"], "{backend:?}");
    }
}

#[tokio::test]
async fn the_history_shows_what_the_client_last_said() {
    const HASH: &str = "abcdef0123456789abcdef0123456789abcdef01";
    let torrents = json!({"torrents": [{
        "info_hash": HASH,
        "name": "Movie",
        "output_folder": "/dl",
        "files": [{"name": "Movie.mkv", "length": 1000, "included": true}],
        "stats": {
            "state": "live",
            "finished": true,
            "total_bytes": 1000,
            "progress_bytes": 1000,
            "uploaded_bytes": 0,
            "download_speed": {"mbps": 0.0},
            "upload_speed": {"mbps": 0.0},
            "file_progress": [1000],
        }
    }]});
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = Router::new().route(
        "/torrents",
        axum::routing::get(move || std::future::ready(axum::Json(torrents.clone()))),
    );
    tokio::spawn(async move { axum::serve(listener, client).await.unwrap() });
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.session("bob", Role::User).await;
        let service = app.downloads();
        service
            .create_client_config(mydia_downloads::model::ClientConfigInput {
                name: Some("rqbit-main".to_owned()),
                client_type: Some("rqbit".to_owned()),
                host: Some("127.0.0.1".to_owned()),
                port: Some(i32::from(port)),
                ..Default::default()
            })
            .await
            .unwrap();
        let imported = UtcSeconds::new(app.state.clock.now() - chrono::Duration::hours(1));
        for (title, id) in [("There", HASH), ("Gone", "gone")] {
            let row = service
                .create_download(NewDownload {
                    title: title.to_owned(),
                    download_client: Some("rqbit-main".to_owned()),
                    download_client_id: Some(id.to_owned()),
                    ..Default::default()
                })
                .await
                .unwrap();
            service
                .update_download(row, |active| active.imported_at = Set(Some(imported)))
                .await
                .unwrap();
        }
        let in_client = async || {
            let reply = app
                .call("GET", "/api/v1/downloads/history", None, &user)
                .await;
            let rows = reply.body["data"].as_array().unwrap().clone();
            rows.into_iter()
                .map(|row| {
                    let title = row["title"].as_str().unwrap().to_owned();
                    (title, (row["in_client"].clone(), row["status"].clone()))
                })
                .collect::<HashMap<_, _>>()
        };

        // The client has not been asked yet, so nothing is known.
        assert!(in_client().await.values().all(|(known, _)| known.is_null()));
        let listed = app.call("GET", "/api/v1/downloads", None, &user).await;
        assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
        let after = in_client().await;
        assert_eq!(after["There"], (json!(true), json!("seeding")));
        assert_eq!(after["Gone"], (json!(false), json!("imported")));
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
        // The local prefix suggests directories of Mydia's own filesystem.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("torrents")).unwrap();
        let root = mydia_core::paths::to_stored(dir.path());
        let directories = format!("/api/v1/downloads/path-mappings/directories?path={root}/to");
        let found = app.call("GET", &directories, None, &admin).await;
        assert_eq!(found.status, StatusCode::OK);
        assert_eq!(found.body["data"], json!([format!("{root}/torrents")]));
        assert_eq!(
            app.call("GET", &directories, None, &user).await.status,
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
        let movie = Uuid::new_v4();
        let show = Uuid::new_v4();
        let episode = Uuid::new_v4();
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
        let find = |id: Uuid| {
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
            json!({"id": Uuid::new_v4().to_string(), "config": {}}),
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

/// Everyone signed in may list downloads, but not read the indexer's API key
/// or passkey out of their links.
#[tokio::test]
async fn download_links_are_redacted() {
    for backend in backends() {
        let app = App::new(backend).await;
        let guest = app.session("gina", Role::Guest).await;
        let link = "http://prowlarr:9696/1/download?apikey=SECRETKEY&file=Movie";
        let row = app
            .downloads()
            .create_download(NewDownload {
                title: "Movie".to_owned(),
                download_url: Some(link.to_owned()),
                metadata: Some(json!({"guid": link, "size": 5})),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = UtcSeconds::new(app.state.clock.now());
        app.downloads()
            .update_download(row.clone(), |active| active.imported_at = Set(Some(now)))
            .await
            .unwrap();
        app.downloads()
            .create_download(NewDownload {
                title: "Magnet".to_owned(),
                download_url: Some(
                    "magnet:?xt=urn:btih:abc&tr=http%3A%2F%2Ft.test%2FSECRETKEY%2Fannounce"
                        .to_owned(),
                ),
                ..Default::default()
            })
            .await
            .unwrap();
        for path in [
            "/api/v1/downloads".to_owned(),
            "/api/v1/downloads/history".to_owned(),
            format!("/api/v1/downloads/{}", row.id.0),
        ] {
            let reply = app.call("GET", &path, None, &guest).await;
            assert_eq!(reply.status, StatusCode::OK, "{path}: {}", reply.body);
            assert!(
                !reply.body.to_string().contains("SECRETKEY"),
                "{path}: {}",
                reply.body
            );
        }
        // The row keeps the link: a regrab needs it.
        let row = app
            .downloads()
            .get_download(row.id.0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.download_url.as_deref(), Some(link));
        assert!(row.metadata.unwrap().contains(link));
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

fn foreign_torrent(id: &str, title: &str, suggested: Vec<CandidateSuggestion>) -> UnmatchedTorrent {
    UnmatchedTorrent {
        id: id.to_owned(),
        client_name: "removed-client".to_owned(),
        client_id: format!("hash-{id}"),
        title: title.to_owned(),
        status: DownloadState::Seeding,
        progress: 100.0,
        size: 200,
        download_speed: 0,
        eta: None,
        ratio: 0.5,
        save_path: "/downloads/release".to_owned(),
        parsed: None,
        excluded_by_policy: false,
        suggestions: suggested,
    }
}

async fn insert_title(app: &App, id: Uuid, kind: &str, title: &str) {
    execute_all(
        &app.state.db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', 2024, true, '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_episode(app: &App, id: Uuid, show: Uuid, number: i32) {
    execute_all(
        &app.state.db,
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, \
             monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', 1, {number}, 'Part {number}', true, '{TS}', '{TS}')"
        )],
    )
    .await;
}

#[tokio::test]
async fn unmatched_torrents_are_listed_and_matched() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.session("bob", Role::User).await;
        let guest = app.session("guest", Role::Guest).await;
        let show = Uuid::new_v4();
        let other_show = Uuid::new_v4();
        let other_episode = Uuid::new_v4();
        insert_title(&app, show, "tv_show", "Quiet Harbor").await;
        insert_title(&app, other_show, "tv_show", "Lighthouse Road").await;
        insert_episode(&app, other_episode, other_show, 1).await;
        let suggestion = |id: Uuid| CandidateSuggestion {
            media_item_id: id,
            title: "Quiet Harbor".to_owned(),
            confidence: 0.612,
            match_reason: String::new(),
        };
        app.downloads().put_unmatched_scan(UnmatchedScan {
            torrents: vec![
                foreign_torrent(
                    "a1",
                    "Quiet.Harbour.S01.1080p",
                    vec![suggestion(show), suggestion(Uuid::new_v4())],
                ),
                foreign_torrent("b2", "some-image.iso", Vec::new()),
            ],
            scanned_at: Some(app.state.clock.now()),
            failed_clients: vec!["other-client".to_owned()],
        });

        let scan = app
            .call("GET", "/api/v1/downloads/unmatched", None, &guest)
            .await;
        assert_eq!(scan.status, StatusCode::OK, "{}", scan.body);
        let row = &scan.body["torrents"][0];
        assert_eq!(row["client"], "removed-client");
        assert_eq!(row["status"], "seeding");
        // Only titles this user can open are suggested.
        assert_eq!(
            row["suggestions"],
            json!([{"media_item_id": show, "title": "Quiet Harbor", "confidence": 0.612}])
        );
        assert_eq!(scan.body["torrents"][1]["id"], "b2");
        assert_eq!(scan.body["failed_clients"], json!(["other-client"]));

        let adopt = "/api/v1/downloads/unmatched/a1/adopt";
        for (path, body) in [
            (adopt, json!({"media_item_id": show})),
            ("/api/v1/downloads/unmatched/rescan", json!({})),
            ("/api/v1/downloads/unmatched/b2/remove", json!({})),
        ] {
            let refused = app.call("POST", path, Some(body), &guest).await;
            assert_eq!(refused.status, StatusCode::FORBIDDEN, "{path}");
        }
        let mismatch = app
            .call(
                "POST",
                adopt,
                Some(json!({"media_item_id": show, "episode_id": other_episode})),
                &user,
            )
            .await;
        assert_eq!(mismatch.status, StatusCode::UNPROCESSABLE_ENTITY);
        let unknown = app
            .call(
                "POST",
                adopt,
                Some(json!({"media_item_id": Uuid::new_v4()})),
                &user,
            )
            .await;
        assert_eq!(unknown.status, StatusCode::NOT_FOUND);

        let adopted = app
            .call("POST", adopt, Some(json!({"media_item_id": show})), &user)
            .await;
        assert_eq!(adopted.status, StatusCode::CREATED, "{}", adopted.body);
        assert_eq!(adopted.body["data"]["media_item_id"], json!(show));
        let gone = app
            .call("POST", adopt, Some(json!({"media_item_id": show})), &user)
            .await;
        assert_eq!(gone.status, StatusCode::NOT_FOUND, "{}", gone.body);

        // Its client is not configured, so the torrent cannot be removed and
        // stays listed.
        let failed = app
            .call(
                "POST",
                "/api/v1/downloads/unmatched/b2/remove",
                Some(json!({"delete_files": false})),
                &user,
            )
            .await;
        assert_eq!(failed.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(app.downloads().find_unmatched_torrent("b2").is_some());

        // The same torrent, now a tracked download, can still change titles.
        let id = adopted.body["data"]["id"].as_str().unwrap();
        let matched = app
            .call(
                "POST",
                &format!("/api/v1/downloads/{id}/match"),
                Some(json!({"media_item_id": other_show, "episode_id": other_episode})),
                &user,
            )
            .await;
        assert_eq!(matched.status, StatusCode::OK, "{}", matched.body);
        assert_eq!(matched.body["data"]["media_item_id"], json!(other_show));
        assert_eq!(matched.body["data"]["episode_id"], json!(other_episode));
    }
}

#[tokio::test]
async fn files_of_a_failed_import_are_matched_by_hand() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("admin", Role::Admin).await;
        let root = tempfile::tempdir().unwrap();
        let shared = mydia_core::paths::to_stored(root.path());
        let folder = root.path().join("Quiet.Harbor.S01");
        std::fs::create_dir_all(folder.join(".cache")).unwrap();
        std::fs::write(folder.join("Quiet.Harbor.S01E02.mkv"), b"video").unwrap();
        std::fs::write(folder.join("renamed.bin"), b"?").unwrap();
        std::fs::write(folder.join(".cache").join("x.mkv"), b"?").unwrap();
        std::fs::write(root.path().join("unrelated.mkv"), b"?").unwrap();
        let folder = mydia_core::paths::to_stored(&folder);
        let episode_file = format!("{folder}/Quiet.Harbor.S01E02.mkv");
        let renamed = format!("{folder}/renamed.bin");

        let client = app
            .call(
                "POST",
                "/api/v1/downloads/clients",
                Some(json!({
                    "name": "box",
                    "type": "transmission",
                    "host": "127.0.0.1",
                    "port": 9,
                    "download_directory": shared,
                })),
                &admin,
            )
            .await;
        assert_eq!(client.status, StatusCode::CREATED, "{}", client.body);

        let show = Uuid::new_v4();
        let (first, second, foreign) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let other_show = Uuid::new_v4();
        insert_title(&app, show, "tv_show", "Quiet Harbor").await;
        insert_title(&app, other_show, "tv_show", "Lighthouse Road").await;
        insert_episode(&app, first, show, 1).await;
        insert_episode(&app, second, show, 2).await;
        insert_episode(&app, foreign, other_show, 1).await;

        let create = async |id: &str, item: Option<Uuid>, metadata: Value| {
            app.downloads()
                .create_download(NewDownload {
                    title: "Quiet.Harbor.S01.1080p".to_owned(),
                    media_item_id: item,
                    download_client: Some("box".to_owned()),
                    download_client_id: Some(id.to_owned()),
                    metadata: Some(metadata),
                    ..NewDownload::default()
                })
                .await
                .unwrap()
                .id
                .0
        };
        let recorded = json!([{
            "path": renamed,
            "name": "renamed.bin",
            "size": 1,
            "skip_reason": "not_video_extension",
            "probe": {"status": "media", "detail": "matroska, h264"},
            "parsed_season": 1,
            "parsed_episode": 1,
        }]);
        let live = create(
            "live",
            Some(show),
            json!({"save_path": folder, "import_candidates": recorded}),
        )
        .await;
        let path = format!("/api/v1/downloads/{live}/match-files");
        let listing = app.call("GET", &path, None, &admin).await;
        assert_eq!(listing.status, StatusCode::OK, "{}", listing.body);
        assert_eq!(listing.body["source"], "live");
        assert_eq!(listing.body["target"], "tv_show");
        assert_eq!(
            listing.body["files"],
            json!([
                {
                    "path": episode_file,
                    "name": "Quiet.Harbor.S01E02.mkv",
                    "size": 5,
                    "skip_reason": null,
                    "probe": null,
                    "parsed_season": 1,
                    "parsed_episode": 2,
                    "missing": false,
                },
                {
                    "path": renamed,
                    "name": "renamed.bin",
                    "size": 1,
                    "skip_reason": "not_video_extension",
                    "probe": {"status": "media", "detail": "matroska, h264"},
                    "parsed_season": 1,
                    "parsed_episode": 1,
                    "missing": false,
                },
            ])
        );
        assert_eq!(listing.body["episodes"].as_array().unwrap().len(), 2);

        let import = async |files: Value| {
            app.call("POST", &path, Some(json!({"files": files})), &admin)
                .await
        };
        for files in [
            json!([{"path": renamed, "episode_id": foreign}]),
            json!([{"path": renamed}]),
        ] {
            let refused = import(files).await;
            assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(refused.body["error"]["message"], "invalid_target");
        }
        let elsewhere = import(json!([{"path": "/etc/hostname", "episode_id": first}])).await;
        assert_eq!(elsewhere.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(elsewhere.body["error"]["message"], "no_files");
        let queued = import(json!([
            {"path": renamed, "episode_id": first},
            {"path": episode_file, "episode_id": second},
        ]))
        .await;
        assert_eq!(queued.status, StatusCode::ACCEPTED, "{}", queued.body);
        assert_eq!(queued.body["queued"], 2);

        // The client's shared folder holds other downloads, so only what the
        // failed import recorded is shown.
        let in_shared = create(
            "shared",
            None,
            json!({
                "save_path": shared,
                "unresolved_files": [{"path": format!("{shared}/gone.mkv"), "size": 7}],
            }),
        )
        .await;
        let listing = app
            .call(
                "GET",
                &format!("/api/v1/downloads/{in_shared}/match-files"),
                None,
                &admin,
            )
            .await;
        assert_eq!(listing.body["source"], "snapshot", "{}", listing.body);
        assert_eq!(listing.body["target"], "unmatched");
        assert_eq!(listing.body["files"].as_array().unwrap().len(), 1);
        assert_eq!(listing.body["files"][0]["name"], "gone.mkv");
        assert_eq!(listing.body["files"][0]["missing"], true);

        let nothing = create("nothing", Some(show), json!({"save_path": shared})).await;
        let listing = app
            .call(
                "GET",
                &format!("/api/v1/downloads/{nothing}/match-files"),
                None,
                &admin,
            )
            .await;
        assert_eq!(listing.status, StatusCode::CONFLICT, "{}", listing.body);
    }
}

#[tokio::test]
async fn a_stalled_download_says_when_it_is_given_up_and_can_wait_longer() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.session("bob", Role::User).await;
        let now = app.state.clock.now();
        let movie = Uuid::new_v4();
        insert_title(&app, movie, "movie", "Lighthouse Road").await;
        let row = app
            .downloads()
            .create_download(NewDownload {
                title: "Lighthouse.Road.2024.1080p".to_owned(),
                media_item_id: Some(movie),
                download_client: Some("removed-client".to_owned()),
                download_client_id: Some("h".to_owned()),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let id = row.id.0;
        app.downloads()
            .update_download(row, |active| {
                active.stalled_since = Set(Some(UtcMicros::new(now)));
            })
            .await
            .unwrap();
        let path = format!("/api/v1/downloads/{id}");
        let shown = app.call("GET", &path, None, &user).await;
        // The default grace of an hour, times three.
        let deadline = shown.body["data"]["stall_deadline_at"].as_str().unwrap();
        assert_eq!(
            DateTime::parse_from_rfc3339(deadline).unwrap(),
            now + chrono::Duration::hours(3)
        );
        assert_eq!(shown.body["data"]["auto_reject_capped"], false);

        let backoffs = mydia_indexers::backoff::SearchBackoffs::new(app.state.db.clone());
        for _ in 0..3 {
            backoffs
                .record_failure("auto_reject", movie, "stalled", None, now)
                .await
                .unwrap();
        }
        let shown = app.call("GET", &path, None, &user).await;
        assert_eq!(shown.body["data"]["auto_reject_capped"], true);

        let waiting = app
            .call("POST", &format!("{path}/keep-waiting"), None, &user)
            .await;
        assert_eq!(waiting.status, StatusCode::OK, "{}", waiting.body);
        assert!(waiting.body["data"]["stalled_since"].is_null());
        assert!(waiting.body["data"]["last_progress_at"].is_string());
    }
}

#[tokio::test]
async fn an_items_downloads_include_those_of_its_episodes() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.session("bob", Role::User).await;
        let (show, movie) = (Uuid::new_v4(), Uuid::new_v4());
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let ts = "2026-10-01T12:00:00Z";
        let item = |id: Uuid, kind: &str| {
            format!(
                "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
                 VALUES ('{id}', '{kind}', 'Harbor Lights', '{ts}', '{ts}')"
            )
        };
        let episode = |id: Uuid, number: i32| {
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, \
                 inserted_at, updated_at) VALUES ('{id}', '{show}', 2, {number}, '{ts}', '{ts}')"
            )
        };
        let statements = [
            item(show, "tv_show"),
            item(movie, "movie"),
            episode(first, 1),
            episode(second, 2),
        ];
        let statements: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(&app.state.db, &statements).await;

        let downloads = app.downloads();
        for new in [
            NewDownload {
                title: "Harbor.Lights.S02E01".to_owned(),
                episode_id: Some(first),
                ..NewDownload::default()
            },
            NewDownload {
                title: "Harbor.Lights.S02".to_owned(),
                media_item_id: Some(show),
                metadata: Some(json!({
                    "season_pack": true,
                    "season_number": 2,
                    "episode_ids": [second],
                })),
                ..NewDownload::default()
            },
            NewDownload {
                title: "Harbor.Lights.2020".to_owned(),
                media_item_id: Some(movie),
                ..NewDownload::default()
            },
        ] {
            downloads.create_download(new).await.unwrap();
        }

        let list = |id: Uuid| {
            let path = format!("/api/v1/downloads/items/{id}");
            let user = user.clone();
            let app = &app;
            async move { app.call("GET", &path, None, &user).await }
        };
        let reply = list(show).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let mut rows = reply.body["downloads"].as_array().unwrap().clone();
        rows.sort_by_key(|row| row["title"].as_str().unwrap().to_owned());
        let titles: Vec<&Value> = rows.iter().map(|row| &row["title"]).collect();
        assert_eq!(titles, ["Harbor.Lights.S02", "Harbor.Lights.S02E01"]);
        assert_eq!(rows[0]["season_pack"], 2);
        assert_eq!(rows[0]["episode_ids"], json!([second]));
        assert_eq!(rows[1]["season_pack"], Value::Null);
        assert_eq!(rows[1]["episode_id"], json!(first));
        assert_eq!(rows[1]["in_client"], false);

        assert_eq!(list(Uuid::new_v4()).await.status, StatusCode::NOT_FOUND);
    }
}

/// A restricted editor cannot point a download at a title it may not see.
#[tokio::test]
async fn rematch_refuses_a_hidden_title() {
    for backend in backends() {
        let app = App::new(backend).await;
        let kid = app.session("kid", Role::User).await;
        let accounts = Accounts::new(
            app.state.db.clone(),
            app.state.clock.clone(),
            app.state.events.clone(),
        );
        let me = app.call("GET", "/api/v1/accounts/me", None, &kid).await;
        let id = Uuid::parse_str(me.body["id"].as_str().unwrap()).unwrap();
        accounts
            .set_restrictions(id, vec!["tv_show".to_owned()], None)
            .await
            .unwrap();
        let movie = Uuid::new_v4();
        execute_all(
            &app.state.db,
            &[&format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Hidden', 'movie', '{TS}', '{TS}')"
            )],
        )
        .await;
        let path = format!("/api/v1/downloads/{}/rematch", Uuid::new_v4());
        let reply = app
            .call("POST", &path, Some(json!({"media_item_id": movie})), &kid)
            .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.body);
        assert!(
            reply.body.to_string().contains("Library item"),
            "{}",
            reply.body
        );
    }
}
