//! The plugin side of the Media Servers page through the full app on every
//! backend: the instance list with health, last run and links, the row
//! actions, the setup walk, and that neither tokens nor another role gets out
//! or in.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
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
use mydia_http::{AppState, Feature, ProvideCtx};
use mydia_media_servers::{MediaServers, RecordRunInput};
use mydia_plugins::error::PluginError;
use mydia_plugins::runtime::{ContractVersion, GuestCall, GuestCallResult, GuestRuntime, Handler};
use mydia_plugins::{ConfiguredPluginsFeature, PluginsService, account_links, instances};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const SLUG: &str = "fakemedia";
const BASE: &str = "/api/v1/plugins";

#[derive(Default)]
struct RuntimeState {
    running: HashSet<String>,
    calls: Vec<GuestCall>,
    responses: VecDeque<GuestCallResult>,
}

struct FakeRuntime {
    state: Mutex<RuntimeState>,
    /// A guest call takes one permit; a test that holds them all keeps a call
    /// running.
    gate: tokio::sync::Semaphore,
}

impl Default for FakeRuntime {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            gate: tokio::sync::Semaphore::new(1),
        }
    }
}

impl FakeRuntime {
    fn push(&self, response: GuestCallResult) {
        self.state.lock().unwrap().responses.push_back(response);
    }

    fn push_screen(&self, step: &str, body: &Value) {
        self.push(GuestCallResult::Setup(json!({
            "step": step,
            "body": body,
            "next_state_json": "{\"note\":\"state-secret\"}",
            "credentials": [],
            "error": null,
        })));
    }

    fn calls(&self, handler: Handler) -> Vec<GuestCall> {
        self.state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|call| call.handler == handler)
            .cloned()
            .collect()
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
        self.state.lock().unwrap().calls.push(call);
        let _permit = self.gate.acquire().await.unwrap();
        Ok(self
            .state
            .lock()
            .unwrap()
            .responses
            .pop_front()
            .unwrap_or_else(|| GuestCallResult::Json(json!({}))))
    }
}

struct App {
    router: Router,
    state: AppState,
    runtime: Arc<FakeRuntime>,
    admin: String,
    admin_id: Uuid,
    _db: TestDb,
}

impl App {
    /// A server with the fake media server plugin installed and approved.
    async fn new(backend: mydia_db::Backend, extra: &[(&str, &str)]) -> App {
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
        let runtime = Arc::new(FakeRuntime::default());
        let plugins = Arc::new(ConfiguredPluginsFeature::new(runtime.clone())) as Arc<dyn Feature>;
        let features: Vec<Arc<dyn Feature>> = mydia_server::features()
            .into_iter()
            .map(|f| {
                if f.name() == "plugins" {
                    plugins.clone()
                } else {
                    f
                }
            })
            .collect();
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(64),
            clock: Arc::new(FixedClock::new(
                DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
            )),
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
        let mut app = App {
            router: mydia_server::app(state.clone(), &features),
            state,
            runtime,
            admin: String::new(),
            admin_id: Uuid::nil(),
            _db: test_db,
        };
        (app.admin, app.admin_id) = app.session("ada", Role::Admin).await;
        let res = app
            .call(
                "POST",
                "/sideload",
                // base64("fake-wasm-bytes")
                Some(json!({"manifest": manifest(), "wasm_base64": "ZmFrZS13YXNtLWJ5dGVz", "approve": true})),
            )
            .await;
        assert!(res.0.is_success(), "{} {}", res.0, res.1);
        app
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        cookie: &str,
    ) -> (StatusCode, Value, Option<String>) {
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
        (status, body, cookie)
    }

