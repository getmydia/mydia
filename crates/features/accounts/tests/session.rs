//! The real accounts router (REST under `/api/v1/accounts` and the browser
//! routes) built from `AccountsFeature` on a migrated database, on every
//! backend.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use chrono::{DateTime, TimeDelta, Utc};
use mydia_accounts::entities::{api_keys, user_passkeys, user_recovery_codes, users};
use mydia_accounts::{Accounts, AccountsFeature, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_http::auth::Authenticator;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx, api_router};
use sea_orm::ActiveValue::Set;
use sea_orm::{ActiveModelTrait as _, EntityTrait as _};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

/// A valid config with local sign-in off: Elixir requires another enabled
/// method (OIDC here) to keep the configuration valid.
const LOCAL_DISABLED: &[(&str, &str)] = &[
    ("LOCAL_AUTH_ENABLED", "false"),
    ("OIDC_ENABLED", "true"),
    ("OIDC_ISSUER", "https://issuer.example.test"),
    ("OIDC_CLIENT_ID", "mydia-client"),
    ("OIDC_CLIENT_SECRET", "secret"),
];

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/auth.json")).unwrap()
}

fn fx(key: &str) -> String {
    fixture()[key].as_str().unwrap().to_owned()
}

fn at(ts: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(ts, 0).unwrap()
}

/// One minute after the fixture token was issued, so it is valid.
fn default_now() -> DateTime<Utc> {
    let iat = fixture()["token_claims"]["iat"].as_i64().unwrap();
    at(iat + 60)
}

struct App {
    router: Router,
    state: AppState,
    clock: Arc<FixedClock>,
    _db: TestDb,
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
        let clock = Arc::new(FixedClock::new(default_now()));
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
        assert!(state.services.get::<dyn Authenticator>().is_some());
        feature.start(&state);
        feature.after_start(&state).await;
        let features: Vec<Arc<dyn Feature>> = vec![Arc::new(AccountsFeature)];
        let router = api_router(state.clone(), &features)
            .merge(feature.browser_routes().with_state(state.clone()));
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
        let headers = res.headers().clone();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        Resp {
            status,
            headers,
            body,
        }
    }

    async fn json(&self, method: &str, uri: &str, body: Value, cookie: Option<&str>) -> Resp {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-mydia-csrf", "1");
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        self.send(req.body(Body::from(body.to_string())).unwrap())
            .await
    }

    async fn get(&self, uri: &str, cookie: Option<&str>) -> Resp {
        let mut req = Request::get(uri);
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        self.send(req.body(Body::empty()).unwrap()).await
    }

    async fn create_user(&self, username: &str, role: Role, password: &str) -> Uuid {
        self.accounts()
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: None,
                role,
                password: Some(password.to_owned()),
            })
            .await
            .unwrap()
            .id
    }

    async fn login(&self, username: &str, password: &str) -> Resp {
        self.json(
            "POST",
            "/api/v1/accounts/session",
            json!({"username": username, "password": password}),
            None,
        )
        .await
    }

    /// Logs in and returns the `name=value` session cookie.
    async fn session_for(&self, username: &str, password: &str) -> String {
        let res = self.login(username, password).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        res.cookie("mydia_session").unwrap()
    }

    async fn enable_totp(&self, user_id: Uuid) {
        let user = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.state.db.conn())
            .await
            .unwrap()
            .unwrap();
        let mut active: users::ActiveModel = user.into();
        active.totp_secret_encrypted = Set(Some(fx("totp_secret_encrypted")));
        active.totp_enabled_at = Set(Some(UtcSeconds::new(at(1_600_000_000))));
        active.update(self.state.db.conn()).await.unwrap();
    }

    async fn add_recovery_code(&self, user_id: Uuid) {
        user_recovery_codes::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(user_id)),
            code_hash: Set(fx("recovery_code_hash")),
            used_at: Set(None),
            inserted_at: Set(UtcSeconds::new(at(1_600_000_000))),
        }
        .insert(self.state.db.conn())
        .await
        .unwrap();
    }

    async fn user_row(&self, user_id: Uuid) -> users::Model {
        users::Entity::find_by_id(DbUuid(user_id))
            .one(self.state.db.conn())
            .await
            .unwrap()
            .unwrap()
    }
}

struct Resp {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Resp {
    fn set_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect()
    }

    /// The full `Set-Cookie` header for `name`.
    fn set_cookie(&self, name: &str) -> Option<String> {
        self.set_cookies()
            .into_iter()
            .find(|c| c.starts_with(&format!("{name}=")))
    }

    /// `name=value` from the `Set-Cookie` header for `name`, if it sets a value.
    fn cookie(&self, name: &str) -> Option<String> {
        let header = self.set_cookie(name)?;
        let pair = header.split(';').next().unwrap().trim().to_owned();
        (pair.len() > name.len() + 1).then_some(pair)
    }

    fn location(&self) -> &str {
        self.headers
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
    }
}

#[track_caller]
fn assert_error(res: &Resp, status: StatusCode, code: &str, message: &str) {
    assert_eq!(res.status, status, "{}", res.body);
    assert_eq!(res.body["error"]["code"], code, "{}", res.body);
    assert_eq!(res.body["error"]["message"], message, "{}", res.body);
}

// --- bootstrap and setup ---------------------------------------------------

#[tokio::test]
async fn bootstrap_reports_needs_setup_until_first_user() {
    for backend in backends() {
        let app = App::new(backend).await;
        let res = app.get("/api/v1/accounts/bootstrap", None).await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(
            res.body,
            json!({
                "needs_setup": true,
                "local_enabled": true,
                "oidc_enabled": false,
                "passkeys_available": true,
                "default_locale": "en",
                "locales": ["en", "es", "pt_BR", "sr", "cnr"],
                "instance_time_zone": "Etc/UTC",
                "custom_themes": [],
            })
        );
        app.create_user("alice", Role::User, "password1").await;
        let res = app.get("/api/v1/accounts/bootstrap", None).await;
        assert_eq!(res.body["needs_setup"], false);

        let mut local_disabled = LOCAL_DISABLED.to_vec();
        local_disabled.push(("DEFAULT_UI_LANGUAGE", "pt_BR"));
        let app = App::with_env(backend, &local_disabled).await;
        let res = app.get("/api/v1/accounts/bootstrap", None).await;
        assert_eq!(res.body["local_enabled"], false);
        assert_eq!(res.body["default_locale"], "pt_BR");

        let app = App::with_env(backend, &[("TZ", "Europe/Rome")]).await;
        let res = app.get("/api/v1/accounts/bootstrap", None).await;
        assert_eq!(res.body["instance_time_zone"], "Europe/Rome");
    }
}

