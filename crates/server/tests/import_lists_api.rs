//! `/api/v1/import-lists` through the full app on SQLite and Postgres:
//! admin gating, disabled flag, CRUD/presets, test/list/sync routes, item
//! filters/pagination and add/ignore/reset, plus `OpenAPI` paths. Service rules
//! are covered in `mydia-import-lists`; here because signing in needs
//! `accounts` and the add hook fetches through the metadata relay.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request as AxumRequest, State};
use axum::http::{Request, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use chrono::{DateTime, TimeZone as _, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use mydia_import_lists::domain::{ImportListItemStatus, ImportListMediaType};
use mydia_import_lists::jobs::IMPORT_LIST_SYNC;
use mydia_import_lists::{
    CreateImportListInput, ImportListItemView, ImportListView, ImportListsService,
};
use mydia_jobs::{HistoryFilter, Job, Jobs};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const BASE: &str = "/api/v1/import-lists";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2027, 1, 15, 8, 0, 0).unwrap()
}

#[derive(Clone, Default)]
struct RelayShared {
    routes: Arc<Mutex<HashMap<String, (u16, Value)>>>,
    seen: Arc<Mutex<Vec<String>>>,
}

#[derive(Clone)]
struct FakeRelay {
    url: String,
    shared: RelayShared,
}

async fn relay_serve(State(shared): State<RelayShared>, req: AxumRequest<Body>) -> Response {
    let path = req.uri().path().to_owned();
    shared.seen.lock().unwrap().push(path.clone());
    let route = shared.routes.lock().unwrap().get(&path).cloned();
    match route {
        Some((status, body)) => {
            (StatusCode::from_u16(status).unwrap(), axum::Json(body)).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"status_message": "not found"})),
        )
            .into_response(),
    }
}

impl FakeRelay {
    async fn start() -> Self {
        let shared = RelayShared::default();
        let router = Router::new()
            .fallback(relay_serve)
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            url: format!("http://127.0.0.1:{port}"),
            shared,
        }
    }

    fn stub(&self, path: &str, body: Value) {
        self.shared
            .routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), (200, body));
    }

    fn fail(&self, path: &str, status: u16) {
        self.shared
            .routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), (status, json!({"error": "boom"})));
    }

    fn hits(&self, path: &str) -> usize {
        self.shared
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|seen| seen.as_str() == path)
            .count()
    }
}

fn movie_metadata(tmdb_id: i32, title: &str) -> Value {
    json!({
        "id": tmdb_id,
        "imdb_id": "tt0133093",
        "title": title,
        "original_title": title,
        "release_date": "2024-03-15",
        "overview": "An overview",
        "poster_path": "/movie.jpg",
        "genres": [{"id": 28, "name": "Action"}],
        "origin_country": ["US"],
        "original_language": "en",
        "credits": {"cast": [], "crew": []},
        "external_ids": {"imdb_id": "tt0133093"},
        "release_dates": {
            "results": [
                {"iso_3166_1": "US", "release_dates": [{"certification": "PG-13", "type": 3, "release_date": "2024-03-15T00:00:00.000Z"}]}
            ]
        }
    })
}

fn trending_movies() -> Value {
    json!({
        "page": 1,
        "total_pages": 1,
        "total_results": 2,
        "results": [
            {"id": 603, "title": "The Matrix", "release_date": "1999-03-30", "poster_path": "/m.jpg"},
            {"id": 27205, "title": "Inception", "release_date": "2010-07-15"}
        ]
    })
}

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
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
        let clock = Arc::new(FixedClock::new(now()));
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

    fn service(&self) -> ImportListsService {
        ImportListsService::from_state(&self.state)
    }

    async fn jobs_for(&self, worker: &str) -> Vec<Job> {
        Jobs::new(self.state.db.clone(), self.state.clock.clone())
            .history(&HistoryFilter {
                worker: Some(worker.to_owned()),
                ..HistoryFilter::default()
            })
            .await
            .unwrap()
    }

    async fn exec(&self, sql: &str) {
        execute_all(&self.state.db, &[sql]).await;
    }
}

