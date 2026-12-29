//! REST `/api/v1/metadata` against the fake relay: discover categories and
//! filters, search, library and ignore status, genres, details, the ignore
//! list, restricted callers and auth.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{FakeRelay, config, now};
use mydia_config::SettingsRegistry;
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::{Audience, Envelope, EventBus};
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_jobs::{HistoryFilter, Jobs, NewJob};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_metadata::MetadataFeature;
use mydia_metadata::jobs::METADATA_REFRESH;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

/// Session cookie = user id.
#[derive(Default)]
struct Fake {
    users: Mutex<HashMap<Uuid, Principal>>,
}

#[async_trait]
impl Authenticator for Fake {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        let Some(cookie) = c.session.as_deref() else {
            return Ok(None);
        };
        let id = Uuid::parse_str(cookie).map_err(|_| AuthFailure::InvalidToken)?;
        self.users
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .map(Some)
            .ok_or(AuthFailure::InvalidToken)
    }

    async fn calendar_feed(
        &self,
        _token: &str,
        _ip: std::net::IpAddr,
    ) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        _token: &str,
        _permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

struct Env {
    db: TestDb,
    relay: FakeRelay,
    router: Router,
    fake: Arc<Fake>,
    events: EventBus,
}

#[derive(Default)]
struct FakePaths {
    paths: Mutex<Vec<LibraryPathData>>,
}

#[async_trait]
impl LibraryPathDirectory for FakePaths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self.paths.lock().unwrap().clone())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self
            .paths
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.id == id)
            .cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(self
            .paths
            .lock()
            .unwrap()
            .iter()
            .filter_map(|p| {
                let id = Uuid::parse_str(&p.id).ok()?;
                ids.contains(&id).then(|| (id, p.path.clone()))
            })
            .collect())
    }
}

fn library_path(source: Option<&str>) -> LibraryPathData {
    LibraryPathData {
        id: Uuid::new_v4().to_string(),
        path: "/tv".to_owned(),
        r#type: "series".to_owned(),
        monitored: true,
        scan_interval: None,
        last_scan_at: None,
        auto_organize: false,
        auto_import: false,
        write_nfo: false,
        auto_rename: false,
        tv_metadata_source: source.map(str::to_owned),
    }
}

impl Env {
    async fn new(db: TestDb) -> Env {
        Env::with_paths(db, None).await
    }