#[tokio::test]
async fn setup_without_an_email() {
    for backend in backends() {
        let app = App::new(backend).await;
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/setup",
                json!({
                    "username": "admin",
                    "password_mode": "custom",
                    "password": "password123",
                }),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        assert!(res.body["user"]["email"].is_null(), "{}", res.body);
    }
}

#[tokio::test]
async fn setup_creates_admin_and_logs_in() {
    for backend in backends() {
        let app = App::new(backend).await;
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/setup",
                json!({
                    "username": "admin",
                    "email": "admin@example.com",
                    "password_mode": "custom",
                    "password": "password123",
                }),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        assert_eq!(res.body["user"]["username"], "admin");
        assert_eq!(res.body["user"]["role"], "admin");
        assert_eq!(res.body["user"]["preferences"]["onboarding"], "pending");
        assert!(
            res.body
                .get("generated_password")
                .is_none_or(Value::is_null)
        );
        let set = res.set_cookie("mydia_session").unwrap();
        assert!(set.contains("HttpOnly"), "{set}");
        assert!(set.contains("SameSite=Lax"), "{set}");
        assert!(set.contains("Path=/"), "{set}");
        assert!(set.contains("Max-Age=2592000"), "{set}");
        assert!(!set.contains("Secure"), "{set}");
        let cookie = res.cookie("mydia_session").unwrap();

        let me = app.get("/api/v1/accounts/me", Some(&cookie)).await;
        assert_eq!(me.status, StatusCode::OK, "{}", me.body);
        assert_eq!(me.body["username"], "admin");
        assert_eq!(me.body["role"], "admin");
        assert!(me.body["last_login_at"].is_string());
        assert!(me.body["preferences"].is_object());

        // Random mode on a fresh database: 24 url-safe characters.
        let app = App::new(backend).await;
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/setup",
                json!({
                    "username": "root",
                    "email": "root@example.com",
                    "password_mode": "random",
                }),
                None,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        let generated = res.body["generated_password"].as_str().unwrap().to_owned();
        assert_eq!(generated.len(), 24);
        assert!(
            generated
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_eq!(app.login("root", &generated).await.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn setup_twice_is_409() {
    for backend in backends() {
        let app = App::new(backend).await;
        let body = json!({
            "username": "admin",
            "email": "admin@example.com",
            "password_mode": "custom",
            "password": "password123",
        });
        let first = app
            .json("POST", "/api/v1/accounts/setup", body.clone(), None)
            .await;
        assert_eq!(first.status, StatusCode::CREATED);
        let mut again = body;
        again["username"] = json!("admin2");
        again["email"] = json!("admin2@example.com");
        let second = app
            .json("POST", "/api/v1/accounts/setup", again.clone(), None)
            .await;
        assert_eq!(second.status, StatusCode::CONFLICT, "{}", second.body);
        assert!(second.set_cookie("mydia_session").is_none());

        let disabled = App::with_env(backend, LOCAL_DISABLED).await;
        let res = disabled
            .json("POST", "/api/v1/accounts/setup", again, None)
            .await;
        assert_error(
            &res,
            StatusCode::FORBIDDEN,
            "local_auth_disabled",
            "Local authentication is disabled",
        );
    }
}

// --- password login ----------------------------------------------------------

#[tokio::test]
async fn login_with_username_only() {
    for backend in backends() {
        let app = App::new(backend).await;
        let id = app.create_user("alice", Role::User, "password1").await;
        let res = app.login("alice", "password1").await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["totp_required"], false);
        assert_eq!(res.body["user"]["id"], id.to_string());
        assert!(res.cookie("mydia_session").is_some());
        assert!(app.user_row(id).await.last_login_at.is_some());

        // The web session routes look up usernames only
        // (`SessionController` -> `Accounts.get_user_by_username`), so an
        // email is not a sign-in credential here.
        for _ in 0..10 {
            let res = app.login("alice@example.com", "password1").await;
            assert_error(
                &res,
                StatusCode::UNAUTHORIZED,
                "invalid_credentials",
                "Invalid username or password",
            );
            assert!(res.set_cookie("mydia_session").is_none());
        }
        // The typed email is still the rate-limit bucket key, as in Elixir.
        let res = app.login("alice@example.com", "password1").await;
        assert_error(
            &res,
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many login attempts. Please try again later.",
        );
        // Its bucket is separate from the username's, and the IP limit (50)
        // is not reached.
        assert_eq!(app.login("alice", "password1").await.status, StatusCode::OK);

        let disabled = App::with_env(backend, LOCAL_DISABLED).await;
        disabled.create_user("alice", Role::User, "password1").await;
        let res = disabled.login("alice", "password1").await;
        assert_error(
            &res,
            StatusCode::FORBIDDEN,
            "local_auth_disabled",
            "Local authentication is disabled",
        );
    }
}

#[tokio::test]
async fn login_wrong_password_is_401_and_unknown_user_takes_bcrypt_time() {
    for backend in backends() {
        let app = App::new(backend).await;
        app.create_user("alice", Role::User, "password1").await;

        let res = app.login("alice", "wrong-password").await;
        assert_error(
            &res,
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "Invalid username or password",
        );
        assert!(res.set_cookie("mydia_session").is_none());
        let res = app.login("nobody", "wrong-password").await;
        assert_error(
            &res,
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "Invalid username or password",
        );

        // Distinct usernames so no bucket fills up; 8 rounds each.
        let mut known = Duration::ZERO;
        let mut unknown = Duration::ZERO;
        for i in 0..8 {
            let start = Instant::now();
            app.login("alice", &format!("wrong-{i}")).await;
            known += start.elapsed();
            let start = Instant::now();
            app.login(&format!("ghost{i}"), "wrong").await;
            unknown += start.elapsed();
        }
        assert!(
            unknown * 2 >= known,
            "unknown user {unknown:?} vs known user {known:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_failed_logins_never_exceed_the_username_limit() {
    for backend in backends() {
        let app = App::new(backend).await;
        app.create_user("alice", Role::User, "password1").await;
        let mut tasks = tokio::task::JoinSet::new();
        for i in 0..30 {
            let router = app.router.clone();
            tasks.spawn(async move {
                let req = Request::post("/api/v1/accounts/session")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"username": "alice", "password": format!("wrong-{i}")}).to_string(),
                    ))
                    .unwrap();
                router.oneshot(req).await.unwrap().status()
            });
        }
        let mut unauthorized = 0;
        let mut limited = 0;
        while let Some(status) = tasks.join_next().await {
            match status.unwrap() {
                StatusCode::UNAUTHORIZED => unauthorized += 1,
                StatusCode::TOO_MANY_REQUESTS => limited += 1,
                other => panic!("unexpected {other}"),
            }
        }
        assert_eq!((unauthorized, limited), (10, 20));
    }
}

#[tokio::test]
async fn eleventh_failed_login_for_username_is_429() {
    for backend in backends() {
        let app = App::new(backend).await;
        app.create_user("alice", Role::User, "password1").await;
        for _ in 0..10 {
            let res = app.login("alice", "wrong").await;
            assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        }
        // Normalised key: case and surrounding space do not open a new bucket.
        for login in ["alice", " ALICE "] {
            let res = app.login(login, "password1").await;
            assert_error(
                &res,
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "Too many login attempts. Please try again later.",
            );
        }
        // Another username is unaffected (IP limit is 50).
        app.create_user("bob", Role::User, "password1").await;
        assert_eq!(app.login("bob", "password1").await.status, StatusCode::OK);
        // The window is 900 s.
        app.clock.advance(TimeDelta::seconds(901));
        assert_eq!(app.login("alice", "password1").await.status, StatusCode::OK);
    }
}

// --- second factor -------------------------------------------------------------

#[tokio::test]
async fn login_with_totp_requires_second_step() {
    for backend in backends() {
        let app = App::new(backend).await;
        let totp_time = fixture()["totp_time"].as_i64().unwrap();
        app.clock.set(at(totp_time));
        let id = app.create_user("alice", Role::User, "password1").await;
        app.enable_totp(id).await;

        let res = app.login("alice", "password1").await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body, json!({"totp_required": true}));
        assert!(res.set_cookie("mydia_session").is_none());
        let pending_set = res.set_cookie("mydia_pending_2fa").unwrap();
        assert!(pending_set.contains("HttpOnly") && pending_set.contains("Max-Age=300"));
        let pending = res.cookie("mydia_pending_2fa").unwrap();

        // No pending cookie: expired.
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/session/totp",
                json!({"code": fx("totp_code")}),
                None,
            )
            .await;
        assert_error(
            &res,
            StatusCode::UNAUTHORIZED,
            "sign_in_expired",
            "Sign-in expired, please try again",
        );
        // Wrong code.
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/session/totp",
                json!({"code": "000000"}),
                Some(&pending),
            )
            .await;
        assert_error(
            &res,
            StatusCode::UNAUTHORIZED,
            "invalid_code",
            "Invalid code",
        );

        let res = app
            .json(
                "POST",
                "/api/v1/accounts/session/totp",
                json!({"code": fx("totp_code")}),
                Some(&pending),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["user"]["id"], id.to_string());
        let session = res.cookie("mydia_session").unwrap();
        assert!(res.cookie("mydia_pending_2fa").is_none());
        assert!(
            res.set_cookie("mydia_pending_2fa").is_some(),
            "pending cookie expired"
        );
        let row = app.user_row(id).await;
        assert_eq!(
            row.totp_last_used_at.map(UtcSeconds::get),
            Some(at(totp_time - totp_time.rem_euclid(30)))
        );
        assert!(row.last_login_at.is_some());
        assert_eq!(
            app.get("/api/v1/accounts/me", Some(&session)).await.status,
            StatusCode::OK
        );

        // The same code again is a replay.
        let res = app.login("alice", "password1").await;
        let pending = res.cookie("mydia_pending_2fa").unwrap();
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/session/totp",
                json!({"code": fx("totp_code")}),
                Some(&pending),
            )
            .await;
        assert_error(
            &res,
            StatusCode::UNAUTHORIZED,
            "invalid_code",
            "Invalid code",
        );

        // The pending token lives 300 s.
        app.clock.advance(TimeDelta::seconds(303));
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/session/totp",
                json!({"code": "123456"}),
                Some(&pending),
            )
            .await;
        assert_error(
            &res,
            StatusCode::UNAUTHORIZED,
            "sign_in_expired",
            "Sign-in expired, please try again",
        );

        // Ten code attempts per user in 900 s, each counted before it is
        // checked (the replay above counted, so start a fresh window). A
        // correct password with a second factor pending records nothing, as
        // in Elixir, so all ten remain for the code step.
        app.clock.advance(TimeDelta::seconds(901));
        let res = app.login("alice", "password1").await;
        let pending = res.cookie("mydia_pending_2fa").unwrap();
        for _ in 0..10 {
            let res = app
                .json(
                    "POST",
                    "/api/v1/accounts/session/totp",
                    json!({"code": "000000"}),
                    Some(&pending),
                )
                .await;
            assert_error(
                &res,
                StatusCode::UNAUTHORIZED,
                "invalid_code",
                "Invalid code",
            );
        }
        // The 11th code attempt is refused before the code is checked.
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/session/totp",
                json!({"code": "000000"}),
                Some(&pending),
            )
            .await;
        assert_error(
            &res,
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many login attempts. Please try again later.",
        );
    }
}

