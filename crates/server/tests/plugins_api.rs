//! `/api/v1/plugins` and `/plugins/{slug}/app` through the full app on every
//! backend: auth, lifecycle, settings/ceilings, logs, sources, page sessions,
//! frame-token page calls, CORS/CSP hardening and `OpenAPI` shape.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::uninlined_format_args,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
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
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use mydia_plugins::ConfiguredPluginsFeature;
use mydia_plugins::error::PluginError;
use mydia_plugins::logs::{self, NewLog};
use mydia_plugins::runtime::{
    ContractVersion, GuestCall, GuestCallResult, GuestRuntime, PageResponse,
};
use sea_orm::TransactionTrait as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const OFFICIAL_PUBLIC_KEY: &str = "untrusted comment: minisign public key DE63E0C2E48917D0\n\
     RWTQF4nkwuBj3jnh/Kt69Uf10v6bJC0eML+06L6fhCsXZpvhF3jYJtNg";

#[derive(Default)]
struct RuntimeState {
    running: HashSet<String>,
    calls: Vec<GuestCall>,
    responses: VecDeque<GuestCallResult>,
}

#[derive(Default)]
struct FakeRuntime {
    state: Mutex<RuntimeState>,
}

impl FakeRuntime {
    fn push_page(&self, status: u16, headers: Vec<(String, String)>, body: &str) {
        self.state
            .lock()
            .unwrap()
            .responses
            .push_back(GuestCallResult::Page(PageResponse {
                status,
                headers,
                body: body.to_owned(),
            }));
    }

    fn last_call(&self) -> GuestCall {
        self.state
            .lock()
            .unwrap()
            .calls
            .last()
            .cloned()
            .expect("expected a guest call")
    }
}

#[async_trait]
impl GuestRuntime for FakeRuntime {
    async fn validate_component(&self, _wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        Ok(ContractVersion::V18)
    }

    async fn start_plugin(&self, slug: &str, _wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        self.state.lock().unwrap().running.insert(slug.to_owned());
        Ok(ContractVersion::V18)
    }

    async fn stop_plugin(&self, slug: &str) {
        self.state.lock().unwrap().running.remove(slug);
    }

    fn running(&self, slug: &str) -> bool {
        self.state.lock().unwrap().running.contains(slug)
    }

    fn contract_version(&self, slug: &str) -> Option<ContractVersion> {
        self.running(slug).then_some(ContractVersion::V18)
    }

    async fn call(&self, call: GuestCall) -> Result<GuestCallResult, PluginError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(call);
        Ok(state
            .responses
            .pop_front()
            .unwrap_or_else(|| GuestCallResult::Json(json!({}))))
    }
}

struct App {
    router: Router,
    state: AppState,
    runtime: Arc<FakeRuntime>,
    _db: TestDb,
}

struct Resp {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
    cookie: Option<String>,
}

impl App {
    async fn new(backend: mydia_db::Backend) -> App {
        Self::with_env(backend, &[]).await
    }

    async fn with_env(backend: mydia_db::Backend, extra: &[(&str, &str)]) -> App {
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
        env.extend(
            extra
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
        );
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let runtime = Arc::new(FakeRuntime::default());
        let feature = Arc::new(ConfiguredPluginsFeature::new(runtime.clone())) as Arc<dyn Feature>;
        let features: Vec<Arc<dyn Feature>> = mydia_server::features()
            .into_iter()
            .map(|f| {
                if f.name() == "plugins" {
                    feature.clone()
                } else {
                    f
                }
            })
            .collect();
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
            runtime,
            _db: test_db,
        }
    }

    async fn send(&self, req: Request<Body>) -> Resp {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let cookie = headers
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
            headers,
            body,
            cookie,
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>, cookie: &str) -> Resp {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("x-mydia-csrf", "1");
        if !cookie.is_empty() {
            req = req.header(header::COOKIE, cookie);
        }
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
        self.session_with_id(username, role).await.0
    }

    async fn session_with_id(&self, username: &str, role: Role) -> (String, Uuid) {
        let user = Accounts::new(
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
        (res.cookie.unwrap(), user.id)
    }
}

