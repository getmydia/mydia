//! The `remote_access` slice through the full app on every backend: paired
//! tokens on GraphQL and a stream route, a revoked device's media token,
//! the devices and claims REST routes, the admin config and the
//! `/admin/devices` redirect. Here because signing in belongs to `accounts`
//! and the stream route to `streaming`. No p2p node runs: the host is only
//! marked ready.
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
use axum::http::{HeaderMap, Request, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_graphql::GraphqlHandle;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use mydia_remote_access::{Paired, Pairing, RemoteAccess};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const TS: &str = "2026-08-18T21:01:36Z";
const NODE_ADDR: &str = r#"{"id":"abc","addrs":[{"Relay":"https://relay.example/"}]}"#;
const MOVIE: &[u8] = b"not really a movie, but bytes to stream";

struct App {
    router: Router,
    state: AppState,
    dir: tempfile::TempDir,
    _db: TestDb,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    fn location(&self) -> &str {
        self.headers[header::LOCATION].to_str().unwrap()
    }
}

/// A base URL nothing listens on (the metadata relay is down).
fn closed_port() -> String {
    format!("http://{}", mydia_core::test_support::refused_addr())
}

impl App {
    /// The app with remote access on and its host marked ready. Only
    /// `accounts` is started (it picks up the device directory); starting
    /// `remote_access` would run a real node.
    async fn new(backend: mydia_db::Backend, extra: &[(&str, &str)]) -> App {
        let test_db = TestDb::migrated(backend).await;
        let mut env = HashMap::from([
            ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
            ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
            ("DATABASE_URL".to_owned(), test_db.url().to_owned()),
            ("PUBLIC_IP_ENABLED".to_owned(), "false".to_owned()),
            ("METADATA_RELAY_URL".to_owned(), closed_port()),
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
            clock: clock.clone(),
            config,
        };
        let mut services = ServicesBuilder::default();
        services.insert(Arc::new(GraphqlHandle::default())).unwrap();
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
        for f in features.iter().filter(|f| f.name() == "accounts") {
            f.start(&state);
        }
        let remote = state.services.get::<RemoteAccess>().unwrap();
        remote.config().await.unwrap();
        remote.host().simulate_ready(NODE_ADDR);
        let router = mydia_server::app(state.clone(), &features);
        App {
            router,
            state,
            dir: tempfile::tempdir().unwrap(),
            _db: test_db,
        }
    }

    async fn send(&self, req: Request<Body>) -> Reply {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        Reply {
            status,
            headers,
            body,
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
        self.send(req).await
    }

    async fn get(&self, path: &str, cookie: &str) -> Reply {
        self.call("GET", path, None, cookie).await
    }

    /// A new user and their session cookie.
    async fn session(&self, username: &str, role: Role) -> (Uuid, String) {
        let id = self
            .state
            .services
            .get::<Accounts>()
            .unwrap()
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
        let reply = self
            .call(
                "POST",
                "/api/v1/accounts/session",
                Some(json!({"username": username, "password": "password1"})),
                "",
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        let cookie = reply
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

    /// Pairs a player through `POST /claims` and the pairing service.
    async fn pair(&self, cookie: &str) -> Paired {
        let reply = self
            .call("POST", "/api/v1/remote-access/claims", None, cookie)
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
        let code = reply.json()["code"].as_str().unwrap().to_owned();
        Pairing::from_state(&self.state)
            .unwrap()
            .complete(&code, "Phone", "ios")
            .await
            .unwrap()
    }

    /// A movie file on disk the library can play.
    async fn movie_file(&self) -> Uuid {
        let (library, item, file) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        std::fs::write(self.dir.path().join("movie.mp4"), MOVIE).unwrap();
        execute_all(
            &self.state.db,
            &[
                &format!(
                    "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                     VALUES ('{library}', '{}', 'mixed', '{TS}', '{TS}')",
                    self.dir.path().display()
                ),
                &format!(
                    "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                     VALUES ('{item}', 'movie', 'Dune', 'movie', '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                     codec, audio_codec, metadata, inserted_at, updated_at) \
                     VALUES ('{file}', '{item}', '{library}', 'movie.mp4', 'H.264 (High)', \
                     'AAC', '{{\"container\": \"mp4\"}}', '{TS}', '{TS}')"
                ),
            ],
        )
        .await;
        file
    }

    async fn graphql(&self, query: &str, bearer: &str) -> Reply {
        let req = Request::builder()
            .method("POST")
            .uri("/api/graphql")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
            .body(Body::from(json!({ "query": query }).to_string()))
            .unwrap();
        self.send(req).await
    }
}

#[tokio::test]
async fn paired_tokens_authenticate() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let (_, cookie) = app.session("alice", Role::User).await;
        let paired = app.pair(&cookie).await;

        // The access token is a bearer on GraphQL, naming the device.
        let reply = app
            .graphql("{ devices { id deviceName } }", &paired.access_token)
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?}");
        assert_eq!(
            reply.json(),
            json!({"data": {"devices": [
                {"id": paired.device_id.to_string(), "deviceName": "Phone"},
            ]}})
        );
        let node = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let reply = app
            .graphql(
                &format!("mutation {{ registerDeviceNode(nodeId: \"{node}\") {{ nodeId }} }}"),
                &paired.access_token,
            )
            .await;
        assert_eq!(
            reply.json(),
            json!({"data": {"registerDeviceNode": {"nodeId": node}}})
        );

        // The media token streams.
        let file = app.movie_file().await;
        let reply = app
            .get(
                &format!("/api/v1/stream/file/{file}?token={}", paired.media_token),
                "",
            )
            .await;
        assert!(reply.status.is_success(), "{backend:?} {}", reply.status);
        assert_eq!(reply.body, MOVIE);
    }
}

#[tokio::test]
async fn http_graphql_touches_the_device_last_seen_at() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let (_, cookie) = app.session("alice", Role::User).await;
        let paired = app.pair(&cookie).await;

        // Forget the pairing-time liveness stamp so only a GraphQL request can
        // set it again.
        execute_all(
            &app.state.db,
            &[&format!(
                "UPDATE remote_devices SET last_seen_at = NULL WHERE id = '{}'",
                paired.device_id
            )],
        )
        .await;
        let reply = app.get("/api/v1/remote-access/devices", &cookie).await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?}");
        let devices = reply.json();
        assert_eq!(devices[0]["last_seen_at"], Value::Null, "{devices}");
        assert_eq!(devices[0]["online"], false, "{devices}");

        // A device-bound access token on HTTP GraphQL records liveness, like
        // AbsintheContext's RemoteAccess.touch_device_from_claims/1.
        let reply = app
            .graphql("{ devices { id } }", &paired.access_token)
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?}");
        assert_eq!(
            reply.json()["data"]["devices"][0]["id"],
            json!(paired.device_id.to_string())
        );

        let reply = app.get("/api/v1/remote-access/devices", &cookie).await;
        let devices = reply.json();
        assert_eq!(
            devices[0]["last_seen_at"], "2027-01-15T08:00:00Z",
            "{backend:?} {devices}"
        );
        assert_eq!(devices[0]["online"], true, "{devices}");
    }
}