#[tokio::test]
async fn recovery_code_works_once() {
    for backend in backends() {
        let app = App::new(backend).await;
        let id = app.create_user("alice", Role::User, "password1").await;
        app.enable_totp(id).await;
        app.add_recovery_code(id).await;

        let pending = app
            .login("alice", "password1")
            .await
            .cookie("mydia_pending_2fa")
            .unwrap();
        // Typed with a dash and in upper case.
        let code = fx("recovery_code").to_uppercase();
        let dashed = format!("{}-{}", &code[..5], &code[5..]);
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/session/totp",
                json!({"code": dashed}),
                Some(&pending),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert!(res.cookie("mydia_session").is_some());
        let codes = user_recovery_codes::Entity::find()
            .all(app.state.db.conn())
            .await
            .unwrap();
        assert!(codes[0].used_at.is_some());

        let pending = app
            .login("alice", "password1")
            .await
            .cookie("mydia_pending_2fa")
            .unwrap();
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/session/totp",
                json!({"code": fx("recovery_code")}),
                Some(&pending),
            )
            .await;
        assert_error(
            &res,
            StatusCode::UNAUTHORIZED,
            "invalid_code",
            "Invalid code",
        );
    }
}

#[tokio::test]
async fn passkey_only_account_needs_a_recovery_code() {
    for backend in backends() {
        let app = App::new(backend).await;
        let id = app.create_user("alice", Role::User, "password1").await;
        user_passkeys::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(id)),
            credential_id: Set("cred-1".to_owned()),
            public_key: Set(vec![4, 5, 6]),
            sign_count: Set(0),
            name: Set("key".to_owned()),
            rp_id: Set("localhost".to_owned()),
            aaguid: Set(None),
            transports: Set("[]".to_owned()),
            last_used_at: Set(None),
            inserted_at: Set(UtcSeconds::new(at(1_600_000_000))),
            updated_at: Set(UtcSeconds::new(at(1_600_000_000))),
        }
        .insert(app.state.db.conn())
        .await
        .unwrap();
        app.add_recovery_code(id).await;

        let res = app.login("alice", "password1").await;
        assert_eq!(res.body, json!({"totp_required": true}));
        let pending = res.cookie("mydia_pending_2fa").unwrap();
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/session/totp",
                json!({"code": "123456"}),
                Some(&pending),
            )
            .await;
        assert_error(
            &res,
            StatusCode::UNAUTHORIZED,
            "invalid_code",
            "Invalid code",
        );
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/session/totp",
                json!({"code": fx("recovery_code")}),
                Some(&pending),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    }
}

