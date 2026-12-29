//! The `settings` slice's general settings, legacy `/api/v1/config` API and
//! `/admin/config` redirects, through the full app (every slice, as booted)
//! on every backend. Here rather than in `mydia-settings` because it needs
//! `accounts` to sign in and every slice's setting definitions.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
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
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use mydia_settings::ConfigReloaded;
use mydia_settings::entities::config_settings;
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, Set};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
}

struct Resp {
    status: StatusCode,
    body: Value,
    location: Option<String>,
    cookie: Option<String>,
}

impl App {
    async fn new(backend: mydia_db::Backend, extra_env: &[(&str, &str)]) -> App {
        Self::with_rows(backend, extra_env, &[]).await.0
    }

    /// Boots with `rows` (`key`, `value`) already stored, returning their ids.
    async fn with_rows(
        backend: mydia_db::Backend,
        extra_env: &[(&str, &str)],
        rows: &[(&str, &str)],
    ) -> (App, Vec<Uuid>) {
        let test_db = TestDb::migrated(backend).await;
        let mut ids = Vec::new();
        for (key, value) in rows {
            ids.push(insert(test_db.db(), key, value, "server").await);
        }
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
        (
            App {
                router,
                state,
                _db: test_db,
            },
            ids,
        )
    }

    async fn send(&self, req: Request<Body>) -> Resp {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let location = res
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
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
            location,
            cookie,
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>, cookie: &str) -> Resp {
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
        self.send(req.body(body).unwrap()).await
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
        let res = self
            .call(
                "POST",
                "/api/v1/accounts/session",
                Some(json!({"username": username, "password": "password1"})),
                "",
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        res.cookie.unwrap()
    }

    async fn admin(&self) -> String {
        self.session("admin", Role::Admin).await
    }

    async fn insert_row(&self, key: &str, value: &str, category: &str) -> Uuid {
        insert(&self.state.db, key, value, category).await
    }

    async fn row_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = config_settings::Entity::find()
            .all(self.state.db.conn())
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.key)
            .collect();
        keys.sort();
        keys
    }
}

async fn insert(db: &Db, key: &str, value: &str, category: &str) -> Uuid {
    let id = Uuid::new_v4();
    let now = UtcSeconds::new(DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap());
    config_settings::ActiveModel {
        id: Set(DbUuid(id)),
        key: Set(key.to_owned()),
        value: Set(Some(value.to_owned())),
        category: Set(category.to_owned()),
        description: Set(None),
        updated_by_id: Set(None),
        inserted_at: Set(now),
        updated_at: Set(now),
    }
    .insert(db.conn())
    .await
    .unwrap();
    id
}

fn row<'a>(general: &'a Value, key: &str) -> &'a Value {
    general["categories"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| c["rows"].as_array().unwrap())
        .find(|r| r["key"] == key)
        .unwrap_or_else(|| panic!("no row {key} in {general}"))
}

#[tokio::test]
async fn general_lists_categories_with_sources() {
    for backend in backends() {
        let app = App::new(backend, &[("PORT", "4123")]).await;
        let cookie = app.admin().await;
        let res = app
            .call("GET", "/api/v1/settings/general", None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);

        let names: Vec<&str> = res.body["categories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Server") && names.contains(&"Authentication"));

        let port = row(&res.body, "server.port");
        assert_eq!(port["value"], 4123, "{backend:?}");
        assert_eq!(port["source"], "environment_variable");
        assert_eq!(port["editable"], false);
        assert_eq!(port["kind"], "int");
        assert_eq!(port["secret"], false);

        let host = row(&res.body, "server.host");
        assert_eq!(host["value"], "0.0.0.0");
        assert_eq!(host["source"], "default");
        assert_eq!(host["editable"], false);

        let url_host = row(&res.body, "server.url_host");
        assert_eq!(url_host["editable"], true);

        let local = row(&res.body, "auth.local_enabled");
        assert_eq!(local["value"], true);
        assert_eq!(local["kind"], "bool");

        let role = row(&res.body, "auth.oidc_default_role");
        assert_eq!(role["kind"], "select");
        assert_eq!(role["options"], json!(["guest", "readonly", "user"]));
        assert_eq!(role["value"], "guest");

        let db_path = row(&res.body, "database.path");
        assert_eq!(db_path["editable"], false);

        let locale = row(&res.body, "ui.default_locale");
        assert_eq!(locale["value"], "en");
        assert_eq!(res.body["invalid"], json!([]));

        // The Streaming section's hardware row: the streaming slice's probe
        // has not run in a test, so this is its software answer.
        let hwaccel = &res.body["hwaccel"];
        assert_eq!(hwaccel["backend"], Value::Null, "{backend:?}");
        assert_eq!(hwaccel["decode_profiles"], json!([]));
        assert!(hwaccel["reason"].is_string(), "{hwaccel}");
    }
}