fn page_plugin_manifest(slug: &str) -> Value {
    json!({
        "slug": slug,
        "name": "Page Plugin",
        "version": "1.0.0",
        "description": "A plugin with a page",
        "author": "Mydia",
        "capabilities": {
            "events:subscribe": ["media_item.added"],
            "surfaces:page": true,
            "net:http": ["api.example.com"]
        },
        "settings_schema": [
            {"key": "url", "type": "url", "label": "Server URL", "grants_host": true}
        ],
        "page": {"title": "Test Page", "icon": "hero-film"}
    })
}

fn wasm_b64() -> String {
    // base64("fake-wasm-bytes"), inlined to avoid a server dev-dependency.
    "ZmFrZS13YXNtLWJ5dGVz".to_owned()
}

#[tokio::test]
async fn plugin_reports_what_it_still_needs() {
    for backend in backends() {
        let slug = "page-plugin";
        let app = App::new(backend).await;
        let admin = app.session("plugin-admin", Role::Admin).await;
        let mut manifest = page_plugin_manifest(slug);
        manifest["settings_schema"][0]["required"] = json!(true);
        manifest["summary"] = json!("Shows a page");
        let body = json!({"manifest": manifest, "wasm_base64": wasm_b64(), "approve": false});
        let res = app
            .call("POST", "/api/v1/plugins/sideload", Some(body), &admin)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);

        let path = format!("/api/v1/plugins/{slug}");
        let res = app.call("GET", &path, None, &admin).await;
        assert_eq!(res.body["needs_setup"], json!(false), "not approved yet");
        assert_eq!(res.body["summary"], json!("Shows a page"));
        assert_eq!(res.body["icon"], json!("hero-film"));
        assert_eq!(res.body["adds"], json!(["page"]));

        let approve = format!("{path}/approve");
        let res = app.call("POST", &approve, None, &admin).await;
        assert_eq!(res.body["needs_setup"], json!(true), "{}", res.body);

        let settings = format!("{path}/settings");
        for (url, needed) in [("https://self.example.net", false), ("", true)] {
            let body = json!({"settings": {"url": url}});
            let res = app.call("PATCH", &settings, Some(body), &admin).await;
            assert_eq!(res.status, StatusCode::OK, "{}", res.body);
            assert_eq!(res.body["needs_setup"], json!(needed), "{url:?}");
        }

        let enabled = format!("{path}/enabled");
        let body = json!({"enabled": false});
        let res = app.call("PATCH", &enabled, Some(body), &admin).await;
        assert_eq!(res.body["needs_setup"], json!(false), "off: {}", res.body);
    }
}