// --- bearer and API keys -------------------------------------------------------

async fn insert_api_key(
    app: &App,
    user_id: Uuid,
    with_prefix: bool,
    revoked: bool,
    expires_at: Option<DateTime<Utc>>,
) -> (Uuid, String) {
    let f = fixture();
    let id = Uuid::new_v4();
    api_keys::ActiveModel {
        id: Set(DbUuid(id)),
        user_id: Set(DbUuid(user_id)),
        name: Set("test".to_owned()),
        key_hash: Set(f["api_key_hash"].as_str().unwrap().to_owned()),
        last_used_at: Set(None),
        expires_at: Set(expires_at.map(UtcSeconds::new)),
        inserted_at: Set(UtcSeconds::new(at(1_600_000_000))),
        key_prefix: Set(with_prefix.then(|| fx("api_key_prefix"))),
        revoked_at: Set(revoked.then(|| UtcSeconds::new(at(1_600_000_000)))),
        permissions: Set(None),
    }
    .insert(app.state.db.conn())
    .await
    .unwrap();
    (id, fx("api_key"))
}

#[tokio::test]
async fn api_key_auth_via_header_and_query_updates_last_used() {
    for backend in backends() {
        for with_prefix in [true, false] {
            let app = App::new(backend).await;
            let user = app.create_user("alice", Role::User, "password1").await;
            let (key_id, key) = insert_api_key(&app, user, with_prefix, false, None).await;

            let req = Request::get("/api/v1/accounts/me")
                .header("x-api-key", &key)
                .body(Body::empty())
                .unwrap();
            let res = app.send(req).await;
            assert_eq!(res.status, StatusCode::OK, "{}", res.body);
            assert_eq!(res.body["id"], user.to_string());
            let row = api_keys::Entity::find_by_id(DbUuid(key_id))
                .one(app.state.db.conn())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.last_used_at.map(UtcSeconds::get), Some(default_now()));

            let res = app
                .get(&format!("/api/v1/accounts/me?api_key={key}"), None)
                .await;
            assert_eq!(res.status, StatusCode::OK, "{}", res.body);

            // API-key writes need no CSRF header.
            let req = Request::patch("/api/v1/accounts/me")
                .header("x-api-key", &key)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"display_name": "Al"}).to_string()))
                .unwrap();
            let res = app.send(req).await;
            assert_eq!(res.status, StatusCode::OK, "{}", res.body);
            assert_eq!(res.body["display_name"], "Al");

            let principal = app
                .state
                .services
                .get::<dyn Authenticator>()
                .unwrap()
                .authenticate(&mydia_http::auth::Credentials {
                    session: None,
                    bearer: None,
                    api_key: Some(key.clone()),
                    ip: "127.0.0.1".parse().unwrap(),
                })
                .await
                .unwrap()
                .unwrap();
            assert_eq!(principal.method, AuthMethod::ApiKey);
            assert_eq!(principal.role, Role::User);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_requests_with_a_valid_api_key_are_not_limited() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.create_user("alice", Role::User, "password1").await;
        let (_, key) = insert_api_key(&app, user, true, false, None).await;
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..20 {
            let router = app.router.clone();
            let key = key.clone();
            tasks.spawn(async move {
                let req = Request::get("/api/v1/accounts/me")
                    .header("x-api-key", key)
                    .body(Body::empty())
                    .unwrap();
                router.oneshot(req).await.unwrap().status()
            });
        }
        while let Some(status) = tasks.join_next().await {
            assert_eq!(status.unwrap(), StatusCode::OK);
        }
    }
}