fn list_input(
    name: &str,
    list_type: &str,
    media_type: ImportListMediaType,
    enabled: bool,
) -> CreateImportListInput {
    CreateImportListInput {
        name: name.to_owned(),
        list_type: list_type.to_owned(),
        media_type,
        enabled: Some(enabled),
        sync_interval: None,
        auto_add: None,
        monitored: None,
        list_url: None,
        config: None,
        quality_profile_id: None,
        library_path_id: None,
        target_collection_id: None,
    }
}

async fn make_list(
    app: &App,
    name: &str,
    list_type: &str,
    media_type: ImportListMediaType,
    enabled: bool,
) -> ImportListView {
    app.service()
        .create_import_list(list_input(name, list_type, media_type, enabled))
        .await
        .unwrap()
}

async fn add_item(
    app: &App,
    list_id: Uuid,
    tmdb_id: i32,
    title: &str,
    year: Option<i32>,
) -> ImportListItemView {
    let (item, _) = app
        .service()
        .upsert_import_list_item(list_id, tmdb_id, title, year, None, now())
        .await
        .unwrap();
    item
}

async fn insert_existing_movie(app: &App, title: &str, year: i32, tmdb_id: i32) -> Uuid {
    let id = Uuid::new_v4();
    app.exec(&format!(
        "INSERT INTO media_items (id, type, title, year, tmdb_id, monitored, category_override, metadata_source_pinned, inserted_at, updated_at) \
         VALUES ('{id}', 'movie', '{title}', {year}, {tmdb_id}, TRUE, FALSE, FALSE, '2027-01-15T08:00:00Z', '2027-01-15T08:00:00Z')"
    ))
    .await;
    id
}

