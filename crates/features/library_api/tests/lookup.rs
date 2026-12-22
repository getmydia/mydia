//! `Query.lookup` against a mock metadata relay on SQLite and Postgres:
//! movie (TMDB) and TV show (TVDB) results, `inLibrary` hydration,
//! upstream unavailability, and authorization.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use chrono::{TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_library_api::LibraryApiFeature;
use mydia_library_api::schema::{self, LibCtx, execute, to_json};
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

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

async fn state_with_relay(backend: Backend, relay_url: &str) -> (TestDb, AppState) {
    let test_db = TestDb::migrated(backend).await;
    let db = test_db.db();
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::from([("METADATA_RELAY_URL".to_owned(), relay_url.to_owned())]),
    };
    let config = ConfigHandle::new(load(&opts, db).await.unwrap(), opts);
    let events = EventBus::new(16);
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap(),
    ));
    let mut services = ServicesBuilder::default();
    LibraryApiFeature
        .provide(
            &ProvideCtx {
                db: db.clone(),
                events: events.clone(),
                clock: clock.clone(),
                config: config.clone(),
            },
            &mut services,
        )
        .unwrap();
    let state = AppState {
        db: db.clone(),
        events,
        config,
        clock,
        services: services.build(),
        settings: Arc::new(SettingsRegistry::default()),
    };
    (test_db, state)
}

fn admin() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::LibraryEnvKey,
    )
}

async fn run_gql(state: &AppState, principal: Principal, query: &str) -> Value {
    let schema = schema::schema();
    let resp = execute(
        &schema,
        async_graphql::Request::new(query),
        LibCtx {
            state: state.clone(),
            principal,
        },
    )
    .await;
    to_json(&resp)
}

#[tokio::test]
async fn lookup_searches_movies_and_tv_and_hydrates_in_library() {
    let (relay_url, log) = mock_relay(|path, _query| match path {
        "/tmdb/movies/search" => (
            200,
            json!({
                "results": [
                    {
                        "id": 603,
                        "title": "The Matrix",
                        "release_date": "1999-03-31",
                        "overview": "A hacker learns the truth.",
                        "poster_path": "/matrix.jpg",
                        "imdb_id": "tt0133093"
                    },
                    {
                        "id": 604,
                        "title": "The Matrix Reloaded",
                        "release_date": "2003-05-15",
                        "overview": "Sequel.",
                        "poster_path": null
                    }
                ]
            }),
        ),
        "/tvdb/search" => (
            200,
            json!({
                "data": [
                    {
                        "tvdb_id": "81189",
                        "name": "Breaking Bad",
                        "first_air_time": "2008-01-20",
                        "overview": "Chemistry teacher.",
                        "image_url": "/bb.jpg",
                        "remote_ids": [{"id": "tt0903747", "sourceName": "IMDB"}]
                    }
                ]
            }),
        ),
        _ => (404, json!({})),
    })
    .await;

    for backend in backends() {
        let (_db, state) = state_with_relay(backend, &relay_url).await;
        let profile_id = Uuid::new_v4();
        let movie_id = Uuid::new_v4();
        let show_id = Uuid::new_v4();
        execute_all(
            &state.db,
            &[
                &format!(
                    "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
                     VALUES ('{profile_id}', 'HD-1080p', '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO media_items (id, type, title, year, tmdb_id, quality_profile_id, monitored, inserted_at, updated_at) \
                     VALUES ('{movie_id}', 'movie', 'The Matrix', 1999, 603, '{profile_id}', TRUE, '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO media_items (id, type, title, year, tvdb_id, monitored, inserted_at, updated_at) \
                     VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 2008, 81189, TRUE, '{TS}', '{TS}')"
                ),
            ],
        )
        .await;

        let movie_res = run_gql(
            &state,
            admin(),
            r#"{ lookup(query: "matrix", type: MOVIE, year: 1999) {
                provider providerId type title year overview posterUrl imdbId
                inLibrary { id title qualityProfile { id name } status { state } }
            } }"#,
        )
        .await;
        let hits = movie_res["data"]["lookup"].as_array().unwrap();
        assert_eq!(hits.len(), 2, "{movie_res}");
        assert_eq!(hits[0]["provider"], "TMDB");
        assert_eq!(hits[0]["providerId"], "603");
        assert_eq!(hits[0]["type"], "MOVIE");
        assert_eq!(hits[0]["title"], "The Matrix");
        assert_eq!(hits[0]["year"], 1999);
        assert_eq!(
            hits[0]["posterUrl"],
            "https://image.tmdb.org/t/p/w500/matrix.jpg"
        );
        assert_eq!(hits[0]["imdbId"], "tt0133093");
        assert_eq!(hits[0]["inLibrary"]["id"], movie_id.to_string());
        assert_eq!(hits[0]["inLibrary"]["qualityProfile"]["name"], "HD-1080p");
        assert_eq!(hits[1]["providerId"], "604");
        assert!(hits[1]["inLibrary"].is_null());

        let tv_res = run_gql(
            &state,
            admin(),
            r#"{ lookup(query: "breaking bad", type: TV_SHOW) {
                provider providerId type title imdbId
                inLibrary { id title }
            } }"#,
        )
        .await;
        let tv_hits = tv_res["data"]["lookup"].as_array().unwrap();
        assert_eq!(tv_hits.len(), 1, "{tv_res}");
        assert_eq!(tv_hits[0]["provider"], "TVDB");
        assert_eq!(tv_hits[0]["providerId"], "81189");
        assert_eq!(tv_hits[0]["type"], "TV_SHOW");
        assert!(tv_hits[0]["imdbId"].is_null());
        assert_eq!(tv_hits[0]["inLibrary"]["id"], show_id.to_string());
    }
    assert!(!log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn lookup_returns_metadata_unavailable_when_relay_errors_and_requires_admin() {
    let (relay_url, _) = mock_relay(|_, _| (503, json!({"error": "down"}))).await;
    for backend in backends() {
        let (_db, state) = state_with_relay(backend, &relay_url).await;

        let err_res = run_gql(
            &state,
            admin(),
            r#"{ lookup(query: "dune", type: MOVIE) { title } }"#,
        )
        .await;
        assert!(err_res["data"].is_null(), "{err_res}");
        assert_eq!(err_res["errors"][0]["message"], "Metadata lookup failed");
        assert_eq!(
            err_res["errors"][0]["extensions"]["code"],
            "METADATA_UNAVAILABLE"
        );

        let user = Principal::new(
            Uuid::new_v4(),
            Role::User,
            Restrictions::default(),
            None,
            AuthMethod::ApiKey,
        );
        let forbidden = run_gql(
            &state,
            user,
            r#"{ lookup(query: "dune", type: MOVIE) { title } }"#,
        )
        .await;
        assert!(forbidden["data"].is_null(), "{forbidden}");
        assert_eq!(forbidden["errors"][0]["extensions"]["code"], "FORBIDDEN");
    }
}