    async fn with_paths(db: TestDb, paths: Option<Arc<dyn LibraryPathDirectory>>) -> Env {
        let relay = FakeRelay::start().await;
        let config = config(&db, Some(&relay), &[]).await;
        let clock = Arc::new(FixedClock::new(now()));
        let events = EventBus::new(16);
        let fake = Arc::new(Fake::default());
        let mut services = ServicesBuilder::default();
        services.insert::<dyn Authenticator>(fake.clone()).unwrap();
        services
            .insert(Arc::new(Jobs::new(db.db().clone(), clock.clone())))
            .unwrap();
        MetadataFeature
            .provide(
                &ProvideCtx {
                    db: db.db().clone(),
                    events: events.clone(),
                    clock: clock.clone(),
                    config: config.clone(),
                },
                &mut services,
            )
            .unwrap();
        if let Some(paths) = paths {
            services.insert::<dyn LibraryPathDirectory>(paths).unwrap();
        }
        let state = AppState {
            db: db.db().clone(),
            events: events.clone(),
            config,
            clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        let router = Router::new()
            .nest("/api/v1/metadata", MetadataFeature.routes())
            .with_state(state);
        Env {
            db,
            relay,
            router,
            fake,
            events,
        }
    }

    async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    async fn user(&self, restrictions: Restrictions) -> Principal {
        let p = Principal::new(
            Uuid::new_v4(),
            Role::User,
            restrictions,
            None,
            AuthMethod::Session,
        );
        self.sql(&[format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) VALUES ('{}', 'user', '{TS}', '{TS}')",
            p.user_id
        )])
        .await;
        self.fake.users.lock().unwrap().insert(p.user_id, p.clone());
        p
    }

    async fn item(&self, kind: &str, title: &str, tmdb: Option<i64>, tvdb: Option<i64>) -> Uuid {
        let id = Uuid::new_v4();
        let num = |v: Option<i64>| v.map_or_else(|| "NULL".to_owned(), |v| v.to_string());
        self.sql(&[format!(
            "INSERT INTO media_items (id, type, title, tmdb_id, tvdb_id, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', {}, {}, TRUE, '{TS}', '{TS}')",
            num(tmdb),
            num(tvdb)
        )])
        .await;
        id
    }

    async fn call(
        &self,
        method: Method,
        uri: &str,
        who: Option<&Principal>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(p) = who {
            req = req
                .header("cookie", format!("mydia_session={}", p.user_id))
                .header("x-mydia-csrf", "1");
        }
        let body = match body {
            Some(b) => {
                req = req.header("content-type", "application/json");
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
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    async fn get(&self, uri: &str, who: &Principal) -> Value {
        let (status, body) = self.call(Method::GET, uri, Some(who), None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        body
    }
}

fn ids(page: &Value) -> Vec<String> {
    page["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["provider_id"].as_str().unwrap().to_owned())
        .collect()
}

/// A TMDB movie details answer based on the recorded Matrix fixture, with
/// its own id, title and US certification.
fn movie_detail(id: i64, title: &str, certification: &str) -> Value {
    let mut body: Value =
        serde_json::from_str(include_str!("fixtures/relay/tmdb/movies/603.json")).unwrap();
    body["id"] = json!(id);
    body["title"] = json!(title);
    body["original_title"] = json!(title);
    body["release_dates"] = json!({
        "results": [{
            "iso_3166_1": "US",
            "release_dates": [{
                "certification": certification,
                "type": 3,
                "release_date": "2000-01-01T00:00:00.000Z"
            }]
        }]
    });
    body
}

/// One TMDB movie list hit with the signals `RemoteFilter` classifies from.
fn hit(id: i64, title: &str, genre_ids: &[i64], language: &str) -> Value {
    json!({
        "id": id,
        "title": title,
        "original_title": title,
        "release_date": "2000-01-01",
        "overview": format!("{title} overview"),
        "poster_path": format!("/p{id}.jpg"),
        "backdrop_path": format!("/b{id}.jpg"),
        "popularity": 10.0,
        "vote_average": 7.0,
        "vote_count": 100,
        "genre_ids": genre_ids,
        "original_language": language,
        "adult": false
    })
}

#[tokio::test]
async fn discover_lists_curated_titles_with_library_and_ignore_status() {
    for backend in backends() {
        let env = Env::new(TestDb::migrated(backend).await).await;
        let who = env.user(Restrictions::default()).await;
        let owned = env.item("movie", "The Matrix", Some(603), None).await;
        // A show sharing the TMDB id is not the movie.
        env.item("tv_show", "Other", Some(27205), None).await;
        let (status, _) = env
            .call(
                Method::POST,
                "/api/v1/metadata/ignores",
                Some(&who),
                Some(json!({"media_type": "movie", "ref": "tmdb:27205"})),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        // Default: movie trending.
        let page = env.get("/api/v1/metadata/discover", &who).await;
        assert_eq!(page["category"], "trending");
        assert_eq!(page["media_type"], "movie");
        assert_eq!(
            (page["page"].as_u64(), page["total_pages"].as_u64()),
            (Some(1), Some(2))
        );
        assert_eq!(page["restricted"], false);
        let results = page["results"].as_array().unwrap();
        let matrix = results.iter().find(|r| r["provider_id"] == "603").unwrap();
        assert_eq!(matrix["library_item_id"], owned.to_string());
        assert_eq!(matrix["ignored"], false);
        assert_eq!(matrix["title"], "The Matrix");
        assert_eq!(matrix["provider"], "tmdb");
        let inception = results
            .iter()
            .find(|r| r["provider_id"] == "27205")
            .unwrap();
        assert_eq!(inception["library_item_id"], Value::Null);
        assert_eq!(inception["ignored"], true);
        assert_eq!(
            env.relay.seen().last().unwrap().path,
            "/tmdb/movies/trending"
        );

        // Page 2, and the TV lists.
        let page = env.get("/api/v1/metadata/discover?page=2", &who).await;
        assert_eq!(page["page"], 2);
        for (category, path) in [
            ("popular", "/tmdb/tv/popular"),
            ("on_the_air", "/tmdb/tv/on_the_air"),
            ("airing_today", "/tmdb/tv/airing_today"),
            // A movie-only list on TV falls back to trending.
            ("upcoming", "/tmdb/tv/trending"),
        ] {
            let page = env
                .get(
                    &format!("/api/v1/metadata/discover?type=tv_show&category={category}"),
                    &who,
                )
                .await;
            assert_eq!(page["media_type"], "tv_show");
            assert_eq!(env.relay.seen().last().unwrap().path, path, "{category}");
        }
        for (category, path) in [
            ("upcoming", "/tmdb/movies/upcoming"),
            ("now_playing", "/tmdb/movies/now_playing"),
        ] {
            let page = env
                .get(
                    &format!("/api/v1/metadata/discover?category={category}"),
                    &who,
                )
                .await;
            assert!(!ids(&page).is_empty(), "{category}");
            assert_eq!(env.relay.seen().last().unwrap().path, path, "{category}");
        }
        // An unknown category is trending (answered from the cache).
        let page = env
            .get("/api/v1/metadata/discover?category=bogus", &who)
            .await;
        assert_eq!(page["category"], "trending");
    }
}

#[tokio::test]
async fn discover_home_category_is_parsed_and_keeps_the_home_tab() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;

    // `category=home` with a usable saved home country is `:home`, not an
    // unknown category falling back to the curated trending list.
    let page = env
        .get("/api/v1/metadata/discover?category=home&country=CA", &who)
        .await;
    assert_eq!(page["category"], "home");

    // Filters stay on the home tab instead of switching the response to Custom.
    let page = env
        .get(
            "/api/v1/metadata/discover?category=home&country=CA&genre=28&year_from=2020&year_to=2020&rating=7",
            &who,
        )
        .await;
    assert_eq!(page["category"], "home");

    // A source only applies on the home tab; another category ignores it.
    let page = env
        .get(
            "/api/v1/metadata/discover?category=popular&source=in_cinemas&country=CA",
            &who,
        )
        .await;
    assert_eq!(page["category"], "popular");
    assert_eq!(
        env.relay.seen().last().unwrap().path,
        "/tmdb/movies/popular"
    );

    // The home tab works for TV as well.
    let page = env
        .get(
            "/api/v1/metadata/discover?type=tv_show&category=home&country=CA",
            &who,
        )
        .await;
    assert_eq!(page["category"], "home");
    assert_eq!(page["media_type"], "tv_show");
}

#[tokio::test]
async fn discover_home_landing_serves_the_country_tab_without_a_discover_call() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;
    let before = env.relay.seen().len();

    // `landing?/1`: a usable home country with no source is the country tab's
    // landing view. It has no grid — each row is its own `source` request —
    // so nothing goes to TMDB discover.
    for query in [
        "category=home&country=CA",
        "category=home&country=CA&genre=28&year_from=2020&year_to=2020&rating=7",
        "type=tv_show&category=home&country=CA",
        // A source that is no row of the country's list finds nothing, so it
        // is the landing view too.
        "category=home&country=CA&source=bogus",
    ] {
        let page = env
            .get(&format!("/api/v1/metadata/discover?{query}"), &who)
            .await;
        assert_eq!(page["category"], "home", "{query}");
        assert_eq!(page["results"], json!([]), "{query}");
        assert_eq!(env.relay.seen().len(), before, "{query}");
    }

    // The row itself is the source request.
    let page = env
        .get(
            "/api/v1/metadata/discover?category=home&source=in_cinemas&country=CA",
            &who,
        )
        .await;
    assert_eq!(page["category"], "home");
    assert!(ids(&page).contains(&"603".to_owned()));
    assert_eq!(
        env.relay.seen().last().unwrap().path,
        "/tmdb/movies/discover"
    );
    assert_eq!(env.relay.seen().len(), before + 1);
}

#[tokio::test]
async fn discover_home_without_a_home_country_falls_back_to_trending() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;

    // `handle_params` rewrites `:home` to `:trending` when there is no saved
    // home country: an old link loads the curated trending list with no
    // discover call.
    let page = env
        .get("/api/v1/metadata/discover?category=home", &who)
        .await;
    assert_eq!(page["category"], "trending");
    assert!(ids(&page).contains(&"603".to_owned()));
    assert_eq!(
        env.relay.seen().last().unwrap().path,
        "/tmdb/movies/trending"
    );
    assert!(env.relay.hits("/tmdb/movies/discover").is_empty());

    // A stale country code is not a usable home country either, and the home
    // tab's source does not apply.
    let page = env
        .get(
            "/api/v1/metadata/discover?category=home&source=in_cinemas&country=XX",
            &who,
        )
        .await;
    assert_eq!(page["category"], "trending");
    assert_eq!(
        env.relay.seen().last().unwrap().path,
        "/tmdb/movies/trending"
    );
    assert!(env.relay.hits("/tmdb/movies/discover").is_empty());

    // Filters fall back the same way an unknown category does: Custom.
    let page = env
        .get("/api/v1/metadata/discover?category=home&genre=28", &who)
        .await;
    assert_eq!(page["category"], "discover");
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(seen.path, "/tmdb/movies/discover");
    let q: HashMap<_, _> = seen.query.into_iter().collect();
    assert_eq!(q["with_genres"], "28");
}

#[tokio::test]
async fn discover_filters_go_to_tmdb_discover() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;
    let page = env
        .get(
            "/api/v1/metadata/discover?genre=28,%2012,&language=en&year_from=2010&year_to=1999&rating=7.5&sort=vote_average.desc",
            &who,
        )
        .await;
    assert_eq!(page["category"], "discover");
    assert!(ids(&page).contains(&"603".to_owned()));
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(seen.path, "/tmdb/movies/discover");
    let q: HashMap<_, _> = seen.query.into_iter().collect();
    assert_eq!(q["with_genres"], "28,12");
    assert_eq!(q["with_original_language"], "en");
    // A reversed range is the range meant.
    assert_eq!(q["primary_release_date.gte"], "1999-01-01");
    assert_eq!(q["primary_release_date.lte"], "2010-12-31");
    assert_eq!(q["vote_average.gte"], "7.5");
    assert_eq!(q["sort_by"], "vote_average.desc");

    // `category=discover` with no filter; a movie sort on TV and junk values
    // fall back to defaults.
    let page = env
        .get(
            "/api/v1/metadata/discover?type=tv_show&category=discover&sort=primary_release_date.asc&year_from=12&rating=11&page=0",
            &who,
        )
        .await;
    assert_eq!(page["category"], "discover");
    assert_eq!(page["page"], 1);
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(seen.path, "/tmdb/tv/discover");
    let q: HashMap<_, _> = seen.query.into_iter().collect();
    assert_eq!(q["sort_by"], "popularity.desc");
    assert!(!q.contains_key("vote_average.gte"));
    assert!(!q.keys().any(|k| k.contains("date")));
}

#[tokio::test]
async fn discover_search_marks_tvdb_shows_in_the_library() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;
    let show = env.item("tv_show", "Breaking Bad", None, Some(81189)).await;

    let page = env
        .get(
            "/api/v1/metadata/discover?type=tv_show&q=breaking%20bad&category=popular",
            &who,
        )
        .await;
    assert_eq!(page["category"], "search");
    assert_eq!(page["total_pages"], 1);
    let first = &page["results"][0];
    assert_eq!(first["provider"], "tvdb");
    assert_eq!(first["provider_id"], "81189");
    assert_eq!(first["library_item_id"], show.to_string());
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(seen.path, "/tvdb/search");

    let page = env.get("/api/v1/metadata/discover?q=matrix", &who).await;
    assert_eq!(ids(&page), ["603", "604"]);
}