    /// An admin call under `/api/v1/plugins`.
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (status, body, _) = self
            .request(method, &format!("{BASE}{path}"), body, &self.admin)
            .await;
        (status, body)
    }

    async fn ok(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, body) = self.call(method, path, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {body}");
        body
    }

    async fn session(&self, username: &str, role: Role) -> (String, Uuid) {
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
        let (status, body, cookie) = self
            .request(
                "POST",
                "/api/v1/accounts/session",
                Some(json!({"username": username, "password": "password1"})),
                "",
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        (cookie.unwrap(), user.id)
    }

    fn plugins(&self) -> PluginsService {
        PluginsService::from_state(&self.state)
    }

    async fn instances(&self) -> Vec<instances::InstanceRecord> {
        instances::list(&self.state.db, SLUG).await.unwrap()
    }

    async fn create(&self, name: &str) -> String {
        let instance = self
            .ok(
                "POST",
                &format!("/{SLUG}/instances"),
                Some(json!({
                    "name": name,
                    "settings": {"url": "http://192.168.1.5:32400", "token": "stored-token"},
                    "approved_endpoints": [
                        {"scheme": "http", "host": "192.168.1.5", "port": 32400},
                        {"scheme": "https", "host": "media.example.com", "port": 443}
                    ],
                })),
            )
            .await;
        assert_eq!(
            instance["settings"],
            json!({"url": "http://192.168.1.5:32400"})
        );
        instance["id"].as_str().unwrap().to_owned()
    }

    async fn start(&self, body: Value) -> Value {
        self.ok("POST", &format!("/{SLUG}/setup/start"), Some(body))
            .await
    }

    async fn advance(&self, session: &Value, input: Value) -> Value {
        self.ok("POST", &setup_path(session, "advance"), Some(input))
            .await
    }
}

fn setup_path(session: &Value, action: &str) -> String {
    let id = session["session_id"].as_str().unwrap();
    format!("/{SLUG}/setup/{id}/{action}")
}

fn manifest() -> Value {
    json!({
        "slug": SLUG,
        "name": "Fake Media",
        "version": "1.0.0",
        "description": "A media server plugin",
        "author": "Mydia",
        "multi_instance": true,
        "category": "media_server",
        "setup": true,
        "capabilities": {"net:http": ["api.example.com"], "events:subscribe": ["playback.finished"], "users:connections": []},
        "settings_schema": [
            {"key": "url", "type": "url", "label": "Server URL", "grants_host": true},
            {"key": "token", "type": "secret", "label": "Token"}
        ]
    })
}

fn choice() -> Value {
    json!({"choice": {"title": "Pick a server", "options": [
        {
            "id": "lan", "label": "Living room", "detail": "Local", "badge": null,
            "endpoints": [{"scheme": "http", "host": "10.0.0.8", "port": 32400}],
            "credentials": [{"role": "owner", "token": "option-token"}]
        },
        {
            "id": "broken", "label": "Broken", "detail": null, "badge": null,
            "endpoints": [{"scheme": "ftp", "host": "10.0.0.9", "port": 21}],
            "credentials": []
        }
    ]}})
}

fn mapping(user: Uuid) -> Value {
    json!({"mapping": {
        "title": "Who is who?",
        "accounts": [
            {"id": "a1", "name": " ADA ", "admin": true},
            {"id": "a2", "name": "Someone", "admin": false},
            {"id": "a3", "name": "Nobody", "admin": false}
        ],
        "suggestions": [
            {"remote_account_id": "a2", "user_id": user},
            {"remote_account_id": "a3", "user_id": "not-a-user"}
        ]
    }})
}