/// The `FlareSolverr` dialog edits keys the general page does not list.
#[tokio::test]
async fn one_setting_is_shown_with_its_effective_value_and_source() {
    for backend in backends() {
        let app = App::new(backend, &[("FLARESOLVERR_ENABLED", "true")]).await;
        let cookie = app.admin().await;
        let get = async |key: &str, cookie: &str| {
            app.call(
                "GET",
                &format!("/api/v1/settings/general/{key}"),
                None,
                cookie,
            )
            .await
        };
        let enabled = get("flaresolverr.enabled", &cookie).await;
        assert_eq!(enabled.status, StatusCode::OK);
        assert_eq!(enabled.body["value"], json!(true));
        assert_eq!(enabled.body["source"], "environment_variable");
        let timeout = get("flaresolverr.timeout", &cookie).await;
        assert_eq!(timeout.body["value"], json!(60000));
        assert_eq!(timeout.body["source"], "default");

        let unknown = get("no.such_key", &cookie).await;
        assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
        let viewer = app.session("viewer", Role::User).await;
        let refused = get("flaresolverr.enabled", &viewer).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN);
    }
}

/// The listener is fixed at boot, so a stored port or address never applies:
/// the page shows what the server listens on and refuses to store another.
#[tokio::test]
async fn listener_settings_are_read_only_and_ignore_stored_rows() {
    for backend in backends() {
        let app = App::new(
            backend,
            &[("LISTEN_ADDRESS", "127.0.0.1"), ("HOST", "10.0.0.9")],
        )
        .await;
        let cookie = app.admin().await;
        app.insert_row("server.port", "5000", "server").await;
        app.insert_row("server.host", "10.0.0.1", "server").await;
        // The write reloads the config, so the rows above are read.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/server.url_host",
                Some(json!({"value": "media.example"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);

        let general = app
            .call("GET", "/api/v1/settings/general", None, &cookie)
            .await;
        let port = row(&general.body, "server.port");
        assert_eq!(
            (&port["value"], &port["source"], &port["editable"]),
            (&json!(4000), &json!("default"), &json!(false)),
            "{backend:?}"
        );
        let host = row(&general.body, "server.host");
        assert_eq!(
            (&host["value"], &host["source"], &host["editable"]),
            (
                &json!("127.0.0.1"),
                &json!("environment_variable"),
                &json!(false)
            ),
            "{backend:?}"
        );
        let server: mydia_config::ServerConfig = app.state.config.current().section().unwrap();
        assert_eq!(server.port, 4000, "links use the real port, {backend:?}");

        // The leftover rows are listed for removal.
        let invalid: Vec<&str> = general.body["invalid"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["reason"].as_str().unwrap())
            .collect();
        assert_eq!(
            invalid,
            [
                "server.host: set via the LISTEN_ADDRESS environment variable, not the database",
                "server.port: set via the PORT environment variable, not the database",
            ],
            "{backend:?}"
        );

        for key in ["server.port", "server.host"] {
            let res = app
                .call(
                    "PUT",
                    &format!("/api/v1/settings/general/{key}"),
                    Some(json!({"value": "5001"})),
                    &cookie,
                )
                .await;
            assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{key}");
        }
    }
}

#[tokio::test]
async fn put_rejects_env_controlled_key_with_elixir_message() {
    for backend in backends() {
        let app = App::new(backend, &[("PORT", "4123")]).await;
        let cookie = app.admin().await;
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/server.port",
                Some(json!({"value": "5000"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(
            res.body["error"]["message"],
            "server.port: set via the PORT environment variable, not the database"
        );
        assert_eq!(app.row_keys().await, Vec::<String>::new());

        // Read-only keys name their variable even when it is unset.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/database.pool_size",
                Some(json!({"value": "7"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            res.body["error"]["message"],
            "database.pool_size: set via the POOL_SIZE environment variable, not the database"
        );

        // Invalid values and unknown keys.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/server.url_host",
                Some(json!({"value": ""})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "a string may be blank");
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/auth.oidc_default_role",
                Some(json!({"value": "admin"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/no.such_key",
                Some(json!({"value": "x"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            res.body["error"]["message"],
            "no.such_key: unknown configuration key"
        );

        // `vpn.provider` is registered now that the vpn slice is ported
        // (Elixir's `Schema.Vpn`); `determine_category` still files it
        // under `general`.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/vpn.provider",
                Some(json!({"value": "mullvad"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);

        // The provider and type are checked against Elixir's provider table.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/vpn.provider",
                Some(json!({"value": "x"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert!(
            res.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("is not a supported provider"),
            "{}",
            res.body
        );
        let res = app
            .call(
                "PUT",
                "/api/v1/config/vpn.type",
                Some(json!({"value": "ipsec"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(res.body["error"], "Validation failed");
        assert!(
            res.body["details"]["value"][0]
                .as_str()
                .unwrap()
                .contains("is not available for Mullvad"),
            "{}",
            res.body
        );
    }
}

#[tokio::test]
async fn auth_settings_cannot_lock_everyone_out() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.admin().await;

        // Turning local auth off while OIDC is off is rejected before any
        // row is stored.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/auth.local_enabled",
                Some(json!({"value": "false"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert!(
            res.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("at least one authentication method (local or OIDC) must be enabled"),
            "{}",
            res.body
        );

        // Enabling OIDC without credentials is rejected too.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/auth.oidc_enabled",
                Some(json!({"value": "true"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        let msg = res.body["error"]["message"].as_str().unwrap();
        assert!(msg.contains("auth.oidc_client_id"), "{msg}");
        assert!(msg.contains("auth.oidc_client_secret"), "{msg}");
        assert!(
            msg.contains("either oidc_issuer or oidc_discovery_document_uri must be provided when OIDC is enabled"),
            "{msg}"
        );
        assert_eq!(app.row_keys().await, Vec::<String>::new());

        // The legacy API applies the same rule.
        let res = app
            .call(
                "PUT",
                "/api/v1/config/auth.oidc_enabled",
                Some(json!({"value": "true"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(res.body["error"], "Validation failed");
        assert!(res.body["details"]["value"][0].is_string());
        assert_eq!(app.row_keys().await, Vec::<String>::new());

        // With credentials stored, enabling OIDC and turning local off are
        // accepted in order.
        for (key, value) in [
            ("auth.oidc_issuer", "https://issuer.example.test"),
            ("auth.oidc_client_id", "mydia-client"),
            ("auth.oidc_client_secret", "secret"),
            ("auth.oidc_enabled", "true"),
            ("auth.local_enabled", "false"),
        ] {
            let res = app
                .call(
                    "PUT",
                    &format!("/api/v1/settings/general/{key}"),
                    Some(json!({"value": value})),
                    &cookie,
                )
                .await;
            assert_eq!(res.status, StatusCode::OK, "{key}: {}", res.body);
        }

        // Deleting the OIDC secret row while OIDC is enabled is refused.
        let res = app
            .call(
                "DELETE",
                "/api/v1/config/auth.oidc_client_secret",
                None,
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert!(
            app.row_keys()
                .await
                .contains(&"auth.oidc_client_secret".to_owned())
        );
    }
}

#[tokio::test]
async fn put_reloads_config() {
    for backend in backends() {
        // A valid merged auth config: OIDC is enabled and configured so
        // turning local sign-in off does not lock everyone out.
        let (app, _) = App::with_rows(
            backend,
            &[],
            &[
                ("auth.oidc_enabled", "true"),
                ("auth.oidc_issuer", "https://issuer.example.test"),
                ("auth.oidc_client_id", "mydia-client"),
                ("auth.oidc_client_secret", "secret"),
            ],
        )
        .await;
        let cookie = app.admin().await;
        let mut events = app.state.events.subscribe::<ConfigReloaded>();
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/auth.local_enabled",
                Some(json!({"value": "false"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["key"], "auth.local_enabled");
        assert_eq!(res.body["value"], false);
        assert_eq!(res.body["source"], "database");
        assert_eq!(events.try_recv().unwrap().key, "auth.local_enabled");

        let res = app
            .call("GET", "/api/v1/accounts/bootstrap", None, "")
            .await;
        assert_eq!(res.body["local_enabled"], false, "{backend:?}");

        // The same value again is a no-op: no write, no event.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/auth.local_enabled",
                Some(json!({"value": "0"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert!(events.try_recv().is_err());

        // crash_reporting.enabled stays editable with its variable set, and
        // a stored row wins over it.
        let app = App::new(backend, &[("CRASH_REPORTING_ENABLED", "true")]).await;
        let cookie = app.admin().await;
        let general = app
            .call("GET", "/api/v1/settings/general", None, &cookie)
            .await;
        let crash = row(&general.body, "crash_reporting.enabled");
        assert_eq!(
            (&crash["value"], &crash["source"], &crash["editable"]),
            (&json!(true), &json!("environment_variable"), &json!(true))
        );
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/crash_reporting.enabled",
                Some(json!({"value": "false"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(
            (&res.body["value"], &res.body["source"]),
            (&json!(false), &json!("database"))
        );
        let stored = config_settings::Entity::find()
            .all(app.state.db.conn())
            .await
            .unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].category, "crash_reporting");
        assert_eq!(stored[0].value.as_deref(), Some("false"));
    }
}

#[tokio::test]
async fn unknown_elixir_rows_are_left_alone() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.admin().await;
        app.insert_row("vpn.provider", "mullvad", "vpn").await;
        app.insert_row("vpn.something_new", "!!not valid anything!!", "vpn")
            .await;

        let general = app
            .call("GET", "/api/v1/settings/general", None, &cookie)
            .await;
        assert_eq!(general.body["invalid"], json!([]), "{backend:?}");
        let legacy = app.call("GET", "/api/v1/config", None, &cookie).await;
        assert_eq!(legacy.status, StatusCode::OK);
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/server.url_host",
                Some(json!({"value": "127.0.0.1"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let res = app
            .call("DELETE", "/api/v1/config/server.url_host", None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        // Registered now, so the delete removes the row and reloads; only
        // the unknown Elixir row is left alone.
        let res = app
            .call("DELETE", "/api/v1/config/vpn.provider", None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["key"], "vpn.provider");

        assert_eq!(app.row_keys().await, vec!["vpn.something_new".to_owned()]);
        let config = app.state.config.current();
        let rows = config.overlay_rows();
        assert!(!rows.contains_key("vpn.provider"), "{backend:?}: {rows:?}");
        assert!(rows.contains_key("vpn.something_new"));
    }
}

#[tokio::test]
async fn invalid_registered_row_is_listed_and_deletable() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.admin().await;
        let id = app.insert_row("server.port", "abc", "server").await;
        app.insert_row("vpn.provider", "abc", "vpn").await;

        let general = app
            .call("GET", "/api/v1/settings/general", None, &cookie)
            .await;
        let invalid = general.body["invalid"].as_array().unwrap();
        assert_eq!(invalid.len(), 1, "{backend:?}: {invalid:?}");
        assert_eq!(invalid[0]["id"], id.to_string());
        assert_eq!(invalid[0]["key"], "server.port");
        assert!(
            invalid[0]["reason"]
                .as_str()
                .unwrap()
                .starts_with("server.port: "),
            "{}",
            invalid[0]["reason"]
        );

        // A valid row is not deletable through this endpoint, nor an unknown one.
        let other = app
            .insert_row("server.url_host", "h.example", "server")
            .await;
        for missing in [other, Uuid::new_v4()] {
            let res = app
                .call(
                    "DELETE",
                    &format!("/api/v1/settings/invalid/{missing}"),
                    None,
                    &cookie,
                )
                .await;
            assert_eq!(res.status, StatusCode::NOT_FOUND);
        }

        let res = app
            .call(
                "DELETE",
                &format!("/api/v1/settings/invalid/{id}"),
                None,
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT, "{}", res.body);
        assert_eq!(
            app.row_keys().await,
            vec!["server.url_host".to_owned(), "vpn.provider".to_owned()]
        );
        let general = app
            .call("GET", "/api/v1/settings/general", None, &cookie)
            .await;
        assert_eq!(general.body["invalid"], json!([]));
        assert_eq!(row(&general.body, "server.url_host")["value"], "h.example");
    }
}

#[tokio::test]
async fn vpn_settings_store_trimmed_and_lowercased_values() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.admin().await;

        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/vpn.provider",
                Some(json!({"value": "  Mullvad  "})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}: {}", res.body);
        assert_eq!(res.body["value"], "mullvad", "{backend:?}: {}", res.body);
        assert_eq!(res.body["source"], "database");

        let res = app
            .call(
                "PUT",
                "/api/v1/config/vpn.type",
                Some(json!({"value": " WireGuard "})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}: {}", res.body);
        assert_eq!(res.body["data"]["value"], "wireguard");

        let stored: HashMap<String, String> = config_settings::Entity::find()
            .all(app.state.db.conn())
            .await
            .unwrap()
            .into_iter()
            .filter_map(|r| r.value.map(|v| (r.key, v)))
            .collect();
        assert_eq!(
            (
                stored.get("vpn.provider").map(String::as_str),
                stored.get("vpn.type").map(String::as_str)
            ),
            (Some("mullvad"), Some("wireguard")),
            "{backend:?}: {stored:?}"
        );

        let general = app
            .call("GET", "/api/v1/settings/general", None, &cookie)
            .await;
        assert_eq!(row(&general.body, "vpn.provider")["value"], "mullvad");
        assert_eq!(row(&general.body, "vpn.type")["value"], "wireguard");
    }
}

#[tokio::test]
async fn vpn_deletes_run_the_same_validation() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.admin().await;
        for (key, value) in [
            ("vpn.provider", "mullvad"),
            ("vpn.type", "wireguard"),
            ("vpn.wireguard_private_key", "wg-key"),
            ("vpn.wireguard_addresses", "10.0.0.2/32"),
            ("vpn.enabled", "true"),
        ] {
            let res = app
                .call(
                    "PUT",
                    &format!("/api/v1/settings/general/{key}"),
                    Some(json!({"value": value})),
                    &cookie,
                )
                .await;
            assert_eq!(
                res.status,
                StatusCode::OK,
                "{backend:?} {key}: {}",
                res.body
            );
        }

        // Removing the credential the enabled WireGuard tunnel needs is
        // refused and leaves the row in place.
        let res = app
            .call(
                "DELETE",
                "/api/v1/config/vpn.wireguard_private_key",
                None,
                &cookie,
            )
            .await;
        assert_eq!(
            res.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{backend:?}: {}",
            res.body
        );
        assert_eq!(
            res.body,
            json!({"error": "Validation failed", "details": {"value": ["can't be blank"]}})
        );
        // So is removing the provider of an enabled VPN.
        let res = app
            .call("DELETE", "/api/v1/config/vpn.provider", None, &cookie)
            .await;
        assert_eq!(
            res.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{backend:?}: {}",
            res.body
        );
        assert_eq!(res.body["details"]["value"][0], "can't be blank");
        assert_eq!(
            app.row_keys().await,
            vec![
                "vpn.enabled".to_owned(),
                "vpn.provider".to_owned(),
                "vpn.type".to_owned(),
                "vpn.wireguard_addresses".to_owned(),
                "vpn.wireguard_private_key".to_owned(),
            ],
            "{backend:?}"
        );
        let config = app.state.config.current();
        let overlay = config.overlay_rows();
        assert_eq!(
            overlay.get("vpn.provider").map(String::as_str),
            Some("mullvad")
        );
        assert_eq!(
            overlay.get("vpn.wireguard_private_key").map(String::as_str),
            Some("wg-key")
        );

        // A row the validation does not need deletes normally.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/vpn.server_countries",
                Some(json!({"value": "Sweden"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}: {}", res.body);
        let res = app
            .call(
                "DELETE",
                "/api/v1/config/vpn.server_countries",
                None,
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}: {}", res.body);
        assert_eq!(res.body["key"], "vpn.server_countries");
        assert!(
            !app.row_keys()
                .await
                .contains(&"vpn.server_countries".to_owned())
        );
    }
}

#[tokio::test]
async fn legacy_config_get_put_delete_shapes() {
    for backend in backends() {
        let app = App::new(backend, &[("PORT", "4123")]).await;
        let cookie = app.admin().await;

        // Index: registered keys with a value, sorted.
        let res = app.call("GET", "/api/v1/config", None, &cookie).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let data = res.body["data"].as_array().unwrap();
        let keys: Vec<&str> = data.iter().map(|d| d["key"].as_str().unwrap()).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        assert_eq!(keys, sorted);
        assert!(
            !keys.contains(&"media.movies_path"),
            "nil values are skipped"
        );
        let port = data.iter().find(|d| d["key"] == "server.port").unwrap();
        assert_eq!(
            port,
            &json!({"key": "server.port", "source": "environment_variable", "category": null,
                    "description": null, "updated_at": null, "value": 4123})
        );

        // Show, before any row.
        let res = app
            .call("GET", "/api/v1/config/auth.local_enabled", None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(
            res.body,
            json!({"data": {"key": "auth.local_enabled", "source": "default", "default_value": true,
                            "category": "auth", "description": null, "updated_at": null,
                            "updated_by_id": null, "value": true}})
        );
        let res = app
            .call("GET", "/api/v1/config/no.such_key", None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK, "always 200");
        assert_eq!(res.body["data"]["value"], Value::Null);
        assert_eq!(res.body["data"]["category"], "general");

        // Put: validation, env, unknown key, create, update.
        for body in [json!({}), json!({"value": ""})] {
            let res = app
                .call("PUT", "/api/v1/config/server.url_host", Some(body), &cookie)
                .await;
            assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                res.body,
                json!({"error": "Validation failed", "details": {"value": ["can't be blank"]}})
            );
        }
        let res = app
            .call(
                "PUT",
                "/api/v1/config/server.port",
                Some(json!({"value": "1"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        assert_eq!(
            res.body,
            json!({"error": "Cannot update setting controlled by environment variable. \
                             Remove the environment variable to allow UI/API configuration."})
        );
        let res = app
            .call(
                "PUT",
                "/api/v1/config/vpn.provider",
                Some(json!({"value": "mullvad"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(
            res.body,
            json!({"message": "Configuration setting created successfully",
                   "data": {"key": "vpn.provider", "value": "mullvad", "category": "general",
                            "description": null, "source": "database",
                            "updated_at": "2027-01-15T08:00:00Z", "updated_by_id": null}})
        );
        let res = app
            .call(
                "PUT",
                "/api/v1/config/downloads.min_seeders",
                Some(json!({"value": "lots"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(res.body["error"], "Validation failed");
        assert!(res.body["details"]["value"][0].is_string());

        let res = app
            .call(
                "PUT",
                "/api/v1/config/server.url_host",
                Some(json!({"value": "127.0.0.1", "description": "loopback"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(
            res.body["message"],
            "Configuration setting created successfully"
        );
        let data = &res.body["data"];
        assert_eq!(data["key"], "server.url_host");
        assert_eq!(data["value"], "127.0.0.1");
        assert_eq!(data["category"], "server");
        assert_eq!(data["description"], "loopback");
        assert_eq!(data["source"], "database");
        assert_eq!(data["updated_at"], "2027-01-15T08:00:00Z");
        assert_eq!(
            data["updated_by_id"],
            Value::Null,
            "Elixir records no actor"
        );

        let res = app
            .call(
                "PUT",
                "/api/v1/config/server.url_host",
                Some(json!({"value": "0.0.0.0"})),
                &cookie,
            )
            .await;
        assert_eq!(
            res.body["message"],
            "Configuration setting updated successfully"
        );
        assert_eq!(
            res.body["data"]["description"], "loopback",
            "kept when omitted"
        );
        let res = app
            .call("GET", "/api/v1/config/server.url_host", None, &cookie)
            .await;
        assert_eq!(res.body["data"]["source"], "database");
        assert_eq!(res.body["data"]["value"], "0.0.0.0");
        assert_eq!(res.body["data"]["default_value"], "localhost");

        // Delete: the value after the reload.
        app.call(
            "PUT",
            "/api/v1/config/server.url_host",
            Some(json!({"value": "10.0.0.1"})),
            &cookie,
        )
        .await;
        let res = app
            .call("DELETE", "/api/v1/config/server.url_host", None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(
            res.body,
            json!({"message": "Database override removed, setting will use YAML config or default",
                   "key": "server.url_host", "new_value": "localhost", "new_source": "yaml_or_default"})
        );
        let res = app
            .call("DELETE", "/api/v1/config/server.url_host", None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(
            res.body,
            json!({"error": "No database override exists for this setting"})
        );
        let res = app
            .call("DELETE", "/api/v1/config/server.port", None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        assert_eq!(
            res.body,
            json!({"error": "Cannot delete setting controlled by environment variable. \
                             Remove the environment variable to allow UI/API configuration."})
        );
    }
}

/// Ruled deviation: after a legacy PUT, `GET /api/v1/config/{key}` returns
/// the new value. Elixir's legacy PUT never reloads its cached runtime
/// config, so it keeps returning the old value until a restart (the same
/// class as the DELETE `new_value` ruling).
#[tokio::test]
async fn legacy_get_after_put_returns_new_value() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.admin().await;
        let key = "/api/v1/config/media.minimum_availability";
        let res = app.call("GET", key, None, &cookie).await;
        assert_eq!(res.body["data"]["value"], "released", "{}", res.body);

        let res = app
            .call("PUT", key, Some(json!({"value": "in_cinemas"})), &cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let res = app.call("GET", key, None, &cookie).await;
        assert_eq!(res.body["data"]["source"], "database", "{}", res.body);
        assert_eq!(res.body["data"]["value"], "in_cinemas", "{}", res.body);
    }
}

/// Elixir's `ConfigController.perform_update/4` never passes `updated_by_id`:
/// a new row has none and an update keeps the stored one. Found by
/// `parity replay` (`config_put_minimum_availability`).
#[tokio::test]
async fn legacy_put_records_no_actor_like_elixir() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.admin().await;
        let put = |value: &str| json!({"value": value});

        let res = app
            .call(
                "PUT",
                "/api/v1/config/server.url_host",
                Some(put("10.0.0.1")),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["data"]["updated_by_id"], Value::Null);
        let res = app
            .call("GET", "/api/v1/config/server.url_host", None, &cookie)
            .await;
        assert_eq!(res.body["data"]["updated_by_id"], Value::Null);

        // A row saved from the settings page carries its actor; a legacy
        // update leaves it.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/server.url_host",
                Some(put("10.0.0.2")),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let res = app
            .call("GET", "/api/v1/config/server.url_host", None, &cookie)
            .await;
        let actor = res.body["data"]["updated_by_id"].clone();
        assert!(actor.is_string(), "{}", res.body);
        let res = app
            .call(
                "PUT",
                "/api/v1/config/server.url_host",
                Some(put("10.0.0.3")),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["data"]["updated_by_id"], actor);
        assert_eq!(res.body["data"]["value"], "10.0.0.3");
    }
}

/// Elixir's `Schema.Paths` direct-lookup keys are read by key, never merged
/// into the runtime config the controller flattens and reads: the index does
/// not list them, `show` has no value or default, and `delete` reports no
/// new value. Found by `parity replay` (`config_index`).
#[tokio::test]
async fn legacy_config_treats_direct_lookup_keys_like_elixir() {
    const DIRECT: [&str; 5] = [
        "crash_reporting.enabled",
        "feedback.enabled",
        "library.auto_repair_enabled",
        "library.auto_repair_threshold",
        "update_check.enabled",
    ];
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.admin().await;

        let res = app.call("GET", "/api/v1/config", None, &cookie).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let keys: Vec<&str> = res.body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["key"].as_str().unwrap())
            .collect();
        for key in DIRECT {
            assert!(!keys.contains(&key), "{key} listed: {keys:?}");
        }
        assert!(keys.contains(&"server.port"), "{keys:?}");

        for key in DIRECT {
            let res = app
                .call("GET", &format!("/api/v1/config/{key}"), None, &cookie)
                .await;
            assert_eq!(res.status, StatusCode::OK);
            assert_eq!(
                res.body,
                json!({"data": {"key": key, "source": "default", "default_value": null,
                                "category": "general", "description": null, "updated_at": null,
                                "updated_by_id": null, "value": null}}),
                "{key}"
            );
        }

        // A stored row is the source, but still no value.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/crash_reporting.enabled",
                Some(json!({"value": "true"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let res = app
            .call(
                "GET",
                "/api/v1/config/crash_reporting.enabled",
                None,
                &cookie,
            )
            .await;
        assert_eq!(res.body["data"]["source"], "database");
        assert_eq!(res.body["data"]["value"], Value::Null);
        let res = app
            .call(
                "DELETE",
                "/api/v1/config/crash_reporting.enabled",
                None,
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["new_value"], Value::Null);
        assert!(app.row_keys().await.is_empty());
    }
}

#[tokio::test]
async fn test_connection_is_501() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.admin().await;
        let res = app
            .call(
                "POST",
                "/api/v1/config/test-connection",
                Some(json!({"type": "indexer", "id": "1"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::NOT_IMPLEMENTED);
        assert_eq!(
            res.body,
            json!({"error": "Connection testing not yet implemented",
                   "hint": "Use /api/v1/downloads/clients/:id/test or /api/v1/indexers/:id/test instead"})
        );
    }
}

#[tokio::test]
async fn admin_config_redirects() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.admin().await;
        let cases = [
            ("/admin/config", "/admin/quality"),
            ("/admin/config?tab=clients", "/admin/clients"),
            ("/admin/config?tab=indexers", "/admin/indexers"),
            ("/admin/config?tab=quality", "/admin/quality"),
            ("/admin/config?tab=library", "/admin/library-paths"),
            ("/admin/config?tab=media_servers", "/admin/media-servers"),
            ("/admin/config?tab=remote_access", "/admin/remote-access"),
            ("/admin/config?tab=general", "/admin/settings"),
            ("/admin/config?tab=bogus", "/admin/quality"),
            ("/admin/config/users", "/admin/users"),
            ("/admin/config/library-paths", "/admin/library-paths"),
        ];
        for (from, to) in cases {
            let res = app.call("GET", from, None, &cookie).await;
            assert_eq!(res.status, StatusCode::MOVED_PERMANENTLY, "{from}");
            assert_eq!(res.location.as_deref(), Some(to), "{from}");
        }
        for missing in ["/admin/config/nope", "/admin/config/users/extra"] {
            let res = app.call("GET", missing, None, &cookie).await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{missing}");
        }
        let res = app.call("GET", "/admin/config?tab=clients", None, "").await;
        assert_eq!(res.status, StatusCode::FOUND);
        assert_eq!(res.location.as_deref(), Some("/auth/login"));
    }
}

#[tokio::test]
async fn non_admin_is_403() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.session("bob", Role::User).await;
        let id = Uuid::new_v4();
        let routes: Vec<(&str, String, Option<Value>)> = vec![
            ("GET", "/api/v1/settings/general".into(), None),
            (
                "PUT",
                "/api/v1/settings/general/server.url_host".into(),
                Some(json!({"value": "x"})),
            ),
            ("DELETE", format!("/api/v1/settings/invalid/{id}"), None),
            ("GET", "/api/v1/config".into(), None),
            ("GET", "/api/v1/config/server.url_host".into(), None),
            (
                "PUT",
                "/api/v1/config/server.url_host".into(),
                Some(json!({"value": "x"})),
            ),
            ("DELETE", "/api/v1/config/server.url_host".into(), None),
            ("POST", "/api/v1/config/test-connection".into(), None),
            ("GET", "/admin/config".into(), None),
            ("GET", "/admin/config/users".into(), None),
        ];
        for (method, path, body) in routes {
            let res = app.call(method, &path, body, &cookie).await;
            assert_eq!(res.status, StatusCode::FORBIDDEN, "{method} {path}");
            assert_eq!(res.body["error"], "Forbidden", "{method} {path}");
        }
    }
}

#[tokio::test]
async fn boots_with_an_unusable_row_and_deletes_it() {
    for backend in backends() {
        // Elixir skips such a row; so must boot (accounts resolves the
        // server section in `provide`) and every later reload.
        let (app, ids) = App::with_rows(backend, &[], &[("server.port", "abc")]).await;
        let cookie = app.admin().await;
        let general = app
            .call("GET", "/api/v1/settings/general", None, &cookie)
            .await;
        assert_eq!(general.status, StatusCode::OK);
        let invalid = general.body["invalid"].as_array().unwrap();
        assert_eq!(invalid.len(), 1, "{backend:?}");
        assert_eq!(invalid[0]["id"], ids[0].to_string());

        // Writes succeed while the bad row exists, and reload.
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/server.url_host",
                Some(json!({"value": "127.0.0.1"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["value"], "127.0.0.1");
        let res = app
            .call(
                "PUT",
                "/api/v1/config/server.url_host",
                Some(json!({"value": "media.example"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let server = app
            .state
            .config
            .current()
            .section::<mydia_config::ServerConfig>()
            .unwrap();
        assert_eq!(
            (server.port, server.url_host.as_str()),
            (4000, "media.example")
        );

        let res = app
            .call(
                "DELETE",
                &format!("/api/v1/settings/invalid/{}", ids[0]),
                None,
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT, "{}", res.body);
        let general = app
            .call("GET", "/api/v1/settings/general", None, &cookie)
            .await;
        assert_eq!(general.body["invalid"], json!([]));
        assert_eq!(row(&general.body, "server.port")["value"], 4000);
    }
}

#[tokio::test]
async fn db_over_env_value_equal_to_env_is_still_stored() {
    for backend in backends() {
        let app = App::new(backend, &[("CRASH_REPORTING_ENABLED", "true")]).await;
        let cookie = app.admin().await;
        let mut events = app.state.events.subscribe::<ConfigReloaded>();
        // Equal to the env-derived value, but saving pins it (Elixir).
        let res = app
            .call(
                "PUT",
                "/api/v1/settings/general/crash_reporting.enabled",
                Some(json!({"value": "true"})),
                &cookie,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(
            (&res.body["value"], &res.body["source"]),
            (&json!(true), &json!("database")),
            "{backend:?}"
        );
        assert_eq!(
            app.row_keys().await,
            vec!["crash_reporting.enabled".to_owned()]
        );
        assert_eq!(events.try_recv().unwrap().key, "crash_reporting.enabled");
    }
}

/// Elixir `ConfigController` never returns the VPN secrets
/// (`Schema.Vpn.secret_fields`), registered or not; the boot secrets are
/// masked the same way.
#[tokio::test]
async fn legacy_config_masks_secret_keys() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let cookie = app.admin().await;
        app.insert_row("vpn.openvpn_password", "hunter2", "vpn")
            .await;
        app.insert_row("vpn.wireguard_private_key", "", "vpn").await;
        app.insert_row("server.secret_key_base", "stored-base", "server")
            .await;
        // Elixir's setup runs `Loader.reload/0` after the inserts, so the
        // runtime config (and the registry resolution) sees the rows.
        app.state.config.reload(&app.state.db).await.unwrap();

        let res = app
            .call("GET", "/api/v1/config/vpn.openvpn_password", None, &cookie)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{backend:?}");
        let data = &res.body["data"];
        assert_eq!(data["value"], Value::Null, "{backend:?} {data}");
        assert_eq!(data["secret"], json!(true), "{backend:?} {data}");
        assert_eq!(data["set"], json!(true), "{backend:?} {data}");
        assert_eq!(data["source"], json!("database"));

        let res = app
            .call(
                "GET",
                "/api/v1/config/vpn.wireguard_private_key",
                None,
                &cookie,
            )
            .await;
        let data = &res.body["data"];
        assert_eq!(data["value"], Value::Null, "{backend:?} {data}");
        assert_eq!(data["secret"], json!(true));
        assert_eq!(data["set"], json!(false));

        for key in ["server.secret_key_base", "server.guardian_secret_key"] {
            let res = app
                .call("GET", &format!("/api/v1/config/{key}"), None, &cookie)
                .await;
            let data = &res.body["data"];
            assert_eq!(data["value"], Value::Null, "{backend:?} {key} {data}");
            assert_eq!(data["secret"], json!(true), "{backend:?} {key}");
        }

        let index = app.call("GET", "/api/v1/config", None, &cookie).await;
        let text = index.body.to_string();
        for leaked in ["hunter2", "stored-base", SECRET] {
            assert!(!text.contains(leaked), "{backend:?}: {leaked} in {text}");
        }
    }
}

#[tokio::test]
async fn general_masks_the_proxy_password() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let admin = app.admin().await;
        for (url, shown) in [
            (
                "http://me:s3cret@proxy.example:3128",
                "http://me:****@proxy.example:3128",
            ),
            ("http://proxy.example:3128", "http://proxy.example:3128"),
        ] {
            let path = "/api/v1/settings/general/proxy.url";
            let res = app
                .call("PUT", path, Some(json!({"value": url})), &admin)
                .await;
            assert!(res.status.is_success(), "{backend:?} {}", res.body);
            assert!(!res.body.to_string().contains("s3cret"), "{}", res.body);
            let res = app.call("GET", path, None, &admin).await;
            assert_eq!(res.body["value"], shown, "{backend:?}");
            let res = app
                .call("GET", "/api/v1/settings/general", None, &admin)
                .await;
            assert!(!res.body.to_string().contains("s3cret"), "{backend:?}");
        }
    }
}

/// A stored value can hide an unusable one in the YAML file. Deleting it must
/// not leave a configuration the next start refuses.
#[tokio::test]
async fn deleting_an_override_that_hides_an_unusable_value_keeps_it() {
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    insert(db.db(), "proxy.url", "http://proxy.example:3128", "proxy").await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yml");
    std::fs::write(&file, "proxy:\n  url: socks5://proxy.example:1080\n").unwrap();
    let opts = LoadOptions {
        config_file: file,
        env: HashMap::new(),
    };
    let config = ConfigHandle::new_with_validators(
        load(&opts, db.db()).await.unwrap(),
        opts,
        vec![mydia_net::validate_proxy],
    );
    let registry = mydia_server::settings_registry(&mydia_server::features()).unwrap();
    let settings = mydia_settings::Settings::new(
        db.db().clone(),
        config,
        Arc::new(registry),
        EventBus::new(16),
        Arc::new(FixedClock::new(DateTime::<Utc>::UNIX_EPOCH)),
    );
    settings.delete_override("proxy.url").await.unwrap_err();
    let stored = || async {
        config_settings::Entity::find()
            .one(db.db().conn())
            .await
            .unwrap()
            .unwrap()
            .value
    };
    assert_eq!(stored().await.as_deref(), Some("http://proxy.example:3128"));

    // Putting the row back never erases a write that arrived meanwhile.
    for port in 4000..4010 {
        let url = format!("http://proxy.example:{port}");
        let (deleted, written) = tokio::join!(
            settings.delete_override("proxy.url"),
            settings.upsert("proxy.url", &url, None)
        );
        deleted.unwrap_err();
        written.unwrap();
        assert_eq!(stored().await, Some(url));
    }
}
