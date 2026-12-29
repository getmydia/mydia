//! `/api/v1/indexers` through the full app on every backend: Elixir's five
//! controller routes (auth, shapes), CRUD, tracker rules/sightings, Cardigann
//! definition management, search and search stats.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::uninlined_format_args,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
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
    cookie: Option<String>,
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
}

// ---- Fake HTTP server ----

#[derive(Clone)]
#[expect(dead_code, reason = "fake server records all request parts")]
struct RequestRecord {
    method: String,
    path: String,
    query: HashMap<String, Vec<String>>,
    headers: HashMap<String, String>,
}

impl RequestRecord {
    fn query_value(&self, key: &str) -> Option<&str> {
        self.query
            .get(key)
            .and_then(|v| v.first())
            .map(String::as_str)
    }
}

type Handler = Arc<dyn Fn(&RequestRecord) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync>;

#[derive(Clone)]
struct FakeState {
    handler: Handler,
    requests: Arc<Mutex<Vec<RequestRecord>>>,
}

fn percent_decode(raw: &str) -> String {
    let mut bytes = Vec::new();
    let src = raw.as_bytes();
    let mut i = 0;
    while i < src.len() {
        match src[i] {
            b'+' => {
                bytes.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < src.len() => {
                let hex = &raw[i + 1..i + 3];
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    bytes.push(byte);
                    i += 3;
                } else {
                    bytes.push(b'%');
                    i += 1;
                }
            }
            other => {
                bytes.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

async fn fake_fallback(State(state): State<FakeState>, req: Request<Body>) -> Response {
    let method = req.method().to_string();
    let uri = req.uri().clone();
    let mut query: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(raw) = uri.query() {
        for pair in raw.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            query
                .entry(percent_decode(k))
                .or_default()
                .push(percent_decode(v));
        }
    }
    let headers: HashMap<String, String> = req
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_ascii_lowercase(), v.to_str().ok()?.to_owned())))
        .collect();
    let record = RequestRecord {
        method,
        path: uri.path().to_owned(),
        query,
        headers,
    };
    state.requests.lock().unwrap().push(record.clone());
    let (status, headers, body) = (state.handler)(&record);
    let mut builder = Response::builder().status(status);
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    builder
        .body(Body::from(body))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

struct FakeServer {
    base: String,
    requests: Arc<Mutex<Vec<RequestRecord>>>,
    _addr: SocketAddr,
}

impl FakeServer {
    async fn start<F>(handler: F) -> Self
    where
        F: Fn(&RequestRecord) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync + 'static,
    {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let state = FakeState {
            handler: Arc::new(handler),
            requests: requests.clone(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = Router::new().fallback(fake_fallback).with_state(state);
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            base: format!("http://{addr}"),
            requests,
            _addr: addr,
        }
    }
}

const NEWZNAB_CAPS: &str = r#"<?xml version="1.0"?>
<caps><server appname="NZB" version="2.0"/><categories><category id="2000" name="Movies"/></categories></caps>"#;

const NEWZNAB_RESULTS: &str = r#"<?xml version="1.0"?>
<rss xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel>
<item>
  <title>Matrix.1999.1080p.BluRay.x264</title>
  <guid>guid-matrix</guid>
  <enclosure url="http://example.test/dl/matrix.nzb" length="2048"/>
  <newznab:attr name="category" value="2040"/>
  <newznab:attr name="completion" value="95"/>
</item>
</channel></rss>"#;

async fn prowlarr_server() -> FakeServer {
    FakeServer::start(|req| match req.path.as_str() {
        "/api/v1/system/status" => (
            200,
            vec![("content-type".to_owned(), "application/json".to_owned())],
            json!({"version": "1.0.0", "appName": "Prowlarr"})
                .to_string()
                .into_bytes(),
        ),
        "/api/v1/indexerstatus" | "/api/v1/indexer" => (
            200,
            vec![("content-type".to_owned(), "application/json".to_owned())],
            b"[]".to_vec(),
        ),
        _ => (404, vec![], b"not found".to_vec()),
    })
    .await
}

async fn newznab_server() -> FakeServer {
    FakeServer::start(|req| match req.query_value("t") {
        Some("caps") => (
            200,
            vec![("content-type".to_owned(), "application/xml".to_owned())],
            NEWZNAB_CAPS.as_bytes().to_vec(),
        ),
        Some("search") => (
            200,
            vec![("content-type".to_owned(), "application/xml".to_owned())],
            NEWZNAB_RESULTS.as_bytes().to_vec(),
        ),
        _ => (404, vec![], b"not found".to_vec()),
    })
    .await
}

#[tokio::test]
async fn indexers_api_elixir_routes_auth_shapes_and_crud() {
    for backend in backends() {
        let fake = prowlarr_server().await;
        let app = App::new(backend, &[]).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("user", Role::User).await;

        // Unauthenticated is a 401; any signed-in user can read (Elixir's
        // controller uses require_authenticated, not require_admin).
        let res = app.call("GET", "/api/v1/indexers", None, "").await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        let res = app.call("GET", "/api/v1/indexers", None, &user).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["data"].as_array().unwrap().len(), 0);

        // Creating a config is admin-only.
        let create_body = json!({
            "name": "Main Prowlarr",
            "type": "prowlarr",
            "base_url": fake.base,
            "api_key": "secret-key",
        });
        let res = app
            .call("POST", "/api/v1/indexers", Some(create_body.clone()), &user)
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        let res = app
            .call("POST", "/api/v1/indexers", Some(create_body), &admin)
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        assert_eq!(res.body["api_key"], "***");
        assert_eq!(res.body["type"], "prowlarr");
        assert_eq!(res.body["enabled"], true);
        assert_eq!(res.body["priority"], 1);
        let id = res.body["id"].as_str().unwrap().to_owned();

        // List shape.
        let res = app.call("GET", "/api/v1/indexers", None, &user).await;
        assert_eq!(res.status, StatusCode::OK);
        let row = &res.body["data"][0];
        assert_eq!(row["id"], id);
        assert_eq!(row["name"], "Main Prowlarr");
        assert_eq!(row["type"], "prowlarr");
        assert_eq!(row["base_url"], fake.base);
        assert_eq!(row["health"]["status"], "healthy", "{}", row);
        assert_eq!(row["health"]["details"]["name"], "Prowlarr");
        assert_eq!(row["health"]["details"]["version"], "1.0.0");
        assert_eq!(row["health"]["details"]["app_name"], "Prowlarr");
        assert_eq!(row["rate_limit_stats"]["requests_last_minute"], 0);
        assert_eq!(row["consecutive_failures"], 0);
        assert!(row.get("api_key").is_none());

        // Show shape.
        let res = app
            .call("GET", &format!("/api/v1/indexers/{id}"), None, &user)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let detail = &res.body["data"];
        assert_eq!(detail["id"], id);
        assert_eq!(detail["api_key"], "***");
        assert_eq!(detail["indexer_ids"], json!([]));
        assert_eq!(detail["categories"], json!([]));
        assert_eq!(detail["health"]["status"], "healthy");
        assert_eq!(detail["connection_settings"], json!({}));

        // Test / reset / refresh.
        let res = app
            .call("POST", &format!("/api/v1/indexers/{id}/test"), None, &user)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["data"]["status"], "healthy");
        let res = app
            .call(
                "POST",
                &format!("/api/v1/indexers/{id}/reset-failures"),
                None,
                &user,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body["message"], "Failure counter reset successfully");
        let res = app
            .call("POST", "/api/v1/indexers/refresh", None, &user)
            .await;
        assert_eq!(res.status, StatusCode::ACCEPTED);
        assert_eq!(res.body["message"], "Health check refresh initiated");

        // Update and delete.
        let res = app
            .call(
                "PATCH",
                &format!("/api/v1/indexers/{id}"),
                Some(json!({"enabled": false, "priority": 3, "rate_limit": 15})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["enabled"], false);
        assert_eq!(res.body["priority"], 3);
        assert_eq!(res.body["rate_limit"], 15);

        // Missing ids use Elixir's `{"error": "Indexer not found"}` shape.
        let missing = Uuid::new_v4();
        for (method, path) in [
            ("GET", format!("/api/v1/indexers/{missing}")),
            ("POST", format!("/api/v1/indexers/{missing}/test")),
            ("POST", format!("/api/v1/indexers/{missing}/reset-failures")),
        ] {
            let res = app.call(method, &path, None, &user).await;
            assert_eq!(res.status, StatusCode::NOT_FOUND, "{method} {path}");
            assert_eq!(res.body["error"], "Indexer not found");
        }

        let res = app
            .call("DELETE", &format!("/api/v1/indexers/{id}"), None, &admin)
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
        let res = app
            .call("GET", &format!("/api/v1/indexers/{id}"), None, &user)
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);

        // Validation error shape.
        let res = app
            .call(
                "POST",
                "/api/v1/indexers",
                Some(json!({"name": "Bad", "type": "prowlarr"})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(res.body["error"]["code"], "invalid");
    }
}

#[tokio::test]
async fn indexers_api_search_tracker_rules_stats_and_definitions() {
    for backend in backends() {
        let server = newznab_server().await;
        let app = App::new(backend, &[("ENABLE_CARDIGANN", "true")]).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("user", Role::User).await;

        // Create a Newznab config.
        let res = app
            .call(
                "POST",
                "/api/v1/indexers",
                Some(json!({
                    "name": "FakeNZB",
                    "type": "newznab",
                    "base_url": server.base,
                    "api_key": "key",
                })),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        let indexer_id = res.body["id"].as_str().unwrap().to_owned();

        // Search route (signed-in user, not admin).
        let res = app
            .call(
                "GET",
                "/api/v1/indexers/search?q=Matrix&library_type=movies",
                None,
                &user,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["indexers_searched"], 1, "{}", res.body);
        assert!(res.body["indexer_errors"].as_array().unwrap().is_empty());
        let results = res.body["results"].as_array().unwrap();
        assert_eq!(results.len(), 1, "{}", res.body);
        assert_eq!(results[0]["title"], "Matrix.1999.1080p.BluRay.x264");
        assert_eq!(results[0]["category"], 2040);
        assert_eq!(results[0]["download_protocol"], "nzb");
        assert_eq!(results[0]["indexer"], "FakeNZB");
        let last = server.requests.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last.query_value("q"), Some("Matrix"));
        assert_eq!(
            last.query_value("cat"),
            Some("2000,2010,2020,2030,2040,2045,2050,2060,2070,2080")
        );

        // The links carry the indexer's API key, so only those who may grab
        // a release get them.
        assert!(
            results[0]["download_url"]
                .as_str()
                .unwrap()
                .starts_with("http")
        );
        let looker = app.session("looker", Role::Guest).await;
        let res = app
            .call("GET", "/api/v1/indexers/search?q=Matrix", None, &looker)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let hidden = &res.body["results"][0];
        assert_eq!(hidden["title"], "Matrix.1999.1080p.BluRay.x264");
        let id = hidden["download_url"].as_str().unwrap();
        assert!(id.starts_with("release:"), "{id}");
        assert_eq!(hidden["guid"], Value::Null);
        assert!(!hidden.to_string().contains("http"), "{hidden}");

        // Empty query short-circuits.
        let res = app
            .call("GET", "/api/v1/indexers/search?q=", None, &user)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body["indexers_searched"], 0);

        // Categories route.
        let res = app
            .call("GET", "/api/v1/indexers/categories", None, &user)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert!(res.body.as_array().unwrap().len() > 20);

        // Tracker rules CRUD.
        let res = app
            .call(
                "POST",
                "/api/v1/indexers/tracker-rules",
                Some(json!({
                    "tracker": "FakeNZB",
                    "seed_ratio": 1.5,
                    "seed_time": 120,
                    "private": true,
                    "query_limit": 10,
                })),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        let rule_id = res.body["id"].as_str().unwrap().to_owned();
        assert_eq!(res.body["tracker"], "FakeNZB");
        assert_eq!(res.body["seed_ratio"], 1.5);
        let res = app
            .call("GET", "/api/v1/indexers/tracker-rules", None, &admin)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body.as_array().unwrap().len(), 1);
        let res = app
            .call(
                "PATCH",
                &format!("/api/v1/indexers/tracker-rules/{rule_id}"),
                Some(json!({"grab_limit": 5})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body["grab_limit"], 5);
        let res = app
            .call(
                "GET",
                &format!("/api/v1/indexers/tracker-rules/{rule_id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body["seed_time"], 120);

        // Tracker sightings populated by the search.
        let res = app
            .call("GET", "/api/v1/indexers/trackers", None, &admin)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let trackers = res.body.as_array().unwrap();
        assert_eq!(trackers.len(), 1, "{}", res.body);
        assert_eq!(trackers[0]["tracker"], "FakeNZB");
        assert_eq!(trackers[0]["rule"]["tracker"], "FakeNZB");
        assert_eq!(trackers[0]["effective"]["private"], true);
        assert_eq!(trackers[0]["effective"]["minimum_seed_time"], 7200);

        let res = app
            .call(
                "DELETE",
                &format!("/api/v1/indexers/tracker-rules/{rule_id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);

        // Search stats (admin only).
        let res = app
            .call(
                "GET",
                "/api/v1/indexers/search/stats?window=day",
                None,
                &user,
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        let res = app
            .call(
                "GET",
                "/api/v1/indexers/search/stats?window=day",
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let summaries = res.body[&indexer_id].as_array().unwrap();
        // The user's search and the guest's.
        assert_eq!(summaries[0]["attempts"], 2);
        assert_eq!(summaries[0]["successes"], 2);
        assert_eq!(summaries[0]["avg_results"], 1.0);
        let res = app
            .call(
                "GET",
                &format!("/api/v1/indexers/search/failures?indexer_id={indexer_id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body.as_array().unwrap().len(), 0);

        // Cardigann definitions: insert one row directly (sync hits GitHub).
        let cardigann_server = FakeServer::start(|req| {
            let html = if req.path.starts_with("/search") || req.path == "/" {
                "<table><tr class=\"row\"><td class=\"title\">Matrix</td><td><a class=\"dl\" href=\"/dl/1.torrent\">dl</a></td></tr></table>"
            } else {
                "<html></html>"
            };
            (
                200,
                vec![("content-type".to_owned(), "text/html".to_owned())],
                html.as_bytes().to_vec(),
            )
        })
        .await;
        let definition_id = Uuid::new_v4();
        let yaml = format!(
            "---\nid: api-fake\nname: ApiFake\ndescription: API test\nlanguage: en-US\ntype: public\nencoding: UTF-8\nlinks:\n  - {}/\nsettings:\n  - name: cookie\n    type: text\n    label: Cookie\n  - name: freeleech\n    type: checkbox\n    label: Search freeleech only\n    default: false\n  - name: sort\n    type: select\n    label: Sort requested from site\n    default: 4\n    options:\n      4: created\n      7: seeders\ncaps:\n  modes:\n    search: [q]\nsearch:\n  paths:\n    - path: search\n      response:\n        type: html\n  rows:\n    selector: \"tr.row\"\n  fields:\n    title:\n      selector: td.title\n    download:\n      selector: a.dl\n      attribute: href\n",
            cardigann_server.base
        );
        let ts = "2027-01-01T00:00:00Z";
        let placeholder = match app.state.db.conn().get_database_backend() {
            sea_orm::DbBackend::Postgres => "$1",
            _ => "?",
        };
        let insert = format!(
            "INSERT INTO cardigann_definitions (id, indexer_id, name, description, language, type, encoding, links, capabilities, definition, schema_version, enabled, config, last_synced_at, inserted_at, updated_at, health_status, last_health_check_at, last_successful_query_at, consecutive_failures, flaresolverr_required, flaresolverr_enabled, active_link, link_status, in_library) \
             VALUES ('{definition_id}', 'api-fake', 'ApiFake', 'API test', 'en-US', 'public', 'UTF-8', '{{\"default\":\"{}/\"}}', '{{}}', {placeholder}, 'v11', false, NULL, '{ts}', '{ts}', '{ts}', 'unknown', NULL, NULL, 0, false, false, NULL, NULL, false)",
            cardigann_server.base
        );
        use sea_orm::{ConnectionTrait as _, Statement};
        let conn = app.state.db.conn();
        conn.execute_raw(Statement::from_sql_and_values(
            conn.get_database_backend(),
            &insert,
            [sea_orm::Value::from(yaml)],
        ))
        .await
        .unwrap();

        let res = app
            .call("GET", "/api/v1/indexers/cardigann/summary", None, &admin)
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body["total"], 1);
        assert_eq!(res.body["enabled"], 0);

        let res = app
            .call(
                "GET",
                "/api/v1/indexers/cardigann/definitions?search=api&type=public",
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body.as_array().unwrap().len(), 1);
        let def = &res.body[0];
        assert_eq!(def["id"], definition_id.to_string());
        assert_eq!(def["indexer_id"], "api-fake");
        assert_eq!(def["in_library"], false);
        assert_eq!(def["verified_engines"], json!([]));

        // The configure dialog gets the settings the definition declares.
        let settings_path =
            format!("/api/v1/indexers/cardigann/definitions/{definition_id}/settings");
        let res = app.call("GET", &settings_path, None, &admin).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(
            res.body,
            json!([
                {"name": "cookie", "type": "text", "label": "Cookie", "default": null, "options": []},
                {
                    "name": "freeleech", "type": "checkbox", "label": "Search freeleech only",
                    "default": "false", "options": []
                },
                {
                    "name": "sort", "type": "select", "label": "Sort requested from site",
                    "default": "4",
                    "options": [
                        {"value": "4", "label": "created"},
                        {"value": "7", "label": "seeders"}
                    ]
                },
            ])
        );
        let unknown = format!(
            "/api/v1/indexers/cardigann/definitions/{}/settings",
            Uuid::new_v4()
        );
        let res = app.call("GET", &unknown, None, &admin).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);

        // Enabling before adding to the library is refused.
        let res = app
            .call(
                "POST",
                &format!("/api/v1/indexers/cardigann/definitions/{definition_id}/enable"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);

        let res = app
            .call(
                "POST",
                &format!("/api/v1/indexers/cardigann/definitions/{definition_id}/add"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["in_library"], true);
        assert_eq!(res.body["enabled"], true);

        // The search page's picker lists it for a user who is not an admin.
        let guest = app.session("guest", Role::Guest).await;
        let res = app
            .call("GET", "/api/v1/indexers/searchable", None, &guest)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let listed = res.body.as_array().unwrap();
        assert!(listed.contains(&json!({
            "id": definition_id.to_string(),
            "name": "ApiFake",
            "type": "cardigann",
        })));

        let res = app
            .call(
                "PUT",
                &format!("/api/v1/indexers/cardigann/definitions/{definition_id}/config"),
                Some(json!({"config": {"cookie": "abc"}})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["config"], json!({"cookie": "abc"}));

        let res = app
            .call(
                "PUT",
                &format!("/api/v1/indexers/cardigann/definitions/{definition_id}/flaresolverr"),
                Some(json!({"enabled": true})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body["flaresolverr_enabled"], true);

        let res = app
            .call(
                "POST",
                &format!("/api/v1/indexers/cardigann/definitions/{definition_id}/disable"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body["enabled"], false);
        let res = app
            .call(
                "POST",
                &format!("/api/v1/indexers/cardigann/definitions/{definition_id}/enable"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body["enabled"], true);

        let res = app
            .call(
                "POST",
                &format!("/api/v1/indexers/cardigann/definitions/{definition_id}/test"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["success"], true, "{}", res.body);
        assert_eq!(res.body["status"], "healthy");

        let res = app
            .call(
                "POST",
                &format!("/api/v1/indexers/cardigann/definitions/{definition_id}/remove"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body["in_library"], false);
        assert_eq!(res.body["enabled"], false);
        let _ = cardigann_server;
    }
}

#[tokio::test]
async fn indexers_api_retest_paused_prowlarr_route() {
    for backend in backends() {
        let till = (Utc::now() + chrono::Duration::hours(2))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let fake = FakeServer::start(move |req| match req.path.as_str() {
            "/api/v1/indexerstatus" => (
                200,
                vec![("content-type".to_owned(), "application/json".to_owned())],
                json!([{"indexerId": 1, "disabledTill": till}])
                    .to_string()
                    .into_bytes(),
            ),
            "/api/v1/indexer" => (
                200,
                vec![("content-type".to_owned(), "application/json".to_owned())],
                json!([{"id": 1, "name": "Amber Tracker", "enable": true}])
                    .to_string()
                    .into_bytes(),
            ),
            "/api/v1/indexer/1" => (
                200,
                vec![("content-type".to_owned(), "application/json".to_owned())],
                json!({"id": 1}).to_string().into_bytes(),
            ),
            "/api/v1/indexer/test" => (200, vec![], Vec::new()),
            _ => (404, vec![], b"not found".to_vec()),
        })
        .await;
        let app = App::new(backend, &[]).await;
        let admin = app.session("admin", Role::Admin).await;
        let editor = app.session("user", Role::User).await;
        let viewer = app.session("viewer", Role::Readonly).await;

        let res = app
            .call(
                "POST",
                "/api/v1/indexers",
                Some(json!({
                    "name": "Paused Prowlarr",
                    "type": "prowlarr",
                    "base_url": fake.base,
                    "api_key": "key",
                })),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        let id = res.body["id"].as_str().unwrap().to_owned();

        // The manual search dialog offers it to everyone who may search.
        let res = app
            .call(
                "POST",
                &format!("/api/v1/indexers/{id}/retest-paused"),
                None,
                &viewer,
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);

        let res = app
            .call(
                "POST",
                &format!("/api/v1/indexers/{id}/retest-paused"),
                None,
                &editor,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["outcomes"][0]["indexer"]["id"], 1);
        assert_eq!(res.body["outcomes"][0]["status"], "ok");
        assert!(res.body["outcomes"][0].get("error").is_none());
        assert_eq!(res.body["paused"][0]["id"], 1);
        let posts = fake
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/api/v1/indexer/test")
            .count();
        assert_eq!(posts, 1);

        // A non-Prowlarr config answers empty.
        let res = app
            .call(
                "POST",
                "/api/v1/indexers",
                Some(json!({
                    "name": "Not Prowlarr",
                    "type": "newznab",
                    "base_url": fake.base,
                    "api_key": "key",
                })),
                &admin,
            )
            .await;
        let other_id = res.body["id"].as_str().unwrap().to_owned();
        let res = app
            .call(
                "POST",
                &format!("/api/v1/indexers/{other_id}/retest-paused"),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["outcomes"], json!([]));
        assert_eq!(res.body["paused"], json!([]));

        // Missing ids use Elixir's not-found shape.
        let res = app
            .call(
                "POST",
                &format!("/api/v1/indexers/{}/retest-paused", Uuid::new_v4()),
                None,
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(res.body["error"], "Indexer not found");
    }
}

#[tokio::test]
async fn indexers_api_admin_page_support_routes() {
    for backend in backends() {
        let flare = FakeServer::start(|req| match req.path.as_str() {
            "/v1" => (
                200,
                vec![("content-type".to_owned(), "application/json".to_owned())],
                json!({"status": "ok", "version": "3.3.21", "sessions": []})
                    .to_string()
                    .into_bytes(),
            ),
            _ => (404, vec![], b"not found".to_vec()),
        })
        .await;
        let app = App::new(
            backend,
            &[
                ("FLARESOLVERR_ENABLED", "true"),
                ("FLARESOLVERR_URL", flare.base.as_str()),
            ],
        )
        .await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("user", Role::User).await;

        // The generated client calls the trailing-slash spelling.
        let res = app.call("GET", "/api/v1/indexers/", None, &user).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["data"].as_array().unwrap().len(), 0);

        // Engine picker: Cardigann is on by default (Elixir's config.exs).
        let res = app
            .call("GET", "/api/v1/indexers/cardigann/engine", None, &admin)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["enabled"], true);
        assert_eq!(res.body["active"], "builtin");
        assert_eq!(res.body["desired"], "builtin");
        assert_eq!(res.body["transition"], Value::Null);
        let res = app
            .call("GET", "/api/v1/indexers/cardigann/engine", None, &user)
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        // Choosing the engine that is chosen already downloads nothing.
        for (session, status) in [(&admin, StatusCode::OK), (&user, StatusCode::FORBIDDEN)] {
            let body = Some(json!({"engine": "builtin"}));
            let res = app
                .call("PUT", "/api/v1/indexers/cardigann/engine", body, session)
                .await;
            assert_eq!(res.status, status, "{}", res.body);
        }

        // FlareSolverr summary probes the configured URL; env makes it read-only.
        let res = app
            .call("GET", "/api/v1/indexers/flaresolverr", None, &admin)
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["enabled"], true);
        assert_eq!(res.body["configured"], true);
        assert_eq!(res.body["env"], true);
        assert_eq!(res.body["status"], "healthy");
        assert_eq!(res.body["version"], "3.3.21");

        // The modal's Test probes the form URL, admin only.
        let res = app
            .call(
                "POST",
                "/api/v1/indexers/flaresolverr/test",
                Some(json!({"url": flare.base})),
                &user,
            )
            .await;
        assert_eq!(res.status, StatusCode::FORBIDDEN);
        let res = app
            .call(
                "POST",
                "/api/v1/indexers/flaresolverr/test",
                Some(json!({"url": flare.base})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["status"], "healthy");
        let res = app
            .call(
                "POST",
                "/api/v1/indexers/flaresolverr/test",
                Some(json!({"url": "not a url"})),
                &admin,
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["status"], "unhealthy");
        assert_eq!(res.body["error"], "Not a valid http(s) URL");
    }
}

/// A download client reads a link that is no URL as a path on its own host.
#[tokio::test]
async fn a_grab_takes_only_http_https_and_magnet_links() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let user = app.session("user", Role::User).await;
        for link in ["/etc/passwd", "file:///etc/passwd", "C:\\secret.torrent"] {
            let res = app
                .call(
                    "POST",
                    "/api/v1/indexers/grab",
                    Some(json!({"result": {
                        "title": "Movie", "size": 1, "download_url": link, "indexer": "x",
                    }})),
                    &user,
                )
                .await;
            assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{link}");
            assert!(res.body.to_string().contains("http, https or magnet"));
        }
    }
}