#[tokio::test]
async fn plugin_media_servers_list_health_runs_links_and_actions() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let empty = app.ok("GET", "/media-servers", None).await;
        assert_eq!(
            empty,
            json!({
                "plugins": [{"slug": SLUG, "name": "Fake Media"}],
                "instances": [],
                "legacy_declarations": [],
            })
        );

        let id = app.create("Living room").await;
        let instance_id = Uuid::parse_str(&id).unwrap();
        account_links::put_credential(
            &app.state.db,
            app.state.clock.as_ref(),
            instance_id,
            "owner",
            "owner-token",
        )
        .await
        .unwrap();
        account_links::upsert_user_flow_link(
            &app.state.db,
            app.state.clock.as_ref(),
            instance_id,
            app.admin_id,
            account_links::UserLinkAttrs {
                access_token: Some("user-token".to_owned()),
                external_user_id: Some("a1".to_owned()),
                external_username: Some("ada-remote".to_owned()),
                ..account_links::UserLinkAttrs::default()
            },
        )
        .await
        .unwrap();
        MediaServers::from_state(&app.state)
            .record_run(RecordRunInput {
                provider: format!("plugin:{SLUG}"),
                provider_instance_id: id.clone(),
                status: "partial".to_owned(),
                counts: Some(json!({"pulled": 3, "pushed": 1, "errors": 2})),
                error: Some("two items failed".to_owned()),
                ..RecordRunInput::default()
            })
            .await
            .unwrap();

        app.runtime.push(GuestCallResult::Health(json!({
            "status": "degraded",
            "message": "address changed",
            "action": "confirm_endpoints",
        })));
        let health = app
            .ok("POST", &format!("/{SLUG}/instances/{id}/health"), None)
            .await;
        assert_eq!(health["status"], "degraded");
        assert_eq!(health["action"], "confirm_endpoints");

        let list = app.ok("GET", "/media-servers", None).await;
        let row = &list["instances"][0];
        assert_eq!(row["name"], "Living room");
        assert_eq!(row["plugin_name"], "Fake Media");
        assert_eq!(row["read_only"], false);
        assert_eq!(row["setup"], true);
        assert_eq!(row["health"]["message"], "address changed");
        assert_eq!(row["last_run"]["status"], "partial");
        assert_eq!(row["last_run"]["counts"]["errors"], 2);
        assert_eq!(row["links"].as_array().unwrap().len(), 1);
        assert_eq!(row["links"][0]["name"], "ada-remote");
        assert_eq!(row["links"][0]["status"], "active");
        assert_eq!(
            row["approved_endpoints"][0]["label"],
            "http://192.168.1.5:32400"
        );
        for path in ["/media-servers", "", &format!("/{SLUG}/instances")] {
            let body = app.ok("GET", path, None).await.to_string();
            for token in ["owner-token", "user-token", "stored-token"] {
                assert!(!body.contains(token), "{path} returned {token}");
            }
        }

        // An address goes by value; one that is not approved changes nothing.
        let endpoints = format!("/{SLUG}/instances/{id}/endpoints");
        app.ok(
            "DELETE",
            &format!("{endpoints}?scheme=http&host=192.168.1.5&port=9"),
            None,
        )
        .await;
        assert_eq!(app.instances().await[0].approved_endpoints.len(), 2);
        let updated = app
            .ok(
                "DELETE",
                &format!("{endpoints}?scheme=http&host=192.168.1.5&port=32400"),
                None,
            )
            .await;
        assert_eq!(
            updated["approved_endpoints"],
            json!([{"scheme": "https", "host": "media.example.com", "port": 443}])
        );

        // The guest reports a link the server no longer accepts.
        app.runtime.push(GuestCallResult::Json(
            json!({"connections_invalid": [app.admin_id.to_string()]}),
        ));
        app.ok("POST", &format!("/{SLUG}/instances/{id}/sync"), None)
            .await;
        for _ in 0..200 {
            if app.instances().await[0].last_scheduled_at.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            app.instances().await[0].last_scheduled_at,
            Some(app.state.clock.now()),
            "a manual run counts as a run"
        );
        let list = app.ok("GET", "/media-servers", None).await;
        assert_eq!(list["instances"][0]["links"][0]["status"], "error");
        let calls = app.runtime.calls(Handler::OnSchedule);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].instance_id, Some(instance_id));

        // Settings written back without the hidden secret keep it.
        app.ok(
            "PATCH",
            &format!("/{SLUG}/instances/{id}"),
            Some(json!({"enabled": false, "settings": {"url": "http://192.168.1.6:32400"}})),
        )
        .await;
        let stored = app.instances().await.remove(0);
        assert_eq!(stored.settings["token"], "stored-token");
        assert_eq!(stored.settings["url"], "http://192.168.1.6:32400");
        let list = app.ok("GET", "/media-servers", None).await;
        assert_eq!(list["instances"][0]["enabled"], false);
        assert_eq!(list["instances"][0]["health"]["status"], "disabled");

        app.ok("DELETE", &format!("/{SLUG}/instances/{id}"), None)
            .await;
        let (status, _) = app
            .call("POST", &format!("/{SLUG}/instances/{id}/sync"), None)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn plugin_media_servers_declared_instances_are_read_only() {
    for backend in backends() {
        let app = App::new(
            backend,
            &[
                ("PLUGIN_FAKEMEDIA_1_NAME", "Declared"),
                ("PLUGIN_FAKEMEDIA_1_URL", "http://10.0.0.8:32400"),
                ("PLUGIN_FAKEMEDIA_1_TOKEN", "env-token"),
                ("MEDIA_SERVER_1_NAME", "Old style"),
                ("MEDIA_SERVER_1_TYPE", "plex"),
                ("MEDIA_SERVER_1_URL", "http://10.0.0.9:32400"),
                ("MEDIA_SERVER_1_TOKEN", "legacy-token"),
            ],
        )
        .await;
        app.plugins().sync_declarations().await.unwrap();

        let list = app.ok("GET", "/media-servers", None).await;
        assert_eq!(list["legacy_declarations"], json!(["Old style"]));
        assert!(!list.to_string().contains("-token"), "{list}");
        let row = &list["instances"][0];
        assert_eq!(row["name"], "Declared");
        assert_eq!(row["read_only"], true);
        let id = row["id"].as_str().unwrap();

        let instance = format!("/{SLUG}/instances/{id}");
        let endpoint = format!("{instance}/endpoints?scheme=http&host=10.0.0.8&port=32400");
        let setup = format!("/{SLUG}/setup/start");
        for (method, path, body) in [
            ("PATCH", instance.as_str(), Some(json!({"enabled": false}))),
            ("DELETE", instance.as_str(), None),
            ("DELETE", endpoint.as_str(), None),
            ("POST", setup.as_str(), Some(json!({"instance_id": id}))),
        ] {
            let (status, body) = app.call(method, path, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
        }
        assert_eq!(app.instances().await[0].approved_endpoints.len(), 1);
        // Running one is not a change.
        app.ok("POST", &format!("{instance}/sync"), None).await;
    }
}

#[tokio::test]
async fn plugin_setup_walk_applies_answers_and_hides_tokens() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let (_, bob) = app.session("bob", Role::User).await;

        app.runtime.push_screen("server", &choice());
        let session = app.start(json!({})).await;
        assert_eq!(session["status"], "active");
        assert_eq!(session["screen"]["kind"], "choice");
        let option = &session["screen"]["options"][0];
        assert_eq!(
            option["endpoints"],
            json!([{"label": "http://10.0.0.8:32400", "private": true}])
        );
        let text = session.to_string();
        assert!(!text.contains("option-token") && !text.contains("state-secret"));
        let draft = app.instances().await.remove(0);
        assert_eq!((draft.name.as_str(), draft.enabled), ("Fake Media", false));

        // Answers the host refuses keep the screen and never reach the guest.
        let refused = app.advance(&session, json!({"option_id": "nope"})).await;
        assert_eq!(refused["error"], "Choose one of the options.");
        let refused = app.advance(&session, json!({"option_id": "broken"})).await;
        assert_eq!(
            refused["error"],
            "The server address ftp://10.0.0.9:21 is not valid. Use a full http:// or https:// address with a port between 1 and 65535."
        );
        assert_eq!(refused["screen"]["kind"], "choice");
        assert_eq!(app.runtime.calls(Handler::Setup).len(), 1);

        app.runtime.push_screen("accounts", &mapping(bob));
        let session = app.advance(&session, json!({"option_id": "lan"})).await;
        assert_eq!(session["error"], Value::Null);
        assert_eq!(
            session["screen"],
            json!({
                "kind": "mapping",
                "title": "Who is who?",
                "accounts": [
                    {"id": "a1", "name": " ADA ", "admin": true},
                    {"id": "a2", "name": "Someone", "admin": false},
                    {"id": "a3", "name": "Nobody", "admin": false}
                ],
                "suggestions": [
                    {"remote_account_id": "a1", "user_id": app.admin_id},
                    {"remote_account_id": "a2", "user_id": bob}
                ],
            })
        );
        let owner = account_links::credential(&app.state.db, draft.id, "owner")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(owner.access_token.as_deref(), Some("option-token"));

        let doubled = app
            .advance(&session, json!({"mapping": {"a1": bob, "a2": bob}}))
            .await;
        assert_eq!(
            doubled["error"],
            "Each Mydia user can be linked to one account."
        );
        app.runtime
            .push_screen("done", &json!({"done": "All set."}));
        let done = app
            .advance(
                &session,
                json!({"mapping": {"a1": "", "a2": bob, "a3": ""}}),
            )
            .await;
        assert_eq!(done["status"], "done");
        assert_eq!(
            done["screen"],
            json!({"kind": "done", "summary": "All set."})
        );
        let instance = app.instances().await.remove(0);
        assert!(instance.enabled);
        assert_eq!(instance.approved_endpoints.len(), 1);

        // Saving the same mapping again leaves a paused link paused.
        let link = account_links::user_link(&app.state.db, instance.id, bob)
            .await
            .unwrap()
            .unwrap();
        account_links::set_token(&app.state.db, link.id, "minted")
            .await
            .unwrap();
        account_links::set_status(&app.state.db, link.id, "disabled", None)
            .await
            .unwrap();
        app.runtime.push_screen("accounts", &mapping(bob));
        let session = app
            .start(json!({"instance_id": instance.id, "step": "accounts"}))
            .await;
        let calls = app.runtime.calls(Handler::Setup);
        assert_eq!(calls.last().unwrap().payload["step"], "accounts");
        app.runtime.push_screen("done", &json!({"done": "Saved."}));
        app.advance(&session, json!({"mapping": {"a2": bob}})).await;
        let link = account_links::user_link(&app.state.db, instance.id, bob)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(link.status, "disabled");
        assert_eq!(link.access_token.as_deref(), Some("minted"));
    }
}