#[tokio::test]
async fn revoked_device_media_token_refused() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let (_, cookie) = app.session("alice", Role::User).await;
        let paired = app.pair(&cookie).await;
        let file = app.movie_file().await;
        let path = format!("/api/v1/stream/file/{file}?token={}", paired.media_token);
        assert!(app.get(&path, "").await.status.is_success());

        let reply = app
            .call(
                "POST",
                &format!("/api/v1/remote-access/devices/{}/revoke", paired.device_id),
                None,
                &cookie,
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?}");
        assert_eq!(reply.json()["is_revoked"], true);

        let reply = app.get(&path, "").await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{backend:?}");
        assert_eq!(reply.json()["message"], "Device access revoked");

        // Deleted: the token's device is gone.
        let reply = app
            .call(
                "DELETE",
                &format!("/api/v1/remote-access/devices/{}", paired.device_id),
                None,
                &cookie,
            )
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        let reply = app.get(&path, "").await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert_eq!(reply.json()["message"], "Invalid device");
    }
}

#[tokio::test]
async fn device_and_claim_routes() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let (_, alice) = app.session("alice", Role::User).await;
        let (_, bob) = app.session("bob", Role::User).await;

        let reply = app
            .call("POST", "/api/v1/remote-access/claims", None, &alice)
            .await;
        let claim = reply.json();
        let instance_id = app
            .state
            .services
            .get::<RemoteAccess>()
            .unwrap()
            .existing_config()
            .await
            .unwrap()
            .unwrap()
            .instance_id;
        assert_eq!(claim["expires_at"], "2027-01-15T08:05:00Z", "{claim}");
        assert_eq!(claim["relay_registered"], false);
        assert_eq!(
            claim["qr"],
            json!({"instance_id": instance_id, "node_addr": NODE_ADDR, "claim_code": claim["code"]})
        );
        let code = claim["code"].as_str().unwrap();
        let device = Pairing::from_state(&app.state)
            .unwrap()
            .complete(code, "Phone", "ios")
            .await
            .unwrap()
            .device_id;

        let reply = app.get("/api/v1/remote-access/devices", &alice).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(
            reply.json(),
            json!([{
                "id": device, "device_name": "Phone", "platform": "ios",
                "last_seen_at": "2027-01-15T08:00:00Z", "online": true, "is_revoked": false,
                "revoked_at": null, "created_at": "2027-01-15T08:00:00Z", "node_id": null,
            }]),
            "{backend:?}"
        );
        assert_eq!(
            app.get("/api/v1/remote-access/devices", &bob).await.json(),
            json!([])
        );
        // Bob cannot see, revoke or delete Alice's device.
        for (method, path) in [
            (
                "POST",
                format!("/api/v1/remote-access/devices/{device}/revoke"),
            ),
            ("DELETE", format!("/api/v1/remote-access/devices/{device}")),
            (
                "DELETE",
                "/api/v1/remote-access/devices/not-a-uuid".to_owned(),
            ),
        ] {
            let reply = app.call(method, &path, None, &bob).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{method} {path}");
        }
        // Bob's clear-inactive leaves Alice's alone; Alice's online device stays.
        let reply = app
            .call(
                "POST",
                "/api/v1/remote-access/devices/clear-inactive",
                None,
                &bob,
            )
            .await;
        assert_eq!(reply.json(), json!({"deleted": 0}));
        let reply = app
            .call(
                "POST",
                "/api/v1/remote-access/devices/clear-inactive",
                None,
                &alice,
            )
            .await;
        assert_eq!(reply.json(), json!({"deleted": 0}));

        let reply = app.get("/api/v1/remote-access/status", &alice).await;
        assert_eq!(
            reply.json(),
            json!({
                "remote_access_enabled": true, "enabled": true,
                "endpoint_addr": NODE_ADDR, "connected_peers": 0,
                "relay_connected": false,
            })
        );

        // Anonymous: 401; no CSRF header on a cookie POST: 403.
        assert_eq!(
            app.get("/api/v1/remote-access/devices", "").await.status,
            StatusCode::UNAUTHORIZED
        );
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/remote-access/claims")
            .header(header::COOKIE, &alice)
            .body(Body::empty())
            .unwrap();
        assert_eq!(app.send(req).await.status, StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn claims_refused_while_remote_access_is_off() {
    let app = App::new(
        mydia_db::Backend::Sqlite,
        &[("ENABLE_REMOTE_ACCESS", "false")],
    )
    .await;
    let (_, alice) = app.session("alice", Role::User).await;
    let reply = app
        .call("POST", "/api/v1/remote-access/claims", None, &alice)
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(
        reply.json()["error"]["message"],
        "Remote access is turned off on this server. Ask an administrator to turn it on."
    );
    assert_eq!(
        app.get("/api/v1/remote-access/status", &alice).await.json()["remote_access_enabled"],
        false
    );
}

#[tokio::test]
async fn admin_config_reads_and_writes_settings() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let (_, admin) = app.session("boss", Role::Admin).await;
        let (_, user) = app.session("alice", Role::User).await;

        assert_eq!(
            app.get("/api/v1/remote-access/config", &user).await.status,
            StatusCode::FORBIDDEN
        );
        let reply = app.get("/api/v1/remote-access/config", &admin).await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?}");
        let config = reply.json();
        assert_eq!(config["enabled"], true);
        assert_eq!(config["enabled_source"], "default");
        assert_eq!(config["relay_urls"], json!([]));
        assert_eq!(config["relay_urls_source"], "default");
        assert_eq!(config["direct_urls"], json!([]));
        assert!(config["detected_direct_urls"].is_array());
        assert_eq!(config["relay_connected"], false);
        assert_eq!(config["relay_url"], "https://relay.example/");
        assert_eq!(config["connection_type"], Value::Null);

        // A non-https relay is refused before anything is written.
        let reply = app
            .call(
                "PUT",
                "/api/v1/remote-access/config",
                Some(json!({
                    "enabled": false,
                    "relay_urls": ["https://ok.example", "http://plain.example"],
                })),
                &admin,
            )
            .await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            reply.json(),
            json!({
                "error": "Validation failed",
                "details": {"relay_urls": ["http://plain.example is not an https URL"]},
            })
        );
        assert_eq!(
            app.get("/api/v1/remote-access/config", &admin).await.json()["enabled"],
            true
        );

        let reply = app
            .call(
                "PUT",
                "/api/v1/remote-access/config",
                Some(json!({
                    "enabled": false,
                    "relay_urls": [" https://r1.example ", "", "https://r2.example"],
                    "direct_urls": ["https://home.example", "https://home.example", " "],
                })),
                &admin,
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
        let config = reply.json();
        assert_eq!(config["enabled"], false);
        assert_eq!(config["enabled_source"], "database");
        assert_eq!(
            config["relay_urls"],
            json!(["https://r1.example", "https://r2.example"])
        );
        assert_eq!(config["relay_urls_source"], "database");
        assert_eq!(config["direct_urls"], json!(["https://home.example"]));

        // An empty relay list clears the setting.
        let reply = app
            .call(
                "PUT",
                "/api/v1/remote-access/config",
                Some(json!({"relay_urls": []})),
                &admin,
            )
            .await;
        assert_eq!(reply.json()["relay_urls"], json!([]));
        assert_eq!(reply.json()["relay_urls_source"], "default");
    }
}