#[tokio::test]
async fn release_match_names_the_title_a_release_stands_for() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;
    let ask = async |who: Option<&Principal>, title: &str| {
        env.call(
            Method::POST,
            "/api/v1/metadata/release-match",
            who,
            Some(json!({"title": title, "media_type": "movie"})),
        )
        .await
    };
    let answer = |hits: Vec<Value>| {
        env.relay.answer(
            "/tmdb/movies/search",
            json!({"page": 1, "total_pages": 1, "results": hits}),
        );
    };
    let release = "Quiet.Harbor.2031.1080p.WEB-DL.x264-GRP";

    // One hit is the title; the search takes the release's year.
    answer(vec![hit(910, "Quiet Harbor", &[28], "en")]);
    let (status, body) = ask(Some(&who), release).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["outcome"], "matched");
    assert_eq!(body["matches"][0]["provider_id"], "910");
    assert_eq!(body["search_hint"], "Quiet Harbor GRP");
    let search = env.relay.hits("/tmdb/movies/search");
    assert_eq!(search[0].param("query"), Some("Quiet Harbor"));
    assert_eq!(search[0].param("year"), Some("2031"));

    // Several are the user's to pick from. A restricted account that may see
    // only one of them still confirms it.
    answer(vec![
        hit(910, "Quiet Harbor", &[28], "en"),
        hit(911, "Quiet Harbor Returns", &[16], "en"),
    ]);
    let (_, body) = ask(Some(&who), release).await;
    assert_eq!(body["outcome"], "ambiguous");
    assert_eq!(body["matches"].as_array().unwrap().len(), 2);
    env.relay.answer(
        "/tmdb/genre/movie",
        json!({"genres": [{"id": 28, "name": "Action"}, {"id": 16, "name": "Animation"}]}),
    );
    let movies_only = env
        .user(Restrictions::new(Some(vec!["movie".to_owned()]), None))
        .await;
    let (_, body) = ask(Some(&movies_only), release).await;
    assert_eq!(body["outcome"], "ambiguous");
    assert_eq!(body["matches"].as_array().unwrap().len(), 1);

    answer(Vec::new());
    let (_, body) = ask(Some(&who), release).await;
    assert_eq!(body["outcome"], "no_match");
    let (_, body) = ask(Some(&who), "").await;
    assert_eq!(body["outcome"], "parse_failed");

    env.relay.fail("/tmdb/movies/search", 500);
    let (status, _) = ask(Some(&who), release).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _) = ask(None, release).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn restricted_callers_see_only_the_titles_their_category_limit_allows() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    env.relay.answer(
        "/tmdb/genre/movie",
        json!({"genres": [
            {"id": 28, "name": "Action"},
            {"id": 16, "name": "Animation"},
        ]}),
    );
    env.relay.answer(
        "/tmdb/movies/trending",
        json!({
            "page": 1,
            "total_pages": 1,
            "results": [
                hit(603, "The Matrix", &[28], "en"),
                hit(900, "Spirited Away", &[16], "ja"),
                hit(901, "Toy Story", &[16], "en"),
            ]
        }),
    );

    let movies_only = env
        .user(Restrictions::new(Some(vec!["movie".to_owned()]), None))
        .await;
    let page = env.get("/api/v1/metadata/discover", &movies_only).await;
    assert_eq!(page["restricted"], true);
    assert_eq!(ids(&page), ["603"], "anime and cartoon movies are refused");
    // The hits carried their own signals, so no title detail was fetched.
    for id in ["603", "900", "901"] {
        assert!(
            env.relay.hits(&format!("/tmdb/movies/{id}")).is_empty(),
            "{id}: {:?}",
            env.relay.seen()
        );
    }
    assert_eq!(env.relay.hits("/tmdb/genre/movie").len(), 1);

    // A limit allowing only anime keeps only the anime title (the genre names
    // are cached from the first page).
    let anime_only = env
        .user(Restrictions::new(
            Some(vec!["anime_movie".to_owned()]),
            None,
        ))
        .await;
    let page = env.get("/api/v1/metadata/discover", &anime_only).await;
    assert_eq!(page["restricted"], true);
    assert_eq!(ids(&page), ["900"]);
    assert_eq!(env.relay.hits("/tmdb/genre/movie").len(), 1);

    // The movie limit hides every show.
    let page = env
        .get("/api/v1/metadata/discover?type=tv_show", &movies_only)
        .await;
    assert_eq!(page["restricted"], true);
    assert_eq!(page["results"], json!([]));
    assert_eq!(env.relay.hits("/tmdb/tv/trending").len(), 1);
}

#[tokio::test]
async fn restricted_callers_see_only_the_titles_their_age_limit_allows() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    // The Matrix fixture stays R (17); the other two trending titles get a G
    // and a PG-13 certification.
    env.relay
        .answer("/tmdb/movies/27205", movie_detail(27205, "Inception", "G"));
    env.relay.answer(
        "/tmdb/movies/155",
        movie_detail(155, "The Dark Knight", "PG-13"),
    );

    let twelve = env.user(Restrictions::new(None, Some(12))).await;
    let page = env.get("/api/v1/metadata/discover", &twelve).await;
    assert_eq!(page["restricted"], true);
    assert_eq!(ids(&page), ["27205"], "R and PG-13 are over the limit");
    assert_eq!(page["results"][0]["title"], "Inception");
    assert_eq!(page["results"][0]["content_rating"], "G");
    let lookups = |env: &Env| -> Vec<String> {
        let mut paths: Vec<String> = env
            .relay
            .seen()
            .into_iter()
            .map(|s| s.path)
            .filter(|p| {
                p.strip_prefix("/tmdb/movies/")
                    .is_some_and(|id| id.parse::<u64>().is_ok())
            })
            .collect();
        paths.sort();
        paths
    };
    assert_eq!(
        lookups(&env),
        ["/tmdb/movies/155", "/tmdb/movies/27205", "/tmdb/movies/603"],
        "one certification lookup per title"
    );
    assert_eq!(
        env.relay.hits("/tmdb/movies/603")[0].param("append_to_response"),
        Some("release_dates")
    );

    // A higher limit keeps the PG-13 title too; the cached signals decide,
    // with no second lookup.
    let fourteen = env.user(Restrictions::new(None, Some(14))).await;
    let page = env.get("/api/v1/metadata/discover", &fourteen).await;
    assert_eq!(page["restricted"], true);
    assert_eq!(ids(&page), ["27205", "155"]);
    assert_eq!(page["results"][1]["content_rating"], "PG-13");
    assert_eq!(lookups(&env).len(), 3);
}