#[tokio::test]
async fn revoked_or_expired_api_key_is_401() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.create_user("alice", Role::User, "password1").await;
        let (_, key) = insert_api_key(&app, user, true, true, None).await;
        let expect_401 = |res: Resp| {
            assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{}", res.body);
            assert_eq!(
                res.body,
                json!({"error": "Unauthorized", "message": "Invalid API key"})
            );
        };
        let req = |key: &str| {
            Request::get("/api/v1/accounts/me")
                .header("x-api-key", key)
                .body(Body::empty())
                .unwrap()
        };
        expect_401(app.send(req(&key)).await);

        let app = App::new(backend).await;
        let user = app.create_user("alice", Role::User, "password1").await;
        let (_, key) = insert_api_key(
            &app,
            user,
            true,
            false,
            Some(default_now() - TimeDelta::seconds(1)),
        )
        .await;
        expect_401(app.send(req(&key)).await);
        // 10 failures per IP per hour; the 11th attempt is 429.
        for _ in 0..9 {
            expect_401(app.send(req("mydia_ak_nonsense")).await);
        }
        let res = app.send(req(&key)).await;
        assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            res.body,
            json!({"error": "Too Many Requests", "message": "Rate limit exceeded"})
        );
        // A valid key is limited too once the IP is over.
        let (good, prefix) = mydia_accounts::crypto::api_key::generate();
        api_keys::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(user)),
            name: Set("good".to_owned()),
            key_hash: Set(mydia_accounts::crypto::api_key::hash(&good)),
            last_used_at: Set(None),
            expires_at: Set(None),
            inserted_at: Set(UtcSeconds::new(at(1_600_000_000))),
            key_prefix: Set(Some(prefix)),
            revoked_at: Set(None),
            permissions: Set(None),
        }
        .insert(app.state.db.conn())
        .await
        .unwrap();
        assert_eq!(
            app.send(req(&good)).await.status,
            StatusCode::TOO_MANY_REQUESTS
        );
        app.clock.advance(TimeDelta::seconds(3601));
        assert_eq!(app.send(req(&good)).await.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn elixir_jwt_bearer_authenticates() {
    for backend in backends() {
        let app = App::new(backend).await;
        let id = Uuid::parse_str(&fx("user_id")).unwrap();
        users::ActiveModel {
            id: Set(DbUuid(id)),
            username: Set(Some("elixir".to_owned())),
            email: Set(Some("elixir@example.com".to_owned())),
            password_hash: Set(None),
            oidc_sub: Set(None),
            oidc_issuer: Set(None),
            role: Set("readonly".to_owned()),
            display_name: Set(None),
            avatar_url: Set(None),
            last_login_at: Set(None),
            inserted_at: Set(UtcSeconds::new(at(1_600_000_000))),
            updated_at: Set(UtcSeconds::new(at(1_600_000_000))),
            username_source: Set(None),
            totp_secret_encrypted: Set(None),
            totp_enabled_at: Set(None),
            totp_last_used_at: Set(None),
        }
        .insert(app.state.db.conn())
        .await
        .unwrap();
        let req = |value: String| {
            Request::get("/api/v1/accounts/me")
                .header(header::AUTHORIZATION, value)
                .body(Body::empty())
                .unwrap()
        };
        let res = app.send(req(format!("Bearer {}", fx("token")))).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["id"], id.to_string());
        assert_eq!(res.body["role"], "readonly");

        let res = app
            .send(req(format!("Bearer {}", fx("expired_token"))))
            .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            res.body["message"],
            "Your session has expired. Please log in again"
        );
        let res = app.send(req("Bearer not-a-token".to_owned())).await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);

        // A valid token for a deleted user is anonymous.
        users::Entity::delete_by_id(DbUuid(id))
            .exec(app.state.db.conn())
            .await
            .unwrap();
        let res = app.send(req(format!("Bearer {}", fx("token")))).await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            res.body["message"],
            "You must be logged in to access this resource"
        );
    }
}

/// A database error while resolving a cookie, bearer or API key is a 500
/// (Elixir raises), never an anonymous request.
#[tokio::test]
async fn database_error_while_resolving_credentials_is_500() {
    use sea_orm::ConnectionTrait as _;
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.create_user("alice", Role::User, "password1").await;
        let cookie = app.session_for("alice", "password1").await;
        let (_, key) = insert_api_key(&app, user, true, false, None).await;
        let conn = app.state.db.conn();

        conn.execute_unprepared("ALTER TABLE users RENAME TO users_moved")
            .await
            .unwrap();
        let res = app.get("/api/v1/accounts/me", Some(&cookie)).await;
        assert_error(
            &res,
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal error",
        );
        let token = cookie.split_once('=').unwrap().1;
        let req = Request::get("/api/v1/accounts/me")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let res = app.send(req).await;
        assert_eq!(
            res.status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{}",
            res.body
        );
        conn.execute_unprepared("ALTER TABLE users_moved RENAME TO users")
            .await
            .unwrap();

        conn.execute_unprepared("ALTER TABLE api_keys RENAME TO api_keys_moved")
            .await
            .unwrap();
        let req = Request::get("/api/v1/accounts/me")
            .header("x-api-key", &key)
            .body(Body::empty())
            .unwrap();
        let res = app.send(req).await;
        assert_eq!(
            res.status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{}",
            res.body
        );
        conn.execute_unprepared("ALTER TABLE api_keys_moved RENAME TO api_keys")
            .await
            .unwrap();

        let res = app.get("/api/v1/accounts/me", Some(&cookie)).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    }
}

// --- browser routes --------------------------------------------------------------

/// A form post from the server's own page (`Origin` is the configured
/// public origin, `http://localhost:4000`).
fn form(uri: &str, body: &str) -> Request<Body> {
    form_with(uri, body, &[("origin", "http://localhost:4000")])
}

