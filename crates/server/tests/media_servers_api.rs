//! `/api/v1/media-servers` through the full app on every backend: auth
//! gating, config/link/mapping/sync routes, runtime read-only entries, error
//! shapes and the health cache. Runs on SQLite and Postgres when configured.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::routing::get;
use chrono::{DateTime, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use mydia_media_servers::MediaServers;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const BASE: &str = "/api/v1/media-servers";

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl App {
    async fn new(backend: mydia_db::Backend, extra_env: &[(&str, &str)]) -> App {
        let test_db = TestDb::migrated(backend).await;
        let mut env = HashMap::from([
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
            Some(body) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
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
        let headers = res.headers().clone();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Reply {
            status,
            headers,
            body,
        }
    }

    async fn session(&self, username: &str, role: Role) -> (Uuid, String) {
        let accounts = Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        );
        let id = accounts
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: None,
                role,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap()
            .id;
        let res = self
            .call(
                "POST",
                "/api/v1/accounts/session",
                Some(json!({"username": username, "password": "password1"})),
                "",
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        let cookie = res
            .headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with("mydia_session="))
            .and_then(|c| c.split(';').next())
            .unwrap()
            .to_owned();
        (id, cookie)
    }

    async fn job_count(&self, worker: &str) -> i64 {
        let conn = self.state.db.conn();
        let row = sea_orm::ConnectionTrait::query_one_raw(
            conn,
            sea_orm::Statement::from_sql_and_values(
                conn.get_database_backend(),
                "SELECT count(*) FROM oban_jobs WHERE worker = $1",
                [worker.into()],
            ),
        )
        .await
        .unwrap()
        .unwrap();
        row.try_get_by_index::<i64>(0).unwrap()
    }
}

async fn fake_jellyfin() -> String {
    let router = Router::new()
        .route(
            "/System/Info",
            get(|| async { Json(json!({"Version": "10.9.0"})) }),
        )
        .route(
            "/Users",
            get(|| async {
                Json(json!([
                    {"Id": "guid-1", "Name": "Viewer"},
                    {"Id": "guid-2", "Name": "Other"}
                ]))
            }),
        )
        .route(
            "/Items",
            get(|| async { Json(json!({"Items": [], "TotalRecordCount": 0})) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://127.0.0.1:{port}")
}

#[tokio::test]
async fn media_servers_api_gates_and_operations() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let admin = app.session("admin", Role::Admin).await;
        let viewer = app.session("viewer", Role::User).await;
        let (admin_id, admin_cookie) = admin;
        let (viewer_id, viewer_cookie) = viewer;
        let _ = admin_id;

        // Anonymous is 401, non-admin 403 (Elixir extractor bodies).
        let res = app.call("GET", &format!("{BASE}/configs"), None, "").await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{backend:?}");
        assert_eq!(res.body["error"], "Unauthorized");
        let res = app
            .call("GET", &format!("{BASE}/configs"), None, &viewer_cookie)
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        assert_eq!(res.body["error"], "Forbidden");
        let res = app
            .call("GET", &format!("{BASE}/configs"), None, &admin_cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        assert_eq!(res.body, json!([]));

        // Validation errors use the kernel 422 shape and Ecto messages.
        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs"),
                Some(json!({"name": "J", "type": "jellyfin"})),
                &admin_cookie,
            )
            .await;
        assert_eq!(
            res.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{:?}",
            res.body
        );
        assert_eq!(res.body["error"]["code"], "invalid");
        assert_eq!(res.body["error"]["message"], "url can't be blank");

        let jellyfin_url = fake_jellyfin().await;
        let create = json!({
            "name": "Jelly",
            "type": "jellyfin",
            "url": jellyfin_url,
            "token": "api-key",
            "connection_settings": {"sync_watched": true}
        });
        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs"),
                Some(create.clone()),
                &viewer_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs"),
                Some(create.clone()),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.body);
        let config_id = res.body["id"].as_str().unwrap().to_owned();
        assert_eq!(res.body["name"], "Jelly");
        assert_eq!(res.body["type"], "jellyfin");
        assert_eq!(res.body["enabled"], true);
        assert_eq!(res.body["read_only"], false);
        assert_eq!(
            res.body["connection_settings"],
            json!({"sync_watched": true})
        );
        assert_eq!(app.job_count("Mydia.Jobs.MediaServerLinkSeed").await, 1);

        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs"),
                Some(create),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(res.body["error"]["message"], "name has already been taken");

        // Get, patch (token cleared), 404 shape.
        let res = app
            .call(
                "GET",
                &format!("{BASE}/configs/{config_id}"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        assert_eq!(res.body["token"], "api-key");
        let res = app
            .call(
                "PATCH",
                &format!("{BASE}/configs/{config_id}"),
                Some(json!({"name": "Jelly 2", "token": null})),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        assert_eq!(res.body["name"], "Jelly 2");
        assert_eq!(res.body["token"], Value::Null);
        let res = app
            .call(
                "GET",
                &format!("{BASE}/configs/{}", Uuid::new_v4()),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.body["error"]["code"], "not_found");

        // Test connection: unsaved, existing and cached health map.
        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs/test"),
                Some(json!({"url": jellyfin_url, "type": "jellyfin", "token": "api-key"})),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        assert_eq!(res.body["status"], "healthy");
        assert!(res.body["checked_at"].is_string());
        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs/test"),
                Some(json!({"url": jellyfin_url, "type": "plex"})),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(res.body["error"]["code"], "invalid");

        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs/{config_id}/test"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        assert_eq!(res.body["status"], "healthy");
        let res = app
            .call("GET", &format!("{BASE}/health"), None, &admin_cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        assert_eq!(res.body[&config_id]["status"], "healthy");

        // Links: create, list, claim conflict, patch, delete.
        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs/{config_id}/links"),
                Some(json!({
                    "user_id": viewer_id,
                    "remote_user_id": "guid-1",
                    "remote_username": "Viewer",
                    "access_token": null
                })),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.body);
        let link_id = res.body["id"].as_str().unwrap().to_owned();
        assert_eq!(res.body["remote_user_id"], "guid-1");
        assert_eq!(res.body["enabled"], true);

        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs/{config_id}/links"),
                Some(json!({
                    "user_id": admin_id,
                    "remote_user_id": "guid-1"
                })),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::CONFLICT, "{:?}", res.body);
        assert_eq!(res.body["error"]["code"], "conflict");

        let res = app
            .call(
                "GET",
                &format!("{BASE}/configs/{config_id}/links"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        assert_eq!(res.body.as_array().unwrap().len(), 1);

        let res = app
            .call(
                "PATCH",
                &format!("{BASE}/configs/{config_id}/links/{link_id}"),
                Some(json!({"remote_username": "Viewer 2", "enabled": false})),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        assert_eq!(res.body["remote_username"], "Viewer 2");
        assert_eq!(res.body["enabled"], false);

        let res = app
            .call(
                "DELETE",
                &format!("{BASE}/configs/{config_id}/links/{link_id}"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
        let res = app
            .call(
                "GET",
                &format!("{BASE}/configs/{config_id}/links"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.body, json!([]));

        // Account mapping uses the server's account list and queues a sync.
        let res = app
            .call(
                "GET",
                &format!("{BASE}/configs/{config_id}/accounts"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        let accounts = res.body.as_array().unwrap();
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0]["id"], "guid-1");
        assert_eq!(accounts[0]["label"], "Viewer");
        assert_eq!(accounts[1]["admin"], false);

        let before_sync_jobs = app.job_count("Mydia.Jobs.MediaServerWatchedSync").await;
        let res = app
            .call(
                "PUT",
                &format!("{BASE}/configs/{config_id}/mapping"),
                Some(json!({"mapping": {"guid-1": viewer_id, "guid-2": null}})),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        let links = res.body.as_array().unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0]["user_id"], viewer_id.to_string());
        assert_eq!(
            app.job_count("Mydia.Jobs.MediaServerWatchedSync").await,
            before_sync_jobs + 1
        );
        let res = app
            .call(
                "PUT",
                &format!("{BASE}/configs/{config_id}/mapping"),
                Some(json!({"mapping": {"guid-1": viewer_id, "guid-2": viewer_id}})),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::CONFLICT, "{:?}", res.body);

        // Sync now / watch-sync trigger and status.
        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs/{config_id}/sync"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::ACCEPTED, "{:?}", res.body);
        assert_eq!(res.body["queued"], true);
        assert!(res.body["job_id"].is_i64());
        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs/{config_id}/watch-sync/trigger"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::ACCEPTED, "{:?}", res.body);

        let res = app
            .call(
                "GET",
                &format!("{BASE}/configs/{config_id}/watch-sync"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        assert_eq!(res.body["config_id"], config_id);
        assert_eq!(res.body["provider"], "jellyfin");
        assert_eq!(res.body["sync_watched"], true);
        assert_eq!(res.body["direction"], "bidirectional");
        assert_eq!(res.body["link_count"], 1);
        assert_eq!(res.body["health"]["status"], "healthy");

        // Sync runs listing (record one skip through the service).
        MediaServers::from_state(&app.state)
            .record_skip("jellyfin", &config_id, Some(viewer_id), "no_token")
            .await
            .unwrap();
        let res = app
            .call(
                "GET",
                &format!("{BASE}/configs/{config_id}/sync-runs"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        let runs = res.body.as_array().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["provider_instance_id"], config_id);
        assert_eq!(runs[0]["status"], "skipped");
        assert_eq!(runs[0]["skip_reason"], "no_token");
        assert_eq!(runs[0]["user_id"], viewer_id.to_string());
        let res = app
            .call(
                "GET",
                &format!("{BASE}/sync-runs?provider=jellyfin&provider_instance_id={config_id}"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        assert_eq!(res.body.as_array().unwrap().len(), 1);

        // Delete config.
        let res = app
            .call(
                "DELETE",
                &format!("{BASE}/configs/{config_id}"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
        let res = app
            .call(
                "GET",
                &format!("{BASE}/configs/{config_id}"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn media_servers_api_env_entries_are_read_only() {
    for backend in backends() {
        let app = App::new(
            backend,
            &[
                ("MEDIA_SERVER_1_NAME", "Env"),
                ("MEDIA_SERVER_1_TYPE", "jellyfin"),
                ("MEDIA_SERVER_1_URL", "http://127.0.0.1:9"),
                ("MEDIA_SERVER_1_TOKEN", "envtok"),
            ],
        )
        .await;
        let (_, admin_cookie) = app.session("admin", Role::Admin).await;
        let res = app
            .call("GET", &format!("{BASE}/configs"), None, &admin_cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{:?}", res.body);
        let configs = res.body.as_array().unwrap();
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0]["id"], "runtime::media_server::Env");
        assert_eq!(configs[0]["read_only"], true);

        let id = "runtime::media_server::Env";
        let res = app
            .call(
                "PATCH",
                &format!("{BASE}/configs/{id}"),
                Some(json!({"name": "x"})),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN, "{:?}", res.body);
        assert_eq!(res.body["error"]["code"], "forbidden");
        assert!(
            res.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Cannot edit runtime-configured")
        );
        let res = app
            .call(
                "DELETE",
                &format!("{BASE}/configs/{id}"),
                None,
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN, "{:?}", res.body);
        let res = app
            .call(
                "POST",
                &format!("{BASE}/configs/{id}/links"),
                Some(json!({"user_id": Uuid::new_v4(), "remote_user_id": "guid-1"})),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN, "{:?}", res.body);
        let res = app
            .call(
                "PUT",
                &format!("{BASE}/configs/{id}/mapping"),
                Some(json!({"mapping": {}})),
                &admin_cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN, "{:?}", res.body);
    }
}