#[tokio::test]
async fn plugin_setup_cancel_undoes_the_walk_even_while_a_step_runs() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;

        // On an existing instance only this walk's addresses are withdrawn.
        let id = app.create("Attic").await;
        app.runtime.push_screen("server", &choice());
        let session = app.start(json!({"instance_id": id})).await;
        app.runtime.push_screen("server", &choice());
        app.advance(&session, json!({"option_id": "lan"})).await;
        assert_eq!(app.instances().await[0].approved_endpoints.len(), 3);
        app.ok("POST", &setup_path(&session, "cancel"), None).await;
        assert_eq!(app.instances().await[0].approved_endpoints.len(), 2);
        let (status, _) = app.call("POST", &setup_path(&session, "poll"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Cancelled mid-call, the draft goes when the call lands.
        app.runtime.push_screen("server", &choice());
        let session = app.start(json!({"name": "Draft"})).await;
        assert_eq!(app.instances().await.len(), 2);
        let running = app.runtime.gate.acquire().await.unwrap();
        app.runtime.push_screen("server", &choice());
        let path = setup_path(&session, "advance");
        let advance = app.call("POST", &path, Some(json!({"option_id": "lan"})));
        let cancel = async {
            while app.runtime.calls(Handler::Setup).len() < 4 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let (status, _) = app
                .call("POST", &path, Some(json!({"option_id": "lan"})))
                .await;
            assert_eq!(status, StatusCode::CONFLICT);
            app.ok("POST", &setup_path(&session, "cancel"), None).await;
            drop(running);
        };
        let ((status, _), ()) = tokio::join!(advance, cancel);
        assert_eq!(status, StatusCode::NOT_FOUND);
        let names: Vec<_> = app.instances().await.into_iter().map(|i| i.name).collect();
        assert_eq!(names, ["Attic"]);
    }
}

