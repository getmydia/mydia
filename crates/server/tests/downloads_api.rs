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
use mydia_db::harness::{TestDb, backends};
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
        assert_eq!(missing.body["error"]["code"], "not_found");
        let missing_test = app
            .call(
                "POST",
                &format!("/api/v1/downloads/clients/{unknown}/test"),
                None,
                &user,
            )
            .await;
        assert_eq!(missing_test.status, StatusCode::NOT_FOUND);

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