#[tokio::test]
async fn details_filters_titles_outside_the_callers_restrictions() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    env.relay
        .answer("/tmdb/movies/27205", movie_detail(27205, "Inception", "G"));

    // The Matrix is R (17): hidden under a 12 age limit, allowed at 18.
    let twelve = env.user(Restrictions::new(None, Some(12))).await;
    let (status, _) = env
        .call(
            Method::GET,
            "/api/v1/metadata/details/tmdb:603",
            Some(&twelve),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let details = env
        .get("/api/v1/metadata/details/tmdb:27205", &twelve)
        .await;
    assert_eq!(details["title"], "Inception");
    // Breaking Bad is TV-MA (17).
    let (status, _) = env
        .call(
            Method::GET,
            "/api/v1/metadata/details/tvdb:81189?type=tv_show",
            Some(&twelve),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let eighteen = env.user(Restrictions::new(None, Some(18))).await;
    let details = env
        .get("/api/v1/metadata/details/tmdb:603", &eighteen)
        .await;
    assert_eq!(details["title"], "The Matrix");

    // Category limits apply too: a TV-only account gets no movie details but
    // keeps shows, and a movie account the reverse.
    let tv_only = env
        .user(Restrictions::new(Some(vec!["tv_show".to_owned()]), None))
        .await;
    let (status, _) = env
        .call(
            Method::GET,
            "/api/v1/metadata/details/tmdb:603",
            Some(&tv_only),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let details = env
        .get("/api/v1/metadata/details/tvdb:81189?type=tv_show", &tv_only)
        .await;
    assert_eq!(details["title"], "Breaking Bad");
    let movies_only = env
        .user(Restrictions::new(Some(vec!["movie".to_owned()]), None))
        .await;
    let details = env
        .get("/api/v1/metadata/details/tmdb:603", &movies_only)
        .await;
    assert_eq!(details["title"], "The Matrix");
    let (status, _) = env
        .call(
            Method::GET,
            "/api/v1/metadata/details/tvdb:81189?type=tv_show",
            Some(&movies_only),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn details_resolves_a_tmdb_show_through_the_derived_tv_source() {
    for backend in backends() {
        // Default derivation is TVDB: the TMDB show resolves through its
        // TVDB cross-reference and returns the TVDB metadata.
        let env = Env::new(TestDb::migrated(backend).await).await;
        let who = env.user(Restrictions::default()).await;
        let details = env
            .get("/api/v1/metadata/details/tmdb:1396?type=tv_show", &who)
            .await;
        assert_eq!(details["provider"], "tvdb", "{backend:?}");
        assert_eq!(details["provider_id"], "81189", "{backend:?}");
        assert_eq!(details["title"], "Breaking Bad", "{backend:?}");
        assert_eq!(
            details["genres"],
            json!(["Drama", "Thriller"]),
            "{backend:?}"
        );
        assert_eq!(
            env.relay.hits("/tvdb/series/81189/extended").len(),
            1,
            "{backend:?}"
        );

        // A :tmdb derivation returns the TMDB metadata with no TVDB lookup.
        let paths = FakePaths::default();
        paths.paths.lock().unwrap().push(library_path(Some("tmdb")));
        let env = Env::with_paths(TestDb::migrated(backend).await, Some(Arc::new(paths))).await;
        let who = env.user(Restrictions::default()).await;
        let details = env
            .get("/api/v1/metadata/details/tmdb:1396?type=tv_show", &who)
            .await;
        assert_eq!(details["provider"], "tmdb", "{backend:?}");
        assert_eq!(details["provider_id"], "1396", "{backend:?}");
        assert_eq!(details["title"], "Breaking Bad", "{backend:?}");
        assert!(
            env.relay.hits("/tvdb/series/81189/extended").is_empty(),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn details_resolves_a_tmdb_show_by_tvdb_title_search_without_a_cross_reference() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let mut body: Value =
        serde_json::from_str(include_str!("fixtures/relay/tmdb/tv/shows/1396.json")).unwrap();
    body["id"] = json!(1397);
    body["external_ids"] = json!({"imdb_id": "tt0903747"});
    env.relay.answer("/tmdb/tv/shows/1397", body);
    let who = env.user(Restrictions::default()).await;
    let details = env
        .get("/api/v1/metadata/details/tmdb:1397?type=tv_show", &who)
        .await;
    assert_eq!(details["provider"], "tvdb");
    assert_eq!(details["provider_id"], "81189");
    assert_eq!(details["title"], "Breaking Bad");
    let search = env.relay.hits("/tvdb/search");
    assert_eq!(search.len(), 1);
    assert_eq!(search[0].param("query"), Some("Breaking Bad"));
    assert_eq!(search[0].param("year"), Some("2008"));
}

#[tokio::test]
async fn genres_details_and_relay_errors() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;

    let genres = env.get("/api/v1/metadata/genres", &who).await;
    assert!(
        genres
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["name"] == "Action")
    );
    assert_eq!(env.relay.seen().last().unwrap().path, "/tmdb/genre/movie");
    env.get("/api/v1/metadata/genres?type=tv_show", &who).await;
    assert_eq!(env.relay.seen().last().unwrap().path, "/tmdb/genre/tv");

    let details = env.get("/api/v1/metadata/details/tmdb:603", &who).await;
    assert_eq!(details["title"], "The Matrix");
    assert!(!details["cast"].as_array().unwrap().is_empty());
    let details = env
        .get("/api/v1/metadata/details/tvdb:81189?type=tv_show", &who)
        .await;
    assert_eq!(details["title"], "Breaking Bad");

    let (status, _) = env
        .call(
            Method::GET,
            "/api/v1/metadata/details/imdb:1",
            Some(&who),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = env
        .call(
            Method::GET,
            "/api/v1/metadata/details/tmdb:999999",
            Some(&who),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    env.relay.fail("/tmdb/movies/popular", 503);
    let (status, body) = env
        .call(
            Method::GET,
            "/api/v1/metadata/discover?category=popular",
            Some(&who),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
}

#[tokio::test]
async fn ignore_list_round_trips_over_rest() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;
    for body in [
        json!({"media_type": "tv_show", "ref": "tvdb:81189"}),
        json!({"media_type": "movie", "ref": "tmdb:603"}),
        json!({"media_type": "movie", "ref": "tmdb:603"}),
    ] {
        let (status, _) = env
            .call(
                Method::POST,
                "/api/v1/metadata/ignores",
                Some(&who),
                Some(body),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    assert_eq!(
        env.get("/api/v1/metadata/ignores", &who).await,
        json!([
            {"media_type": "movie", "ref": "tmdb:603"},
            {"media_type": "tv_show", "ref": "tvdb:81189"},
        ])
    );
    let (status, _) = env
        .call(
            Method::DELETE,
            "/api/v1/metadata/ignores/movie/tmdb:603",
            Some(&who),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        env.get("/api/v1/metadata/ignores", &who).await,
        json!([{"media_type": "tv_show", "ref": "tvdb:81189"}])
    );

    let (status, _) = env
        .call(
            Method::POST,
            "/api/v1/metadata/ignores",
            Some(&who),
            Some(json!({"media_type": "movie", "ref": "603"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = env
        .call(
            Method::DELETE,
            "/api/v1/metadata/ignores/person/tmdb:1",
            Some(&who),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Every route needs a signed-in user.
    for (method, uri) in [
        (Method::GET, "/api/v1/metadata/discover"),
        (Method::GET, "/api/v1/metadata/genres"),
        (Method::GET, "/api/v1/metadata/details/tmdb:603"),
        (Method::GET, "/api/v1/metadata/ignores"),
        (Method::DELETE, "/api/v1/metadata/ignores/movie/tmdb:603"),
    ] {
        let (status, _) = env.call(method, uri, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
    }
}

#[tokio::test]
async fn people_lists_popular_and_matching_people() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;

    let page = env.get("/api/v1/metadata/people", &who).await;
    assert_eq!(page["page"], 1);
    assert_eq!(page["total_pages"], 2);
    assert_eq!(page["results"][0]["name"], "Keanu Reeves");
    assert_eq!(
        page["results"][0]["known_for"],
        json!(["The Matrix", "Breaking Bad"])
    );
    assert_eq!(
        env.relay.seen().last().unwrap().path,
        "/tmdb/person/popular"
    );

    let page = env
        .get("/api/v1/metadata/people?q=Keanu&page=2", &who)
        .await;
    assert_eq!(page["page"], 2);
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(seen.path, "/tmdb/person/search");
    assert_eq!(seen.param("query"), Some("Keanu"));
    assert_eq!(seen.param("page"), Some("2"));

    // A blank query is the popular list (page 1 is cached from above).
    let searches = env.relay.hits("/tmdb/person/search").len();
    let page = env.get("/api/v1/metadata/people?q=%20%20", &who).await;
    assert_eq!(page["results"][0]["name"], "Keanu Reeves");
    assert_eq!(env.relay.hits("/tmdb/person/search").len(), searches);

    // Restricted callers keep the people but lose what they are known for.
    let kid = env
        .user(Restrictions::new(Some(vec!["kids".to_owned()]), Some(7)))
        .await;
    let page = env.get("/api/v1/metadata/people", &kid).await;
    assert_eq!(page["results"][0]["name"], "Keanu Reeves");
    assert_eq!(page["results"][0]["known_for"], json!([]));

    let (status, _) = env
        .call(Method::GET, "/api/v1/metadata/people", None, None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn regional_services_merge_movie_and_tv_lists() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;

    let services = env
        .get("/api/v1/metadata/regional/services?country=ca", &who)
        .await;
    let names: Vec<&str> = services
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Netflix", "Disney Plus", "Prime"]);
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(seen.param("watch_region"), Some("CA"));

    for uri in [
        "/api/v1/metadata/regional/services",
        "/api/v1/metadata/regional/services?country=CAN",
        "/api/v1/metadata/regional/services?country=1a",
    ] {
        let (status, _) = env.call(Method::GET, uri, Some(&who), None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
    }
}

#[tokio::test]
async fn discover_country_sources_query_tmdb_with_the_source_and_filters() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;

    // The cinema row: the source's own dates and sort, the user's filters on top.
    let page = env
        .get(
            "/api/v1/metadata/discover?category=home&source=in_cinemas&country=ca&genre=28",
            &who,
        )
        .await;
    assert_eq!(page["category"], "home");
    assert!(ids(&page).contains(&"603".to_owned()));
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(seen.path, "/tmdb/movies/discover");
    assert_eq!(seen.param("region"), Some("CA"));
    assert_eq!(seen.param("with_release_type"), Some("2|3"));
    // A region switches TMDB to the regional release dates.
    assert_eq!(seen.param("release_date.gte"), Some("2026-11-04"));
    assert_eq!(seen.param("release_date.lte"), Some("2026-12-16"));
    assert_eq!(seen.param("with_genres"), Some("28"));
    assert_eq!(seen.param("sort_by"), Some("popularity.desc"));

    // A picked sort overrides the source's, and the page is passed on.
    env.get(
        "/api/v1/metadata/discover?category=home&source=coming_soon&country=CA&sort=popularity.desc&page=2",
        &who,
    )
    .await;
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(seen.path, "/tmdb/movies/discover");
    assert_eq!(seen.param("sort_by"), Some("popularity.desc"));
    assert_eq!(seen.param("page"), Some("2"));
    assert_eq!(seen.param("release_date.gte"), Some("2026-12-17"));

    // A service has TV rows too, keyed on the watch region and provider.
    env.get(
        "/api/v1/metadata/discover?type=tv_show&category=home&source=service-8&country=CA",
        &who,
    )
    .await;
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(seen.path, "/tmdb/tv/discover");
    assert_eq!(seen.param("watch_region"), Some("CA"));
    assert_eq!(seen.param("with_watch_providers"), Some("8"));

    // The default TV service sort is the newest first-air date.
    assert_eq!(seen.param("sort_by"), Some("first_air_date.desc"));

    // Cinemas have no TV: no request is made.
    let before = env.relay.seen().len();
    let page = env
        .get(
            "/api/v1/metadata/discover?type=tv_show&category=home&source=coming_soon&country=CA",
            &who,
        )
        .await;
    assert_eq!(page["results"], json!([]));
    assert_eq!(env.relay.seen().len(), before);

    // A source without a country (or an unknown source) is plain discover.
    let page = env
        .get(
            "/api/v1/metadata/discover?category=popular&source=in_cinemas",
            &who,
        )
        .await;
    assert_eq!(page["category"], "popular");
    assert_eq!(
        env.relay.seen().last().unwrap().path,
        "/tmdb/movies/popular"
    );

    // Restricted callers get the source's titles their limits allow.
    let movies_only = env
        .user(Restrictions::new(Some(vec!["movie".to_owned()]), None))
        .await;
    let before = env.relay.seen().len();
    let page = env
        .get(
            "/api/v1/metadata/discover?category=home&source=in_cinemas&country=CA",
            &movies_only,
        )
        .await;
    assert_eq!(page["category"], "home");
    assert_eq!(page["restricted"], true);
    assert!(ids(&page).contains(&"603".to_owned()));
    assert!(env.relay.seen().len() > before);
}

#[tokio::test]
async fn discover_regional_year_filter_intersects_the_source_window() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;
    let release_dates = |seen: &common::Seen| {
        (
            seen.param("release_date.gte").map(str::to_owned),
            seen.param("release_date.lte").map(str::to_owned),
        )
    };

    // `coming_soon` is 2026-12-17..2027-03-16 at the frozen test clock
    // (2026-12-16). The user's 2027 narrows gte to 2027-01-01 while the
    // source's lte still caps the range at 2027-03-16.
    env.get(
        "/api/v1/metadata/discover?category=home&source=coming_soon&country=CA&year_from=2027&year_to=2027",
        &who,
    )
    .await;
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(
        release_dates(&seen),
        (Some("2027-01-01".to_owned()), Some("2027-03-16".to_owned()))
    );

    // A wider user range never widens the source window.
    env.get(
        "/api/v1/metadata/discover?category=home&source=coming_soon&country=CA&year_from=2020&year_to=2030",
        &who,
    )
    .await;
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(
        release_dates(&seen),
        (Some("2026-12-17".to_owned()), Some("2027-03-16".to_owned()))
    );

    // `in_cinemas` is 2026-11-04..2026-12-16. A 2010..2025 range leaves the
    // source's gte alone and tightens lte to 2025-12-31.
    env.get(
        "/api/v1/metadata/discover?category=home&source=in_cinemas&country=CA&year_from=2010&year_to=2025",
        &who,
    )
    .await;
    let seen = env.relay.seen().last().cloned().unwrap();
    assert_eq!(
        release_dates(&seen),
        (Some("2026-11-04".to_owned()), Some("2025-12-31".to_owned()))
    );
}

impl Env {
    /// The outcome of the refresh or re-scan running now.
    async fn finished(&self, rx: &mut tokio::sync::broadcast::Receiver<Envelope>) -> Envelope {
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
                .await
                .unwrap()
                .unwrap();
            if event.topic == "metadata.item_action_finished" {
                return event;
            }
        }
    }
}

#[tokio::test]
async fn refreshing_an_item_answers_at_once_and_reports_the_outcome_to_the_caller() {
    for backend in backends() {
        let env = Env::new(TestDb::migrated(backend).await).await;
        let user = env.user(Restrictions::default()).await;
        let show = env
            .item("tv_show", "Harbor Lights", None, Some(81189))
            .await;
        env.sql(&[format!(
            "UPDATE media_items SET metadata_source = 'tvdb', seasons_refreshed_at = '{TS}' WHERE id = '{show}'"
        )])
        .await;
        let mut rx = env.events.subscribe_all();
        let uri = format!("/api/v1/metadata/items/{show}/refresh");
        let (status, _) = env.call(Method::POST, &uri, Some(&user), None).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let event = env.finished(&mut rx).await;
        assert_eq!(
            event.audience,
            Audience::UserOrMinRole(user.user_id, Role::Admin)
        );
        assert_eq!(
            event.payload,
            json!({
                "media_item_id": show,
                "action": "refresh",
                "season": null,
                "outcome": { "result": "refreshed", "ambiguous": false },
            })
        );
        assert!(
            !env.relay.hits("/tvdb/seasons/30272/extended").is_empty(),
            "a refresh someone asked for ignores the season throttle"
        );

        let orphan = env.item("movie", "Paper Lanterns", None, None).await;
        let uri = format!("/api/v1/metadata/items/{orphan}/refresh");
        env.call(Method::POST, &uri, Some(&user), None).await;
        assert_eq!(
            env.finished(&mut rx).await.payload["outcome"],
            json!({ "result": "failed", "reason": "missing_provider_id" })
        );

        // A title its provider deleted is still a failure to whoever asked.
        let gone = env
            .item("movie", "Copper Lantern", Some(990_001), None)
            .await;
        let uri = format!("/api/v1/metadata/items/{gone}/refresh");
        env.call(Method::POST, &uri, Some(&user), None).await;
        assert_eq!(
            env.finished(&mut rx).await.payload["outcome"],
            json!({ "result": "failed", "reason": "Media not found: 990001" })
        );
    }
}

#[tokio::test]
async fn refreshing_several_items_queues_one_forced_job_each() {
    for backend in backends() {
        let env = Env::new(TestDb::migrated(backend).await).await;
        let user = env
            .user(Restrictions::new(Some(vec!["movie".to_owned()]), None))
            .await;
        let movie = env.item("movie", "The Matrix", Some(603), None).await;
        let orphan = env.item("movie", "Paper Lanterns", None, None).await;
        let hidden = env
            .item("tv_show", "Harbor Lights", None, Some(81189))
            .await;
        env.sql(&[
            format!(
                "UPDATE media_items SET category = 'movie' WHERE id IN ('{movie}', '{orphan}')"
            ),
            format!("UPDATE media_items SET category = 'tv_show' WHERE id = '{hidden}'"),
        ])
        .await;
        let uri = "/api/v1/metadata/items/batch/refresh";
        // What the backfill queues does not stand for a refresh someone asks for.
        let jobs = Jobs::new(env.db.db().clone(), Arc::new(FixedClock::new(now())));
        let backfill = json!({ "media_item_id": movie.to_string(), "fetch_episodes": false });
        jobs.insert(METADATA_REFRESH.new_job(backfill.clone()))
            .await
            .unwrap();
        let body = json!({ "ids": [movie, movie, orphan, hidden, Uuid::new_v4()] });

        let (status, _) = env.call(Method::POST, uri, None, Some(body.clone())).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let (status, answer) = env
            .call(Method::POST, uri, Some(&user), Some(body.clone()))
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            answer,
            json!({ "queued": 1, "already_queued": 0, "skipped": 1 })
        );
        let (_, again) = env.call(Method::POST, uri, Some(&user), Some(body)).await;
        assert_eq!(
            again,
            json!({ "queued": 0, "already_queued": 1, "skipped": 1 })
        );

        let queued = jobs
            .history(&HistoryFilter {
                worker: Some("Mydia.Jobs.MetadataRefresh".to_owned()),
                state: None,
                limit: 10,
                offset: 0,
            })
            .await
            .unwrap();
        let (requested, others): (Vec<_>, Vec<_>) =
            queued.iter().partition(|job| job.args["force"] == true);
        assert_eq!(others.len(), 1);
        assert_eq!(others[0].args, backfill);
        assert_eq!(requested.len(), 1);
        assert_eq!(
            requested[0].args,
            json!({ "media_item_id": movie.to_string(), "force": true })
        );
        assert_eq!(requested[0].priority, 5);
    }
}

#[tokio::test]
async fn rescanning_reports_why_it_could_not_start() {
    for backend in backends() {
        let env = Env::new(TestDb::migrated(backend).await).await;
        let user = env.user(Restrictions::default()).await;
        let movie = env.item("movie", "Paper Lanterns", None, None).await;
        let uri = format!("/api/v1/metadata/items/{movie}/rescan");
        let mut rx = env.events.subscribe_all();
        let (status, _) = env
            .call(Method::POST, &uri, Some(&user), Some(json!({})))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(
            env.finished(&mut rx).await.payload["outcome"],
            json!({ "result": "failed", "reason": "no_media_files" })
        );
        let (status, body) = env
            .call(
                Method::POST,
                &uri,
                Some(&user),
                Some(json!({ "season": 1 })),
            )
            .await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (StatusCode::UNPROCESSABLE_ENTITY, &json!("not_a_tv_show"))
        );
        let (status, _) = env.call(Method::POST, &uri, None, Some(json!({}))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn a_show_is_switched_to_another_episode_ordering() {
    for backend in backends() {
        let env = Env::new(TestDb::migrated(backend).await).await;
        let user = env.user(Restrictions::default()).await;
        let show = env
            .item("tv_show", "Harbor Lights", None, Some(81189))
            .await;
        let uri = format!("/api/v1/metadata/items/{show}/season-order");
        assert_eq!(
            env.get(&uri, &user).await,
            json!({ "current": "official", "available": [], "suggestion": null }),
            "not a TVDB show"
        );
        let mut rows = vec![format!(
            "UPDATE media_items SET metadata_source = 'tvdb' WHERE id = '{show}'"
        )];
        for number in 1..=61 {
            rows.push(format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, inserted_at, updated_at) \
                 VALUES ('{}', '{show}', 1, {number}, '{TS}', '{TS}')",
                Uuid::new_v4()
            ));
        }
        env.sql(&rows).await;
        assert_eq!(
            env.get(&uri, &user).await,
            json!({
                "current": "official",
                "available": ["official", "dvd", "absolute"],
                "suggestion": [2, 1],
            })
        );

        let put = |order: &str| {
            env.call(
                Method::PUT,
                &uri,
                Some(&user),
                Some(json!({ "order": order })),
            )
        };
        assert_eq!(put("official").await.1, json!({ "result": "confirmed" }));
        assert_eq!(
            env.get(&uri, &user).await["suggestion"],
            Value::Null,
            "a choice ends the suggestion"
        );
        let (status, body) = put("dvd").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"], "refused", "{body}");
    }
}

/// A TMDB movie answer carrying recommendations and similar titles.
fn with_pools(recommendations: &[Value], similar: &[Value]) -> Value {
    json!({
        "id": 900,
        "title": "Glass Harbor",
        "recommendations": {"page": 1, "total_pages": 1, "results": recommendations},
        "similar": {"page": 1, "total_pages": 1, "results": similar}
    })
}

#[tokio::test]
async fn recommendations_are_ranked_and_marked_with_library_status() {
    for backend in backends() {
        let env = Env::new(TestDb::migrated(backend).await).await;
        let who = env.user(Restrictions::default()).await;
        let owned = env.item("movie", "Paper Comet", Some(902), None).await;
        let mut favorite = hit(902, "Paper Comet", &[18], "en");
        favorite["vote_average"] = json!(9.0);
        env.relay.answer(
            "/tmdb/movies/900",
            with_pools(
                &[hit(901, "Salt Ledger", &[18], "en"), favorite],
                &[hit(903, "Quiet Orbit", &[18], "en")],
            ),
        );

        let rail = env
            .get("/api/v1/metadata/recommendations/tmdb:900?type=movie", &who)
            .await;
        let rail = rail.as_array().unwrap();
        // The similar title only fills in for refused ones.
        assert_eq!(rail.len(), 2);
        assert_eq!(rail[0]["provider_id"], "902");
        assert_eq!(rail[0]["library_item_id"], owned.to_string());
        assert_eq!(rail[0]["library_monitored"], true);
        assert_eq!(rail[1]["title"], "Salt Ledger");
        assert_eq!(rail[1]["library_item_id"], Value::Null);

        // Only TMDB recommends, and a title it does not know has none.
        for r in ["tvdb:900", "tmdb:4040"] {
            let rail = env
                .get(&format!("/api/v1/metadata/recommendations/{r}"), &who)
                .await;
            assert_eq!(rail, json!([]), "{r}");
        }
        let (status, _) = env
            .call(
                Method::GET,
                "/api/v1/metadata/recommendations/nonsense",
                Some(&who),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
}

#[tokio::test]
async fn a_restricted_callers_recommendations_are_topped_up_with_similar_titles() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let kid = env
        .user(Restrictions::new(
            Some(vec!["cartoon_movie".to_owned()]),
            None,
        ))
        .await;
    env.relay.answer(
        "/tmdb/genre/movie",
        json!({"genres": [{"id": 16, "name": "Animation"}, {"id": 18, "name": "Drama"}]}),
    );
    env.relay.answer(
        "/tmdb/movies/900",
        with_pools(
            &[
                hit(901, "Salt Ledger", &[18], "en"),
                hit(902, "Button Parade", &[16], "en"),
            ],
            &[
                hit(902, "Button Parade", &[16], "en"),
                hit(903, "Quiet Orbit", &[18], "en"),
                hit(904, "Tin Meadow", &[16], "en"),
            ],
        ),
    );
    let rail = env
        .get("/api/v1/metadata/recommendations/tmdb:900", &kid)
        .await;
    let titles: Vec<&str> = rail
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Button Parade", "Tin Meadow"]);
}

#[tokio::test]
async fn a_movies_franchise_is_found_through_its_details_and_remembered() {
    for backend in backends() {
        let env = Env::new(TestDb::migrated(backend).await).await;
        let who = env.user(Restrictions::default()).await;
        let first = env.item("movie", "Lantern Road", Some(910), None).await;
        let third = env.item("movie", "Lantern Road III", Some(912), None).await;
        env.sql(&[format!(
            "UPDATE media_items SET metadata = '{{\"title\": \"Lantern Road\"}}' WHERE id = '{first}'"
        )])
        .await;
        let mut details = movie_detail(910, "Lantern Road", "PG");
        details["belongs_to_collection"] = json!({"id": 77, "name": "Lantern Road Collection"});
        env.relay.answer("/tmdb/movies/910", details);
        env.relay.answer(
            "/tmdb/collections/77",
            json!({
                "id": 77,
                "name": "Lantern Road Collection",
                "parts": [
                    {"id": 913, "title": "Lantern Road IV", "release_date": ""},
                    {"id": 912, "title": "Lantern Road III", "release_date": "2012-05-01"},
                    {"id": 910, "title": "Lantern Road", "release_date": "2004-05-01"},
                    {"id": 911, "title": "Lantern Road II", "release_date": "2008-05-01"}
                ]
            }),
        );

        let uri = format!("/api/v1/metadata/items/{first}/franchise");
        let franchise = env.get(&uri, &who).await;
        assert_eq!(franchise["name"], "Lantern Road Collection");
        assert_eq!(franchise["owned_count"], 2);
        assert_eq!(franchise["total_count"], 4);
        let entries: Vec<(&str, bool, bool)> = franchise["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["provider_id"].as_str().unwrap(),
                    e["current"].as_bool().unwrap(),
                    !e["library_item_id"].is_null(),
                )
            })
            .collect();
        assert_eq!(
            entries,
            [
                ("910", true, true),
                ("911", false, false),
                ("912", false, true),
                ("913", false, false)
            ]
        );
        assert_eq!(
            franchise["entries"][2]["library_item_id"],
            third.to_string()
        );
        assert_eq!(franchise["entries"][1]["year"], 2008);

        // The pointer is stored, so the details are not asked for again.
        let before = env.relay.hits("/tmdb/movies/910").len();
        env.get(&uri, &who).await;
        assert_eq!(env.relay.hits("/tmdb/movies/910").len(), before);
    }
}

#[tokio::test]
async fn a_title_without_a_franchise_answers_null() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;
    let show = env.item("tv_show", "Copper Tide", Some(920), None).await;
    let loner = env.item("movie", "Copper Tide", Some(921), None).await;
    let unknown = env.item("movie", "Copper Ghost", Some(922), None).await;
    let mut details = movie_detail(921, "Copper Tide", "PG");
    details["belongs_to_collection"] = Value::Null;
    env.relay.answer("/tmdb/movies/921", details);
    for id in [show, loner, unknown] {
        let franchise = env
            .get(&format!("/api/v1/metadata/items/{id}/franchise"), &who)
            .await;
        assert_eq!(franchise, Value::Null);
    }
    let (status, _) = env
        .call(
            Method::GET,
            &format!("/api/v1/metadata/items/{}/franchise", Uuid::new_v4()),
            Some(&who),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_person_comes_with_the_titles_the_caller_may_see() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;
    let owned = env.item("tv_show", "Night Ferry", Some(931), None).await;
    let credit = |id: i64, kind: &str, title: &str, genre: i64, votes: i64| {
        let (name, date) = if kind == "movie" {
            ("title", "release_date")
        } else {
            ("name", "first_air_date")
        };
        json!({
            "id": id, "media_type": kind, name: title, date: "2010-01-01",
            "character": "The Captain", "vote_count": votes, "genre_ids": [genre],
            "original_language": "en", "episode_count": 4
        })
    };
    env.relay.answer(
        "/tmdb/genre/movie",
        json!({"genres": [{"id": 16, "name": "Animation"}, {"id": 18, "name": "Drama"}]}),
    );
    env.relay.answer(
        "/tmdb/person/55",
        json!({
            "id": 55,
            "name": "Ilse Marrow",
            "biography": "Born at sea.",
            "birthday": "1970-02-03",
            "place_of_birth": "Port Vell",
            "known_for_department": "Acting",
            "profile_path": "/ilse.jpg",
            "combined_credits": {"cast": [
                credit(930, "movie", "Salt Ledger", 18, 5),
                credit(932, "movie", "Button Parade", 16, 50),
                credit(931, "tv", "Night Ferry", 18, 10)
            ]}
        }),
    );

    let person = env.get("/api/v1/metadata/people/55", &who).await;
    assert_eq!(person["name"], "Ilse Marrow");
    assert_eq!(person["birthday"], "1970-02-03");
    assert_eq!(person["movies"][0]["title"], "Button Parade");
    assert_eq!(person["movies"][1]["title"], "Salt Ledger");
    assert_eq!(person["movies"][1]["character"], "The Captain");
    assert_eq!(person["shows"][0]["library_item_id"], owned.to_string());
    assert_eq!(person["shows"][0]["episode_count"], 4);

    let kid = env
        .user(Restrictions::new(
            Some(vec!["cartoon_movie".to_owned()]),
            None,
        ))
        .await;
    let person = env.get("/api/v1/metadata/people/55", &kid).await;
    assert_eq!(person["movies"].as_array().unwrap().len(), 1);
    assert_eq!(person["movies"][0]["title"], "Button Parade");
    assert_eq!(person["movies"][0]["character"], "The Captain");
    assert_eq!(person["shows"], json!([]));

    let (status, _) = env
        .call(Method::GET, "/api/v1/metadata/people/56", Some(&who), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn regional_titles_mix_movies_and_shows_newest_first() {
    let env = Env::new(TestDb::migrated(backends()[0]).await).await;
    let who = env.user(Restrictions::default()).await;
    let hit = |id: i64, title: &str, key: &str, date: &str| json!({"id": id, "title": title, "name": title, key: date});
    env.relay.answer(
        "/tmdb/movies/discover",
        json!({"page": 1, "total_pages": 1, "results": [
            hit(11, "Harbour Lights", "release_date", "2026-12-01"),
            hit(12, "Paper Moons", "release_date", "2026-10-01"),
        ]}),
    );
    env.relay.answer(
        "/tmdb/tv/discover",
        json!({"page": 1, "total_pages": 1, "results": [
            hit(11, "Lantern Row", "first_air_date", "2026-11-01"),
        ]}),
    );

    // The movie and the show share a TMDB id and stay two titles.
    let titles = env
        .get(
            "/api/v1/metadata/regional/titles?country=ca&source=service-8",
            &who,
        )
        .await;
    let names: Vec<(&str, &str)> = titles
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["title"].as_str().or(t["name"].as_str()).unwrap(),
                t["media_type"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        names,
        vec![
            ("Harbour Lights", "movie"),
            ("Lantern Row", "tv_show"),
            ("Paper Moons", "movie"),
        ]
    );

    for uri in [
        "/api/v1/metadata/regional/titles?country=ca",
        "/api/v1/metadata/regional/titles?source=in_cinemas",
        "/api/v1/metadata/regional/titles?country=xx&source=in_cinemas",
    ] {
        let (status, _) = env.call(Method::GET, uri, Some(&who), None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
    }
}

#[tokio::test]
async fn an_items_posters_come_from_every_provider_best_rated_first() {
    for backend in backends() {
        let env = Env::new(TestDb::migrated(backend).await).await;
        let user = env.user(Restrictions::default()).await;
        let show = env
            .item("tv_show", "Harbor Lights", Some(900), Some(901))
            .await;
        let (tmdb, tvdb) = ("/tmdb/tv/shows/900/images", "/tvdb/series/901/extended");
        env.relay.answer(
            tmdb,
            json!({"backdrops": [], "logos": [], "posters": [
                {"file_path": "/unrated.jpg"},
                {"file_path": "/good.jpg", "vote_average": 5.1, "iso_639_1": "en"},
                {"file_path": "/best.jpg", "vote_average": 5.9},
                {"file_path": "/good.jpg", "vote_average": 5.1},
                {"file_path": ""},
            ]}),
        );
        env.relay.answer(
            tvdb,
            json!({"data": {"artworks": [
                {"type": 2, "image": "https://img.test/poster.jpg", "language": "fra"},
                {"type": 3, "image": "https://img.test/background.jpg"},
            ]}}),
        );
        let uri = format!("/api/v1/metadata/items/{show}/posters");
        assert_eq!(
            env.get(&uri, &user).await["posters"],
            json!([
                {"source": "tmdb", "path": "/best.jpg", "language": null},
                {"source": "tmdb", "path": "/good.jpg", "language": "en"},
                {"source": "tmdb", "path": "/unrated.jpg", "language": null},
                {"source": "tvdb", "path": "https://img.test/poster.jpg", "language": "fra"},
            ])
        );

        // One provider is enough. The picker has a retry button, so a
        // failure is reported at once.
        env.relay.fail(tmdb, 503);
        assert_eq!(
            env.get(&uri, &user).await["posters"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(env.relay.hits(tmdb).len(), 2, "no retry");
        env.relay.fail(tvdb, 500);
        let (status, _) = env.call(Method::GET, &uri, Some(&user), None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

        let local = env.item("movie", "Home Video", None, None).await;
        let uri = format!("/api/v1/metadata/items/{local}/posters");
        assert_eq!(env.get(&uri, &user).await, json!({"posters": []}));
    }
}

#[tokio::test]
async fn a_shows_pending_episode_fetch_is_reported() {
    for backend in backends() {
        let env = Env::new(TestDb::migrated(backend).await).await;
        let user = env.user(Restrictions::default()).await;
        let show = env.item("tv_show", "Harbor Lights", Some(900), None).await;
        let other = env.item("tv_show", "Quiet Orchard", Some(902), None).await;
        let uri = |id: Uuid| format!("/api/v1/metadata/items/{id}/episode-fetch");
        assert_eq!(
            env.get(&uri(show), &user).await,
            json!({"pending": false}),
            "nothing queued"
        );

        let clock = Arc::new(FixedClock::new(now()));
        let jobs = Jobs::new(env.db.db().clone(), clock);
        let job = NewJob::new(
            "Mydia.Jobs.EpisodeFetch",
            json!({"media_item_id": show.to_string()}),
        )
        .queue("media");
        let queued = jobs.insert(job).await.unwrap().job;
        assert_eq!(env.get(&uri(show), &user).await, json!({"pending": true}));
        assert_eq!(env.get(&uri(other), &user).await, json!({"pending": false}));

        jobs.cancel(queued.id).await.unwrap();
        assert_eq!(env.get(&uri(show), &user).await, json!({"pending": false}));
        let missing = uri(Uuid::new_v4());
        let (status, _) = env.call(Method::GET, &missing, Some(&user), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
