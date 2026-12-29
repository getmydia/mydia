//! `/api/library/graphql` through the full app on every backend: the
//! Library API's key auth, its queries, change and events feeds, the
//! monitoring mutations, complexity and errors (Elixir's
//! `test/mydia_web/library_schema/*` and `library_api_auth_test.exs`).
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_downloads::Downloads;
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use mydia_jobs::{HistoryFilter, Job, Jobs};
use mydia_library::Library;
use mydia_library::api_items::ExternalId;
use mydia_metadata::{FetchOptions, MediaKind, Metadata, Ref, default_append_to_response};
use sea_orm::ConnectionTrait as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const ENV_KEY: &str = "library-env-key-0123456789abcdef0123456789abcdef";
const TS: &str = "2026-08-18T21:01:36Z";
/// The fixed clock: 2027-01-15T08:00:00Z.
const NOW: i64 = 1_800_000_000;

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
}

impl App {
    async fn new(backend: mydia_db::Backend) -> App {
        Self::with_env(backend, HashMap::new()).await
    }

    async fn with_env(backend: mydia_db::Backend, extra: HashMap<String, String>) -> App {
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
            ("LIBRARY_API_KEY".to_owned(), ENV_KEY.to_owned()),
        ]);
        env.extend(extra);
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(NOW, 0).unwrap(),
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

    async fn raw(&self, req: Request<Body>) -> (StatusCode, Value) {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// POSTs `query` with `variables` and `key` as `x-api-key`.
    async fn post_with(
        &self,
        key: Option<&str>,
        query: &str,
        variables: Value,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/library/graphql")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(key) = key {
            req = req.header("x-api-key", key);
        }
        let body = json!({"query": query, "variables": variables}).to_string();
        self.raw(req.body(Body::from(body)).unwrap()).await
    }

    /// POSTs with the environment key and expects a 200.
    async fn gql(&self, query: &str, variables: Value) -> Value {
        let (status, body) = self.post_with(Some(ENV_KEY), query, variables).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    fn accounts(&self) -> Accounts {
        Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        )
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

    /// A key for `owner` with `permissions`.
    async fn key(&self, owner: Uuid, permissions: &[&str]) -> String {
        self.accounts()
            .create_api_key_with(
                owner,
                "Lib",
                permissions.iter().map(|p| (*p).to_owned()).collect(),
                None,
            )
            .await
            .unwrap()
            .1
    }

    async fn sql(&self, statements: &[&str]) {
        execute_all(&self.state.db, statements).await;
    }

    fn library(&self) -> Library {
        Library::from_state(&self.state)
    }

    fn downloads(&self) -> Downloads {
        Downloads::from_state(&self.state)
    }

    async fn jobs(&self) -> Vec<Job> {
        Jobs::new(self.state.db.clone(), self.state.clock.clone())
            .history(&HistoryFilter {
                limit: 200,
                ..HistoryFilter::default()
            })
            .await
            .unwrap()
    }

    async fn scalar(&self, sql: &str) -> i64 {
        let backend = match self.state.db.backend() {
            mydia_db::Backend::Sqlite => sea_orm::DatabaseBackend::Sqlite,
            mydia_db::Backend::Postgres => sea_orm::DatabaseBackend::Postgres,
        };
        let row = self
            .state
            .db
            .conn()
            .query_one_raw(sea_orm::Statement::from_string(backend, sql.to_owned()))
            .await
            .unwrap()
            .unwrap();
        row.try_get_by_index::<i64>(0).unwrap()
    }
}

