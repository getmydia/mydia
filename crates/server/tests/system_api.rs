//! The `system` routes through the full app on every backend: the `/admin`
//! redirect and the activity/status REST routes by role, and a library edit
//! reaching the feed through the recorder. Here because signing in belongs
//! to `accounts` and the audit records come from `library`.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const TS: &str = "2026-08-18T21:01:36Z";

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    fn location(&self) -> &str {
        self.headers[header::LOCATION].to_str().unwrap()
    }
}

impl App {
    /// The app as booted, with every feature's `start` run (the recorder).
    async fn new(backend: mydia_db::Backend) -> App {
        App::with_env(backend, &[]).await
    }

    /// [`App::new`] with extra environment variables.
    async fn with_env(backend: mydia_db::Backend, extra: &[(&str, &str)]) -> App {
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
            ("DATABASE_URL".to_owned(), test_db.url().to_owned()),
        ]);
        for (k, v) in extra {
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
        for f in &features {
            f.start(&state);
        }
        let router = mydia_server::app(state.clone(), &features);
        App {
            router,
            state,
            _db: test_db,
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>, cookie: &str) -> Reply {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("x-mydia-csrf", "1")
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        Reply {
            status,
            headers,
            body: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    async fn get(&self, path: &str, cookie: &str) -> Reply {
        self.call("GET", path, None, cookie).await
    }

    /// A signed-in user's session cookie.
    async fn session(&self, username: &str, role: Role) -> String {
        let accounts = Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        );
        accounts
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
        reply
            .headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with("mydia_session="))
            .and_then(|c| c.split(';').next())
            .unwrap()
            .to_owned()
    }
}

#[tokio::test]
async fn admin_redirects_by_role() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("boss", Role::Admin).await;
        let user = app.session("user", Role::User).await;
        let readonly = app.session("reader", Role::Readonly).await;
        let guest = app.session("guest", Role::Guest).await;

        let reply = app.get("/admin", &admin).await;
        assert_eq!(reply.status, StatusCode::MOVED_PERMANENTLY, "{backend:?}");
        assert_eq!(reply.location(), "/admin/status");
        for cookie in [&user, &readonly, &guest] {
            let reply = app.get("/admin", cookie).await;
            assert_eq!(reply.status, StatusCode::FOUND);
            assert_eq!(reply.location(), "/");
        }
        for cookie in ["", "mydia_session=not-a-token"] {
            let reply = app.get("/admin", cookie).await;
            assert_eq!(reply.status, StatusCode::FOUND);
            assert_eq!(reply.location(), "/auth/login");
        }

        // `/health` needs no session.
        let reply = app.get("/health", "").await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json()["service"], "mydia");
        assert_eq!(reply.json()["timestamp"], "2027-01-15T08:00:00Z");
    }
}

#[tokio::test]
async fn activity_and_status_routes_by_role() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("boss", Role::Admin).await;
        let user = app.session("user", Role::User).await;
        let guest = app.session("guest", Role::Guest).await;

        let reply = app.get("/api/v1/system/activity", "").await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{backend:?}");
        assert_eq!(
            reply.json(),
            json!({"error": "Unauthorized", "message": "You must be logged in to access this resource"})
        );
        let reply = app.get("/api/v1/system/activity", &guest).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        assert_eq!(
            reply.json(),
            json!({"items": [], "has_more": false, "categories": ["all", "media", "playback"]})
        );
        // Unknown filter values are the defaults.
        let reply = app
            .get(
                "/api/v1/system/activity?category=nope&date=never&offset=18446744073709551615",
                &user,
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        assert_eq!(reply.json()["categories"].as_array().unwrap().len(), 9);

        let reply = app.get("/api/v1/system/status", &user).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        assert_eq!(
            reply.json(),
            json!({"error": "Forbidden", "message": "You do not have permission to access this resource"})
        );
        let reply = app.get("/api/v1/system/status", &admin).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let status = reply.json();
        let adapter = match backend {
            mydia_db::Backend::Sqlite => "sqlite",
            mydia_db::Backend::Postgres => "postgres",
        };
        assert_eq!(status["database"]["adapter"], adapter);
        assert_eq!(status["database"]["healthy"], true);
        assert!(status["counts"]["download_clients"].is_null());
    }
}

#[tokio::test]
async fn library_edit_is_recorded_in_the_feed() {
    for backend in backends() {
        let app = App::new(backend).await;
        let id = Uuid::new_v4();
        execute_all(
            &app.state.db,
            &[&format!(
                "INSERT INTO media_items (id, type, title, monitored, inserted_at, updated_at) \
                 VALUES ('{id}', 'movie', 'Dune', TRUE, '{TS}', '{TS}')"
            )],
        )
        .await;
        let admin = app.session("boss", Role::Admin).await;
        let guest = app.session("guest", Role::Guest).await;
        let reply = app
            .call(
                "PATCH",
                &format!("/api/v1/library/items/{id}"),
                Some(json!({"monitored": false})),
                &admin,
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);

        let mut items = vec![];
        for _ in 0..50 {
            let reply = app.get("/api/v1/system/activity", &admin).await;
            items = reply.json()["items"].as_array().unwrap().clone();
            if !items.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(items.len(), 1, "{backend:?}");
        let event = &items[0];
        assert_eq!(event["type"], "media_item.updated");
        assert_eq!(event["category"], "media");
        assert_eq!(event["actor_type"], "system");
        assert_eq!(event["actor_label"], "System");
        assert_eq!(event["resource_id"], id.to_string());
        assert_eq!(event["metadata"]["title"], "Dune");
        assert_eq!(event["inserted_at"], "2027-01-15T08:00:00Z");

        let reply = app.get("/api/v1/system/activity", &guest).await;
        assert_eq!(reply.json()["items"], json!([]));
    }
}

/// A user without a `time_zone` preference counts "today" in the instance
/// zone (`TZ`), as Elixir's `TimeDisplay.for_user/2` does.
#[tokio::test]
async fn today_uses_the_instance_zone_without_a_preference() {
    for backend in backends() {
        for (tz, expected) in [(Some("America/New_York"), 1), (None, 2)] {
            let env: Vec<(&str, &str)> = tz.map(|tz| ("TZ", tz)).into_iter().collect();
            let app = App::with_env(backend, &env).await;
            // Now is 2027-01-15T08:00Z, 03:00 in New York (UTC-5): its day
            // began at 05:00Z.
            for at in ["2027-01-15T04:59:00Z", "2027-01-15T05:00:00Z"] {
                execute_all(
                    &app.state.db,
                    &[&format!(
                        "INSERT INTO events (id, category, type, severity, metadata, inserted_at) \
                         VALUES ('{}', 'media', 'media_item.added', 'info', '{{}}', '{at}')",
                        Uuid::new_v4()
                    )],
                )
                .await;
            }
            let user = app.session("user", Role::User).await;
            let reply = app.get("/api/v1/system/activity?date=today", &user).await;
            assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
            let items = reply.json()["items"].as_array().unwrap().clone();
            assert_eq!(items.len(), expected, "{backend:?} {tz:?}");
            assert_eq!(items[0]["inserted_at"], "2027-01-15T05:00:00Z");
        }
    }
}