#[tokio::test]
async fn import_lists_api_gates_crud_presets_and_sync_routes() {
    for backend in backends() {
        let relay = FakeRelay::start().await;
        relay.stub("/tmdb/movies/trending", trending_movies());
        let app = App::new(backend, &[("METADATA_RELAY_URL", &relay.url)]).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("viewer", Role::User).await;

        let (status, body, _) = app.call("GET", BASE, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "Unauthorized");
        let (status, body, _) = app.call("GET", BASE, None, &user).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"], "Forbidden");
        let (status, _, _) = app.call("GET", BASE, None, &admin).await;
        assert_eq!(status, StatusCode::OK);

        // Presets start unconfigured.
        let (status, presets, _) = app
            .call("GET", &format!("{BASE}/presets"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{presets}");
        let presets = presets.as_array().unwrap();
        assert_eq!(presets.len(), 8);
        assert_eq!(presets[0]["id"], "tmdb_trending_movies");
        assert_eq!(presets[0]["type"], "tmdb_trending");
        assert_eq!(presets[0]["media_type"], "movie");
        assert_eq!(presets[0]["configured"], false);

        // Create from preset, with an initial sync job enqueued.
        let (status, created, _) = app
            .call(
                "POST",
                &format!("{BASE}/presets/tmdb_trending_movies"),
                Some(json!({"auto_add": true})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?} {created}");
        assert_eq!(created["name"], "TMDB Trending Movies");
        assert_eq!(created["type"], "tmdb_trending");
        assert_eq!(created["media_type"], "movie");
        assert_eq!(created["enabled"], true);
        assert_eq!(created["auto_add"], true);
        assert_eq!(created["monitored"], true);
        assert_eq!(created["sync_interval"], 360);
        assert_eq!(created["list_url"], Value::Null);
        assert_eq!(
            created["item_counts"],
            json!({"total": 0, "pending": 0, "in_library": 0, "failed": 0})
        );
        let preset_id = created["id"].as_str().unwrap().to_owned();
        let sync_jobs = app.jobs_for(IMPORT_LIST_SYNC.name).await;
        assert_eq!(sync_jobs.len(), 1, "{backend:?}");
        assert_eq!(
            sync_jobs[0].args["import_list_id"],
            json!(preset_id),
            "{backend:?}"
        );
        assert_eq!(sync_jobs[0].args["auto_add"], Value::Null);

        let (_, presets, _) = app
            .call("GET", &format!("{BASE}/presets"), None, &admin)
            .await;
        assert_eq!(presets[0]["configured"], true);
        let (status, body, _) = app
            .call(
                "POST",
                &format!("{BASE}/presets/tmdb_trending_movies"),
                Some(json!({})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "conflict");
        let (status, body, _) = app
            .call(
                "POST",
                &format!("{BASE}/presets/not_a_preset"),
                Some(json!({})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["error"]["code"], "not_found");

        // Manual create and validation errors.
        let (status, popular, _) = app
            .call(
                "POST",
                BASE,
                Some(json!({"name": "My Popular", "type": "tmdb_popular", "media_type": "movie"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{popular}");
        let popular_id = popular["id"].as_str().unwrap().to_owned();
        assert_eq!(popular["name"], "My Popular");
        assert_eq!(popular["type"], "tmdb_popular");
        assert_eq!(popular["config"], json!({}));

        let (status, body, _) = app
            .call(
                "POST",
                BASE,
                Some(json!({"name": "Dup", "type": "tmdb_popular", "media_type": "movie"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "conflict");

        let (status, body, _) = app
            .call(
                "POST",
                BASE,
                Some(json!({"name": "  ", "type": "tmdb_now_playing", "media_type": "movie"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["error"]["code"], "invalid");
        assert_eq!(body["error"]["message"], "name can't be blank");

        let (status, body, _) = app
            .call(
                "POST",
                BASE,
                Some(json!({"name": "List", "type": "tmdb_list", "media_type": "movie"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["error"]["message"],
            "list_url is required for this list type"
        );

        let (status, custom, _) = app
            .call(
                "POST",
                BASE,
                Some(json!({
                    "name": "Feed",
                    "type": "custom_url",
                    "media_type": "movie",
                    "list_url": "https://example.com/feed.json"
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{custom}");
        let custom_id = custom["id"].as_str().unwrap().to_owned();
        assert_eq!(custom["type"], "custom_url");
        assert_eq!(custom["list_url"], "https://example.com/feed.json");
        assert_eq!(
            custom["config"]["list_url"],
            "https://example.com/feed.json"
        );

        // List filters and ordering.
        let (status, lists, _) = app.call("GET", BASE, None, &admin).await;
        assert_eq!(status, StatusCode::OK);
        let lists = lists.as_array().unwrap();
        assert_eq!(lists.len(), 3);
        let names: Vec<&str> = lists.iter().map(|l| l["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Feed", "My Popular", "TMDB Trending Movies"]);
        let (_, filtered, _) = app
            .call("GET", &format!("{BASE}?media_type=tv_show"), None, &admin)
            .await;
        assert_eq!(filtered, json!([]));
        let (_, filtered, _) = app
            .call("GET", &format!("{BASE}?media_type=movie"), None, &admin)
            .await;
        assert_eq!(filtered.as_array().unwrap().len(), 3);
        let (status, body, _) = app
            .call("GET", &format!("{BASE}?media_type=book"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (_, disabled_lists, _) = app
            .call("GET", &format!("{BASE}?enabled=false"), None, &admin)
            .await;
        assert_eq!(disabled_lists, json!([]));

        // Show, missing, malformed id.
        let (status, shown, _) = app
            .call("GET", &format!("{BASE}/{popular_id}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(shown["name"], "My Popular");
        let (status, body, _) = app
            .call("GET", &format!("{BASE}/{}", Uuid::new_v4()), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["error"]["code"], "not_found");
        let (status, body, _) = app
            .call("GET", &format!("{BASE}/not-a-uuid"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

        // Update preserves the stored list_url when omitted and validates.
        let (status, updated, _) = app
            .call(
                "PATCH",
                &format!("{BASE}/{custom_id}"),
                Some(json!({"name": "Feed Renamed", "sync_interval": 60})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["name"], "Feed Renamed");
        assert_eq!(updated["sync_interval"], 60);
        assert_eq!(updated["list_url"], "https://example.com/feed.json");
        assert_eq!(
            updated["config"]["list_url"],
            "https://example.com/feed.json"
        );
        let (status, body, _) = app
            .call(
                "PATCH",
                &format!("{BASE}/{custom_id}"),
                Some(json!({"sync_interval": 123})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, updated, _) = app
            .call(
                "PATCH",
                &format!("{BASE}/{custom_id}"),
                Some(json!({"list_url": "https://example.com/other.json"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["list_url"], "https://example.com/other.json");

        // Toggle.
        let (status, toggled, _) = app
            .call("POST", &format!("{BASE}/{popular_id}/toggle"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{toggled}");
        assert_eq!(toggled["enabled"], false);
        let (_, disabled_lists, _) = app
            .call("GET", &format!("{BASE}?enabled=false"), None, &admin)
            .await;
        assert_eq!(disabled_lists.as_array().unwrap().len(), 1);
        let (_, toggled, _) = app
            .call("POST", &format!("{BASE}/{popular_id}/toggle"), None, &admin)
            .await;
        assert_eq!(toggled["enabled"], true);

        // Test connection routes.
        let (status, result, _) = app
            .call(
                "POST",
                &format!("{BASE}/test-connection"),
                Some(json!({"type": "tmdb_trending", "media_type": "movie"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["ok"], true);
        assert_eq!(result["item_count"], 2);
        assert_eq!(result["sample_items"][0]["tmdb_id"], 603);
        assert_eq!(result["sample_items"][0]["title"], "The Matrix");
        let (status, result, _) = app
            .call(
                "POST",
                &format!("{BASE}/test-connection"),
                Some(json!({"type": "nope", "media_type": "movie"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["ok"], false);
        assert!(
            result["error"]
                .as_str()
                .unwrap()
                .contains("Invalid list type")
        );
        let (status, result, _) = app
            .call("POST", &format!("{BASE}/{preset_id}/test"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["ok"], true);
        let (status, _, _) = app
            .call(
                "POST",
                &format!("{BASE}/{}/test", Uuid::new_v4()),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Sync routes enqueue jobs and dedupe within the unique period.
        let before = app.jobs_for(IMPORT_LIST_SYNC.name).await.len();
        let (status, body, _) = app
            .call("POST", &format!("{BASE}/{preset_id}/sync"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["conflict"], true, "initial create job still active");
        assert_eq!(app.jobs_for(IMPORT_LIST_SYNC.name).await.len(), before);
        let (status, body, _) = app
            .call(
                "POST",
                &format!("{BASE}/{}/sync", Uuid::new_v4()),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

        let _ = make_list(
            &app,
            "Now Playing",
            "tmdb_now_playing",
            ImportListMediaType::Movie,
            true,
        )
        .await;
        let _ = make_list(
            &app,
            "Upcoming",
            "tmdb_upcoming",
            ImportListMediaType::Movie,
            false,
        )
        .await;
        let (status, body, _) = app
            .call("POST", &format!("{BASE}/sync"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["count"], 4, "enabled lists only");
        let jobs = app.jobs_for(IMPORT_LIST_SYNC.name).await;
        assert_eq!(jobs.len(), 4, "one unique sync job per enabled list");
        for id in [&preset_id, &popular_id, &custom_id] {
            assert!(
                jobs.iter().any(|j| j.args["import_list_id"] == json!(id)),
                "missing job for {id}"
            );
        }
        let now_playing = jobs
            .iter()
            .find(|j| {
                j.args["import_list_id"]
                    .as_str()
                    .is_some_and(|id| id != preset_id && id != popular_id && id != custom_id)
            })
            .unwrap();
        let now_playing_id = now_playing.args["import_list_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (status, body, _) = app
            .call(
                "POST",
                &format!("{BASE}/{now_playing_id}/sync"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["conflict"], true);
        assert_eq!(body["job_id"], now_playing.id);

        // Delete.
        let (status, _, _) = app
            .call("DELETE", &format!("{BASE}/{custom_id}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, _) = app
            .call("DELETE", &format!("{BASE}/{custom_id}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = app
            .call("GET", &format!("{BASE}/{custom_id}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn import_lists_api_is_disabled_by_flag() {
    for backend in backends() {
        let app = App::new(backend, &[("ENABLE_IMPORT_LISTS", "false")]).await;
        let admin = app.session("admin", Role::Admin).await;
        let (status, _, _) = app.call("GET", BASE, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        for (method, path, body) in [
            ("GET", BASE.to_owned(), None),
            ("GET", format!("{BASE}/presets"), None),
            (
                "POST",
                BASE.to_owned(),
                Some(json!({"name": "X", "type": "tmdb_trending", "media_type": "movie"})),
            ),
            ("POST", format!("{BASE}/sync"), None),
        ] {
            let (status, out, _) = app.call(method, &path, body, &admin).await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{backend:?} {method} {path} {out}"
            );
            assert_eq!(out["error"]["code"], "forbidden");
            assert_eq!(
                out["error"]["message"],
                "Import Lists is currently disabled"
            );
        }
    }
}

#[tokio::test]
async fn import_lists_api_items_filters_actions_and_add() {
    for backend in backends() {
        let relay = FakeRelay::start().await;
        relay.stub("/tmdb/movies/603", movie_metadata(603, "The Matrix"));
        relay.stub(
            "/tmdb/movies/424244",
            movie_metadata(424_244, "Working Item"),
        );
        relay.fail("/tmdb/movies/424243", 404);
        let app = App::new(backend, &[("METADATA_RELAY_URL", &relay.url)]).await;
        let admin = app.session("admin", Role::Admin).await;

        let list = make_list(
            &app,
            "Main",
            "tmdb_trending",
            ImportListMediaType::Movie,
            true,
        )
        .await;
        let other = make_list(
            &app,
            "Other",
            "tmdb_popular",
            ImportListMediaType::Movie,
            true,
        )
        .await;
        let existing = insert_existing_movie(&app, "Nebula Drift", 2022, 777).await;

        let pending = add_item(&app, list.id, 603, "The Matrix", Some(1999)).await;
        let owned = add_item(&app, list.id, 777, "Nebula Drift", Some(2022)).await;
        let failed = add_item(&app, list.id, 424_243, "Missing Movie", Some(2024)).await;
        app.service()
            .mark_item_failed(failed.id, "Boom")
            .await
            .unwrap();

        // Filters and effective status.
        let (status, all, _) = app
            .call("GET", &format!("{BASE}/{}/items", list.id), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{all}");
        assert_eq!(all.as_array().unwrap().len(), 3, "{backend:?}");
        let by_tmdb = |items: &Value, tmdb: i64| -> Value {
            items
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["tmdb_id"] == tmdb)
                .cloned()
                .unwrap()
        };
        let owned_view = by_tmdb(&all, 777);
        assert_eq!(owned_view["in_library"], true);
        assert_eq!(owned_view["effective_status"], "in_library");
        assert_eq!(owned_view["status"], "pending");
        let failed_view = by_tmdb(&all, 424_243);
        assert_eq!(failed_view["effective_status"], "failed");
        assert_eq!(failed_view["skip_reason"], "Boom");
        assert_eq!(failed_view["status"], "failed");
        assert_eq!(failed_view["poster_url"], Value::Null);

        let (_, to_add, _) = app
            .call(
                "GET",
                &format!("{BASE}/{}/items?status=to_add", list.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(to_add.as_array().unwrap().len(), 2, "{to_add}");
        let (_, in_library, _) = app
            .call(
                "GET",
                &format!("{BASE}/{}/items?status=in_library", list.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(in_library.as_array().unwrap().len(), 1, "{in_library}");
        assert_eq!(in_library[0]["id"], owned.id.to_string());
        let (_, pending_only, _) = app
            .call(
                "GET",
                &format!("{BASE}/{}/items?status=pending", list.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(pending_only.as_array().unwrap().len(), 1, "{pending_only}");
        assert_eq!(pending_only[0]["id"], pending.id.to_string());
        let (_, failed_only, _) = app
            .call(
                "GET",
                &format!("{BASE}/{}/items?status=failed", list.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(failed_only.as_array().unwrap().len(), 1, "{failed_only}");
        assert_eq!(failed_only[0]["id"], failed.id.to_string());

        let (_, page, _) = app
            .call(
                "GET",
                &format!("{BASE}/{}/items?limit=1&offset=1", list.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(page.as_array().unwrap().len(), 1, "{page}");
        let (status, body, _) = app
            .call(
                "GET",
                &format!("{BASE}/{}/items?status=bogus", list.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

        let (status, count, _) = app
            .call(
                "GET",
                &format!("{BASE}/{}/items/count", list.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{count}");
        assert_eq!(count, json!({"count": 3}));
        let (_, count, _) = app
            .call(
                "GET",
                &format!("{BASE}/{}/items/count?status=in_library", list.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(count, json!({"count": 1}));

        // Item get and list scoping.
        let (status, shown, _) = app
            .call(
                "GET",
                &format!("{BASE}/{}/items/{}", list.id, pending.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{shown}");
        assert_eq!(shown["title"], "The Matrix");
        let (status, body, _) = app
            .call(
                "GET",
                &format!("{BASE}/{}/items/{}", other.id, pending.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        let (status, _, _) = app
            .call(
                "GET",
                &format!("{BASE}/{}/items/{}", list.id, Uuid::new_v4()),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Ignore and reset.
        let (status, ignored, _) = app
            .call(
                "POST",
                &format!("{BASE}/{}/items/{}/ignore", list.id, failed.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{ignored}");
        assert_eq!(ignored["status"], "failed");
        assert_eq!(ignored["skip_reason"], "Ignored by admin");
        let (status, reset, _) = app
            .call(
                "POST",
                &format!("{BASE}/{}/items/{}/reset", list.id, failed.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{reset}");
        assert_eq!(reset["status"], "pending");
        assert_eq!(reset["skip_reason"], Value::Null);
        assert_eq!(reset["media_item_id"], Value::Null);

        // Add one pending item via the TMDB hook.
        let (status, added, _) = app
            .call(
                "POST",
                &format!("{BASE}/{}/items/{}/add", list.id, pending.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{added}");
        assert_eq!(added["status"], "added");
        assert_eq!(added["in_library"], true);
        let media_id = added["media_item_id"].as_str().unwrap().to_owned();
        assert_eq!(relay.hits("/tmdb/movies/603"), 1, "{backend:?}");
        let (status, media, _) = app
            .call(
                "GET",
                &format!("/api/v1/library/items/{media_id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{media}");
        assert_eq!(media["title"], "The Matrix");
        let (status, again, _) = app
            .call(
                "POST",
                &format!("{BASE}/{}/items/{}/add", list.id, pending.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["media_item_id"], json!(media_id));
        assert_eq!(relay.hits("/tmdb/movies/603"), 1);

        // A duplicate already in the library links without any metadata fetch.
        let (status, linked, _) = app
            .call(
                "POST",
                &format!("{BASE}/{}/items/{}/add", list.id, owned.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{linked}");
        assert_eq!(linked["status"], "added");
        assert_eq!(linked["media_item_id"], json!(existing.to_string()));
        assert_eq!(relay.hits("/tmdb/movies/777"), 0);

        // Add all pending on a fresh list (one works, one fails metadata).
        let bulk = make_list(
            &app,
            "Bulk",
            "tmdb_upcoming",
            ImportListMediaType::Movie,
            true,
        )
        .await;
        let working = add_item(&app, bulk.id, 424_244, "Working Item", Some(2024)).await;
        let missing = add_item(&app, bulk.id, 424_243, "Missing Movie", Some(2024)).await;
        let (status, pending_stats, _) = app
            .call(
                "POST",
                &format!("{BASE}/{}/items/add-pending", bulk.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{pending_stats}");
        assert_eq!(pending_stats, json!({"added": 1, "failed": 1}));
        let working = app
            .service()
            .get_import_list_item(working.id)
            .await
            .unwrap();
        assert_eq!(working.status, ImportListItemStatus::Added);
        let missing = app
            .service()
            .get_import_list_item(missing.id)
            .await
            .unwrap();
        assert_eq!(missing.status, ImportListItemStatus::Failed);
        assert_eq!(
            missing.skip_reason.as_deref(),
            Some("Failed to fetch metadata")
        );
        let (status, _, _) = app
            .call(
                "POST",
                &format!("{BASE}/{}/items/add-pending", Uuid::new_v4()),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // A failed single add returns 503 and marks the item failed.
        let (status, body, _) = app
            .call(
                "POST",
                &format!("{BASE}/{}/items/{}/add", list.id, failed.id),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        let failed_now = app.service().get_import_list_item(failed.id).await.unwrap();
        assert_eq!(failed_now.status, ImportListItemStatus::Failed);
        assert_eq!(
            failed_now.skip_reason.as_deref(),
            Some("Failed to fetch metadata")
        );
    }
}

#[tokio::test]
async fn import_lists_api_openapi_lists_routes_and_schemas() {
    let app = App::new(mydia_db::Backend::Sqlite, &[]).await;
    let (status, doc, _) = app.call("GET", "/api/v1/openapi.json", None, "").await;
    assert_eq!(status, StatusCode::OK);
    for path in [
        "/api/v1/import-lists",
        "/api/v1/import-lists/{id}",
        "/api/v1/import-lists/presets",
        "/api/v1/import-lists/presets/{preset_id}",
        "/api/v1/import-lists/test-connection",
        "/api/v1/import-lists/sync",
        "/api/v1/import-lists/{id}/toggle",
        "/api/v1/import-lists/{id}/test",
        "/api/v1/import-lists/{id}/sync",
        "/api/v1/import-lists/{id}/items",
        "/api/v1/import-lists/{id}/items/count",
        "/api/v1/import-lists/{id}/items/add-pending",
        "/api/v1/import-lists/{id}/items/{item_id}",
        "/api/v1/import-lists/{id}/items/{item_id}/reset",
        "/api/v1/import-lists/{id}/items/{item_id}/ignore",
        "/api/v1/import-lists/{id}/items/{item_id}/add",
    ] {
        assert!(doc["paths"].get(path).is_some(), "missing {path}");
    }
    for schema in [
        "ImportListView",
        "ImportListItemView",
        "ImportListItemCounts",
        "ImportListMediaType",
        "PresetView",
        "PresetDefinition",
        "TestConnectionInput",
        "TestConnectionResult",
        "AddPendingStats",
        "ImportListItemCount",
        "ImportListJobEnqueued",
        "ImportListSyncAllResult",
    ] {
        assert!(
            doc["components"]["schemas"].get(schema).is_some(),
            "missing schema {schema}"
        );
    }
    assert_eq!(
        doc["paths"]["/api/v1/import-lists"]["get"]["operationId"],
        "import_lists_list_lists"
    );
    assert_eq!(
        doc["paths"]["/api/v1/import-lists/{id}/items/add-pending"]["post"]["operationId"],
        "import_lists_add_pending_items"
    );
}