#[tokio::test]
async fn plugin_setup_polls_an_external_sign_in() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let auth = json!({"external_auth": {
            "url": "https://auth.example.com/", "poll_after_seconds": 2, "message": null
        }});
        app.runtime.push_screen("poll", &auth);
        let session = app.start(json!({})).await;
        assert_eq!(
            session["screen"],
            json!({
                "kind": "external_auth",
                "url": "https://auth.example.com/",
                "poll_after_seconds": 2,
                "message": null,
            })
        );
        let form = json!({"form": {"title": "Details", "fields": [
            {"key": "url", "label": "URL", "field_type": "url", "required": true,
             "options": [], "default_value": "http://10.0.0.8:32400"},
            {"key": "token", "label": "Token", "field_type": "secret", "required": false,
             "options": [], "default_value": "guest-token"}
        ]}});
        app.runtime.push_screen("manual", &form);
        let session = app.ok("POST", &setup_path(&session, "poll"), None).await;
        assert_eq!(session["screen"]["kind"], "form");
        assert_eq!(
            session["screen"]["fields"][0]["default_value"],
            "http://10.0.0.8:32400"
        );
        assert!(!session.to_string().contains("guest-token"));
        let missing = app.advance(&session, json!({"url": " "})).await;
        assert_eq!(missing["error"], "URL is required.");
        app.runtime
            .push_screen("done", &json!({"done": "Connected."}));
        let done = app
            .advance(
                &session,
                json!({"url": "http://10.0.0.8:32400", "token": "typed-token"}),
            )
            .await;
        assert_eq!(done["status"], "done");
        let instance = app.instances().await.remove(0);
        assert_eq!(instance.settings["token"], "typed-token");
        assert_eq!(instance.approved_endpoints[0].host, "10.0.0.8");
    }
}