#[tokio::test]
async fn plugins_api_settings_declared_in_the_environment_are_read_only() {
    for backend in backends() {
        let slug = "page-plugin";
        let app = App::with_env(
            backend,
            &[
                ("PLUGIN_1_SLUG", slug),
                (
                    "PLUGIN_1_SETTINGS",
                    r#"{"url": "https://env.example.net/api"}"#,
                ),
            ],
        )
        .await;
        let admin = app.session("plugin-admin", Role::Admin).await;
        let mut manifest = page_plugin_manifest(slug);
        manifest["settings_schema"][0]["required"] = json!(true);
        manifest["settings_schema"]
            .as_array_mut()
            .unwrap()
            .push(json!({"key": "note", "type": "string", "label": "Note"}));
        let res = app
            .call(
                "POST",
                "/api/v1/plugins/sideload",
                Some(json!({"manifest": manifest, "wasm_base64": wasm_b64(), "approve": true})),
                &admin,
            )
            .await;
        assert!(res.status.is_success(), "{} {}", res.status, res.body);

        let res = app.call("GET", "/api/v1/plugins", None, &admin).await;
        assert_eq!(res.body[0]["env_keys"], json!(["url"]), "{}", res.body);
        assert_eq!(res.body[0]["enabled"], json!(true));
        assert_eq!(res.body[0]["needs_setup"], json!(false));
        assert_eq!(
            res.body[0]["settings"]["url"],
            json!("https://env.example.net/api")
        );

        // A save keeps the declared value and stores the rest.
        let res = app
            .call(
                "PATCH",
                &format!("/api/v1/plugins/{slug}/settings"),
                Some(json!({"settings": {"url": "https://ui.example.net", "note": "kept"}})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(
            res.body["settings"],
            json!({"url": "https://env.example.net/api", "note": "kept"})
        );
    }
}

#[tokio::test]
async fn plugins_api_auth_lifecycle_settings_logs_sources_and_openapi() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("plugin-admin", Role::Admin).await;
        let user = app.session("plugin-user", Role::User).await;

        // Auth gates.
        let res = app.call("GET", "/api/v1/plugins", None, "").await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        let res = app.call("GET", "/api/v1/plugins", None, &user).await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        let res = app.call("GET", "/api/v1/plugins", None, &admin).await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, json!([]));

        // Invalid manifest is refused before persisting anything.
        let res = app
            .call(
                "POST",
                "/api/v1/plugins/sideload",
                Some(json!({"manifest": {"slug": "bad"}, "wasm_base64": wasm_b64()})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);

        let slug = "page-plugin";
        let res = app
            .call(
                "POST",
                "/api/v1/plugins/sideload",
                Some(json!({
                    "manifest": page_plugin_manifest(slug),
                    "wasm_base64": wasm_b64(),
                    "approve": false
                })),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["status"], json!("inactive"));

        let res = app
            .call("GET", &format!("/api/v1/plugins/{slug}"), None, &admin)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body["enabled"], json!(false));
        assert_eq!(res.body["pending_approval"], json!(true));
        assert_eq!(res.body["origin"], json!("sideloaded"));
        assert_eq!(res.body["network_hosts"], json!(["api.example.com"]));
        assert!(res.body["instances"].as_array().is_some());

        // Approve -> active and the page is listed for signed-in users.
        let res = app
            .call(
                "POST",
                &format!("/api/v1/plugins/{slug}/approve"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["enabled"], json!(true));
        assert_eq!(res.body["pending_approval"], json!(false));
        assert_eq!(
            res.body["granted_capabilities"]["net:http"],
            json!(["api.example.com"])
        );

        let res = app.call("GET", "/api/v1/plugins/pages", None, &user).await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body[0]["slug"], json!(slug));
        assert_eq!(res.body[0]["title"], json!("Test Page"));
        assert_eq!(res.body[0]["icon"], json!("hero-film"));

        // Settings recompute the derived net:http grant; invalid URLs 422.
        let res = app
            .call(
                "PATCH",
                &format!("/api/v1/plugins/{slug}/settings"),
                Some(json!({"settings": {"url": "https://self.example.net/x"}})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(
            res.body["granted_capabilities"]["net:http"],
            json!(["api.example.com", "self.example.net"])
        );
        let res = app
            .call(
                "PATCH",
                &format!("/api/v1/plugins/{slug}/settings"),
                Some(json!({"settings": {"url": "not-a-url"}})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);

        // Role ceilings round-trip.
        let res = app
            .call(
                "PUT",
                &format!("/api/v1/plugins/{slug}/ceilings"),
                Some(json!({"ceilings": {"guest": "none"}})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["role_ceilings"]["guest"], json!("none"));

        // Instances: default row exists; create/update/list/delete.
        let res = app
            .call(
                "GET",
                &format!("/api/v1/plugins/{slug}/instances"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        let instances = res.body.as_array().unwrap();
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0]["name"], json!("Page Plugin"));
        let res = app
            .call(
                "POST",
                &format!("/api/v1/plugins/{slug}/instances"),
                Some(json!({"name": "Second", "enabled": true})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let instance_id = res.body["id"].as_str().unwrap().to_owned();
        assert_eq!(res.body["name"], json!("Second"));
        let res = app
            .call(
                "DELETE",
                &format!("/api/v1/plugins/{slug}/instances/{instance_id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);

        // Logs query.
        logs::create(
            &app.state.db,
            app.state.clock.as_ref(),
            NewLog {
                plugin_config_id: None,
                slug: slug.to_owned(),
                invocation_id: "inv".to_owned(),
                source: "guest".to_owned(),
                level: "warn".to_owned(),
                message: Some("hello from test".to_owned()),
                metadata: None,
                test_run: false,
                instance_id: None,
            },
        )
        .await
        .unwrap();
        let res = app
            .call(
                "GET",
                &format!("/api/v1/plugins/{slug}/logs?level=warn&query=hello&limit=5"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body.as_array().unwrap().len(), 1);
        assert_eq!(res.body[0]["message"], json!("hello from test"));
        assert_eq!(res.body[0]["source"], json!("guest"));

        // Network requests and the update badge, both read from the activity
        // log and only for this plugin.
        let system = mydia_system::System::new(app.state.db.clone(), app.state.clock.clone());
        let record = |kind: &str, actor: &str, metadata: Value| ActivityRecord {
            category: "plugin".to_owned(),
            kind: kind.to_owned(),
            actor_type: Some("system".to_owned()),
            actor_id: Some(actor.to_owned()),
            resource_type: None,
            resource_id: None,
            severity: Severity::Info,
            metadata,
        };
        let request = json!({
            "slug": slug, "method": "GET", "url": "https://api.example.com/v1/items?page=2",
            "host": "api.example.com", "status": 200, "bytes": 2048, "duration_ms": 41,
            "outcome": "ok"
        });
        let entries = [
            record("plugin.http_request", slug, request.clone()),
            record("plugin.http_request", "another-plugin", request),
            record(
                "plugin.update_available",
                slug,
                json!({"slug": slug, "latest_version": "99.0.0"}),
            ),
        ];
        let txn = app.state.db.conn().begin().await.unwrap();
        for entry in &entries {
            system.record_activity_in(&txn, entry).await.unwrap();
        }
        txn.commit().await.unwrap();
        let requests = format!("/api/v1/plugins/{slug}/requests");
        let res = app.call("GET", &requests, None, &admin).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body.as_array().unwrap().len(), 1);
        assert_eq!(res.body[0]["host"], json!("api.example.com"));
        assert_eq!(res.body[0]["status"], json!(200));
        assert_eq!(res.body[0]["bytes"], json!(2048));
        assert_eq!(res.body[0]["duration_ms"], json!(41));
        assert_eq!(res.body[0]["outcome"], json!("ok"));
        let res = app
            .call("GET", &format!("/api/v1/plugins/{slug}"), None, &admin)
            .await;
        assert_eq!(res.body["available_update"], json!("99.0.0"));

        // Sources CRUD (no network fetch).
        let res = app
            .call(
                "POST",
                "/api/v1/plugins/sources",
                Some(json!({
                    "url": "https://thirdparty.example/index.json",
                    "name": "Third Party",
                    "public_key": OFFICIAL_PUBLIC_KEY
                })),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let source_id = res.body["id"].as_str().unwrap().to_owned();
        assert_eq!(res.body["official"], json!(false));
        assert!(res.body["key_id"].as_str().is_some());
        let res = app
            .call("GET", "/api/v1/plugins/sources", None, &admin)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        let list = res.body.as_array().unwrap();
        assert!(list.iter().any(|s| s["official"] == json!(true)));
        assert!(list.iter().any(|s| s["id"] == json!(source_id)));
        let res = app
            .call(
                "DELETE",
                &format!("/api/v1/plugins/sources/{source_id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);

        // Revoke and remove.
        let res = app
            .call(
                "POST",
                &format!("/api/v1/plugins/{slug}/revoke"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        let res = app
            .call("DELETE", &format!("/api/v1/plugins/{slug}"), None, &admin)
            .await;
        assert_eq!(res.status, StatusCode::OK);

        // OpenAPI includes the slice's operations and schemas with plugins_*
        // operation ids.
        let res = app.call("GET", "/api/v1/openapi.json", None, "").await;
        assert_eq!(res.status, StatusCode::OK);
        let doc = res.body;
        assert!(doc["paths"]["/api/v1/plugins/sources"].is_object());
        assert!(doc["paths"]["/api/v1/plugins/{slug}/page-session"].is_object());
        assert!(doc["components"]["schemas"]["PluginConfig"].is_object());
        assert!(doc["components"]["schemas"]["PluginInstance"].is_object());
        for (path, item) in doc["paths"].as_object().unwrap() {
            if !path.starts_with("/api/v1/plugins") {
                continue;
            }
            for (method, op) in item.as_object().unwrap() {
                if !matches!(method.as_str(), "get" | "post" | "put" | "patch" | "delete") {
                    continue;
                }
                let id = op["operationId"].as_str().unwrap_or_else(|| {
                    panic!("{} {path} missing operationId", method.to_uppercase())
                });
                assert!(
                    id.starts_with("plugins_"),
                    "operation {id} for {method} {path} should start with plugins_"
                );
            }
        }
    }
}

#[tokio::test]
async fn plugin_page_route_frame_token_payload_cors_and_csp() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("page-admin", Role::Admin).await;
        let (user, user_id) = app.session_with_id("page-user", Role::User).await;
        let slug = "page-plugin";
        let res = app
            .call(
                "POST",
                "/api/v1/plugins/sideload",
                Some(json!({
                    "manifest": page_plugin_manifest(slug),
                    "wasm_base64": wasm_b64(),
                    "approve": true
                })),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["status"], json!("active"));

        // Page session needs a signed-in user.
        let res = app
            .call(
                "POST",
                &format!("/api/v1/plugins/{slug}/page-session"),
                None,
                "",
            )
            .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        let res = app
            .call(
                "POST",
                &format!("/api/v1/plugins/{slug}/page-session"),
                None,
                &user,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let token = res.body["frame_token"].as_str().unwrap().to_owned();
        let frame_url = res.body["frame_url"].as_str().unwrap().to_owned();
        let session_id = res.body["session_id"].as_str().unwrap().to_owned();
        assert_eq!(res.body["title"], json!("Test Page"));
        assert_eq!(res.body["icon"], json!("hero-film"));
        assert!(
            res.body["choices"]
                .as_array()
                .unwrap()
                .contains(&json!("always"))
        );

        // An open page renews its token and keeps its session.
        let renewed = app
            .call(
                "POST",
                &format!("/api/v1/plugins/{slug}/page-session/{session_id}/token"),
                None,
                &user,
            )
            .await;
        assert_eq!(renewed.status, StatusCode::OK, "{}", renewed.body);
        let claims = mydia_plugins::frame_token::verify_claims(
            &app.state.config,
            renewed.body["frame_token"].as_str(),
            app.state.clock.now(),
        )
        .unwrap();
        assert_eq!(claims.session_id, session_id);
        assert_eq!(claims.user_id, user_id);
        let missing = app
            .call(
                "POST",
                &format!("/api/v1/plugins/missing/page-session/{session_id}/token"),
                None,
                &user,
            )
            .await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);

        // Preflight needs no token and advertises CORS.
        let res = app
            .send(
                Request::builder()
                    .method("OPTIONS")
                    .uri(format!("/plugins/{slug}/app/echo"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
        assert_eq!(
            res.headers
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some("*")
        );
        assert_eq!(
            res.headers
                .get("access-control-allow-methods")
                .and_then(|v| v.to_str().ok()),
            Some("GET, POST")
        );
        assert_eq!(
            res.headers
                .get("access-control-allow-headers")
                .and_then(|v| v.to_str().ok()),
            Some("content-type, x-mydia-frame-token")
        );
        // The root app path answers preflight too.
        let res = app
            .send(
                Request::builder()
                    .method("OPTIONS")
                    .uri(format!("/plugins/{slug}/app"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);

        // Bad or missing tokens get a hardened 401.
        let res = app
            .send(
                Request::builder()
                    .method("GET")
                    .uri(format!("/plugins/{slug}/app/echo"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        assert!(res.headers.contains_key("content-security-policy"));
        assert_eq!(
            res.headers
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some("*")
        );

        // GET with the query token passes the path, stripped query and config,
        // and returns the guest's body with hardened headers.
        app.runtime.push_page(
            200,
            vec![("content-type".to_owned(), "application/json".to_owned())],
            "hello from plugin",
        );
        let res = app
            .send(
                Request::builder()
                    .method("GET")
                    .uri(format!(
                        "/plugins/{slug}/app/echo/sub?x=1&frame_token={token}&y=2"
                    ))
                    .header("accept", "application/json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, json!("hello from plugin"));
        assert_eq!(
            res.headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        assert_eq!(
            res.headers
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some("*")
        );
        let csp = res
            .headers
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .unwrap();
        assert!(csp.contains("sandbox allow-scripts allow-forms"));
        assert!(csp.contains("frame-ancestors 'self'"));
        assert_eq!(
            res.headers
                .get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            res.headers
                .get("referrer-policy")
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer")
        );
        assert_eq!(
            res.headers
                .get("cache-control")
                .and_then(|v| v.to_str().ok()),
            Some("private, no-store")
        );
        let call = app.runtime.last_call();
        assert_eq!(call.handler, mydia_plugins::runtime::Handler::OnHttp);
        assert_eq!(call.acting_user_id, Some(user_id));
        assert_eq!(call.session_id.as_deref(), Some(session_id.as_str()));
        assert_eq!(call.role.as_deref(), Some("user"));
        assert_eq!(call.payload["method"], json!("GET"));
        assert_eq!(call.payload["path"], json!("/echo/sub"));
        assert_eq!(call.payload["query"], json!("x=1&y=2"));
        assert!(
            call.payload["headers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h[0] == json!("accept") && h[1] == json!("application/json"))
        );
        assert!(call.payload.get("frame_token").is_none());

        // POST body is transported raw and the token can travel in the header.
        app.runtime.push_page(
            201,
            vec![
                ("content-type".to_owned(), "text/plain".to_owned()),
                ("x-ignored".to_owned(), "nope".to_owned()),
            ],
            "created",
        );
        let res = app
            .send(
                Request::builder()
                    .method("POST")
                    .uri(format!("/plugins/{slug}/app/submit"))
                    .header("x-mydia-frame-token", &token)
                    .header("content-type", "text/plain")
                    .body(Body::from("raw body bytes"))
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED);
        assert_eq!(res.body, json!("created"));
        assert!(res.headers.get("x-ignored").is_none());
        assert_eq!(
            res.headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/plain")
        );
        let call = app.runtime.last_call();
        assert_eq!(call.payload["method"], json!("POST"));
        assert_eq!(call.payload["path"], json!("/submit"));
        assert_eq!(call.payload["body"], json!("raw body bytes"));

        // The root app path also transports POST bodies.
        app.runtime.push_page(200, vec![], "root ok");
        let res = app
            .send(
                Request::builder()
                    .method("POST")
                    .uri(format!("/plugins/{slug}/app"))
                    .header("x-mydia-frame-token", &token)
                    .body(Body::from("root body"))
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, json!("root ok"));
        let call = app.runtime.last_call();
        assert_eq!(call.payload["path"], json!("/"));
        assert_eq!(call.payload["body"], json!("root body"));

        // The URL the page session hands to the iframe reaches the guest's root,
        // not the SPA shell.
        app.runtime.push_page(200, vec![], "frame ok");
        let res = app
            .send(
                Request::builder()
                    .method("GET")
                    .uri(&frame_url)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body, json!("frame ok"));
        assert_eq!(app.runtime.last_call().payload["path"], json!("/"));

        // A token for one slug is refused under another, and a disabled plugin
        // is a 404.
        let res = app
            .send(
                Request::builder()
                    .method("GET")
                    .uri(format!("/plugins/other/app?frame_token={token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        let res = app
            .call(
                "POST",
                &format!("/api/v1/plugins/{slug}/revoke"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        let res = app
            .send(
                Request::builder()
                    .method("GET")
                    .uri(format!("/plugins/{slug}/app?frame_token={token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn shelf_titles_carry_their_library_item_and_a_rating_can_be_undone() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("shelf-admin", Role::Admin).await;
        let manifest = json!({
            "slug": "shelf-plugin",
            "name": "Shelf Plugin",
            "version": "1.0.0",
            "description": "A plugin with a shelf",
            "author": "Mydia",
            "capabilities": {
                "events:subscribe": ["media_item.added"],
                "surfaces:shelf": true,
                "data:read": ["media_item"]
            },
            "shelves": [{
                "key": "picks",
                "title": "Picked for you",
                "placement": "home",
                "scope": "user",
                "ttl_seconds": 7200,
                "refresh_on": ["media_item.added"]
            }]
        });
        let input = json!({"manifest": manifest, "wasm_base64": wasm_b64(), "approve": true});
        let res = app
            .call("POST", "/api/v1/plugins/sideload", Some(input), &admin)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);

        // The first read creates the caller's shelf; two titles are dealt to it.
        let shelves = "/api/v1/plugins/shelves?placement=home";
        let res = app.call("GET", shelves, None, &admin).await;
        assert_eq!(res.body[0]["title"], json!("Picked for you"));
        let at = "2026-01-01T00:00:00.000000Z";
        let owned = Uuid::new_v4();
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let item = |id: Uuid, position: i32, kind: &str, provider: &str| {
            format!(
                "INSERT INTO plugin_shelf_items (id, shelf_id, position, media_type, provider, \
                 provider_id, title, inserted_at, updated_at) \
                 SELECT '{id}', id, {position}, '{kind}', '{provider}', 77, 'Copper Tide', '{at}', '{at}' \
                 FROM plugin_shelves"
            )
        };
        execute_all(
            &app.state.db,
            &[
                &format!("UPDATE plugin_shelves SET filled_at = '{at}'"),
                &item(first, 0, "tv_show", "tvdb"),
                &item(second, 1, "movie", "tmdb"),
                &format!(
                    "INSERT INTO media_items (id, type, title, tvdb_id, tmdb_id, monitored, inserted_at, updated_at) \
                     VALUES ('{owned}', 'tv_show', 'Copper Tide', 77, NULL, true, '{at}', '{at}')"
                ),
            ],
        )
        .await;
        let res = app.call("GET", shelves, None, &admin).await;
        let items = &res.body[0]["items"];
        assert_eq!(items[0]["library_item_id"], json!(owned), "{backend:?}");
        assert_eq!(items[0]["library_monitored"], json!(true));
        assert_eq!(items[1]["library_item_id"], Value::Null);
        assert_eq!(items[1]["added"], json!(false));

        // What the rating answers is what undo takes back.
        let path = format!("/api/v1/plugins/shelves/items/{second}");
        let rating = Some(json!({"rating": "down"}));
        let rated = app
            .call("POST", &format!("{path}/rate"), rating, &admin)
            .await;
        assert_eq!(rated.status, StatusCode::OK, "{}", rated.body);
        let undo = Some(rated.body);
        let res = app
            .call("POST", &format!("{path}/undo-rating"), undo, &admin)
            .await;
        assert_eq!(res.body, json!({"restored": true}), "{backend:?}");
        let res = app.call("GET", shelves, None, &admin).await;
        assert_eq!(res.body[0]["items"].as_array().unwrap().len(), 2);
    }
}
