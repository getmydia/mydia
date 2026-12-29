//! `/api/v1/settings/library-paths` through the full app on every backend:
//! auth gating, response shapes and error bodies. The validation rules are
//! tested on the service in `mydia-settings`; here because signing in needs
//! `accounts`.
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
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use serde_json::{Value, json};
use tower::ServiceExt as _;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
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

const BASE: &str = "/api/v1/settings/library-paths";

#[tokio::test]
async fn library_paths_api_gates_and_shapes() {
    for backend in backends() {
        let root = tempfile::tempdir().unwrap();
        let env_dir = root.path().join("env-movies");
        std::fs::create_dir_all(&env_dir).unwrap();
        let env_path = mydia_core::paths::to_stored(&env_dir);
        let native = env_dir.to_string_lossy().into_owned();
        let app = App::new(backend, &[("MOVIES_PATH", &native)]).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("viewer", Role::User).await;

        // Anonymous: 401 with Elixir's body.
        let (status, body, _) = app.call("GET", BASE, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{backend:?}");
        assert_eq!(body["error"], "Unauthorized");

        // Only admins see the full listing (paths, scan state, settings).
        let (status, body, _) = app.call("GET", BASE, None, &user).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let guest = app.session("guest", Role::Guest).await;
        let (status, _, _) = app.call("GET", BASE, None, &guest).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, body, _) = app.call("GET", BASE, None, &admin).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let list = body.as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["id"], format!("runtime::library_path::{env_path}"));
        assert_eq!(list[0]["read_only"], true);
        assert_eq!(list[0]["type"], "movies");
        assert_eq!(list[0]["display_name"], "env-movies");

        // Only admins change anything.
        let films = root.path().join("films");
        std::fs::create_dir_all(&films).unwrap();
        let create = json!({"path": films.to_string_lossy(), "type": "movies", "name": " Films "});
        let (status, body, _) = app.call("POST", BASE, Some(create.clone()), &user).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["error"], "Forbidden");

        let (status, body, _) = app.call("POST", BASE, Some(create.clone()), &admin).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id = body["id"].as_str().unwrap().to_owned();
        assert_eq!(body["name"], "Films");
        assert_eq!(body["monitored"], true);
        assert_eq!(body["tv_metadata_source"], "tvdb");
        assert_eq!(body["category_paths"], json!({}));
        assert_eq!(body["scan_interval"], Value::Null);
        assert_eq!(body["read_only"], false);

        // Any signed-in user gets the slim options: no path or settings.
        for cookie in [&user, &guest] {
            let (status, body, _) = app
                .call("GET", &format!("{BASE}/options"), None, cookie)
                .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(
                body,
                json!([{"id": id, "label": "Films", "type": "movies"}]),
                "runtime entries have no id and are left out"
            );
        }
        let (status, _, _) = app.call("GET", &format!("{BASE}/options"), None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Validation errors are 422 in the kernel shape.
        let (status, body, _) = app.call("POST", BASE, Some(create), &admin).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["error"]["code"], "invalid");
        assert_eq!(body["error"]["message"], "path has already been taken");

        // PATCH: absent fields stay, null clears.
        let (status, body, _) = app
            .call(
                "PATCH",
                &format!("{BASE}/{id}"),
                Some(json!({"scan_interval": 3600})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            (body["scan_interval"].clone(), body["name"].clone()),
            (json!(3600), json!("Films"))
        );
        let (_, body, _) = app
            .call(
                "PATCH",
                &format!("{BASE}/{id}"),
                Some(json!({"scan_interval": null, "name": null})),
                &admin,
            )
            .await;
        assert_eq!(body["scan_interval"], Value::Null);
        assert_eq!(body["name"], Value::Null);
        let (status, _, _) = app
            .call("PATCH", &format!("{BASE}/{id}"), Some(json!({})), &user)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Defaults.
        let (status, body, _) = app
            .call(
                "POST",
                &format!("{BASE}/{id}/default"),
                Some(json!({"kind": "movies"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["default_for_movies"], true);
        let (status, body, _) = app
            .call(
                "POST",
                &format!("{BASE}/{id}/default"),
                Some(json!({"kind": "series"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body["error"]["message"],
            "Library type cannot serve as default for that kind"
        );

        // The environment's path is read-only (slashes percent-encoded).
        let runtime = format!(
            "{BASE}/runtime::library_path::{}",
            env_path.replace('/', "%2F")
        );
        let (status, body, _) = app
            .call("PATCH", &runtime, Some(json!({"name": "x"})), &admin)
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["error"]["message"],
            "Cannot edit environment-configured libraries"
        );
        let (status, body, _) = app.call("DELETE", &runtime, None, &admin).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body["error"]["message"],
            "Cannot delete environment-configured libraries"
        );

        // Delete.
        let (status, _, _) = app
            .call("DELETE", &format!("{BASE}/{id}"), None, &user)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = app
            .call("DELETE", &format!("{BASE}/{id}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, _) = app
            .call("DELETE", &format!("{BASE}/{id}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn library_paths_are_in_the_openapi_document() {
    let app = App::new(mydia_db::Backend::Sqlite, &[]).await;
    let (status, doc, _) = app.call("GET", "/api/v1/openapi.json", None, "").await;
    assert_eq!(status, StatusCode::OK);
    for path in [
        "/api/v1/settings/library-paths",
        "/api/v1/settings/library-paths/{id}",
        "/api/v1/settings/library-paths/{id}/default",
        "/api/v1/settings/library-paths/options",
    ] {
        assert!(doc["paths"].get(path).is_some(), "missing {path}");
    }
    assert!(doc["components"]["schemas"].get("LibraryPath").is_some());
    assert!(
        doc["components"]["schemas"]
            .get("LibraryPathOption")
            .is_some()
    );
}

/// Generated clients name operations by `operationId`, so a duplicate makes
/// one slice's types shadow another's. Convention: `<slice>_<verb>_<noun>`.
#[tokio::test]
async fn every_operation_has_a_unique_operation_id() {
    let app = App::new(mydia_db::Backend::Sqlite, &[]).await;
    let (status, doc, _) = app.call("GET", "/api/v1/openapi.json", None, "").await;
    assert_eq!(status, StatusCode::OK);
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut count = 0;
    for (path, item) in doc["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            if ![
                "get", "put", "post", "delete", "patch", "options", "head", "trace",
            ]
            .contains(&method.as_str())
            {
                continue;
            }
            count += 1;
            let here = format!("{} {path}", method.to_uppercase());
            let id = op["operationId"]
                .as_str()
                .unwrap_or_else(|| panic!("{here} has no operationId"));
            if let Some(other) = seen.insert(id.to_owned(), here.clone()) {
                panic!("operationId {id} is used by both {other} and {here}");
            }
        }
    }
    assert!(
        count > 30,
        "expected the whole API, found {count} operations"
    );
}