#[tokio::test]
async fn plugin_media_servers_are_admin_only() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let id = app.create("Living room").await;
        let (user, _) = app.session("bob", Role::User).await;
        let instance = format!("{BASE}/{SLUG}/instances/{id}");
        let session = Uuid::new_v4();
        for (method, path, body) in [
            ("GET", format!("{BASE}/media-servers"), None),
            ("PATCH", instance.clone(), Some(json!({"enabled": false}))),
            ("DELETE", instance.clone(), None),
            ("POST", format!("{instance}/sync"), None),
            ("POST", format!("{instance}/health"), None),
            (
                "DELETE",
                format!("{instance}/endpoints?scheme=http&host=192.168.1.5&port=32400"),
                None,
            ),
            (
                "POST",
                format!("{BASE}/{SLUG}/setup/start"),
                Some(json!({})),
            ),
            (
                "POST",
                format!("{BASE}/{SLUG}/setup/{session}/advance"),
                Some(json!({})),
            ),
            ("POST", format!("{BASE}/{SLUG}/setup/{session}/poll"), None),
            (
                "POST",
                format!("{BASE}/{SLUG}/setup/{session}/cancel"),
                None,
            ),
        ] {
            let (status, _, _) = app.request(method, &path, body.clone(), &user).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
            let (status, _, _) = app.request(method, &path, body, "").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        }
        assert!(app.instances().await[0].enabled);
        assert_eq!(app.instances().await.len(), 1);
    }
}