/// An in-process fake metadata relay; returns its URL and the request log.
async fn mock_relay(
    respond: impl Fn(&str, &str) -> (u16, Value) + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let respond = Arc::new(respond);
    let router = Router::new().fallback(move |req: Request<Body>| {
        let log = log.clone();
        let respond = respond.clone();
        async move {
            let path = req.uri().path().to_owned();
            let query = req.uri().query().unwrap_or("").to_owned();
            log.lock().unwrap().push(format!("{path}?{query}"));
            let (status, body) = respond(&path, &query);
            Response::builder()
                .status(status)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (format!("http://{addr}"), seen)
}

fn metadata_env(relay: &str) -> HashMap<String, String> {
    HashMap::from([("METADATA_RELAY_URL".to_owned(), relay.to_owned())])
}

#[expect(
    clippy::too_many_arguments,
    reason = "test helper building one download row from its fields"
)]
async fn insert_download(
    app: &App,
    item: Option<Uuid>,
    episode: Option<Uuid>,
    title: &str,
    client: Option<(&str, &str)>,
    indexer: Option<&str>,
    metadata: Option<&str>,
    inserted_at: &str,
) -> Uuid {
    let item = item.map_or_else(|| "NULL".to_owned(), |id| format!("'{id}'"));
    let episode = episode.map_or_else(|| "NULL".to_owned(), |id| format!("'{id}'"));
    let (client_name, client_id) = client.map_or_else(
        || ("NULL".to_owned(), "NULL".to_owned()),
        |(name, id)| (format!("'{name}'"), format!("'{id}'")),
    );
    let indexer = indexer.map_or_else(|| "NULL".to_owned(), |name| format!("'{name}'"));
    let metadata = metadata.map_or_else(
        || "NULL".to_owned(),
        |raw| format!("'{}'", raw.replace('\'', "''")),
    );
    let id = Uuid::new_v4();
    app.sql(&[&format!(
        "INSERT INTO downloads (id, media_item_id, episode_id, title, download_client, \
         download_client_id, indexer, metadata, inserted_at, updated_at) \
         VALUES ('{id}', {item}, {episode}, '{title}', {client_name}, {client_id}, {indexer}, \
         {metadata}, '{inserted_at}', '{inserted_at}')"
    )])
    .await;
    id
}

async fn movie(app: &App, title: &str, tmdb: i32, metadata: &str) -> Uuid {
    let id = Uuid::new_v4();
    app.sql(&[&format!(
        "INSERT INTO media_items (id, type, title, year, tmdb_id, imdb_id, monitored, metadata, inserted_at, updated_at) \
         VALUES ('{id}', 'movie', '{title}', 2020, {tmdb}, 'tt{tmdb}', TRUE, '{metadata}', '{TS}', '{TS}')"
    )])
    .await;
    id
}

async fn show(app: &App, title: &str, tvdb: i32, tmdb: i32) -> Uuid {
    let id = Uuid::new_v4();
    app.sql(&[&format!(
        "INSERT INTO media_items (id, type, title, year, tvdb_id, tmdb_id, monitored, inserted_at, updated_at) \
         VALUES ('{id}', 'tv_show', '{title}', 2019, {tvdb}, {tmdb}, TRUE, '{TS}', '{TS}')"
    )])
    .await;
    id
}

async fn episode(app: &App, show: Uuid, season: i32, number: i32, air_date: &str) -> Uuid {
    let id = Uuid::new_v4();
    app.sql(&[&format!(
        "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, air_date, monitored, inserted_at, updated_at) \
         VALUES ('{id}', '{show}', {season}, {number}, 'Episode {number}', '{air_date}', TRUE, '{TS}', '{TS}')"
    )])
    .await;
    id
}

/// A version file for movie `item`, or linked to `episode` of `item`.
async fn file(app: &App, item: Uuid, episode: Option<Uuid>) {
    let id = Uuid::new_v4();
    app.sql(&[&format!(
        "INSERT INTO media_files (id, media_item_id, relative_path, inserted_at, updated_at) \
         VALUES ('{id}', '{item}', 'f/{id}.mkv', '{TS}', '{TS}')"
    )])
    .await;
    if let Some(ep) = episode {
        app.sql(&[&format!(
            "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at) \
             VALUES ('{}', '{id}', '{ep}', '{TS}', '{TS}')",
            Uuid::new_v4()
        )])
        .await;
    }
}

fn messages(body: &Value) -> Vec<String> {
    body["errors"]
        .as_array()
        .map(|errors| {
            errors
                .iter()
                .map(|e| e["message"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

const ITEM_FIELDS: &str = "id type title year tmdbId tvdbId imdbId monitored \
    qualityProfile { id name } status { state monitored fileCount downloaded total } \
    addedAt updatedAt";

#[tokio::test]
async fn library_api_auth_accepts_only_admin_keys_in_the_header() {
    for backend in backends() {
        let app = App::new(backend).await;
        let query = "{ qualityProfiles { id name } }";

        let (status, body) = app.post_with(None, query, json!({})).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{backend:?}");
        assert_eq!(
            body,
            json!({"error": "Unauthorized", "message": "Missing API key"})
        );

        let (status, body) = app.post_with(Some("mydia_ak_nope"), query, json!({})).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            body,
            json!({"error": "Unauthorized", "message": "Invalid API key"})
        );

        let (status, body) = app.post_with(Some(ENV_KEY), query, json!({})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"data": {"qualityProfiles": []}}));

        let admin = app.user("admin", Role::Admin).await;
        let key = app.key(admin, &["admin"]).await;
        let (status, _) = app.post_with(Some(&key), query, json!({})).await;
        assert_eq!(status, StatusCode::OK);

        // A real key without the scope, or of a non-admin, is 403.
        let player_key = app.key(admin, &["read"]).await;
        let (status, body) = app.post_with(Some(&player_key), query, json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body,
            json!({"error": "Forbidden", "message": "This key cannot use the Library API"})
        );
        let user = app.user("plain", Role::User).await;
        let user_key = app.key(user, &["admin"]).await;
        let (status, _) = app.post_with(Some(&user_key), query, json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // The key only counts in the header.
        let req = Request::builder()
            .method("POST")
            .uri(format!("/api/library/graphql?api_key={key}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"query": query}).to_string()))
            .unwrap();
        let (status, body) = app.raw(req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["message"], "Missing API key");

        // Phoenix's `accepts ["json"]`.
        let req = Request::builder()
            .method("POST")
            .uri("/api/library/graphql")
            .header("x-api-key", ENV_KEY)
            .header(header::ACCEPT, "text/html")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"query": query}).to_string()))
            .unwrap();
        let (status, _) = app.raw(req).await;
        assert_eq!(status, StatusCode::NOT_ACCEPTABLE);

        // GET works for queries, not mutations.
        let req = Request::builder()
            .uri("/api/library/graphql?query=%7BqualityProfiles%7Bid%7D%7D")
            .header("x-api-key", ENV_KEY)
            .body(Body::empty())
            .unwrap();
        let (status, body) = app.raw(req).await;
        assert_eq!(
            (status, body),
            (StatusCode::OK, json!({"data": {"qualityProfiles": []}}))
        );

        // Failed guesses are limited per IP, in their own bucket.
        for _ in 0..10 {
            app.post_with(Some("mydia_ak_guess"), query, json!({}))
                .await;
        }
        let (status, body) = app.post_with(Some(&key), query, json!({})).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            body,
            json!({"error": "Too Many Requests", "message": "Rate limit exceeded"})
        );
        // The environment key is not a database lookup and is never limited.
        let (status, _) = app.post_with(Some(ENV_KEY), query, json!({})).await;
        assert_eq!(status, StatusCode::OK);
    }
}

#[tokio::test]
async fn library_api_reference_queries() {
    for backend in backends() {
        let app = App::new(backend).await;
        let (b, a) = (Uuid::new_v4(), Uuid::new_v4());
        app.sql(&[
            &format!("INSERT INTO quality_profiles (id, name, inserted_at, updated_at) VALUES ('{b}', 'HD', '{TS}', '{TS}')"),
            &format!("INSERT INTO quality_profiles (id, name, inserted_at, updated_at) VALUES ('{a}', 'Any', '{TS}', '{TS}')"),
        ])
        .await;
        let lib = Uuid::new_v4();
        app.sql(&[&format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) VALUES ('{lib}', '/media/movies', 'movies', '{TS}', '{TS}')"
        )])
        .await;
        let body = app
            .gql(
                "{ qualityProfiles { id name } libraryPaths { id path type } }",
                json!({}),
            )
            .await;
        assert_eq!(
            body,
            json!({"data": {
                "qualityProfiles": [{"id": a.to_string(), "name": "Any"}, {"id": b.to_string(), "name": "HD"}],
                "libraryPaths": [{"id": lib.to_string(), "path": "/media/movies", "type": "MOVIES"}],
            }}),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn library_api_media_item_by_id_and_external_id() {
    for backend in backends() {
        let app = App::new(backend).await;
        let profile = Uuid::new_v4();
        app.sql(&[&format!(
            "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) VALUES ('{profile}', 'HD', '{TS}', '{TS}')"
        )])
        .await;
        let upcoming = movie(&app, "Soon", 11, r#"{"release_date":"2030-01-01"}"#).await;
        let owned = movie(&app, "Owned", 12, "{}").await;
        app.sql(&[&format!(
            "UPDATE media_items SET quality_profile_id = '{profile}' WHERE id = '{owned}'"
        )])
        .await;
        file(&app, owned, None).await;
        let tv = show(&app, "Series", 500, 12).await;
        let e1 = episode(&app, tv, 1, 1, "2020-01-01").await;
        episode(&app, tv, 1, 2, "2020-01-08").await;
        episode(&app, tv, 2, 1, "2030-01-01").await;
        file(&app, tv, Some(e1)).await;

        let query = format!(
            "query($id: ID, $type: MediaType, $tmdbId: Int, $tvdbId: Int, $imdbId: String) {{ \
             mediaItem(id: $id, type: $type, tmdbId: $tmdbId, tvdbId: $tvdbId, imdbId: $imdbId) {{ {ITEM_FIELDS} \
             episodes {{ seasonNumber episodeNumber title airDate monitored hasFile }} \
             season2: episodes(season: 2) {{ episodeNumber }} }} }}"
        );
        let item = |vars: Value| {
            let app = &app;
            let query = query.clone();
            async move { app.gql(&query, vars).await }
        };

        let body = item(json!({"id": owned})).await;
        let got = &body["data"]["mediaItem"];
        assert_eq!(got["title"], "Owned", "{backend:?} {body}");
        assert_eq!(got["type"], "MOVIE");
        assert_eq!(got["imdbId"], "tt12");
        assert_eq!(
            got["qualityProfile"],
            json!({"id": profile.to_string(), "name": "HD"})
        );
        assert_eq!(
            got["status"],
            json!({"state": "DOWNLOADED", "monitored": true, "fileCount": 1, "downloaded": null, "total": null})
        );
        assert_eq!(got["addedAt"], TS);
        assert_eq!(got["episodes"], json!([]));
        // updatedAt is the revision marker's time, with microseconds.
        let updated = got["updatedAt"].as_str().unwrap();
        assert!(updated.len() == 27 && updated.ends_with('Z'), "{updated}");

        let body = item(json!({"id": upcoming})).await;
        assert_eq!(body["data"]["mediaItem"]["status"]["state"], "UPCOMING");
        assert_eq!(body["data"]["mediaItem"]["status"]["fileCount"], 0);

        let body = item(json!({"tvdbId": 500})).await;
        let got = &body["data"]["mediaItem"];
        assert_eq!(got["id"], tv.to_string(), "{body}");
        assert_eq!(
            got["status"],
            json!({"state": "PARTIAL", "monitored": true, "fileCount": null, "downloaded": 1, "total": 2})
        );
        assert_eq!(
            got["episodes"],
            json!([
                {"seasonNumber": 1, "episodeNumber": 1, "title": "Episode 1", "airDate": "2020-01-01", "monitored": true, "hasFile": true},
                {"seasonNumber": 1, "episodeNumber": 2, "title": "Episode 2", "airDate": "2020-01-08", "monitored": true, "hasFile": false},
                {"seasonNumber": 2, "episodeNumber": 1, "title": "Episode 1", "airDate": "2030-01-01", "monitored": true, "hasFile": false},
            ])
        );
        assert_eq!(got["season2"], json!([{"episodeNumber": 1}]));

        // TMDB numbers movies and shows separately, so the type picks one.
        let body = item(json!({"tmdbId": 12, "type": "TV_SHOW"})).await;
        assert_eq!(body["data"]["mediaItem"]["id"], tv.to_string());
        let body = item(json!({"tmdbId": 12, "type": "MOVIE"})).await;
        assert_eq!(body["data"]["mediaItem"]["id"], owned.to_string());
        let body = item(json!({"imdbId": "tt11"})).await;
        assert_eq!(body["data"]["mediaItem"]["id"], upcoming.to_string());
        let body = item(json!({"id": Uuid::new_v4()})).await;
        assert_eq!(body, json!({"data": {"mediaItem": null}}));

        for (vars, message) in [
            (
                json!({"tmdbId": 12}),
                "tmdbId requires type: TMDB numbers movies and TV shows separately",
            ),
            (json!({}), "Provide one of id, tmdbId, tvdbId or imdbId"),
            (
                json!({"type": "MOVIE"}),
                "Provide one of id, tmdbId, tvdbId or imdbId",
            ),
            (
                json!({"id": owned, "tvdbId": 500}),
                "Provide exactly one identifier",
            ),
            (json!({"id": "nope"}), "Invalid media item id"),
        ] {
            let body = item(vars.clone()).await;
            assert_eq!(body["data"], json!({"mediaItem": null}), "{vars} {body}");
            assert_eq!(body["errors"][0]["message"], message, "{vars}");
            assert_eq!(
                body["errors"][0]["extensions"],
                json!({"code": "INVALID_INPUT"})
            );
            assert_eq!(body["errors"][0]["path"], json!(["mediaItem"]));
        }
    }
}

const CHANGES: &str = "query($first: Int, $after: String) { mediaItemChanges(first: $first, after: $after) { \
    edges { cursor node { mediaItemId deleted changedAt mediaItem { id title updatedAt } } } \
    pageInfo { hasNextPage endCursor } } }";

#[tokio::test]
async fn library_api_media_item_changes_pages_by_revision_with_tombstones() {
    for backend in backends() {
        let app = App::new(backend).await;
        let a = movie(&app, "A", 1, "{}").await;
        let b = movie(&app, "B", 2, "{}").await;
        let c = movie(&app, "C", 3, "{}").await;

        let body = app.gql(CHANGES, json!({"first": 2})).await;
        let page = &body["data"]["mediaItemChanges"];
        let edges = page["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 2, "{backend:?} {body}");
        assert_eq!(edges[0]["node"]["mediaItemId"], a.to_string());
        assert_eq!(edges[1]["node"]["mediaItemId"], b.to_string());
        assert_eq!(page["pageInfo"]["hasNextPage"], true);
        let node = &edges[0]["node"];
        assert_eq!(node["deleted"], false);
        assert_eq!(node["mediaItem"]["title"], "A");
        assert_eq!(node["changedAt"], node["mediaItem"]["updatedAt"]);
        let end = page["pageInfo"]["endCursor"].as_str().unwrap().to_owned();
        assert_eq!(edges[1]["cursor"], end);

        // A write moves the item to the end; a delete leaves a tombstone.
        app.sql(&[
            &format!("UPDATE media_items SET title = 'A2' WHERE id = '{a}'"),
            &format!("DELETE FROM media_items WHERE id = '{c}'"),
        ])
        .await;
        let body = app.gql(CHANGES, json!({"after": end})).await;
        let page = &body["data"]["mediaItemChanges"];
        let nodes: Vec<&Value> = page["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| &e["node"])
            .collect();
        assert_eq!(nodes.len(), 2, "{body}");
        assert_eq!(nodes[0]["mediaItemId"], a.to_string());
        assert_eq!(nodes[0]["mediaItem"]["title"], "A2");
        assert_eq!(nodes[1]["mediaItemId"], c.to_string());
        assert_eq!(nodes[1]["deleted"], true);
        assert_eq!(nodes[1]["mediaItem"], Value::Null);
        assert_eq!(page["pageInfo"]["hasNextPage"], false);

        // An empty page repeats the cursor the client sent.
        let last = page["pageInfo"]["endCursor"].as_str().unwrap().to_owned();
        let body = app.gql(CHANGES, json!({"after": last})).await;
        assert_eq!(
            body["data"]["mediaItemChanges"],
            json!({"edges": [], "pageInfo": {"hasNextPage": false, "endCursor": last}})
        );

        // Refusals null the whole response's data (a non-null root field).
        let small = "query($first: Int, $after: String) { mediaItemChanges(first: $first, after: $after) { \
            edges { cursor } } }";
        for (vars, message) in [
            (json!({"after": "bm9wZQ"}), "Invalid cursor"),
            (
                json!({"first": 0}),
                "first must be between 1 and 200, got 0",
            ),
            (
                json!({"first": 201}),
                "first must be between 1 and 200, got 201",
            ),
        ] {
            let body = app.gql(small, vars.clone()).await;
            assert_eq!(body["data"], Value::Null, "{vars} {body}");
            assert_eq!(messages(&body), vec![message.to_owned()]);
            assert_eq!(body["errors"][0]["extensions"]["code"], "INVALID_INPUT");
        }
    }
}

#[tokio::test]
async fn library_api_events_feed() {
    for backend in backends() {
        let app = App::new(backend).await;
        let item = Uuid::new_v4();
        let (e1, e2, e3, fresh) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        // NOW is 2027-01-15T08:00:00Z; events younger than 35 s are withheld.
        for (id, kind, at, severity) in [
            (e1, "media_item.added", "2027-01-15T07:00:00Z", "info"),
            (e2, "playback.started", "2027-01-15T07:00:00Z", "warning"),
            (e3, "media_item.removed", "2027-01-15T07:30:00Z", "error"),
            (fresh, "media_item.added", "2027-01-15T07:59:50Z", "info"),
        ] {
            app.sql(&[&format!(
                "INSERT INTO events (id, category, type, severity, resource_type, resource_id, metadata, inserted_at) \
                 VALUES ('{id}', 'media', '{kind}', '{severity}', 'media_item', '{item}', '{{\"title\":\"T\"}}', '{at}')"
            )])
            .await;
        }
        app.sql(&[&format!(
            "INSERT INTO events (id, category, type, severity, inserted_at) \
             VALUES ('{}', 'auth', 'user.login', 'info', '2027-01-15T07:10:00Z')",
            Uuid::new_v4()
        )])
        .await;

        let query = "query($first: Int, $after: String, $types: [String!]) { events(first: $first, after: $after, types: $types) { \
            edges { cursor node { id type occurredAt severity resourceType resourceId data } } \
            pageInfo { hasNextPage endCursor } } }";
        let body = app.gql(query, json!({})).await;
        let page = &body["data"]["events"];
        let ids: Vec<&str> = page["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["node"]["id"].as_str().unwrap())
            .collect();
        // Oldest first by (inserted_at, id); the catalog leaves user.login out.
        let (first, second) = if e1 < e2 { (e1, e2) } else { (e2, e1) };
        assert_eq!(
            ids,
            vec![first.to_string(), second.to_string(), e3.to_string()],
            "{backend:?} {body}"
        );
        let removed = &page["edges"][2]["node"];
        assert_eq!(
            removed,
            &json!({"id": e3.to_string(), "type": "media_item.removed", "occurredAt": "2027-01-15T07:30:00Z",
                    "severity": "ERROR", "resourceType": "media_item", "resourceId": item.to_string(),
                    "data": {"title": "T"}})
        );

        let body = app.gql(query, json!({"first": 1})).await;
        let page = &body["data"]["events"];
        assert_eq!(page["pageInfo"]["hasNextPage"], true);
        let after = page["pageInfo"]["endCursor"].as_str().unwrap().to_owned();
        let body = app.gql(query, json!({"first": 5, "after": after})).await;
        assert_eq!(body["data"]["events"]["edges"].as_array().unwrap().len(), 2);

        let body = app
            .gql(query, json!({"types": ["media_item.removed"]}))
            .await;
        assert_eq!(body["data"]["events"]["edges"].as_array().unwrap().len(), 1);

        for (vars, message) in [
            (
                json!({"types": ["user.login", "nope"]}),
                "Unknown event types: user.login, nope",
            ),
            (
                json!({"types": []}),
                "types must name at least one event type, or be omitted entirely to receive every published type",
            ),
            (json!({"after": "bad"}), "Invalid cursor"),
        ] {
            let body = app.gql(query, vars.clone()).await;
            assert_eq!(body["data"], Value::Null, "{vars} {body}");
            assert_eq!(messages(&body), vec![message.to_owned()]);
        }
    }
}

#[tokio::test]
async fn library_api_monitoring_mutations() {
    for backend in backends() {
        let app = App::new(backend).await;
        let film = movie(&app, "Film", 1, "{}").await;
        let tv = show(&app, "Series", 7, 8).await;
        let s1e1 = episode(&app, tv, 1, 1, "2020-01-01").await;
        episode(&app, tv, 1, 2, "2020-01-08").await;
        let s2e1 = episode(&app, tv, 2, 1, "2020-02-01").await;

        let mut activity = app
            .state
            .events
            .subscribe::<mydia_events::activity::ActivityRecord>();
        let set_item = "mutation($id: ID!, $m: Boolean!) { setMediaItemMonitored(id: $id, monitored: $m) { \
            mediaItem { id monitored status { monitored } } userErrors { field code message } } }";
        let body = app.gql(set_item, json!({"id": film, "m": false})).await;
        assert_eq!(
            body["data"]["setMediaItemMonitored"],
            json!({"mediaItem": {"id": film.to_string(), "monitored": false, "status": {"monitored": false}}, "userErrors": []}),
            "{backend:?}"
        );
        // The environment key acts as the system, under its own name.
        let record = activity.try_recv().unwrap();
        assert_eq!(record.kind, "media_item.updated");
        assert_eq!(record.actor_type.as_deref(), Some("system"));
        assert_eq!(record.actor_id.as_deref(), Some("library_api_key"));
        let body = app
            .gql(set_item, json!({"id": Uuid::new_v4(), "m": false}))
            .await;
        assert_eq!(
            body["data"]["setMediaItemMonitored"],
            json!({"mediaItem": null, "userErrors": [{"field": ["id"], "code": "NOT_FOUND", "message": "No media item has that id"}]})
        );
        let body = app.gql(set_item, json!({"id": "x", "m": false})).await;
        assert_eq!(
            body["data"]["setMediaItemMonitored"]["userErrors"],
            json!([{"field": ["id"], "code": "INVALID_INPUT", "message": "Not a valid id"}])
        );

        let season = "mutation($id: ID!, $s: Int!) { setSeasonMonitored(mediaItemId: $id, season: $s, monitored: false) { \
            mediaItem { episodes { seasonNumber monitored } } userErrors { field code message } } }";
        let body = app.gql(season, json!({"id": tv, "s": 1})).await;
        assert_eq!(
            body["data"]["setSeasonMonitored"]["mediaItem"]["episodes"],
            json!([
                {"seasonNumber": 1, "monitored": false},
                {"seasonNumber": 1, "monitored": false},
                {"seasonNumber": 2, "monitored": true},
            ])
        );
        let body = app.gql(season, json!({"id": tv, "s": 9})).await;
        assert_eq!(
            body["data"]["setSeasonMonitored"]["userErrors"],
            json!([{"field": ["season"], "code": "NOT_FOUND", "message": "Season 9 has no episodes"}])
        );
        let body = app.gql(season, json!({"id": film, "s": 1})).await;
        assert_eq!(
            body["data"]["setSeasonMonitored"]["userErrors"],
            json!([{"field": ["mediaItemId"], "code": "INVALID_INPUT", "message": "Only TV shows have seasons and episodes"}])
        );

        let one = "mutation($id: ID!) { setEpisodeMonitored(id: $id, monitored: true) { \
            episode { id monitored hasFile } userErrors { field code message } } }";
        let body = app.gql(one, json!({"id": s1e1})).await;
        assert_eq!(
            body["data"]["setEpisodeMonitored"],
            json!({"episode": {"id": s1e1.to_string(), "monitored": true, "hasFile": false}, "userErrors": []})
        );
        let body = app.gql(one, json!({"id": Uuid::new_v4()})).await;
        assert_eq!(
            body["data"]["setEpisodeMonitored"],
            json!({"episode": null, "userErrors": [{"field": ["id"], "code": "NOT_FOUND", "message": "No episode has that id"}]})
        );

        let preset = "mutation($id: ID!, $p: EpisodeMonitoringPreset!) { applyEpisodeMonitoring(mediaItemId: $id, preset: $p) { \
            mediaItem { episodes { monitored } } userErrors { field code message } } }";
        let body = app.gql(preset, json!({"id": tv, "p": "NONE"})).await;
        assert_eq!(
            body["data"]["applyEpisodeMonitoring"]["mediaItem"]["episodes"],
            json!([{"monitored": false}, {"monitored": false}, {"monitored": false}])
        );
        let body = app.gql(preset, json!({"id": film, "p": "ALL"})).await;
        assert_eq!(
            body["data"]["applyEpisodeMonitoring"]["userErrors"],
            json!([{"field": ["mediaItemId"], "code": "INVALID_INPUT",
                    "message": "apply_episode_monitoring only works for TV shows, got movie"}])
        );
        let _ = s2e1;
    }
}

#[tokio::test]
async fn library_api_downloads_lists_rows_with_client_indexer_and_associations() {
    for backend in backends() {
        let app = App::new(backend).await;
        let movie_id = movie(&app, "Arrival", 4400, "{}").await;
        let show_id = show(&app, "Series", 77, 78).await;
        let ep_id = episode(&app, show_id, 1, 1, "2020-01-01").await;
        let old = insert_download(
            &app,
            Some(movie_id),
            None,
            "Arrival.2016.1080p",
            Some(("transmission", "hash-old")),
            Some("test-indexer"),
            Some(r#"{"size":2000}"#),
            TS,
        )
        .await;
        let recent = insert_download(
            &app,
            Some(movie_id),
            None,
            "Pending",
            None,
            None,
            None,
            "2027-01-15T07:59:00Z",
        )
        .await;
        let ep_dl = insert_download(&app, None, Some(ep_id), "Episode", None, None, None, TS).await;

        let query = "query($filter: DownloadFilter) { downloads(filter: $filter) { id title \
            status progress sizeBytes downloadedBytes etaSeconds \
            downloadClient { name state } indexer { name } errorMessage \
            importFailureReason importFailedAt mediaItem { id title status { state } } \
            episode { id hasFile } addedAt } }";
        let body = app.gql(query, json!({"filter": "ALL"})).await;
        let rows = body["data"]["downloads"].as_array().unwrap();
        assert_eq!(rows.len(), 3, "{backend:?} {body}");
        let by_id = |id: Uuid| {
            rows.iter()
                .find(|row| row["id"] == id.to_string())
                .unwrap_or_else(|| panic!("missing download {id}: {body}"))
        };

        let old_row = by_id(old);
        assert_eq!(old_row["title"], "Arrival.2016.1080p");
        assert_eq!(old_row["status"], "MISSING");
        assert_eq!(old_row["progress"], 0.0);
        assert_eq!(old_row["sizeBytes"], 2000.0);
        assert_eq!(old_row["downloadedBytes"], 0.0);
        assert!(old_row["etaSeconds"].is_null());
        assert_eq!(
            old_row["downloadClient"],
            json!({"name": "transmission", "state": "REMOVED"})
        );
        assert_eq!(old_row["indexer"], json!({"name": "test-indexer"}));
        assert_eq!(old_row["mediaItem"]["id"], movie_id.to_string());
        assert_eq!(old_row["mediaItem"]["title"], "Arrival");
        // The download row is not completed or failed, so the item is
        // "arriving" through the downloads activity hook.
        assert_eq!(old_row["mediaItem"]["status"]["state"], "DOWNLOADING");
        assert!(old_row["episode"].is_null());
        assert_eq!(old_row["addedAt"], TS);

        let recent_row = by_id(recent);
        assert_eq!(recent_row["title"], "Pending");
        assert_eq!(recent_row["status"], "GRABBING");
        assert!(recent_row["downloadClient"].is_null());
        assert!(recent_row["indexer"].is_null());
        assert_eq!(recent_row["mediaItem"]["id"], movie_id.to_string());

        let ep_row = by_id(ep_dl);
        assert_eq!(
            ep_row["episode"],
            json!({"id": ep_id.to_string(), "hasFile": false})
        );
        assert!(ep_row["mediaItem"].is_null());

        // Default and explicit-null filter return active rows only.
        let short = "query($filter: DownloadFilter) { downloads(filter: $filter) { id title } }";
        for vars in [json!({}), json!({"filter": null})] {
            let body = app.gql(short, vars.clone()).await;
            assert_eq!(
                body["data"]["downloads"],
                json!([{"id": recent.to_string(), "title": "Pending"}]),
                "{vars} {body}"
            );
        }
        let body = app.gql(short, json!({"filter": "COMPLETED"})).await;
        assert_eq!(body["data"]["downloads"], json!([]));

        // A tombstoned item reports no mediaItem.
        app.sql(&[&format!(
            "UPDATE media_item_revisions SET deleted = TRUE WHERE media_item_id = '{movie_id}'"
        )])
        .await;
        let body = app.gql(query, json!({"filter": "ALL"})).await;
        let rows = body["data"]["downloads"].as_array().unwrap();
        let old_row = rows
            .iter()
            .find(|row| row["id"] == old.to_string())
            .unwrap();
        assert!(old_row["mediaItem"].is_null(), "{body}");
    }
}

#[tokio::test]
async fn library_api_search_mutations_queue_indexer_jobs() {
    for backend in backends() {
        let app = App::new(backend).await;
        let film = movie(&app, "Film", 11, "{}").await;
        let tv = show(&app, "Series", 500, 12).await;
        let ep = episode(&app, tv, 1, 1, "2020-01-01").await;

        let search_item = "mutation($id: ID!) { searchMediaItem(id: $id) { queued userErrors { field code message } } }";
        let body = app.gql(search_item, json!({"id": film})).await;
        assert_eq!(
            body["data"]["searchMediaItem"],
            json!({"queued": true, "userErrors": []}),
            "{backend:?} {body}"
        );
        let jobs = app.jobs().await;
        let movie_job = jobs
            .iter()
            .find(|job| job.worker == "Mydia.Jobs.MovieSearch")
            .expect("movie search job");
        assert_eq!(
            movie_job.args,
            json!({
                "mode": "specific",
                "media_item_id": film.to_string(),
                "bypass_delay": true,
                "ignore_availability": true,
            })
        );
        // A repeat inside the uniqueness window still reports queued.
        let body = app.gql(search_item, json!({"id": film})).await;
        assert_eq!(body["data"]["searchMediaItem"]["queued"], true);
        assert_eq!(
            app.jobs()
                .await
                .iter()
                .filter(|job| job.worker == "Mydia.Jobs.MovieSearch")
                .count(),
            1
        );

        let body = app.gql(search_item, json!({"id": tv})).await;
        assert_eq!(body["data"]["searchMediaItem"]["queued"], true);
        let jobs = app.jobs().await;
        assert!(
            jobs.iter()
                .any(|job| job.worker == "Mydia.Jobs.TVShowSearch"
                    && job.args
                        == json!({
                            "mode": "show",
                            "media_item_id": tv.to_string(),
                            "bypass_delay": true,
                        }))
        );

        let body = app.gql(search_item, json!({"id": Uuid::new_v4()})).await;
        assert_eq!(
            body["data"]["searchMediaItem"],
            json!({"queued": false, "userErrors": [{
                "field": ["id"], "code": "NOT_FOUND", "message": "No media item has that id"
            }]})
        );

        let search_season = "mutation($id: ID!, $season: Int!) { searchSeason(mediaItemId: $id, season: $season) { queued userErrors { field code message } } }";
        let body = app.gql(search_season, json!({"id": tv, "season": 2})).await;
        assert_eq!(
            body["data"]["searchSeason"],
            json!({"queued": true, "userErrors": []})
        );
        assert!(app.jobs().await.iter().any(|job| {
            job.worker == "Mydia.Jobs.TVShowSearch"
                && job.args
                    == json!({
                        "mode": "season",
                        "media_item_id": tv.to_string(),
                        "season_number": 2,
                        "bypass_delay": true,
                    })
        }));
        let body = app.gql(search_season, json!({"id": tv, "season": 0})).await;
        assert_eq!(body["data"]["searchSeason"]["queued"], true);
        let body = app
            .gql(search_season, json!({"id": tv, "season": -1}))
            .await;
        assert_eq!(
            body["data"]["searchSeason"],
            json!({"queued": false, "userErrors": [{
                "field": ["season"], "code": "INVALID_INPUT", "message": "Must be 0 or greater"
            }]})
        );
        let body = app
            .gql(search_season, json!({"id": film, "season": 1}))
            .await;
        assert_eq!(
            body["data"]["searchSeason"],
            json!({"queued": false, "userErrors": [{
                "field": ["mediaItemId"], "code": "INVALID_INPUT",
                "message": "Only TV shows have seasons and episodes"
            }]})
        );

        let search_episode = "mutation($id: ID!) { searchEpisode(id: $id) { queued userErrors { field code message } } }";
        let body = app.gql(search_episode, json!({"id": ep})).await;
        assert_eq!(
            body["data"]["searchEpisode"],
            json!({"queued": true, "userErrors": []})
        );
        assert!(app.jobs().await.iter().any(|job| {
            job.worker == "Mydia.Jobs.TVShowSearch"
                && job.args
                    == json!({
                        "mode": "specific",
                        "episode_id": ep.to_string(),
                        "bypass_delay": true,
                    })
        }));
        let body = app.gql(search_episode, json!({"id": Uuid::new_v4()})).await;
        assert_eq!(
            body["data"]["searchEpisode"],
            json!({"queued": false, "userErrors": [{
                "field": ["id"], "code": "NOT_FOUND", "message": "No episode has that id"
            }]})
        );
    }
}

fn tmdb_movie_body(id: i32, title: &str) -> Value {
    json!({
        "id": id,
        "title": title,
        "release_date": "2021-03-04",
        "poster_path": "/poster.jpg",
        "overview": "x",
        "credits": {"cast": [], "crew": []},
        "genres": []
    })
}

fn tvdb_series_body(id: i32, title: &str) -> Value {
    json!({
        "status": "success",
        "data": {
            "id": id,
            "name": title,
            "firstAired": "2011-04-17",
            "seasons": [],
            "remoteIds": []
        }
    })
}

#[tokio::test]
async fn library_api_add_movie_creates_items_reports_errors_and_queues_search() {
    let (relay_url, log) = mock_relay(|path, _| match path {
        "/tmdb/movies/603" => (200, tmdb_movie_body(603, "The Matrix")),
        "/tmdb/movies/604" => (200, tmdb_movie_body(604, "Reloaded")),
        "/tmdb/movies/605" => (200, tmdb_movie_body(605, "Unmonitored")),
        "/tmdb/movies/606" => (200, tmdb_movie_body(606, "Filtered")),
        "/tmdb/movies/42" => (200, tmdb_movie_body(42, "No Profile")),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        log.lock().unwrap().clear();
        let app = App::with_env(backend, metadata_env(&relay_url)).await;
        // Warm the cached details entry for the same ref/options; Media.Add
        // resolves through the uncached Metadata::fetch_by_ref path, so the
        // add must still ask the relay.
        let metadata = Metadata::from_state(&app.state);
        let warm_opts = FetchOptions {
            media_type: Some(MediaKind::Movie),
            append_to_response: Some(default_append_to_response(MediaKind::Movie)),
            ..FetchOptions::default()
        };
        metadata.fetch(Ref::tmdb(603), &warm_opts).await.unwrap();
        assert_eq!(
            log.lock()
                .unwrap()
                .iter()
                .filter(|r| r.starts_with("/tmdb/movies/603"))
                .count(),
            1
        );
        let add_movie = "mutation($input: AddMovieInput!) { addMovie(input: $input) { mediaItem { id title tmdbId monitored type } userErrors { field code message } } }";

        let body = app.gql(add_movie, json!({"input": {"tmdbId": 603}})).await;
        assert_eq!(body["data"]["addMovie"]["userErrors"], json!([]), "{body}");
        let item = &body["data"]["addMovie"]["mediaItem"];
        let id = Uuid::parse_str(item["id"].as_str().unwrap()).unwrap();
        assert_eq!(item["title"], "The Matrix");
        assert_eq!(item["tmdbId"], 603);
        assert_eq!(item["monitored"], true);
        assert_eq!(item["type"], "MOVIE");
        assert_eq!(
            log.lock()
                .unwrap()
                .iter()
                .filter(|r| r.starts_with("/tmdb/movies/603"))
                .count(),
            2,
            "add resolution bypassed the warm cache"
        );
        assert_eq!(
            app.library()
                .find_by_external_id(&ExternalId::Tmdb(603), Some("movie"))
                .await
                .unwrap(),
            Some(id)
        );
        // An omitted searchNow flows through AddDefaults: the instance
        // default `media.auto_search_on_add` is true, so MovieSearch is
        // queued for the new item.
        assert!(app.jobs().await.iter().any(|job| {
            job.worker == "Mydia.Jobs.MovieSearch"
                && job.args
                    == json!({
                        "mode": "specific",
                        "media_item_id": id.to_string(),
                        "bypass_delay": true,
                    })
        }));

        // Already in the library comes back with the existing item.
        let body = app.gql(add_movie, json!({"input": {"tmdbId": 603}})).await;
        assert_eq!(
            body["data"]["addMovie"],
            json!({
                "mediaItem": {"id": id.to_string(), "title": "The Matrix", "tmdbId": 603, "monitored": true, "type": "MOVIE"},
                "userErrors": [{
                    "field": null,
                    "code": "ALREADY_IN_LIBRARY",
                    "message": "The Matrix is already in the library"
                }]
            })
        );

        // searchNow queues MovieSearch without ignore_availability.
        let body = app
            .gql(
                add_movie,
                json!({"input": {"tmdbId": 604, "searchNow": true}}),
            )
            .await;
        let search_id = body["data"]["addMovie"]["mediaItem"]["id"]
            .as_str()
            .unwrap();
        assert_eq!(body["data"]["addMovie"]["userErrors"], json!([]));
        assert!(app.jobs().await.iter().any(|job| {
            job.worker == "Mydia.Jobs.MovieSearch"
                && job.args
                    == json!({
                        "mode": "specific",
                        "media_item_id": search_id,
                        "bypass_delay": true,
                    })
        }));

        let body = app
            .gql(
                add_movie,
                json!({"input": {"tmdbId": 605, "monitored": false}}),
            )
            .await;
        assert_eq!(body["data"]["addMovie"]["mediaItem"]["monitored"], false);

        let body = app
            .gql(
                add_movie,
                json!({"input": {"tmdbId": 42, "qualityProfileId": "nope"}}),
            )
            .await;
        assert_eq!(
            body["data"]["addMovie"],
            json!({
                "mediaItem": null,
                "userErrors": [{
                    "field": ["input", "qualityProfileId"],
                    "code": "INVALID_INPUT",
                    "message": "Not a valid id"
                }]
            })
        );
        assert!(
            log.lock()
                .unwrap()
                .iter()
                .all(|request| !request.starts_with("/tmdb/movies/42"))
        );

        let body = app
            .gql(
                add_movie,
                json!({"input": {"tmdbId": 42, "qualityProfileId": Uuid::new_v4()}}),
            )
            .await;
        assert_eq!(body["data"]["addMovie"]["mediaItem"], Value::Null);
        assert_eq!(
            body["data"]["addMovie"]["userErrors"],
            json!([{
                "field": ["input", "qualityProfileId"],
                "code": "INVALID_INPUT",
                "message": "quality_profile_id does not exist"
            }])
        );
    }

    let (down_url, _) = mock_relay(|_, _| (503, json!({"error": "down"}))).await;
    for backend in backends() {
        let app = App::with_env(backend, metadata_env(&down_url)).await;
        let body = app
            .gql(
                "mutation { addMovie(input: {tmdbId: 42}) { mediaItem { id } userErrors { field code message } } }",
                json!({}),
            )
            .await;
        assert_eq!(
            body["data"]["addMovie"],
            json!({
                "mediaItem": null,
                "userErrors": [{
                    "field": null,
                    "code": "METADATA_UNAVAILABLE",
                    "message": "The metadata relay could not provide this title"
                }]
            }),
            "{backend:?} {body}"
        );
    }
}

#[tokio::test]
async fn library_api_add_tv_show_creates_items_and_defers_search_to_episode_fetch() {
    let (relay_url, _) = mock_relay(|path, _| match path {
        "/tvdb/series/81189/extended" => (200, tvdb_series_body(81189, "Quiet Harbor")),
        "/tvdb/series/81190/extended" => (200, tvdb_series_body(81190, "Second Harbor")),
        "/tmdb/tv/shows/1396" => (
            200,
            json!({
                "id": 1396,
                "name": "Breaking Bad",
                "first_air_date": "2008-01-20",
                "credits": {"cast": [], "crew": []},
                "seasons": [],
                "external_ids": {"tvdb_id": 81189, "imdb_id": "tt0903747"}
            }),
        ),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        let app = App::with_env(backend, metadata_env(&relay_url)).await;
        let add_show = "mutation($input: AddTvShowInput!) { addTvShow(input: $input) { mediaItem { id title tvdbId tmdbId type } userErrors { field code message } } }";

        let body = app
            .gql(
                add_show,
                json!({"input": {"tvdbId": 81189, "seasonMonitoring": "NONE"}}),
            )
            .await;
        assert_eq!(body["data"]["addTvShow"]["userErrors"], json!([]), "{body}");
        let item = &body["data"]["addTvShow"]["mediaItem"];
        let id = Uuid::parse_str(item["id"].as_str().unwrap()).unwrap();
        assert_eq!(item["title"], "Quiet Harbor");
        assert_eq!(item["tvdbId"], 81189);
        assert_eq!(item["type"], "TV_SHOW");
        let jobs = app.jobs().await;
        let episode_fetch = jobs
            .iter()
            .find(|job| job.worker == "Mydia.Jobs.EpisodeFetch")
            .expect("EpisodeFetch job");
        // An omitted searchNow flows through AddDefaults (default true), so
        // the show search is deferred to EpisodeFetch with the explicit
        // season monitoring.
        assert_eq!(
            episode_fetch.args,
            json!({
                "media_item_id": id.to_string(),
                "season_monitoring": "none",
                "search_on_add": true,
            })
        );
        assert!(
            jobs.iter()
                .all(|job| job.worker != "Mydia.Jobs.TVShowSearch")
        );

        let body = app
            .gql(
                add_show,
                json!({"input": {"tvdbId": 81190, "searchNow": true}}),
            )
            .await;
        let second_id = body["data"]["addTvShow"]["mediaItem"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let jobs = app.jobs().await;
        assert!(jobs.iter().any(|job| {
            job.worker == "Mydia.Jobs.EpisodeFetch"
                && job.args
                    == json!({
                        "media_item_id": second_id,
                        "season_monitoring": "all",
                        "search_on_add": true,
                    })
        }));
        assert!(
            jobs.iter()
                .all(|job| job.worker != "Mydia.Jobs.TVShowSearch")
        );

        let body = app.gql(add_show, json!({"input": {"tmdbId": 1396}})).await;
        let item = &body["data"]["addTvShow"]["mediaItem"];
        assert_eq!(item["title"], "Quiet Harbor", "{body}");
        assert_eq!(item["tmdbId"], 1396);
        assert_eq!(item["tvdbId"], 81189);
        assert_eq!(item["type"], "TV_SHOW");

        let body = app.gql(add_show, json!({"input": {}})).await;
        assert_eq!(
            body["data"]["addTvShow"],
            json!({
                "mediaItem": null,
                "userErrors": [{
                    "field": ["input"],
                    "code": "INVALID_INPUT",
                    "message": "Give tvdbId or tmdbId"
                }]
            })
        );
    }
}

#[tokio::test]
async fn library_api_remove_media_item_deletes_rows_and_reports_files_not_deleted() {
    for backend in backends() {
        let app = App::new(backend).await;
        let item = movie(&app, "Gone", 1, "{}").await;
        let remove = "mutation($input: RemoveMediaItemInput!) { removeMediaItem(input: $input) { removedId filesNotDeleted userErrors { field code message } } }";
        let body = app.gql(remove, json!({"input": {"id": item}})).await;
        assert_eq!(
            body["data"]["removeMediaItem"],
            json!({"removedId": item.to_string(), "filesNotDeleted": 0, "userErrors": []}),
            "{backend:?} {body}"
        );
        assert!(app.library().api_items(&[item]).await.unwrap().is_empty());

        let missing = Uuid::new_v4();
        let body = app.gql(remove, json!({"input": {"id": missing}})).await;
        assert_eq!(
            body["data"]["removeMediaItem"],
            json!({
                "removedId": null,
                "filesNotDeleted": null,
                "userErrors": [{
                    "field": ["input", "id"],
                    "code": "NOT_FOUND",
                    "message": "No media item has that id"
                }]
            })
        );
        let body = app.gql(remove, json!({"input": {"id": "nope"}})).await;
        assert_eq!(
            body["data"]["removeMediaItem"]["userErrors"],
            json!([{
                "field": ["input", "id"],
                "code": "INVALID_INPUT",
                "message": "Not a valid id"
            }])
        );
    }

    for backend in backends() {
        let app = App::new(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_string_lossy().into_owned();
        let lp = Uuid::new_v4();
        app.sql(&[&format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{lp}', '{root}', 'movies', '{TS}', '{TS}')"
        )])
        .await;
        let item = movie(&app, "Locked", 2, "{}").await;
        app.sql(&[&format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
             inserted_at, updated_at) VALUES ('{}', '{item}', '{lp}', 'as_dir.mkv', '{TS}', '{TS}')",
            Uuid::new_v4()
        )])
        .await;
        // A directory at the file's relative path makes deletion fail.
        std::fs::create_dir_all(tmp.path().join("as_dir.mkv")).unwrap();
        let body = app
            .gql(
                "mutation($input: RemoveMediaItemInput!) { removeMediaItem(input: $input) { removedId filesNotDeleted userErrors { field code message } } }",
                json!({"input": {"id": item, "deleteFiles": true}}),
            )
            .await;
        assert_eq!(
            body["data"]["removeMediaItem"],
            json!({"removedId": item.to_string(), "filesNotDeleted": 1, "userErrors": []}),
            "{backend:?} {body}"
        );
        assert!(app.library().api_items(&[item]).await.unwrap().is_empty());
    }

    for backend in backends() {
        let app = App::new(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_string_lossy().into_owned();
        let lp = Uuid::new_v4();
        app.sql(&[&format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{lp}', '{root}', 'movies', '{TS}', '{TS}')"
        )])
        .await;
        let item = movie(&app, "Parked", 3, "{}").await;
        let rel = "Parked (2020)/Parked.mkv";
        let abs = tmp.path().join(rel);
        std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
        std::fs::write(&abs, b"data").unwrap();
        app.sql(&[&format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
             inserted_at, updated_at) VALUES ('{}', '{item}', '{lp}', '{rel}', '{TS}', '{TS}')",
            Uuid::new_v4()
        )])
        .await;
        let body = app
            .gql(
                "mutation($input: RemoveMediaItemInput!) { removeMediaItem(input: $input) { removedId filesNotDeleted userErrors { field code } } }",
                json!({"input": {"id": item}}),
            )
            .await;
        assert_eq!(
            body["data"]["removeMediaItem"],
            json!({"removedId": item.to_string(), "filesNotDeleted": 0, "userErrors": []}),
            "{backend:?} {body}"
        );
        assert!(abs.exists());
        assert_eq!(
            app.scalar(&format!(
                "SELECT COUNT(*) FROM import_candidates WHERE relative_path = '{rel}' \
                 AND dismissed_at IS NOT NULL AND media_type = 'movie'"
            ))
            .await,
            1,
            "{backend:?}"
        );
    }

    for backend in backends() {
        let app = App::new(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_string_lossy().into_owned();
        let lp = Uuid::new_v4();
        app.sql(&[&format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{lp}', '{root}', 'movies', '{TS}', '{TS}')"
        )])
        .await;
        let item = movie(&app, "Harbor Lights", 4, "{}").await;
        let rel = "Harbor Lights (2020)/Harbor Lights (2020).mkv";
        let abs = tmp.path().join(rel);
        std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
        std::fs::write(&abs, b"video").unwrap();
        std::fs::write(abs.parent().unwrap().join("poster.jpg"), b"art").unwrap();
        app.sql(&[&format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
             inserted_at, updated_at) VALUES ('{}', '{item}', '{lp}', '{rel}', '{TS}', '{TS}')",
            Uuid::new_v4()
        )])
        .await;
        let body = app
            .gql(
                "mutation($input: RemoveMediaItemInput!) { removeMediaItem(input: $input) { removedId filesNotDeleted userErrors { field code } } }",
                json!({"input": {"id": item, "deleteFiles": true}}),
            )
            .await;
        assert_eq!(
            body["data"]["removeMediaItem"],
            json!({"removedId": item.to_string(), "filesNotDeleted": 0, "userErrors": []}),
            "{backend:?} {body}"
        );
        assert!(!abs.exists());
        assert!(!abs.parent().unwrap().exists());
        assert!(tmp.path().exists());
    }
}

#[tokio::test]
async fn library_api_download_control_cancels_rejects_and_blocklists() {
    for backend in backends() {
        let app = App::new(backend).await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let router = Router::new().fallback(move |req: Request<Body>| {
            let log = log.clone();
            async move {
                log.lock()
                    .unwrap()
                    .push(format!("{} {}", req.method(), req.uri().path()));
                (StatusCode::OK, "")
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });

        let config_id = Uuid::new_v4();
        app.sql(&[&format!(
            "INSERT INTO download_client_configs (id, name, type, enabled, priority, host, \
             port, use_ssl, api_key, inserted_at, updated_at) \
             VALUES ('{config_id}', 'api-test-client', 'qbittorrent', TRUE, 1, '127.0.0.1', \
             {port}, FALSE, 'test-key', '{TS}', '{TS}')"
        )])
        .await;
        let movie_id = movie(&app, "Cancel Me", 7, "{}").await;
        let download = insert_download(
            &app,
            Some(movie_id),
            None,
            "Cancel.Me.1080p",
            Some(("api-test-client", "hash-a")),
            Some("1337x"),
            None,
            TS,
        )
        .await;
        let cancel = "mutation($id: ID!) { cancelDownload(id: $id) { removedId userErrors { field code message } } }";
        let body = app.gql(cancel, json!({"id": download})).await;
        assert_eq!(
            body["data"]["cancelDownload"],
            json!({"removedId": download.to_string(), "userErrors": []}),
            "{backend:?} {body}"
        );
        assert!(
            app.downloads()
                .get_download(download)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|line| line == "POST /api/v2/torrents/delete"),
            "{:?}",
            seen.lock().unwrap()
        );

        let gone = insert_download(
            &app,
            Some(movie_id),
            None,
            "Gone.Client",
            Some(("gone-client", "hash-b")),
            None,
            None,
            TS,
        )
        .await;
        let body = app.gql(cancel, json!({"id": gone})).await;
        assert_eq!(
            body["data"]["cancelDownload"],
            json!({
                "removedId": null,
                "userErrors": [{
                    "field": ["id"],
                    "code": "CLIENT_UNAVAILABLE",
                    "message": "The download client could not remove it"
                }]
            })
        );
        assert!(app.downloads().get_download(gone).await.unwrap().is_some());

        let missing = Uuid::new_v4();
        let body = app.gql(cancel, json!({"id": missing})).await;
        assert_eq!(
            body["data"]["cancelDownload"]["userErrors"],
            json!([{
                "field": ["id"],
                "code": "NOT_FOUND",
                "message": "No download has that id"
            }])
        );
        let body = app.gql(cancel, json!({"id": "x"})).await;
        assert_eq!(
            body["data"]["cancelDownload"]["userErrors"],
            json!([{
                "field": ["id"],
                "code": "INVALID_INPUT",
                "message": "Not a valid id"
            }])
        );

        let show_id = show(&app, "Rejected Show", 555, 556).await;
        let reject_dl = insert_download(
            &app,
            Some(show_id),
            None,
            "Bad.Release",
            None,
            Some("1337x"),
            Some(r#"{"guid":"api-guid","season_pack":true}"#),
            TS,
        )
        .await;
        let reject = "mutation($id: ID!, $days: Int) { rejectRelease(id: $id, blocklistDays: $days) { removedId userErrors { field code message } } }";
        let body = app
            .gql(reject, json!({"id": reject_dl, "days": null}))
            .await;
        assert_eq!(
            body["data"]["rejectRelease"],
            json!({"removedId": reject_dl.to_string(), "userErrors": []}),
            "{backend:?} {body}"
        );
        assert!(
            app.downloads()
                .is_blacklisted("1337x", "api-guid")
                .await
                .unwrap()
        );
        assert!(
            app.downloads()
                .get_download(reject_dl)
                .await
                .unwrap()
                .is_none()
        );
        assert!(app.jobs().await.iter().any(|job| {
            job.worker == "Mydia.Jobs.TVShowSearch"
                && job.args == json!({"mode": "show", "media_item_id": show_id.to_string()})
        }));

        let ttl_dl = insert_download(
            &app,
            Some(movie_id),
            None,
            "Ttl.Release",
            None,
            Some("1337x"),
            Some(r#"{"guid":"ttl-api-guid"}"#),
            TS,
        )
        .await;
        let body = app.gql(reject, json!({"id": ttl_dl, "days": 7})).await;
        assert_eq!(body["data"]["rejectRelease"]["userErrors"], json!([]));
        let rows = app
            .downloads()
            .list_blacklist(Some("rejected_by_user"), 10, 0)
            .await
            .unwrap();
        let row = rows
            .iter()
            .find(|row| row.guid == "ttl-api-guid")
            .expect("ttl blacklist row");
        let expected = DateTime::<Utc>::from_timestamp(NOW + 7 * 86_400, 0).unwrap();
        let expires = row.expires_at.unwrap();
        assert!((expires - expected).num_seconds().abs() < 60, "{backend:?}");

        let zero_dl = insert_download(
            &app,
            Some(movie_id),
            None,
            "Zero.Days",
            None,
            None,
            None,
            TS,
        )
        .await;
        let body = app.gql(reject, json!({"id": zero_dl, "days": 0})).await;
        assert_eq!(
            body["data"]["rejectRelease"],
            json!({
                "removedId": null,
                "userErrors": [{
                    "field": ["blocklistDays"],
                    "code": "INVALID_INPUT",
                    "message": "Must be at least 1"
                }]
            })
        );
        assert!(
            app.downloads()
                .get_download(zero_dl)
                .await
                .unwrap()
                .is_some()
        );
    }
}

#[tokio::test]
async fn library_api_complexity_budget() {
    let app = App::new(mydia_db::Backend::Sqlite).await;
    // A `first: 200` page of this selection costs 200 * 4 = 800...
    let page = "query($first: Int) { mediaItemChanges(first: $first) { edges { cursor node { mediaItemId } } } }";
    let body = app.gql(page, json!({"first": 200})).await;
    assert_eq!(
        body["data"]["mediaItemChanges"]["edges"],
        json!([]),
        "{body}"
    );
    // ...so three of them (2400) exceed 2000.
    let two = "{ a: mediaItemChanges(first: 200) { edges { cursor node { mediaItemId } } } \
               b: mediaItemChanges(first: 200) { edges { cursor node { mediaItemId } } } \
               c: mediaItemChanges(first: 200) { edges { cursor node { mediaItemId } } } }";
    let body = app.gql(two, json!({})).await;
    assert!(body.get("data").is_none(), "{body}");
    assert!(
        messages(&body)
            .iter()
            .any(|m| m.contains("is too complex: complexity is")
                && m.ends_with("and maximum is 2000")),
        "{body}"
    );
    // A non-positive `first` is priced as a page of one, so it cannot pay
    // for expensive siblings: 40 downloads calls cost 2000 on their own.
    let downloads = (0..40)
        .map(|i| format!("d{i}: downloads {{ id }}"))
        .collect::<Vec<_>>()
        .join(" ");
    let doc =
        format!("{{ c: mediaItemChanges(first: -10000) {{ edges {{ cursor }} }} {downloads} }}");
    let body = app.gql(&doc, json!({})).await;
    assert!(
        messages(&body)
            .iter()
            .any(|m| m.starts_with("Operation is too complex: complexity is 2002")),
        "{body}"
    );
}