fn form_with(uri: &str, body: &str, headers: &[(&str, &str)]) -> Request<Body> {
    let mut req =
        Request::post(uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    req.body(Body::from(body.to_owned())).unwrap()
}

#[tokio::test]
async fn form_login_refuses_cross_site_posts() {
    for backend in backends() {
        let app = App::new(backend).await;
        app.create_user("alice", Role::User, "password1").await;
        let body = "user%5Busername%5D=alice&user%5Bpassword%5D=password1";
        let refused: &[&[(&str, &str)]] = &[
            &[("sec-fetch-site", "cross-site")],
            &[("sec-fetch-site", "same-site")],
            // Sec-Fetch-Site wins over a matching Origin.
            &[
                ("sec-fetch-site", "cross-site"),
                ("origin", "http://localhost:4000"),
            ],
            &[("origin", "https://evil.example")],
            &[("origin", "null")],
            &[("origin", "http://localhost:4000.evil.example")],
            &[("referer", "https://evil.example/login")],
            &[("referer", "http://localhost:4000.evil.example/")],
            &[("host", "mydia.lan"), ("origin", "http://evil.example")],
            &[],
        ];
        for headers in refused {
            let res = app
                .send(form_with("/auth/local/login", body, headers))
                .await;
            assert_eq!(res.status, StatusCode::FOUND, "{headers:?}");
            assert_eq!(
                res.location(),
                "/auth/login?error=invalid_request",
                "{headers:?}"
            );
            assert!(res.set_cookie("mydia_session").is_none(), "{headers:?}");
        }
        let allowed: &[&[(&str, &str)]] = &[
            &[("sec-fetch-site", "same-origin")],
            &[("sec-fetch-site", "none")],
            &[("origin", "http://localhost:4000")],
            &[
                ("host", "mydia.lan:8080"),
                ("origin", "http://mydia.lan:8080"),
            ],
            &[("host", "mydia.lan"), ("origin", "https://mydia.lan")],
            &[("referer", "http://localhost:4000/auth/login")],
            &[
                ("host", "mydia.lan"),
                ("referer", "http://mydia.lan/auth/login?x=1"),
            ],
        ];
        for headers in allowed {
            let res = app
                .send(form_with("/auth/local/login", body, headers))
                .await;
            assert_eq!(res.status, StatusCode::FOUND, "{headers:?}");
            assert_eq!(res.location(), "/", "{headers:?}");
            assert!(res.cookie("mydia_session").is_some(), "{headers:?}");
        }
    }
}

#[tokio::test]
async fn form_login_redirects_and_sets_cookie() {
    for backend in backends() {
        let app = App::new(backend).await;
        app.create_user("alice", Role::User, "password1").await;
        let res = app
            .send(form(
                "/auth/local/login",
                "user%5Busername%5D=alice&user%5Bpassword%5D=password1",
            ))
            .await;
        assert_eq!(res.status, StatusCode::FOUND);
        assert_eq!(res.location(), "/");
        let cookie = res.cookie("mydia_session").unwrap();
        assert_eq!(
            app.get("/api/v1/accounts/me", Some(&cookie)).await.status,
            StatusCode::OK
        );

        let res = app
            .send(form(
                "/auth/local/login",
                "user%5Busername%5D=alice&user%5Bpassword%5D=nope",
            ))
            .await;
        assert_eq!(res.status, StatusCode::FOUND);
        assert_eq!(res.location(), "/auth/login?error=invalid_credentials");
        assert!(res.cookie("mydia_session").is_none());

        // The HTML form accepts usernames only as well.
        let res = app
            .send(form(
                "/auth/local/login",
                "user%5Busername%5D=alice%40example.com&user%5Bpassword%5D=password1",
            ))
            .await;
        assert_eq!(res.status, StatusCode::FOUND);
        assert_eq!(res.location(), "/auth/login?error=invalid_credentials");
        assert!(res.cookie("mydia_session").is_none());

        let id = app.create_user("bob", Role::User, "password1").await;
        app.enable_totp(id).await;
        let res = app
            .send(form(
                "/auth/local/login",
                "user%5Busername%5D=bob&user%5Bpassword%5D=password1",
            ))
            .await;
        assert_eq!(res.status, StatusCode::FOUND);
        assert_eq!(res.location(), "/auth/login/totp");
        assert!(res.cookie("mydia_pending_2fa").is_some());
        assert!(res.cookie("mydia_session").is_none());
    }
}

/// `SessionController.totp_create/2` for a form post (`totp[code]`): the
/// pending cookie from `/auth/local/login` plus a code signs in and goes
/// home; a wrong code goes back to the code page with the error; no
/// pending sign-in goes to the login page. The login-CSRF guard applies.
#[tokio::test]
async fn form_totp_completes_sign_in_with_redirects() {
    for backend in backends() {
        let app = App::new(backend).await;
        let totp_time = fixture()["totp_time"].as_i64().unwrap();
        app.clock.set(at(totp_time));
        let id = app.create_user("bob", Role::User, "password1").await;
        app.enable_totp(id).await;
        let res = app
            .send(form(
                "/auth/local/login",
                "user%5Busername%5D=bob&user%5Bpassword%5D=password1",
            ))
            .await;
        let pending = res.cookie("mydia_pending_2fa").unwrap();
        let own = ("origin", "http://localhost:4000");

        // No pending sign-in.
        let res = app
            .send(form("/auth/login/totp", "totp%5Bcode%5D=123456"))
            .await;
        assert_eq!(res.status, StatusCode::FOUND, "{backend:?}");
        assert_eq!(res.location(), "/auth/login");
        // Cross-site.
        let res = app
            .send(form_with(
                "/auth/login/totp",
                &format!("totp%5Bcode%5D={}", fx("totp_code")),
                &[("cookie", &pending), ("origin", "https://evil.example")],
            ))
            .await;
        assert_eq!(res.location(), "/auth/login?error=invalid_request");
        assert!(res.cookie("mydia_session").is_none());
        // Wrong code.
        let res = app
            .send(form_with(
                "/auth/login/totp",
                "totp%5Bcode%5D=000000",
                &[("cookie", &pending), own],
            ))
            .await;
        assert_eq!(res.status, StatusCode::FOUND);
        assert_eq!(res.location(), "/auth/login/totp?error=invalid_code");
        assert!(res.cookie("mydia_session").is_none());
        // The right code.
        let res = app
            .send(form_with(
                "/auth/login/totp",
                &format!("totp%5Bcode%5D={}", fx("totp_code")),
                &[("cookie", &pending), own],
            ))
            .await;
        assert_eq!(res.status, StatusCode::FOUND, "{backend:?}");
        assert_eq!(res.location(), "/");
        let session = res.cookie("mydia_session").unwrap();
        assert!(
            res.set_cookie("mydia_pending_2fa")
                .is_some_and(|c| c.contains("Max-Age=0"))
        );
        assert_eq!(
            app.get("/api/v1/accounts/me", Some(&session)).await.status,
            StatusCode::OK
        );
        // The pending token expires after 300 s.
        app.clock.advance(TimeDelta::seconds(303));
        let res = app
            .send(form_with(
                "/auth/login/totp",
                "totp%5Bcode%5D=123456",
                &[("cookie", &pending), own],
            ))
            .await;
        assert_eq!(res.location(), "/auth/login?error=sign_in_expired");
    }
}

/// Elixir serves the login page at `GET /auth/local/login` too.
#[tokio::test]
async fn get_local_login_goes_to_the_login_page() {
    for backend in backends() {
        let app = App::new(backend).await;
        let res = app.get("/auth/local/login", None).await;
        assert_eq!(res.status, StatusCode::FOUND, "{backend:?}");
        assert_eq!(res.location(), "/auth/login");
        let res = app.get("/auth/local/login?next=%2Fmovies", None).await;
        assert_eq!(res.location(), "/auth/login?next=%2Fmovies");
    }
}

#[tokio::test]
async fn auto_login_sets_cookie_from_token() {
    for backend in backends() {
        let app = App::new(backend).await;
        app.create_user("alice", Role::User, "password1").await;
        let session = app.session_for("alice", "password1").await;
        let token = session.trim_start_matches("mydia_session=").to_owned();

        let res = app
            .get(&format!("/auth/auto-login?token={token}"), None)
            .await;
        assert_eq!(res.status, StatusCode::FOUND);
        assert_eq!(res.location(), "/");
        assert_eq!(res.cookie("mydia_session").unwrap(), session);

        let res = app.get("/auth/auto-login?token=garbage", None).await;
        assert_eq!(res.status, StatusCode::FOUND);
        assert_eq!(res.location(), "/?error=invalid_token");
        assert!(res.cookie("mydia_session").is_none());

        let res = app.get("/auth/auto-login", None).await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST);

        // /preferences moved to /profile.
        let res = app.get("/preferences", Some(&session)).await;
        assert_eq!(res.status, StatusCode::FOUND);
        assert_eq!(res.location(), "/profile");
        let res = app.get("/preferences", None).await;
        assert_eq!(res.status, StatusCode::FOUND);
        assert_eq!(res.location(), "/auth/login");
    }
}

