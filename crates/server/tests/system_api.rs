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
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::IntoResponse as _;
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

/// What the stub relay answers, and the payloads it received.
struct FeedbackRelay {
    url: String,
    hits: Arc<Mutex<Vec<Value>>>,
}

async fn feedback_relay(status: StatusCode, retry_after: Option<&'static str>) -> FeedbackRelay {
    let hits = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&hits);
    let router = Router::new().route(
        "/feedback",
        axum::routing::post(move |axum::Json(payload): axum::Json<Value>| {
            seen.lock().unwrap().push(payload);
            let mut reply = (status, axum::Json(json!({"id": "feedback-1"}))).into_response();
            if let Some(value) = retry_after {
                reply
                    .headers_mut()
                    .insert(header::RETRY_AFTER, value.parse().unwrap());
            }
            std::future::ready(reply)
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    FeedbackRelay { url, hits }
}

const FEEDBACK: &str = "/api/v1/system/feedback";

#[tokio::test]
async fn any_signed_in_user_sends_feedback_to_the_relay() {
    for backend in backends() {
        let relay = feedback_relay(StatusCode::CREATED, None).await;
        let app = App::with_env(backend, &[("METADATA_RELAY_URL", &relay.url)]).await;
        let guest = app.session("guest", Role::Guest).await;
        let body = json!({"type": "idea", "message": "Dark mode", "contact": "me@example.com"});

        let reply = app.call("POST", FEEDBACK, Some(body.clone()), "").await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{backend:?}");
        assert!(relay.hits.lock().unwrap().is_empty());

        let reply = app.call("POST", FEEDBACK, Some(body), &guest).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.body);
        let hits = relay.hits.lock().unwrap().clone();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["type"], "idea");
        assert_eq!(hits[0]["message"], "Dark mode");
        assert_eq!(hits[0]["contact"], "me@example.com");
    }
}

#[tokio::test]
async fn invalid_feedback_never_reaches_the_relay() {
    let relay = feedback_relay(StatusCode::CREATED, None).await;
    let app = App::with_env(
        mydia_db::Backend::Sqlite,
        &[("METADATA_RELAY_URL", &relay.url)],
    )
    .await;
    let user = app.session("user", Role::User).await;
    // The relay counts bytes, so two-byte letters fill the limit twice as fast.
    for body in [
        json!({"type": "praise", "message": "Nice"}),
        json!({"type": "bug", "message": " \n "}),
        json!({"type": "bug", "message": "é".repeat(2049)}),
    ] {
        let reply = app.call("POST", FEEDBACK, Some(body), &user).await;
        assert_eq!(
            reply.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{}",
            reply.body
        );
        assert_eq!(reply.json()["error"]["code"], "invalid", "{}", reply.body);
        assert!(!reply.body.contains("praise"), "{}", reply.body);
    }
    assert!(relay.hits.lock().unwrap().is_empty());

    let body = json!({"type": "bug", "message": "é".repeat(2048)});
    let reply = app.call("POST", FEEDBACK, Some(body), &user).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.body);
}

#[tokio::test]
async fn an_unreadable_feedback_request_gets_the_routes_own_error_body() {
    let relay = feedback_relay(StatusCode::CREATED, None).await;
    let app = App::with_env(
        mydia_db::Backend::Sqlite,
        &[("METADATA_RELAY_URL", &relay.url)],
    )
    .await;
    let user = app.session("user", Role::User).await;
    let valid = r#"{"type": "bug", "message": "Broken"}"#;
    for (content_type, csrf, body, expected, error) in [
        (
            "application/json",
            true,
            "{",
            StatusCode::BAD_REQUEST,
            json!("invalid"),
        ),
        (
            "text/plain",
            true,
            valid,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            json!("invalid"),
        ),
        // The authentication errors' body, which has no code.
        (
            "application/json",
            false,
            valid,
            StatusCode::FORBIDDEN,
            Value::Null,
        ),
    ] {
        let mut req = Request::post(FEEDBACK)
            .header(header::COOKIE, &user)
            .header(header::CONTENT_TYPE, content_type);
        if csrf {
            req = req.header("x-mydia-csrf", "1");
        }
        let res = app
            .router
            .clone()
            .oneshot(req.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), expected);
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["error"]["code"], error, "{reply}");
    }
    assert!(relay.hits.lock().unwrap().is_empty());
}

#[tokio::test]
async fn feedback_reports_why_the_relay_refused() {
    for (status, retry_after, expected, code) in [
        (
            StatusCode::TOO_MANY_REQUESTS,
            Some("90"),
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            None,
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
        ),
        // Not a 500: a relay fault is no crash of this server.
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            None,
            StatusCode::BAD_GATEWAY,
            "failed",
        ),
    ] {
        let relay = feedback_relay(status, retry_after).await;
        let app = App::with_env(
            mydia_db::Backend::Sqlite,
            &[("METADATA_RELAY_URL", &relay.url)],
        )
        .await;
        let user = app.session("user", Role::User).await;
        let body = json!({"type": "bug", "message": "Broken"});
        let reply = app.call("POST", FEEDBACK, Some(body), &user).await;
        assert_eq!(reply.status, expected, "{}", reply.body);
        assert_eq!(reply.json()["error"]["code"], code);
        assert_eq!(
            reply.json()["error"]["retry_after"],
            retry_after.map_or(Value::Null, |_| json!(90))
        );
    }
}

#[tokio::test]
async fn everyone_hears_that_a_shell_switch_changed_but_not_which_setting() {
    let app = App::new(mydia_db::Backend::Sqlite).await;
    let mut events = app.state.events.subscribe_all();
    mydia_settings::Settings::from_state(&app.state)
        .upsert("feedback.enabled", "false", None)
        .await
        .unwrap();
    let heard = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.topic == "shell.flags_changed" {
                return event;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(heard.audience, mydia_events::Audience::Everyone);
    assert_eq!(heard.payload, Value::Null);
}

#[tokio::test]
async fn turning_feedback_off_hides_the_button_and_closes_the_route() {
    for backend in backends() {
        let relay = feedback_relay(StatusCode::CREATED, None).await;
        let app = App::with_env(backend, &[("METADATA_RELAY_URL", &relay.url)]).await;
        let user = app.session("user", Role::User).await;
        let flags = app.get("/api/v1/shell/flags", &user).await;
        assert_eq!(flags.json()["feedback_enabled"], true, "{}", flags.body);

        execute_all(
            &app.state.db,
            &[&format!(
                "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                 VALUES ('{}', 'feedback.enabled', 'false', 'feedback', '{TS}', '{TS}')",
                Uuid::new_v4()
            )],
        )
        .await;
        app.state.config.reload(&app.state.db).await.unwrap();

        let flags = app.get("/api/v1/shell/flags", &user).await;
        assert_eq!(flags.json()["feedback_enabled"], false, "{}", flags.body);
        let body = json!({"type": "bug", "message": "Broken"});
        let reply = app.call("POST", FEEDBACK, Some(body), &user).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);
        assert!(relay.hits.lock().unwrap().is_empty());
    }
}
