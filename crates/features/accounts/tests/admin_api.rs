//! Admin user management and API key REST endpoints on the real router, on
//! every backend.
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
use mydia_accounts::{Accounts, AccountsFeature, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx, api_router};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const BASE: &str = "/api/v1/accounts";

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/auth.json")).unwrap()
}

fn fx(key: &str) -> String {
    fixture()[key].as_str().unwrap().to_owned()
}

struct App {
    router: Router,
    state: AppState,
    clock: Arc<FixedClock>,
    _db: TestDb,
}

struct Resp {
    status: StatusCode,
    body: Value,
    cookie: Option<String>,
}

impl App {
    async fn new(backend: mydia_db::Backend) -> App {
        App::with_env(backend, &[]).await
    }

    async fn with_env(backend: mydia_db::Backend, extra: &[(&str, &str)]) -> App {
        let test_db = TestDb::migrated(backend).await;
        let mut env = HashMap::from([
            ("GUARDIAN_SECRET_KEY".to_owned(), fx("jwt_secret")),
            ("SECRET_KEY_BASE".to_owned(), fx("secret_key_base")),
        ]);
        for (k, v) in extra {
            env.insert((*k).to_owned(), (*v).to_owned());
        }
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let iat = fixture()["token_claims"]["iat"].as_i64().unwrap();
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(iat + 60, 0).unwrap(),
        ));
        let feature = AccountsFeature;
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(16),
            clock: clock.clone(),
            config,
        };
        let mut services = ServicesBuilder::default();
        feature.provide(&ctx, &mut services).unwrap();
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::new(feature.settings()).unwrap()),
        };
        let features: Vec<Arc<dyn Feature>> = vec![Arc::new(AccountsFeature)];
        let router = api_router(state.clone(), &features);
        App {
            router,
            state,
            clock,
            _db: test_db,
        }
    }

    fn accounts(&self) -> Accounts {
        Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        )
    }

    async fn send(&self, req: Request<Body>) -> Resp {
        let res = self.router.clone().oneshot(req).await.unwrap();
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
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        Resp {
            status,
            body,
            cookie,
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>, cookie: &str) -> Resp {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("{BASE}{path}"))
            .header("x-mydia-csrf", "1")
            .header(header::COOKIE, cookie);
        let body = match body {
            Some(b) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        self.send(req.body(body).unwrap()).await
    }

    async fn user(&self, username: &str, role: Role) -> Uuid {
        self.accounts()
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: None,
                role,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap()
            .id
    }

    /// Creates the user and returns their session cookie.
    async fn session(&self, username: &str, role: Role) -> (Uuid, String) {
        let id = self.user(username, role).await;
        (id, self.login(username).await)
    }

    async fn login(&self, username: &str) -> String {
        let req = Request::builder()
            .method("POST")
            .uri(format!("{BASE}/session"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-mydia-csrf", "1")
            .body(Body::from(
                json!({"username": username, "password": "password1"}).to_string(),
            ))
            .unwrap();
        let res = self.send(req).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        res.cookie.unwrap()
    }
}

#[tokio::test]
async fn non_admin_gets_403_on_user_admin_routes() {
    for backend in backends() {
        let app = App::new(backend).await;
        let (_, cookie) = app.session("bob", Role::User).await;
        let id = Uuid::new_v4();
        let user_body = json!({"username": "x", "email": "x@example.com", "role": "user", "password_mode": "auto"});
        let routes: Vec<(&str, String, Option<Value>)> = vec![
            ("GET", "/users".into(), None),
            ("GET", "/api-keys".into(), None),
            ("POST", "/users".into(), Some(user_body)),
            (
                "PATCH",
                format!("/users/{id}/role"),
                Some(json!({"role": "user"})),
            ),
            (
                "POST",
                format!("/users/{id}/password"),
                Some(json!({"password_mode": "auto"})),
            ),
            ("POST", format!("/users/{id}/reset-2fa"), None),
            (
                "PUT",
                format!("/users/{id}/restrictions"),
                Some(json!({"allowed_categories": [], "max_content_age": null})),
            ),
            ("DELETE", format!("/users/{id}/restrictions"), None),
            ("DELETE", format!("/users/{id}"), None),
            (
                "POST",
                "/api-keys".into(),
                Some(json!({"name": "k", "expires_in_days": null})),
            ),
            ("POST", format!("/api-keys/{id}/revoke"), None),
            ("DELETE", format!("/api-keys/{id}"), None),
        ];
        for (method, path, body) in routes {
            let res = app.call(method, &path, body, &cookie).await;
            assert_eq!(res.status, StatusCode::FORBIDDEN, "{method} {path}");
            assert_eq!(res.body["error"], "Forbidden", "{method} {path}");
        }
    }
}

#[tokio::test]
async fn create_user_auto_password_returns_it_once() {
    for backend in backends() {
        let app = App::new(backend).await;
        let (_, cookie) = app.session("admin", Role::Admin).await;
        let res = app
            .call(
                "POST",
                "/users",
                Some(json!({
                    "username": "carol", "email": "carol@example.com",
                    "display_name": "Carol", "role": "readonly", "password_mode": "auto"
                })),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        let password = res.body["generated_password"].as_str().unwrap().to_owned();
        assert_eq!(password.len(), 16);
        assert_eq!(res.body["user"]["username"], "carol");
        assert_eq!(res.body["user"]["role"], "readonly");
        assert!(!res.body.to_string().contains("password_hash"));
        // The generated password signs in.
        let req = Request::builder()
            .method("POST")
            .uri(format!("{BASE}/session"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-mydia-csrf", "1")
            .body(Body::from(
                json!({"username": "carol", "password": password}).to_string(),
            ))
            .unwrap();
        let signed_in = app.send(req).await;
        assert_eq!(signed_in.status, StatusCode::OK);
        assert_eq!(
            signed_in.body["user"]["preferences"]["onboarding"],
            "pending"
        );
        // The list does not repeat it.
        let list = app.call("GET", "/users", None, &cookie).await;
        assert!(!list.body.to_string().contains(&password));
        assert_eq!(list.body.as_array().unwrap().len(), 2);

        // A manual password is not echoed.
        let res = app
            .call(
                "POST",
                "/users",
                Some(json!({
                    "username": "dave", "email": "dave@example.com", "role": "user",
                    "password_mode": "manual", "password": "longenough1",
                    "password_confirmation": "longenough1"
                })),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        assert!(res.body.get("generated_password").is_none());
    }
}

#[tokio::test]
async fn create_user_without_an_email() {
    for backend in backends() {
        let app = App::new(backend).await;
        let (_, cookie) = app.session("admin", Role::Admin).await;
        for body in [
            json!({"username": "carol", "role": "user", "password_mode": "auto"}),
            json!({"username": "dave", "email": "", "role": "user", "password_mode": "auto"}),
        ] {
            let res = app.call("POST", "/users", Some(body), &cookie).await;
            assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
            assert!(res.body["user"]["email"].is_null(), "{}", res.body);
        }
    }
}

#[tokio::test]
async fn manual_password_mismatch_is_422() {
    for backend in backends() {
        let app = App::new(backend).await;
        let (_, cookie) = app.session("admin", Role::Admin).await;
        let res = app
            .call(
                "POST",
                "/users",
                Some(json!({
                    "username": "carol", "email": "carol@example.com", "role": "user",
                    "password_mode": "manual", "password": "longenough1",
                    "password_confirmation": "different1"
                })),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert!(
            res.body["error"]["message"]
                .as_str()
                .unwrap()
                .ends_with("does not match password"),
            "{}",
            res.body
        );
        // No user was created.
        let list = app.call("GET", "/users", None, &cookie).await;
        assert_eq!(list.body.as_array().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn reset_password_and_second_factors() {
    for backend in backends() {
        let app = App::new(backend).await;
        let (_, cookie) = app.session("admin", Role::Admin).await;
        let carol = app.user("carol", Role::User).await;
        let res = app
            .call(
                "POST",
                &format!("/users/{carol}/password"),
                Some(json!({"password_mode": "auto"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["generated_password"].as_str().unwrap().len(), 16);

        let res = app
            .call(
                "POST",
                &format!("/users/{carol}/password"),
                Some(json!({"password_mode": "manual", "password": "abc", "password_confirmation": "abc"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);

        let res = app
            .call("POST", &format!("/users/{carol}/reset-2fa"), None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
        let res = app
            .call(
                "POST",
                &format!("/users/{}/reset-2fa", Uuid::new_v4()),
                None,
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn demote_last_admin_is_422_with_elixir_message() {
    for backend in backends() {
        let app = App::new(backend).await;
        let (admin, cookie) = app.session("admin", Role::Admin).await;
        let res = app
            .call(
                "PATCH",
                &format!("/users/{admin}/role"),
                Some(json!({"role": "user"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(
            res.body["error"]["message"],
            "This is the only admin. Promote another user to admin first."
        );
        // With a second admin the demotion goes through.
        let bob = app.user("bob", Role::User).await;
        let res = app
            .call(
                "PATCH",
                &format!("/users/{bob}/role"),
                Some(json!({"role": "admin"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["role"], "admin");
        let res = app
            .call(
                "PATCH",
                &format!("/users/{admin}/role"),
                Some(json!({"role": "user"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["role"], "user");

        // Own account cannot be deleted; others can.
        let (_, bob_cookie) = (bob, app.login("bob").await);
        let res = app
            .call("DELETE", &format!("/users/{bob}"), None, &bob_cookie)
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(
            res.body["error"]["message"],
            "You cannot delete your own account"
        );
        let res = app
            .call("DELETE", &format!("/users/{admin}"), None, &bob_cookie)
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
    }
}

#[tokio::test]
async fn restrictions_round_trip() {
    for backend in backends() {
        let app = App::new(backend).await;
        let (admin, cookie) = app.session("admin", Role::Admin).await;
        let carol = app.user("carol", Role::User).await;
        let path = format!("/users/{carol}/restrictions");
        let res = app
            .call(
                "PUT",
                &path,
                Some(json!({"allowed_categories": ["movie", "tv_show"], "max_content_age": 12})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(
            res.body,
            json!({"allowed_categories": ["movie", "tv_show"], "max_content_age": 12})
        );

        let carol_row = |list: &Value| {
            list.as_array()
                .unwrap()
                .iter()
                .find(|u| u["username"] == "carol")
                .unwrap()
                .clone()
        };
        let list = app.call("GET", "/users", None, &cookie).await;
        assert_eq!(
            carol_row(&list.body)["restrictions"],
            json!({"allowed_categories": ["movie", "tv_show"], "max_content_age": 12})
        );
        // The row carries the avatar URL (none set here) for the list's avatar.
        assert_eq!(carol_row(&list.body)["avatar_url"], Value::Null);

        let res = app
            .call(
                "PUT",
                &path,
                Some(json!({"allowed_categories": ["bogus"], "max_content_age": null})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        let res = app
            .call(
                "PUT",
                &format!("/users/{admin}/restrictions"),
                Some(json!({"allowed_categories": [], "max_content_age": 7})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(
            res.body["error"]["message"],
            "Admins always have full access"
        );

        let res = app.call("DELETE", &path, None, &cookie).await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
        let list = app
            .call("GET", "/users?q=CAR&role=user", None, &cookie)
            .await;
        assert_eq!(list.body.as_array().unwrap().len(), 1);
        assert_eq!(
            carol_row(&list.body)["restrictions"],
            json!({"allowed_categories": [], "max_content_age": null})
        );
        let list = app.call("GET", "/users?role=guest", None, &cookie).await;
        assert!(list.body.as_array().unwrap().is_empty());
    }
}

/// `env_library_key` reads the configured environment (blank is unset, as
/// `fetch_optional_secret/2`), not the process environment.
#[tokio::test]
async fn api_key_list_reports_the_configured_library_key() {
    for backend in backends() {
        for (value, expected) in [("mydia_ak_secret", true), ("   ", false)] {
            let app = App::with_env(backend, &[("LIBRARY_API_KEY", value)]).await;
            let (_, cookie) = app.session("admin", Role::Admin).await;
            let list = app.call("GET", "/api-keys", None, &cookie).await;
            assert_eq!(list.status, StatusCode::OK, "{}", list.body);
            assert_eq!(list.body["env_library_key"], expected, "{value:?}");
            assert!(!list.body.to_string().contains("mydia_ak_secret"));
        }
    }
}

#[tokio::test]
async fn api_key_lifecycle() {
    for backend in backends() {
        let app = App::new(backend).await;
        let (admin, cookie) = app.session("admin", Role::Admin).await;
        let res = app
            .call(
                "POST",
                "/api-keys",
                Some(json!({"name": "ci", "expires_in_days": 30})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        let plain = res.body["plain_key"].as_str().unwrap().to_owned();
        let id = res.body["key"]["id"].as_str().unwrap().to_owned();
        assert!(plain.starts_with("mydia_ak_") && plain.len() == 41);
        assert!(res.body["key"].get("plain_key").is_none());

        let list = app.call("GET", "/api-keys", None, &cookie).await;
        assert_eq!(list.status, StatusCode::OK, "{}", list.body);
        assert_eq!(list.body["env_library_key"], false);
        let key = &list.body["keys"][0];
        assert_eq!(key["id"], id.as_str());
        assert_eq!(key["name"], "ci");
        assert_eq!(key["state"], "active");
        assert_eq!(key["scope"], "library");
        assert_eq!(key["permissions"], json!(["admin"]));
        assert_eq!(key["key_prefix"], plain[..17]);
        assert!(!list.body.to_string().contains(&plain));
        let now = app.state.clock.now().timestamp();
        let expires = DateTime::parse_from_rfc3339(key["expires_at"].as_str().unwrap())
            .unwrap()
            .timestamp();
        assert_eq!(expires, now + 30 * 86_400);

        // The plain key authenticates as the admin.
        let me = |key: &str| {
            Request::get(format!("{BASE}/me"))
                .header("x-api-key", key)
                .body(Body::empty())
                .unwrap()
        };
        let res = app.send(me(&plain)).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["id"], admin.to_string());

        let res = app
            .call("POST", &format!("/api-keys/{id}/revoke"), None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["state"], "revoked");
        let list = app.call("GET", "/api-keys", None, &cookie).await;
        assert_eq!(list.body["keys"][0]["state"], "revoked");
        assert_eq!(app.send(me(&plain)).await.status, StatusCode::UNAUTHORIZED);

        let res = app
            .call("DELETE", &format!("/api-keys/{id}"), None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
        let list = app.call("GET", "/api-keys", None, &cookie).await;
        assert!(list.body["keys"].as_array().unwrap().is_empty());

        // Validation.
        for body in [
            json!({"name": "", "expires_in_days": null}),
            json!({"name": "  ", "expires_in_days": null}),
            json!({"name": "x".repeat(101), "expires_in_days": null}),
            json!({"name": "ok", "expires_in_days": 7}),
        ] {
            let res = app
                .call("POST", "/api-keys", Some(body.clone()), &cookie)
                .await;
            assert_eq!(
                res.status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{body}: {}",
                res.body
            );
        }
        let res = app
            .call(
                "POST",
                "/api-keys",
                Some(json!({"name": "x".repeat(100), "expires_in_days": null})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        assert!(res.body["key"]["expires_at"].is_null());
    }
}

#[tokio::test]
async fn cannot_touch_another_users_key() {
    for backend in backends() {
        let app = App::new(backend).await;
        let (_, alice) = app.session("alice", Role::Admin).await;
        let (_, bob) = app.session("bob", Role::Admin).await;
        let res = app
            .call(
                "POST",
                "/api-keys",
                Some(json!({"name": "alice key", "expires_in_days": null})),
                &alice,
            )
            .await;
        let id = res.body["key"]["id"].as_str().unwrap().to_owned();

        for (method, path) in [
            ("POST", format!("/api-keys/{id}/revoke")),
            ("DELETE", format!("/api-keys/{id}")),
        ] {
            let res = app.call(method, &path, None, &bob).await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{method}");
            assert_eq!(res.body["error"]["message"], "That key no longer exists");
        }
        // Bob's list is empty; Alice's key is untouched.
        let list = app.call("GET", "/api-keys", None, &bob).await;
        assert!(list.body["keys"].as_array().unwrap().is_empty());
        let list = app.call("GET", "/api-keys", None, &alice).await;
        assert_eq!(list.body["keys"][0]["state"], "active");
    }
}

#[tokio::test]
async fn expired_key_is_listed_as_expired() {
    for backend in backends() {
        let app = App::new(backend).await;
        let (_, cookie) = app.session("admin", Role::Admin).await;
        let res = app
            .call(
                "POST",
                "/api-keys",
                Some(json!({"name": "short", "expires_in_days": 30})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        let list = app.call("GET", "/api-keys", None, &cookie).await;
        assert_eq!(list.body["keys"][0]["state"], "active");
        // Move past expiry (30 days), then a fresh session reads the list.
        app.clock.advance(chrono::TimeDelta::days(31));
        let cookie = app.login("admin").await;
        let list = app.call("GET", "/api-keys", None, &cookie).await;
        assert_eq!(list.body["keys"][0]["state"], "expired", "{}", list.body);
    }
}