#[tokio::test]
async fn logout_clears_cookie() {
    for backend in backends() {
        let app = App::new(backend).await;
        app.create_user("alice", Role::User, "password1").await;
        let session = app.session_for("alice", "password1").await;

        let res = app.get("/auth/logout", Some(&session)).await;
        assert_eq!(res.status, StatusCode::FOUND);
        assert_eq!(res.location(), "/");
        for name in ["mydia_session", "mydia_pending_2fa"] {
            let set = res.set_cookie(name).unwrap();
            assert!(set.contains("Max-Age=0"), "{set}");
            assert!(res.cookie(name).is_none(), "{set}");
        }

        let res = app
            .json(
                "DELETE",
                "/api/v1/accounts/session",
                json!({}),
                Some(&session),
            )
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
        let set = res.set_cookie("mydia_session").unwrap();
        assert!(set.contains("Max-Age=0"), "{set}");
    }
}

// --- me ------------------------------------------------------------------------

#[tokio::test]
async fn me_updates_profile_password_and_preferences() {
    for backend in backends() {
        let app = App::new(backend).await;
        app.create_user("alice", Role::User, "password1").await;
        let session = app.session_for("alice", "password1").await;

        assert_eq!(
            app.get("/api/v1/accounts/me", None).await.status,
            StatusCode::UNAUTHORIZED
        );
        let res = app
            .json(
                "PATCH",
                "/api/v1/accounts/me",
                json!({"display_name": "Alice A."}),
                Some(&session),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["display_name"], "Alice A.");
        assert!(res.body["avatar_url"].is_null());
        let res = app
            .json(
                "PATCH",
                "/api/v1/accounts/me",
                json!({"avatar_url": "https://example.com/a.png"}),
                Some(&session),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["avatar_url"], "https://example.com/a.png");

        let res = app
            .json(
                "PATCH",
                "/api/v1/accounts/me/preferences",
                json!({"theme": "dark"}),
                Some(&session),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["theme"], "dark");
        let res = app
            .json(
                "PATCH",
                "/api/v1/accounts/me/preferences",
                json!({"theme": "neon"}),
                Some(&session),
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);

        let res = app
            .json(
                "POST",
                "/api/v1/accounts/me/password",
                json!({
                    "current_password": "password1",
                    "password": "password2",
                    "password_confirmation": "password2",
                }),
                Some(&session),
            )
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT, "{}", res.body);
        assert_eq!(app.login("alice", "password2").await.status, StatusCode::OK);

        // Cookie writes need the CSRF header.
        let req = Request::patch("/api/v1/accounts/me")
            .header(header::COOKIE, &session)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"display_name": "x"}).to_string()))
            .unwrap();
        assert_eq!(app.send(req).await.status, StatusCode::FORBIDDEN);
    }
}

// --- calendar feed -----------------------------------------------------------------