#[tokio::test]
async fn env_locked_settings_are_refused() {
    let app = App::new(
        mydia_db::Backend::Sqlite,
        &[("IROH_RELAY_URL", "https://mine.example")],
    )
    .await;
    let (_, admin) = app.session("boss", Role::Admin).await;
    let config = app.get("/api/v1/remote-access/config", &admin).await.json();
    assert_eq!(config["relay_urls"], json!(["https://mine.example"]));
    assert_eq!(config["relay_urls_source"], "env");
    let reply = app
        .call(
            "PUT",
            "/api/v1/remote-access/config",
            Some(json!({"relay_urls": ["https://other.example"]})),
            &admin,
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(
        reply.json(),
        json!({"error": "Cannot update setting controlled by environment variable. \
                         Remove the environment variable to allow UI/API configuration."})
    );
}

#[tokio::test]
async fn tailscale_is_an_opt_in_admin_setting() {
    const PATH: &str = "/api/v1/remote-access/tailscale";
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let (_, admin) = app.session("boss", Role::Admin).await;
        let (_, user) = app.session("alice", Role::User).await;
        assert_eq!(app.get(PATH, &user).await.status, StatusCode::FORBIDDEN);
        let on = Some(json!({"enabled": true}));
        let refused = app.call("PUT", PATH, on.clone(), &user).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN);

        let view = app.get(PATH, &admin).await.json();
        assert_eq!(view["enabled"], false, "{backend:?}");
        assert_eq!(view["enabled_source"], "default");
        assert_eq!(
            view["status"],
            json!({
                "state": "off",
                "login_url": null,
                "url": null,
                "addresses": [],
                "https": "disabled",
                "error": null,
            })
        );

        // Nothing connects here: the server starts the service, not the routes.
        let view = app.call("PUT", PATH, on, &admin).await.json();
        assert_eq!(view["enabled"], true);
        assert_eq!(view["enabled_source"], "database");
    }

    let app = App::new(
        mydia_db::Backend::Sqlite,
        &[("MYDIA_TAILSCALE_ENABLED", "false")],
    )
    .await;
    let (_, admin) = app.session("boss", Role::Admin).await;
    let locked = app
        .call("PUT", PATH, Some(json!({"enabled": true})), &admin)
        .await;
    assert_eq!(locked.status, StatusCode::FORBIDDEN);
    let view = app.get(PATH, &admin).await.json();
    assert_eq!(view["enabled"], false);
    assert_eq!(view["enabled_source"], "environment_variable");
}

#[tokio::test]
async fn admin_devices_redirects() {
    let app = App::new(mydia_db::Backend::Sqlite, &[]).await;
    let (_, admin) = app.session("boss", Role::Admin).await;
    let (_, user) = app.session("alice", Role::User).await;
    let reply = app.get("/admin/devices", &admin).await;
    assert_eq!(reply.status, StatusCode::FOUND);
    assert_eq!(reply.location(), "/devices");
    let reply = app.get("/admin/devices", &user).await;
    assert_eq!(reply.status, StatusCode::FOUND);
    assert_eq!(reply.location(), "/");
    let reply = app.get("/admin/devices", "").await;
    assert_eq!(reply.status, StatusCode::FOUND);
    assert_eq!(reply.location(), "/auth/login");
}