#[tokio::test]
async fn calendar_feed_url_uses_the_request_origin() {
    for backend in backends() {
        let app = App::new(backend).await;
        app.create_user("alice", Role::User, "password1").await;
        let session = app.session_for("alice", "password1").await;
        for (headers, origin) in [
            (
                &[("host", "192.168.1.5:4000")][..],
                "http://192.168.1.5:4000",
            ),
            (
                &[("host", "mydia.lan"), ("x-forwarded-proto", "https")][..],
                "https://mydia.lan",
            ),
        ] {
            let mut req = Request::post("/api/v1/accounts/me/calendar-feed")
                .header(header::COOKIE, &session)
                .header("x-mydia-csrf", "1");
            for (name, value) in headers {
                req = req.header(*name, *value);
            }
            let res = app.send(req.body(Body::empty()).unwrap()).await;
            assert_eq!(res.status, StatusCode::OK, "{}", res.body);
            let url = res.body["url"].as_str().unwrap();
            assert!(
                url.starts_with(&format!("{origin}/calendar/feed/")),
                "{url}"
            );
            assert!(url.strip_suffix(".ics").is_some(), "{url}");
        }
    }
}

#[tokio::test]
async fn calendar_feed_token_resolves_principal_and_regenerate_invalidates_old() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.create_user("alice", Role::User, "password1").await;
        let session = app.session_for("alice", "password1").await;
        let auth = app.state.services.get::<dyn Authenticator>().unwrap();
        let ip = "10.0.0.1".parse().unwrap();

        let res = app
            .get("/api/v1/accounts/me/calendar-feed", Some(&session))
            .await;
        assert_eq!(res.body, json!({"enabled": false}));

        let res = app
            .json(
                "POST",
                "/api/v1/accounts/me/calendar-feed",
                json!({}),
                Some(&session),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let url = res.body["url"].as_str().unwrap().to_owned();
        let prefix = "http://localhost:4000/calendar/feed/";
        assert!(
            url.starts_with(prefix) && url.strip_suffix(".ics").is_some(),
            "{url}"
        );
        let token = url[prefix.len()..url.len() - 4].to_owned();
        assert_eq!(token.len(), 43);

        let res = app
            .get("/api/v1/accounts/me/calendar-feed", Some(&session))
            .await;
        assert_eq!(res.body, json!({"enabled": true}));

        for presented in [token.clone(), format!("{token}.ics")] {
            let p = auth.calendar_feed(&presented, ip).await.unwrap().unwrap();
            assert_eq!(p.user_id, user);
            assert_eq!(p.method, AuthMethod::CalendarFeed);
        }

        let res = app
            .json(
                "POST",
                "/api/v1/accounts/me/calendar-feed",
                json!({}),
                Some(&session),
            )
            .await;
        let new_url = res.body["url"].as_str().unwrap();
        assert_ne!(new_url, url);
        assert!(auth.calendar_feed(&token, ip).await.unwrap().is_none());
        let new_token = &new_url[prefix.len()..new_url.len() - 4];
        assert!(auth.calendar_feed(new_token, ip).await.unwrap().is_some());

        let res = app
            .json(
                "DELETE",
                "/api/v1/accounts/me/calendar-feed",
                json!({}),
                Some(&session),
            )
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
        assert!(auth.calendar_feed(new_token, ip).await.unwrap().is_none());

        // 10 bad tokens per IP per hour; a valid token is always served.
        let other: std::net::IpAddr = "10.0.0.2".parse().unwrap();
        for _ in 0..10 {
            assert!(auth.calendar_feed("bad", other).await.unwrap().is_none());
        }
        assert_eq!(
            auth.calendar_feed("bad", other).await.unwrap_err(),
            mydia_http::auth::AuthFailure::RateLimited
        );
        let res = app
            .json(
                "POST",
                "/api/v1/accounts/me/calendar-feed",
                json!({}),
                Some(&session),
            )
            .await;
        let url = res.body["url"].as_str().unwrap();
        assert!(
            auth.calendar_feed(&url[prefix.len()..], other)
                .await
                .unwrap()
                .is_some()
        );
    }
}

// --- time zone -----------------------------------------------------------------------

/// The principal's zone is `TimeDisplay`'s: the user's preference when it
/// parses, else the instance zone from `TZ`, else UTC.
#[tokio::test]
async fn principal_time_zone_falls_back_to_the_instance_zone() {
    for backend in backends() {
        for (tz, instance) in [
            (Some("America/New_York"), "America/New_York"),
            (Some("not a zone"), "Etc/UTC"),
            (None, "Etc/UTC"),
        ] {
            let env: Vec<(&str, &str)> = tz.map(|tz| ("TZ", tz)).into_iter().collect();
            let app = App::with_env(backend, &env).await;
            let user = app.create_user("alice", Role::User, "password1").await;
            let session = app.session_for("alice", "password1").await;
            let zone = || async {
                app.state
                    .services
                    .get::<dyn Authenticator>()
                    .unwrap()
                    .authenticate(&mydia_http::auth::Credentials {
                        session: Some(session.trim_start_matches("mydia_session=").to_owned()),
                        bearer: None,
                        api_key: None,
                        ip: "127.0.0.1".parse().unwrap(),
                    })
                    .await
                    .unwrap()
                    .unwrap()
                    .time_zone
            };
            assert_eq!(
                zone().await.as_deref(),
                Some(instance),
                "{backend:?} {tz:?}"
            );
            app.accounts()
                .update_preferences(
                    user,
                    json!({"time_zone": "Asia/Tokyo"})
                        .as_object()
                        .unwrap()
                        .clone(),
                )
                .await
                .unwrap();
            assert_eq!(zone().await.as_deref(), Some("Asia/Tokyo"));
        }
    }
}

/// A borrowed session cannot be used to guess the current password.
#[tokio::test]
async fn password_change_is_throttled() {
    for backend in backends() {
        let app = App::new(backend).await;
        let password = Uuid::new_v4().to_string();
        app.create_user("alice", Role::User, &password).await;
        let session = app.session_for("alice", &password).await;
        let change = async |current: &str| {
            app.json(
                "POST",
                "/api/v1/accounts/me/password",
                json!({
                    "current_password": current,
                    "password": "password2",
                    "password_confirmation": "password2",
                }),
                Some(&session),
            )
            .await
            .status
        };
        for _ in 0..10 {
            assert_eq!(change("wrong").await, StatusCode::UNPROCESSABLE_ENTITY);
        }
        // Even the right one, until the window passes.
        assert_eq!(change(&password).await, StatusCode::TOO_MANY_REQUESTS);
    }
}
