//! `DefaultHooks` against the real library/metadata/collections/downloads/
//! streaming service APIs over a database and a fake metadata relay.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::similar_names,
    unused_qualifications,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Json;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeDelta, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_collections::Collections;
use mydia_collections::manage::CollectionAttrs;
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::{Clock as _, FixedClock};
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_downloads::Downloads;
use mydia_downloads::history::NewDownload;
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::add::{AddMediaInput, AddMediaOutcome};
use mydia_library::hooks::{ItemKey, ProviderEpisode};
use mydia_plugins::error::{PluginError, PluginErrorType};
use mydia_plugins::hooks::{
    ContentRef, DefaultHooks, MediaRef, PlatformHooks, ProgressWrite, ProviderKey, WatchWriteStatus,
};
use mydia_plugins::host_functions::HostContext;
use mydia_plugins::page::{UndoError, WriteOutcome};
use mydia_plugins::runtime::{ContractVersion, GuestCall, GuestCallResult, GuestRuntime, Handler};
use mydia_plugins::service::PluginsService;
use mydia_plugins::shelves::ShelfFillOutcome;
use mydia_streaming::playback::{Attr, Playback};
use serde_json::{Value, json};
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";

#[derive(Clone, Default)]
struct RelayState {
    seen: Arc<Mutex<Vec<String>>>,
}

fn movie_hit(id: i32, title: &str, genre_ids: &[i64], language: &str) -> Value {
    json!({
        "id": id,
        "title": title,
        "original_title": title,
        "release_date": "2020-01-01",
        "overview": format!("{title} overview"),
        "poster_path": format!("/p{id}.jpg"),
        "vote_count": 100,
        "genre_ids": genre_ids,
        "original_language": language,
        "origin_country": if language == "ja" { json!(["JP"]) } else { json!(["US"]) },
    })
}

fn movie_detail(id: i32, title: &str, rating: &str, anime: bool) -> Value {
    json!({
        "id": id,
        "imdb_id": format!("tt{id}"),
        "title": title,
        "original_title": title,
        "release_date": "2020-01-01",
        "overview": format!("{title} overview"),
        "tagline": "Tagline",
        "runtime": 100,
        "poster_path": format!("/p{id}.jpg"),
        "backdrop_path": format!("/b{id}.jpg"),
        "vote_average": 7.5,
        "original_language": if anime { "ja" } else { "en" },
        "origin_country": if anime { json!(["JP"]) } else { json!(["US"]) },
        "genres": if anime {
            json!([{"id": 16, "name": "Animation"}])
        } else {
            json!([{"id": 28, "name": "Action"}])
        },
        "release_dates": {
            "results": [{
                "iso_3166_1": "US",
                "release_dates": [{"certification": rating}],
            }]
        }
    })
}

fn tv_detail(id: i32, title: &str) -> Value {
    json!({
        "id": id,
        "name": title,
        "original_name": title,
        "first_air_date": "2020-01-01",
        "overview": format!("{title} overview"),
        "poster_path": format!("/tmdb{id}.jpg"),
        "genres": [{"id": 18, "name": "Drama"}],
        "content_ratings": {"results": []},
        "external_ids": {"imdb_id": format!("tt{id}")},
        "credits": {"cast": [], "crew": []},
        "seasons": []
    })
}

fn tvdb_series(id: i32, title: &str) -> Value {
    json!({
        "status": "success",
        "data": {
            "id": id,
            "name": title,
            "firstAired": "2020-01-01",
            "image": format!("https://artworks.example/{id}.jpg"),
            "seasons": []
        }
    })
}

async fn relay_handler(State(state): State<RelayState>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or("").to_owned();
    state.seen.lock().unwrap().push(format!("{path}?{query}"));
    let page = url::form_urlencoded::parse(query.as_bytes())
        .find_map(|(k, v)| (k == "page").then(|| v.parse::<u32>().ok()).flatten())
        .unwrap_or(1);
    match path.as_str() {
        "/tmdb/genre/movie" => Json(json!({
            "genres": [
                {"id": 28, "name": "Action"},
                {"id": 16, "name": "Animation"},
            ]
        }))
        .into_response(),
        "/tmdb/movies/search" => match page {
            1 => Json(json!({
                "page": 1,
                "total_pages": 2,
                "results": [
                    movie_hit(1, "G Movie", &[28], "en"),
                    movie_hit(2, "R Movie", &[28], "en"),
                ]
            }))
            .into_response(),
            2 => Json(json!({
                "page": 2,
                "total_pages": 2,
                "results": [movie_hit(3, "Anime Movie", &[16], "ja")]
            }))
            .into_response(),
            _ => Json(json!({"page": page, "total_pages": 2, "results": []})).into_response(),
        },
        "/tmdb/movies/1" => Json(movie_detail(1, "G Movie", "G", false)).into_response(),
        "/tmdb/movies/2" => Json(movie_detail(2, "R Movie", "R", false)).into_response(),
        "/tmdb/movies/3" => Json(movie_detail(3, "Anime Movie", "PG", true)).into_response(),
        "/tmdb/movies/55" => Json(movie_detail(55, "Add Movie", "PG", false)).into_response(),
        "/tmdb/movies/56" => Json(movie_detail(56, "Add Movie 2", "PG", false)).into_response(),
        "/tmdb/movies/60" => {
            let mut movie = movie_detail(60, "Franchise Movie", "PG", false);
            movie["belongs_to_collection"] = json!({"id": 700, "name": "Franchise"});
            Json(movie).into_response()
        }
        "/tmdb/collections/700" => {
            Json(json!({"id": 700, "name": "Franchise", "parts": []})).into_response()
        }
        "/tmdb/tv/shows/101" => Json(tv_detail(101, "No Xref Show")).into_response(),
        "/tvdb/search" => Json(json!({
            "status": "success",
            "data": [{"id": 9001, "name": "TVDB Enriched Show", "first_air_time": "2020-01-01"}]
        }))
        .into_response(),
        "/tvdb/series/9001/extended" => {
            Json(tvdb_series(9001, "TVDB Enriched Show")).into_response()
        }
        _ => (
            StatusCode::NOT_FOUND,
            Json(json!({"status_message": "not found"})),
        )
            .into_response(),
    }
}

struct FakeRelay {
    url: String,
    state: RelayState,
}

impl FakeRelay {
    async fn start() -> Self {
        let state = RelayState::default();
        let router = Router::new()
            .fallback(relay_handler)
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            url: format!("http://127.0.0.1:{port}"),
            state,
        }
    }

    fn seen(&self) -> Vec<String> {
        self.state.seen.lock().unwrap().clone()
    }
}

#[derive(Default)]
struct NoopRuntime;

#[async_trait]
impl GuestRuntime for NoopRuntime {
    async fn validate_component(&self, _wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        Ok(ContractVersion::V18)
    }

    async fn start_plugin(
        &self,
        _slug: &str,
        _wasm: &[u8],
    ) -> Result<ContractVersion, PluginError> {
        Ok(ContractVersion::V18)
    }

    async fn stop_plugin(&self, _slug: &str) {}

    fn running(&self, _slug: &str) -> bool {
        true
    }

    fn contract_version(&self, _slug: &str) -> Option<ContractVersion> {
        Some(ContractVersion::V18)
    }

    async fn call(&self, _call: GuestCall) -> Result<GuestCallResult, PluginError> {
        Ok(GuestCallResult::Json(json!({})))
    }
}

struct ShelfRuntime {
    items: Vec<Value>,
}

#[async_trait]
impl GuestRuntime for ShelfRuntime {
    async fn validate_component(&self, _wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        Ok(ContractVersion::V18)
    }

    async fn start_plugin(
        &self,
        _slug: &str,
        _wasm: &[u8],
    ) -> Result<ContractVersion, PluginError> {
        Ok(ContractVersion::V18)
    }

    async fn stop_plugin(&self, _slug: &str) {}

    fn running(&self, _slug: &str) -> bool {
        true
    }

    fn contract_version(&self, _slug: &str) -> Option<ContractVersion> {
        Some(ContractVersion::V18)
    }

    async fn call(&self, _call: GuestCall) -> Result<GuestCallResult, PluginError> {
        Ok(GuestCallResult::Shelf(self.items.clone()))
    }
}

struct Fixture {
    db: TestDb,
    clock: Arc<FixedClock>,
    events: EventBus,
    config: ConfigHandle,
    hooks: DefaultHooks,
    relay: FakeRelay,
}

async fn fixture(backend: mydia_db::Backend) -> Fixture {
    fixture_with_env(backend, &[]).await
}

async fn fixture_with_env(backend: mydia_db::Backend, extra_env: &[(&str, &str)]) -> Fixture {
    let test_db = TestDb::migrated(backend).await;
    let relay = FakeRelay::start().await;
    let mut env = HashMap::from([
        ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
        ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
        ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
        ("METADATA_RELAY_URL".to_owned(), relay.url.clone()),
    ]);
    for (key, value) in extra_env {
        env.insert((*key).to_owned(), (*value).to_owned());
    }
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-hooks-config.yml"),
        env,
    };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let clock = Arc::new(FixedClock::new(
        DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
    ));
    let events = EventBus::new(64);
    let hooks = DefaultHooks::new(
        test_db.db().clone(),
        clock.clone(),
        events.clone(),
        config.clone(),
    );
    Fixture {
        db: test_db,
        clock,
        events,
        config,
        hooks,
        relay,
    }
}

impl Fixture {
    fn db_conn(&self) -> &Db {
        self.db.db()
    }

    fn library(&self) -> Library {
        Library::new(
            self.db_conn().clone(),
            self.clock.clone(),
            self.events.clone(),
        )
    }

    fn playback(&self) -> Playback {
        Playback::new(
            self.db_conn().clone(),
            self.events.clone(),
            self.clock.clone(),
        )
    }

    fn collections(&self) -> Collections {
        Collections::new(self.db_conn().clone(), self.clock.clone(), self.library())
    }

    fn downloads(&self) -> Downloads {
        Downloads::new(
            self.db_conn().clone(),
            self.config.clone(),
            self.clock.clone(),
            self.events.clone(),
        )
    }

    async fn user(&self, role: Role) -> Uuid {
        let accounts = Accounts::new(
            self.db_conn().clone(),
            self.clock.clone(),
            self.events.clone(),
        );
        accounts
            .create_user(NewUser {
                username: format!("u{}", &Uuid::new_v4().simple().to_string()[..8]),
                email: Some(format!("u{}@example.com", Uuid::new_v4().simple())),
                display_name: None,
                role,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap()
            .id
    }

    async fn add_movie(&self, title: &str, tmdb_id: i32, metadata: Value) -> Uuid {
        match self
            .library()
            .add_media(AddMediaInput {
                media_type: "movie".to_owned(),
                title: title.to_owned(),
                original_title: None,
                year: Some(2020),
                tmdb_id: Some(tmdb_id),
                tvdb_id: None,
                imdb_id: None,
                metadata_json: Some(metadata.to_string()),
                metadata_source: None,
                monitored: true,
                quality_profile_id: None,
                library_path_id: None,
                monitor_new_seasons: None,
                episodes: Vec::new(),
                actor_type: "user".to_owned(),
                actor_id: Uuid::nil().to_string(),
            })
            .await
            .unwrap()
        {
            AddMediaOutcome::Created(id) | AddMediaOutcome::AlreadyInLibrary(id) => id,
        }
    }

    fn service(&self) -> PluginsService {
        self.service_with_runtime(Arc::new(NoopRuntime))
    }

    fn service_with_runtime(&self, runtime: Arc<dyn GuestRuntime>) -> PluginsService {
        PluginsService::new(
            self.db_conn().clone(),
            self.config.clone(),
            self.events.clone(),
            self.clock.clone(),
            Arc::new(self.hooks.clone()),
            runtime,
        )
    }
}

fn principal(user_id: Uuid, role: Role, restrictions: Restrictions) -> Principal {
    Principal::new(user_id, role, restrictions, None, AuthMethod::Session)
}

async fn sql(db: &Db, statement: &str) {
    execute_all(db, &[statement]).await;
}

fn page_manifest(slug: &str, surfaces: &[&str]) -> Value {
    json!({
        "slug": slug,
        "name": "Hooks Plugin",
        "version": "1.0.0",
        "description": "Hooks test plugin",
        "author": "Mydia",
        "capabilities": {
            "events:subscribe": ["media_item.added"],
            "surfaces:page": true,
            "surfaces:write": surfaces
        },
        "page": {"title": "Hooks", "icon": "hero-film"}
    })
}

fn shelf_manifest(slug: &str) -> Value {
    json!({
        "slug": slug,
        "name": "Shelf Plugin",
        "version": "1.0.0",
        "description": "Shelf test plugin",
        "author": "Mydia",
        "capabilities": {
            "events:subscribe": ["media_item.added"],
            "surfaces:shelf": true,
            "data:read": ["media_item"]
        },
        "shelves": [{
            "key": "recommended",
            "title": "Recommended",
            "placement": "home",
            "scope": "user",
            "ttl_seconds": 7200,
            "refresh_on": ["media_item.added"]
        }]
    })
}

fn data_read_manifest(slug: &str, namespaces: &[&str]) -> Value {
    json!({
        "slug": slug,
        "name": "Data List Plugin",
        "version": "1.0.0",
        "description": "Data-list test plugin",
        "author": "Mydia",
        "capabilities": {
            "events:subscribe": ["media_item.added"],
            "surfaces:page": true,
            "data:read": namespaces
        },
        "page": {"title": "Data", "icon": "hero-film"}
    })
}

/// A show and one episode with the given external ids, for rows that only
/// need library rows to exist.
async fn seed_show(
    db: &Db,
    show_id: Uuid,
    episode_id: Uuid,
    coordinates: (i32, i32),
    external: (i32, i32),
    imdb_id: &str,
) {
    let (season, episode) = coordinates;
    let (tmdb_id, tvdb_id) = external;
    sql(
        db,
        &format!(
            "INSERT INTO media_items (id, type, title, category, tmdb_id, tvdb_id, imdb_id, \
             inserted_at, updated_at) VALUES ('{show_id}', 'tv_show', 'Show', 'tv_show', \
             {tmdb_id}, {tvdb_id}, '{imdb_id}', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')"
        ),
    )
    .await;
    sql(
        db,
        &format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, \
             inserted_at, updated_at) VALUES ('{episode_id}', '{show_id}', {season}, {episode}, \
             '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')"
        ),
    )
    .await;
}

#[tokio::test]
async fn default_hooks_owned_external_keys_cover_the_whole_library() {
    for backend in backends() {
        let f = fixture(backend).await;
        assert!(f.hooks.owned_external_keys().await.unwrap().is_empty());
        seed_show(
            f.db.db(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            (1, 1),
            (500, 600),
            "tt0000500",
        )
        .await;
        sql(
            f.db.db(),
            "INSERT INTO media_items (id, type, title, category, tmdb_id, inserted_at, updated_at) \
             VALUES ('00000000-0000-4000-8000-0000000000aa', 'movie', 'Owned', 'movie', 700, \
             '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')",
        )
        .await;
        let key = |media_type: &str, provider: &str, provider_id: i32| ProviderKey {
            media_type: media_type.to_owned(),
            provider: provider.to_owned(),
            provider_id,
        };
        let owned = f.hooks.owned_external_keys().await.unwrap();
        assert_eq!(
            owned,
            std::collections::HashSet::from([
                key("tv_show", "tmdb", 500),
                key("tv_show", "tvdb", 600),
                key("movie", "tmdb", 700),
            ])
        );
    }
}

#[tokio::test]
async fn default_hooks_shelf_verification_applies_content_restrictions() {
    for backend in backends() {
        let f = fixture(backend).await;
        let summary = f
            .hooks
            .resolve_metadata(&MediaRef {
                media_type: "movie".to_owned(),
                tmdb_id: Some(3),
                tvdb_id: None,
                imdb_id: None,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(summary.provider, "tmdb");
        assert_eq!(summary.provider_id, "3");
        assert_eq!(summary.genres, vec!["Animation".to_owned()]);
        assert_eq!(summary.origin_country, vec!["JP".to_owned()]);
        assert_eq!(summary.original_language.as_deref(), Some("ja"));

        let user_id = f.user(Role::User).await;
        let accounts = Accounts::new(f.db_conn().clone(), f.clock.clone(), f.events.clone());
        accounts
            .set_restrictions(user_id, vec!["movie".to_owned()], Some(12))
            .await
            .unwrap();
        let runtime = Arc::new(ShelfRuntime {
            items: vec![
                json!({"item": {"media_type": "movie", "tmdb_id": 1}, "reason": "allowed"}),
                json!({"item": {"media_type": "movie", "tmdb_id": 2}, "reason": "over age"}),
                json!({"item": {"media_type": "movie", "tmdb_id": 3}, "reason": "wrong category"}),
                json!({"item": {"media_type": "movie", "tmdb_id": 55}, "reason": "allowed 2"}),
                json!({"item": {"media_type": "movie", "tmdb_id": 56}, "reason": "allowed 3"}),
            ],
        });
        let service = f.service_with_runtime(runtime);
        service
            .install_sideload(
                shelf_manifest("restricted-shelf"),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let views = service.shelves_for_user(user_id, "home").await.unwrap();
        assert_eq!(views.len(), 1);
        let outcome = service.fill_shelf(views[0].shelf.id).await.unwrap();
        assert_eq!(outcome, ShelfFillOutcome::Filled);
        let views = service.shelves_for_user(user_id, "home").await.unwrap();
        assert_eq!(
            views[0]
                .items
                .iter()
                .map(|i| i.title.as_str())
                .collect::<Vec<_>>(),
            vec!["G Movie", "Add Movie", "Add Movie 2"]
        );
        assert!(
            views[0]
                .items
                .iter()
                .all(|i| i.provider_id != 2 && i.provider_id != 3)
        );
    }
}

#[tokio::test]
async fn default_hooks_data_list_pages_paginate_and_filter() {
    for backend in backends() {
        let f = fixture(backend).await;
        let first = f
            .add_movie(
                "First",
                101,
                json!({
                    "overview": "First overview",
                    "tagline": "First tagline",
                    "runtime": 101,
                    "genres": ["Action"],
                    "poster_path": "/p1.jpg",
                    "backdrop_path": "/b1.jpg",
                    "vote_average": 7.5,
                    "imdb_id": "tt1"
                }),
            )
            .await;
        f.clock.advance(TimeDelta::seconds(10));
        let show = match f
            .library()
            .add_media(AddMediaInput {
                media_type: "tv_show".to_owned(),
                title: "Second Show".to_owned(),
                original_title: None,
                year: Some(2021),
                tmdb_id: Some(102),
                tvdb_id: None,
                imdb_id: None,
                metadata_json: Some(json!({"genres": ["Drama"]}).to_string()),
                metadata_source: None,
                monitored: true,
                quality_profile_id: None,
                library_path_id: None,
                monitor_new_seasons: Some("all".to_owned()),
                episodes: Vec::new(),
                actor_type: "user".to_owned(),
                actor_id: Uuid::nil().to_string(),
            })
            .await
            .unwrap()
        {
            AddMediaOutcome::Created(id) | AddMediaOutcome::AlreadyInLibrary(id) => id,
        };
        f.clock.advance(TimeDelta::seconds(10));
        let third = f
            .add_movie("Third", 103, json!({"genres": ["Comedy"]}))
            .await;
        sql(
            f.db_conn(),
            &format!(
                "INSERT INTO media_files (id, media_item_id, relative_path, size, inserted_at, updated_at) \
                 VALUES ('{}', '{first}', 'f/first.mkv', 100, '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')",
                Uuid::new_v4()
            ),
        )
        .await;

        // Keyset page 1 of 2, then the rest; ordered by (updated_at, id).
        let page = f
            .hooks
            .list_media_items_page(None, None, None, 2)
            .await
            .unwrap();
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].0.title, "First");
        assert_eq!(page[0].0.overview.as_deref(), Some("First overview"));
        assert_eq!(page[0].0.tagline.as_deref(), Some("First tagline"));
        assert_eq!(page[0].0.runtime, Some(101));
        assert_eq!(page[0].0.genres, vec!["Action".to_owned()]);
        assert_eq!(page[0].0.rating, Some(7.5));
        assert_eq!(page[1].0.title, "Second Show");
        let rest = f
            .hooks
            .list_media_items_page(None, Some(page[1].1), None, 2)
            .await
            .unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].0.title, "Third");

        // updated-since includes rows at or after it.
        let since = f
            .hooks
            .list_media_items_page(None, None, Some(f.clock.now()), 10)
            .await
            .unwrap();
        assert_eq!(since.len(), 1);
        assert_eq!(since[0].0.id, third);

        // A category restriction hides the tv show from the same page.
        let restricted = principal(
            Uuid::new_v4(),
            Role::User,
            Restrictions::new(Some(vec!["movie".to_owned()]), None),
        );
        let visible = f
            .hooks
            .list_media_items_page(Some(&restricted), None, None, 10)
            .await
            .unwrap();
        assert_eq!(
            visible
                .iter()
                .map(|(r, _)| r.title.as_str())
                .collect::<Vec<_>>(),
            vec!["First", "Third"]
        );
        assert!(visible.iter().all(|(r, _)| r.id != show));

        // library_item reports ownership from untrashed non-extra files.
        let library = f
            .hooks
            .list_library_items_page(None, None, None, 10)
            .await
            .unwrap();
        assert_eq!(library.len(), 3);
        assert!(library[0].0.owned, "First has a version file");
        assert!(!library[1].0.owned);
        assert!(!library[2].0.owned);
        assert_eq!(library[0].0.updated_at, library[0].1.updated_at);
    }
}

#[tokio::test]
async fn default_hooks_progress_page_paginates_and_serializes() {
    for backend in backends() {
        let f = fixture(backend).await;
        let user_id = f.user(Role::User).await;
        let other_id = f.user(Role::User).await;
        let movie_id = f
            .add_movie("Progress Movie", 351, json!({"genres": ["Action"]}))
            .await;
        sql(
            f.db_conn(),
            &format!(
                "UPDATE media_items SET tvdb_id = 354, imdb_id = 'tt351' WHERE id = '{movie_id}'"
            ),
        )
        .await;
        let (show_id, episode_id) = (Uuid::new_v4(), Uuid::new_v4());
        seed_show(
            f.db_conn(),
            show_id,
            episode_id,
            (1, 2),
            (352, 353),
            "tt352",
        )
        .await;

        let pb = f.playback();
        let t0 = f.clock.now();
        let movie_row = pb
            .update(
                user_id,
                ItemKey::Movie(movie_id),
                Attr::Int(60),
                Attr::Int(600),
                "player",
            )
            .await
            .unwrap();
        f.clock.advance(TimeDelta::seconds(10));
        let ep_row = pb
            .update(
                user_id,
                ItemKey::Episode(episode_id),
                Attr::Int(120),
                Attr::Int(600),
                "plugin:sync",
            )
            .await
            .unwrap();
        f.clock.advance(TimeDelta::seconds(10));
        let other_row = pb
            .update(
                other_id,
                ItemKey::Movie(movie_id),
                Attr::Int(10),
                Attr::Int(600),
                "player",
            )
            .await
            .unwrap();

        // The hook reads the streaming page query: user scoping, ordering
        // and enriched fields.
        let rows = f
            .hooks
            .list_progress_page(&[user_id], None, None, 10)
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        let (movie, cursor) = &rows[0];
        assert_eq!(movie.user_id, user_id);
        assert_eq!(movie.item_type, "movie");
        assert_eq!(movie.media_item_id, Some(movie_id));
        assert_eq!(movie.episode_id, None);
        assert_eq!(movie.tmdb_id, Some(351));
        assert_eq!(movie.tvdb_id, Some(354));
        assert_eq!(movie.imdb_id.as_deref(), Some("tt351"));
        assert_eq!(movie.season_number, None);
        assert_eq!(movie.episode_number, None);
        assert!(!movie.watched);
        assert_eq!(movie.position_seconds, Some(60));
        assert_eq!(movie.duration_seconds, Some(600));
        assert_eq!(movie.last_watched_at, Some(t0));
        assert_eq!(movie.updated_at, t0);
        assert_eq!(movie.origin.as_deref(), Some("player"));
        assert_eq!(cursor.id, movie_row.id.0);
        assert_eq!(cursor.updated_at, t0);

        let (episode, ep_cursor) = &rows[1];
        assert_eq!(ep_cursor.id, ep_row.id.0);
        assert_eq!(episode.item_type, "episode");
        assert_eq!(episode.media_item_id, None);
        assert_eq!(episode.episode_id, Some(episode_id));
        assert_eq!(episode.tmdb_id, Some(352));
        assert_eq!(episode.tvdb_id, Some(353));
        assert_eq!(episode.imdb_id.as_deref(), Some("tt352"));
        assert_eq!(episode.season_number, Some(1));
        assert_eq!(episode.episode_number, Some(2));
        assert_eq!(episode.position_seconds, Some(120));
        assert_eq!(episode.last_watched_at, Some(t0 + TimeDelta::seconds(10)));
        assert_eq!(episode.updated_at, t0 + TimeDelta::seconds(10));
        assert_eq!(episode.origin.as_deref(), Some("plugin:sync"));

        // Keyset pagination and updated-since.
        let page = f
            .hooks
            .list_progress_page(&[user_id], None, None, 1)
            .await
            .unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].1.id, movie_row.id.0);
        let rest = f
            .hooks
            .list_progress_page(&[user_id], Some(page[0].1), None, 2)
            .await
            .unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].1.id, ep_row.id.0);
        let since = f
            .hooks
            .list_progress_page(&[user_id], None, Some(t0 + TimeDelta::seconds(10)), 10)
            .await
            .unwrap();
        assert_eq!(since.len(), 1);
        assert_eq!(since[0].1.id, ep_row.id.0);
        assert!(
            f.hooks
                .list_progress_page(&[], None, None, 10)
                .await
                .unwrap()
                .is_empty()
        );
        let both = f
            .hooks
            .list_progress_page(&[user_id, other_id], None, None, 10)
            .await
            .unwrap();
        assert_eq!(both.len(), 3);
        assert_eq!(both[2].1.id, other_row.id.0);

        // The `data-list` `playback_progress` serialization through the real
        // DefaultHooks, with cursor pagination and the 1.5 origin field.
        let slug = "progress-page";
        let service = f.service();
        service
            .install_sideload(
                data_read_manifest(slug, &["playback_progress"]),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let ctx = HostContext::new(slug, None, Handler::OnHttp, "inv-progress").with_user(
            user_id,
            "user",
            "sess-progress",
        );
        let page = service
            .host_data_list(
                &ctx,
                json!({"namespace": "playback_progress", "limit": 1}),
                true,
            )
            .await
            .unwrap();
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        let record = &items[0]["playback-progress"];
        assert_eq!(record["item-type"], json!("movie"));
        assert_eq!(record["media-item-id"], json!(movie_id.to_string()));
        assert_eq!(record["tmdb-id"], json!(351));
        assert_eq!(record["imdb-id"], json!("tt351"));
        assert_eq!(record["position-seconds"], json!(60));
        assert_eq!(record["origin"], json!("player"));
        assert_eq!(
            record["updated-at"],
            json!(t0.to_rfc3339()),
            "updated-at is serialized"
        );
        let cursor = page["next-cursor"].as_str().unwrap().to_owned();
        let rest = service
            .host_data_list(
                &ctx,
                json!({"namespace": "playback_progress", "limit": 1, "cursor": cursor}),
                true,
            )
            .await
            .unwrap();
        let rest_items = rest["items"].as_array().unwrap();
        assert_eq!(rest_items.len(), 1);
        let record = &rest_items[0]["playback-progress"];
        assert_eq!(record["item-type"], json!("episode"));
        assert_eq!(record["media-item-id"], Value::Null);
        assert_eq!(record["episode-id"], json!(episode_id.to_string()));
        assert_eq!(record["tmdb-id"], json!(352));
        assert_eq!(record["tvdb-id"], json!(353));
        assert_eq!(record["season-number"], json!(1));
        assert_eq!(record["episode-number"], json!(2));
        assert_eq!(record["origin"], json!("plugin:sync"));
        assert!(rest["next-cursor"].is_null());

        // `updated-since` filters rows and a pre-1.5 request omits `origin`.
        let since_at = t0 + TimeDelta::seconds(10);
        let since = service
            .host_data_list(
                &ctx,
                json!({
                    "namespace": "playback_progress",
                    "updated-since": since_at.to_rfc3339()
                }),
                false,
            )
            .await
            .unwrap();
        let since_items = since["items"].as_array().unwrap();
        assert_eq!(since_items.len(), 1);
        assert_eq!(
            since_items[0]["playback-progress"]["episode-id"],
            json!(episode_id.to_string())
        );
        assert!(
            since_items[0]["playback-progress"].get("origin").is_none(),
            "origin is only serialized for a 1.5 guest"
        );
    }
}

#[tokio::test]
async fn default_hooks_watch_history_lists_newest_with_show_id() {
    for backend in backends() {
        let f = fixture(backend).await;
        let user_id = f.user(Role::User).await;
        let other_id = f.user(Role::User).await;
        let movie_id = f
            .add_movie("History Movie", 351, json!({"genres": ["Action"]}))
            .await;
        sql(
            f.db_conn(),
            &format!(
                "UPDATE media_items SET tvdb_id = 354, imdb_id = 'tt351' WHERE id = '{movie_id}'"
            ),
        )
        .await;
        let (show_id, episode_id) = (Uuid::new_v4(), Uuid::new_v4());
        seed_show(
            f.db_conn(),
            show_id,
            episode_id,
            (1, 2),
            (352, 353),
            "tt352",
        )
        .await;

        let pb = f.playback();
        let t0 = f.clock.now();
        pb.update(
            user_id,
            ItemKey::Movie(movie_id),
            Attr::Int(60),
            Attr::Int(600),
            "player",
        )
        .await
        .unwrap();
        f.clock.advance(TimeDelta::seconds(10));
        pb.update(
            user_id,
            ItemKey::Episode(episode_id),
            Attr::Int(120),
            Attr::Int(600),
            "plugin:plex",
        )
        .await
        .unwrap();
        f.clock.advance(TimeDelta::seconds(10));
        pb.update(
            other_id,
            ItemKey::Movie(movie_id),
            Attr::Int(30),
            Attr::Int(600),
            "player",
        )
        .await
        .unwrap();

        // Newest first, only this user's rows, an episode row naming its
        // show as media-item-id, and since/limit.
        let rows = f.hooks.watch_history(user_id, None, 20).await.unwrap();
        assert_eq!(rows.len(), 2);
        let episode = &rows[0];
        assert_eq!(episode.user_id, user_id);
        assert_eq!(episode.item_type, "episode");
        assert_eq!(episode.media_item_id, Some(show_id));
        assert_eq!(episode.episode_id, Some(episode_id));
        assert_eq!(episode.tmdb_id, Some(352));
        assert_eq!(episode.tvdb_id, Some(353));
        assert_eq!(episode.imdb_id.as_deref(), Some("tt352"));
        assert_eq!(episode.season_number, Some(1));
        assert_eq!(episode.episode_number, Some(2));
        assert_eq!(episode.position_seconds, Some(120));
        assert_eq!(episode.last_watched_at, Some(t0 + TimeDelta::seconds(10)));
        assert_eq!(episode.updated_at, t0 + TimeDelta::seconds(10));
        assert_eq!(episode.origin.as_deref(), Some("plugin:plex"));
        let movie = &rows[1];
        assert_eq!(movie.item_type, "movie");
        assert_eq!(movie.media_item_id, Some(movie_id));
        assert_eq!(movie.episode_id, None);
        assert_eq!(movie.tmdb_id, Some(351));
        assert_eq!(movie.tvdb_id, Some(354));
        assert_eq!(movie.imdb_id.as_deref(), Some("tt351"));
        assert_eq!(movie.origin.as_deref(), Some("player"));

        let since_at = t0 + TimeDelta::seconds(10);
        let since = f
            .hooks
            .watch_history(user_id, Some(since_at), 20)
            .await
            .unwrap();
        assert_eq!(since.len(), 1);
        assert_eq!(since[0].episode_id, Some(episode_id));
        let limited = f.hooks.watch_history(user_id, None, 1).await.unwrap();
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].episode_id, Some(episode_id));
        let other = f.hooks.watch_history(other_id, None, 20).await.unwrap();
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].user_id, other_id);
        assert_eq!(other[0].media_item_id, Some(movie_id));
        assert_eq!(other[0].last_watched_at, Some(t0 + TimeDelta::seconds(20)));

        // The `data-list` `watch_history` serialization through the real
        // DefaultHooks.
        let slug = "watch-history";
        let service = f.service();
        service
            .install_sideload(
                data_read_manifest(slug, &["watch_history"]),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let ctx = HostContext::new(slug, None, Handler::OnHttp, "inv-history").with_user(
            user_id,
            "user",
            "sess-history",
        );
        let history = service
            .host_data_list(&ctx, json!({"namespace": "watch_history"}), true)
            .await
            .unwrap();
        assert!(history["next-cursor"].is_null());
        let items = history["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        let record = &items[0]["playback-progress"];
        assert_eq!(record["item-type"], json!("episode"));
        assert_eq!(record["media-item-id"], json!(show_id.to_string()));
        assert_eq!(record["episode-id"], json!(episode_id.to_string()));
        assert_eq!(record["tmdb-id"], json!(352));
        assert_eq!(record["tvdb-id"], json!(353));
        assert_eq!(record["season-number"], json!(1));
        assert_eq!(record["episode-number"], json!(2));
        assert_eq!(record["origin"], json!("plugin:plex"));
        assert_eq!(record["last-watched-at"], json!(since_at.to_rfc3339()));
        assert_eq!(record["updated-at"], json!(since_at.to_rfc3339()));
        assert_eq!(
            items[1]["playback-progress"]["media-item-id"],
            json!(movie_id.to_string())
        );

        let no_origin = service
            .host_data_list(&ctx, json!({"namespace": "watch_history"}), false)
            .await
            .unwrap();
        assert!(
            no_origin["items"][0]["playback-progress"]
                .get("origin")
                .is_none()
        );
        let since = service
            .host_data_list(
                &ctx,
                json!({
                    "namespace": "watch_history",
                    "updated-since": since_at.to_rfc3339()
                }),
                true,
            )
            .await
            .unwrap();
        let since_items = since["items"].as_array().unwrap();
        assert_eq!(since_items.len(), 1);
        assert_eq!(
            since_items[0]["playback-progress"]["episode-id"],
            json!(episode_id.to_string())
        );
        let limited = service
            .host_data_list(
                &ctx,
                json!({"namespace": "watch_history", "limit": 1}),
                true,
            )
            .await
            .unwrap();
        assert_eq!(limited["items"].as_array().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn default_hooks_watch_state_honors_watched_at_and_authoritative_flag() {
    for backend in backends() {
        let f = fixture(backend).await;
        let user_id = f.user(Role::User).await;
        let movie_id = f
            .add_movie("Watch Movie", 201, json!({"genres": ["Action"]}))
            .await;
        let content = ContentRef::Movie(movie_id);
        let watched_at = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap();

        // A new row takes the supplied watched-at.
        let status = f
            .hooks
            .ensure_watched(user_id, content, Some(watched_at), "plugin:sync")
            .await
            .unwrap();
        assert_eq!(status, WatchWriteStatus::Changed);
        let row = f
            .playback()
            .get(user_id, ItemKey::Movie(movie_id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.watched, Some(true));
        assert_eq!(
            row.last_watched_at.map(mydia_db::types::UtcSeconds::get),
            Some(watched_at)
        );
        assert_eq!(row.position_seconds, 0);
        assert_eq!(row.duration_seconds, 1);
        assert_eq!(row.last_write_origin.as_deref(), Some("plugin:sync"));

        // Already watched: no write and no timestamp change.
        let later = DateTime::<Utc>::from_timestamp(1_710_000_000, 0).unwrap();
        let status = f
            .hooks
            .ensure_watched(user_id, content, Some(later), "plugin:sync")
            .await
            .unwrap();
        assert_eq!(status, WatchWriteStatus::AlreadyWatched);
        let row = f
            .playback()
            .get(user_id, ItemKey::Movie(movie_id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            row.last_watched_at.map(mydia_db::types::UtcSeconds::get),
            Some(watched_at)
        );

        // An authoritative position write with watched: false clears the flag
        // and stamps the supplied watched-at.
        let second_at = DateTime::<Utc>::from_timestamp(1_720_000_000, 0).unwrap();
        f.hooks
            .save_progress(
                user_id,
                content,
                &ProgressWrite {
                    watched: false,
                    position_seconds: Some(50),
                    duration_seconds: Some(100),
                    watched_at: Some(second_at),
                    authoritative_watched: true,
                },
                "plugin:sync",
            )
            .await
            .unwrap();
        let row = f
            .playback()
            .get(user_id, ItemKey::Movie(movie_id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.watched, Some(false), "an explicit false clears watched");
        assert_eq!(row.position_seconds, 50);
        assert_eq!(row.duration_seconds, 100);
        assert_eq!(
            row.last_watched_at.map(mydia_db::types::UtcSeconds::get),
            Some(second_at)
        );

        // watched: true on the same position sets the flag authoritatively.
        f.hooks
            .save_progress(
                user_id,
                content,
                &ProgressWrite {
                    watched: true,
                    position_seconds: Some(50),
                    duration_seconds: Some(100),
                    watched_at: None,
                    authoritative_watched: true,
                },
                "plugin:sync",
            )
            .await
            .unwrap();
        let row = f
            .playback()
            .get(user_id, ItemKey::Movie(movie_id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.watched, Some(true));
        assert_eq!(
            row.last_watched_at.map(mydia_db::types::UtcSeconds::get),
            Some(f.clock.now())
        );

        // Ensure-watched on an existing unwatched row marks it watched.
        f.hooks
            .save_progress(
                user_id,
                content,
                &ProgressWrite {
                    watched: false,
                    position_seconds: Some(20),
                    duration_seconds: Some(100),
                    watched_at: None,
                    authoritative_watched: true,
                },
                "plugin:sync",
            )
            .await
            .unwrap();
        assert_eq!(
            f.hooks
                .ensure_watched(user_id, content, Some(second_at), "plugin:sync")
                .await
                .unwrap(),
            WatchWriteStatus::Changed
        );
        let row = f
            .playback()
            .get(user_id, ItemKey::Movie(movie_id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.watched, Some(true));

        // New content with watched false and no position deletes the row;
        // clearing a missing row reports not-found like delete_progress.
        f.hooks
            .delete_progress(user_id, content, "plugin:sync")
            .await
            .unwrap();
        let missing = f
            .hooks
            .delete_progress(user_id, content, "plugin:sync")
            .await
            .unwrap_err();
        assert_eq!(missing.kind, mydia_plugins::PluginErrorType::NotFound);
    }
}

#[tokio::test]
async fn default_hooks_catalog_search_applies_content_restrictions() {
    for backend in backends() {
        let f = fixture(backend).await;
        let user_id = f.user(Role::User).await;
        let types = vec!["movie".to_owned()];

        // Unrestricted sees the whole first page and never asks for page 2.
        let open = principal(user_id, Role::User, Restrictions::default());
        let hits = f
            .hooks
            .search_catalog(&open, "matrix", &types, 2)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.title.as_str()).collect::<Vec<_>>(),
            vec!["G Movie", "R Movie"]
        );
        assert_eq!(hits[0].tmdb_id, Some(1));
        assert!(
            !f.relay.seen().iter().any(|seen| seen.contains("page=2")),
            "unrestricted keeps the single-page request: {:?}",
            f.relay.seen()
        );

        // Restricted by category + age: R Movie (R, 17) is hidden and page 2
        // is fetched because page 1 holds only one visible title.
        let restricted = principal(
            user_id,
            Role::User,
            Restrictions::new(Some(vec!["movie".to_owned()]), Some(12)),
        );
        let hits = f
            .hooks
            .search_catalog(&restricted, "matrix", &types, 2)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.title.as_str()).collect::<Vec<_>>(),
            vec!["G Movie"]
        );
        assert!(
            f.relay.seen().iter().any(|seen| seen.contains("page=2")),
            "restricted paged to find visible titles: {:?}",
            f.relay.seen()
        );

        // Category-only: anime titles are visible only when allowed, and the
        // page walk finds the one on page 2.
        let anime_only = principal(
            user_id,
            Role::User,
            Restrictions::new(Some(vec!["anime_movie".to_owned()]), None),
        );
        let hits = f
            .hooks
            .search_catalog(&anime_only, "matrix", &types, 2)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.title.as_str()).collect::<Vec<_>>(),
            vec!["Anime Movie"]
        );
    }
}

#[tokio::test]
async fn default_hooks_downloads_and_collections_match_page_reads() {
    for backend in backends() {
        let f = fixture(backend).await;
        let user_id = f.user(Role::User).await;
        let other_user = f.user(Role::User).await;
        let admin_id = f.user(Role::Admin).await;
        let movie_id = f
            .add_movie("Download Movie", 301, json!({"genres": ["Action"]}))
            .await;
        let user = principal(user_id, Role::User, Restrictions::default());
        let admin = principal(admin_id, Role::Admin, Restrictions::default());

        // Requested by this user (any status).
        sql(
            f.db_conn(),
            &format!(
                "INSERT INTO media_requests (id, media_type, title, status, requester_id, media_item_id, inserted_at, updated_at) \
                 VALUES ('{}', 'movie', 'Download Movie', 'pending', '{user_id}', '{movie_id}', \
                 '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')",
                Uuid::new_v4()
            ),
        )
        .await;

        // An active grab, a completed row, and an imported row for the same
        // item: only the active one is returned, with its live status.
        let active = f
            .downloads()
            .create_download(NewDownload {
                media_item_id: Some(movie_id),
                title: "Active".to_owned(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let completed = f
            .downloads()
            .create_download(NewDownload {
                media_item_id: Some(movie_id),
                title: "Completed".to_owned(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let completed = f
            .downloads()
            .mark_download_completed(completed)
            .await
            .unwrap();
        assert!(completed.completed_at.is_some());
        let imported = f
            .downloads()
            .create_download(NewDownload {
                media_item_id: Some(movie_id),
                title: "Imported".to_owned(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        // A download not linked to a requested title is never returned.
        let unrelated = f
            .add_movie("Unrelated", 302, json!({"genres": ["Action"]}))
            .await;
        let _ = f
            .downloads()
            .create_download(NewDownload {
                media_item_id: Some(unrelated),
                title: "Unrelated".to_owned(),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        // imported_at is set through the import hook in production; set it
        // directly for this fixture row.
        sql(
            f.db_conn(),
            &format!(
                "UPDATE downloads SET imported_at = '2020-01-01T00:00:00Z' WHERE id = '{}'",
                imported.id.0
            ),
        )
        .await;

        // An episode download matches a request for its show.
        let show_id = match f
            .library()
            .add_media(AddMediaInput {
                media_type: "tv_show".to_owned(),
                title: "Episode Show".to_owned(),
                original_title: None,
                year: Some(2020),
                tmdb_id: Some(303),
                tvdb_id: None,
                imdb_id: None,
                metadata_json: Some(json!({"genres": ["Drama"]}).to_string()),
                metadata_source: None,
                monitored: true,
                quality_profile_id: None,
                library_path_id: None,
                monitor_new_seasons: Some("all".to_owned()),
                episodes: vec![ProviderEpisode {
                    season_number: 1,
                    episode_number: 1,
                    title: Some("Pilot".to_owned()),
                    air_date: None,
                    absolute_number: None,
                    provider_episode_id: None,
                    metadata_json: None,
                }],
                actor_type: "user".to_owned(),
                actor_id: Uuid::nil().to_string(),
            })
            .await
            .unwrap()
        {
            AddMediaOutcome::Created(id) | AddMediaOutcome::AlreadyInLibrary(id) => id,
        };
        let episode_id = f
            .library()
            .episodes_of(&user, show_id)
            .await
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
            .id
            .0;
        sql(
            f.db_conn(),
            &format!(
                "INSERT INTO media_requests (id, media_type, title, status, requester_id, media_item_id, inserted_at, updated_at) \
                 VALUES ('{}', 'tv_show', 'Episode Show', 'approved', '{user_id}', '{show_id}', \
                 '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')",
                Uuid::new_v4()
            ),
        )
        .await;
        let episode_active = f
            .downloads()
            .create_download(NewDownload {
                episode_id: Some(episode_id),
                title: "Episode Active".to_owned(),
                ..NewDownload::default()
            })
            .await
            .unwrap();

        let rows = f.hooks.list_user_downloads(&user).await.unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        let active_row = rows.iter().find(|row| row.id == active.id.0).unwrap();
        assert_eq!(
            active_row.status, "grabbing",
            "live enriched status, not synthesized"
        );
        assert_eq!(active_row.progress, Some(0.0));
        assert_eq!(active_row.eta_seconds, None);
        let episode_row = rows
            .iter()
            .find(|row| row.id == episode_active.id.0)
            .unwrap();
        assert_eq!(episode_row.status, "grabbing");
        assert!(rows.iter().all(|row| row.title != "Completed"
            && row.title != "Imported"
            && row.title != "Unrelated"));

        // Collections: own collections including system Favorites, excluding
        // someone else's shared collection.
        assert!(
            f.collections()
                .toggle_favorite(&user, movie_id)
                .await
                .unwrap()
        );
        f.collections()
            .create(
                &user,
                CollectionAttrs {
                    name: Some("Watchlist".to_owned()),
                    ..CollectionAttrs::default()
                },
            )
            .await
            .unwrap();
        f.collections()
            .create(
                &admin,
                CollectionAttrs {
                    name: Some("Shared".to_owned()),
                    visibility: Some("shared".to_owned()),
                    ..CollectionAttrs::default()
                },
            )
            .await
            .unwrap();
        // Another user's private collection is invisible too.
        let other = principal(other_user, Role::User, Restrictions::default());
        f.collections()
            .create(
                &other,
                CollectionAttrs {
                    name: Some("Other Private".to_owned()),
                    ..CollectionAttrs::default()
                },
            )
            .await
            .unwrap();

        let collections = f.hooks.list_user_collections(&user).await.unwrap();
        let names: Vec<&str> = collections.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["Favorites", "Watchlist"], "{collections:?}");
        let favorites = collections.iter().find(|c| c.name == "Favorites").unwrap();
        assert!(favorites.is_system);
        assert_eq!(favorites.item_count, 1);
        assert!(favorites.updated_at.is_some());
        assert!(
            collections
                .iter()
                .all(|c| c.name != "Shared" && c.name != "Other Private")
        );
    }
}

#[tokio::test]
async fn page_watch_state_description_names_the_episode_and_page_write_is_authoritative() {
    for backend in backends() {
        let f = fixture(backend).await;
        let slug = "episode-page";
        let service = f.service();
        service
            .install_sideload(
                page_manifest(slug, &["playback:watched"]),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let user_id = f.user(Role::User).await;
        let account = principal(user_id, Role::User, Restrictions::default());

        let show_id = match f
            .library()
            .add_media(AddMediaInput {
                media_type: "tv_show".to_owned(),
                title: "Show Title".to_owned(),
                original_title: None,
                year: Some(2020),
                tmdb_id: Some(401),
                tvdb_id: None,
                imdb_id: None,
                metadata_json: Some(json!({"genres": ["Drama"]}).to_string()),
                metadata_source: None,
                monitored: true,
                quality_profile_id: None,
                library_path_id: None,
                monitor_new_seasons: Some("all".to_owned()),
                episodes: vec![ProviderEpisode {
                    season_number: 1,
                    episode_number: 2,
                    title: Some("Second".to_owned()),
                    air_date: None,
                    absolute_number: None,
                    provider_episode_id: None,
                    metadata_json: None,
                }],
                actor_type: "user".to_owned(),
                actor_id: Uuid::nil().to_string(),
            })
            .await
            .unwrap()
        {
            AddMediaOutcome::Created(id) | AddMediaOutcome::AlreadyInLibrary(id) => id,
        };

        let ctx = HostContext::new(slug, None, Handler::OnHttp, "inv-page").with_user(
            user_id,
            "user",
            "sess-page",
        );
        let outcome = service
            .page_mark_watched_state(
                &ctx,
                json!({
                    "tmdb-id": 401,
                    "season-number": 1,
                    "episode-number": 2,
                    "watched": true
                }),
            )
            .await
            .unwrap();
        let WriteOutcome::NeedsConfirmation(pending_id) = outcome else {
            panic!("expected pending episode watch confirmation");
        };
        let pending = service
            .pending(slug, user_id, "sess-page", &[])
            .await
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].description, "Mark as watched: Show Title S01E02");

        // Confirming executes the normative authoritative watch write.
        let results = service
            .confirm_pending(slug, &account, "sess-page", &[pending_id], "always")
            .await
            .unwrap();
        assert_eq!(results[0]["ok"], json!(true));
        let row = f
            .playback()
            .get(user_id, ItemKey::Movie(show_id))
            .await
            .unwrap();
        assert!(row.is_none(), "episode write must not touch the show row");
        let episodes = f.library().episodes_of(&account, show_id).await.unwrap();
        let episode_id = episodes
            .into_iter()
            .find(|episode| episode.season_number == 1 && episode.episode_number == 2)
            .unwrap()
            .id
            .0;
        let row = f
            .playback()
            .get(user_id, ItemKey::Episode(episode_id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.watched, Some(true));
    }
}

#[tokio::test]
async fn page_write_and_journal_roll_back_together_when_the_journal_insert_fails() {
    for backend in backends() {
        let f = fixture(backend).await;
        let slug = "txn-page";
        let service = f.service();
        service
            .install_sideload(
                page_manifest(slug, &["collections:write"]),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let user_id = f.user(Role::User).await;
        mydia_plugins::grants::grant(
            f.db_conn(),
            slug,
            user_id,
            "collections:write",
            "always",
            "sess-txn",
        )
        .await
        .unwrap();
        // A journal insert that cannot succeed makes the whole write fail.
        sql(f.db_conn(), "DROP TABLE plugin_write_journal").await;

        let ctx = HostContext::new(slug, None, Handler::OnHttp, "inv-txn")
            .with_user(user_id, "user", "sess-txn");
        let error = service
            .page_collection_create(&ctx, json!({"name": "Rollback Me"}))
            .await
            .unwrap_err();
        assert_eq!(error.kind, PluginErrorType::Internal);
        assert_eq!(error.message, "could not record the write in the journal");

        let account = principal(user_id, Role::User, Restrictions::default());
        let collections = f.collections().list_owned(&account).await.unwrap();
        assert!(
            collections.is_empty(),
            "the collection write must roll back with the journal failure: {collections:?}"
        );
    }
}

#[tokio::test]
async fn default_hooks_prepare_and_execute_media_add_create_then_find_existing() {
    for backend in backends() {
        let f = fixture(backend).await;
        let slug = "media-add-page";
        let service = f.service();
        service
            .install_sideload(
                page_manifest(slug, &["media:add"]),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let user_id = f.user(Role::User).await;
        let account = principal(user_id, Role::User, Restrictions::default());

        let user = principal(user_id, Role::User, Restrictions::default());
        let prepared = f
            .hooks
            .prepare_media_add(&user, "movie", Some(55), None)
            .await
            .unwrap();
        assert_eq!(prepared.title, "Add Movie");
        assert_eq!(prepared.year, Some(2020));
        assert_eq!(prepared.tmdb_id, Some(55));
        assert_eq!(prepared.poster_path.as_deref(), Some("/p55.jpg"));
        assert!(prepared.metadata_json.is_some());

        let created = f.hooks.execute_media_add(&user, &prepared).await.unwrap();
        assert!(!created.already_in_library);
        let detail = f
            .library()
            .detail(&account, created.media_item_id)
            .await
            .unwrap();
        assert_eq!(detail.title, "Add Movie");
        assert_eq!(detail.imdb_id.as_deref(), Some("tt55"));

        let again = f.hooks.execute_media_add(&user, &prepared).await.unwrap();
        assert!(again.already_in_library);
        assert_eq!(again.media_item_id, created.media_item_id);

        // The page path prepares before executing and journals the write.
        let ctx = HostContext::new(slug, None, Handler::OnHttp, "inv-add")
            .with_user(user_id, "user", "sess-add");
        let outcome = service
            .page_media_add(&ctx, json!({"media-type": "movie", "tmdb-id": 55}))
            .await
            .unwrap();
        let WriteOutcome::NeedsConfirmation(pending_id) = outcome else {
            panic!("expected pending media-add confirmation");
        };
        let pending = service
            .pending(slug, user_id, "sess-add", &[])
            .await
            .unwrap();
        assert_eq!(
            pending[0].description,
            "Add Add Movie (2020) to the library"
        );
        let results = service
            .confirm_pending(slug, &account, "sess-add", &[pending_id], "always")
            .await
            .unwrap();
        assert_eq!(results[0]["ok"], json!(true));
        assert_eq!(results[0]["result"]["status"], json!("already-in-library"));
    }
}

#[tokio::test]
async fn default_hooks_media_add_undo_removes_the_item_and_respects_in_use() {
    for backend in backends() {
        let f = fixture(backend).await;
        let slug = "media-add-undo-page";
        let service = f.service();
        service
            .install_sideload(
                page_manifest(slug, &["media:add"]),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let user_id = f.user(Role::User).await;
        let account = principal(user_id, Role::User, Restrictions::default());
        let ctx = HostContext::new(slug, None, Handler::OnHttp, "inv-add")
            .with_user(user_id, "user", "sess-add");

        let outcome = service
            .page_media_add(&ctx, json!({"media-type": "movie", "tmdb-id": 55}))
            .await
            .unwrap();
        let WriteOutcome::NeedsConfirmation(pending_id) = outcome else {
            panic!("expected pending media-add confirmation");
        };
        let results = service
            .confirm_pending(slug, &account, "sess-add", &[pending_id], "always")
            .await
            .unwrap();
        assert_eq!(results[0]["ok"], json!(true));
        let item_id =
            Uuid::parse_str(results[0]["result"]["media_item_id"].as_str().unwrap()).unwrap();
        f.library().detail(&account, item_id).await.unwrap();
        let entries = service.journal_list(slug, user_id, 10).await.unwrap();
        let entry = entries.into_iter().find(|e| e.op == "media_add").unwrap();
        let undone = service
            .journal_undo_entry(&account, entry.id)
            .await
            .unwrap();
        assert_eq!(undone.status, "undone");
        assert!(matches!(
            f.library().detail(&account, item_id).await,
            Err(mydia_library::LibraryError::NotFound)
        ));

        // Another user's progress puts the item in use: undo refuses and
        // leaves it in the library.
        let outcome = service
            .page_media_add(&ctx, json!({"media-type": "movie", "tmdb-id": 56}))
            .await
            .unwrap();
        let WriteOutcome::Done(result) = outcome else {
            panic!("expected an immediate write under the standing grant");
        };
        let other_item = Uuid::parse_str(result["media_item_id"].as_str().unwrap()).unwrap();
        let other_user = f.user(Role::User).await;
        f.playback()
            .update(
                other_user,
                ItemKey::Movie(other_item),
                Attr::Int(10),
                Attr::Int(100),
                "player",
            )
            .await
            .unwrap();
        let entries = service.journal_list(slug, user_id, 10).await.unwrap();
        let entry = entries
            .iter()
            .find(|e| e.status == "applied")
            .unwrap()
            .clone();
        let err = service
            .journal_undo_entry(&account, entry.id)
            .await
            .unwrap_err();
        assert!(matches!(err, UndoError::Conflict));
        f.library().detail(&account, other_item).await.unwrap();
        let entries = service.journal_list(slug, user_id, 10).await.unwrap();
        assert!(
            entries
                .iter()
                .any(|e| e.id == entry.id && e.status == "conflict")
        );

        // The adder's own progress is their own bookkeeping: the item still
        // goes.
        let outcome = service
            .page_media_add(&ctx, json!({"media-type": "movie", "tmdb-id": 55}))
            .await
            .unwrap();
        let WriteOutcome::Done(result) = outcome else {
            panic!("expected an immediate write under the standing grant");
        };
        let own_item = Uuid::parse_str(result["media_item_id"].as_str().unwrap()).unwrap();
        f.playback()
            .update(
                user_id,
                ItemKey::Movie(own_item),
                Attr::Int(10),
                Attr::Int(100),
                "player",
            )
            .await
            .unwrap();
        let entries = service.journal_list(slug, user_id, 10).await.unwrap();
        let entry = entries
            .iter()
            .find(|e| e.status == "applied")
            .unwrap()
            .clone();
        let undone = service
            .journal_undo_entry(&account, entry.id)
            .await
            .unwrap();
        assert_eq!(undone.status, "undone");
        assert!(matches!(
            f.library().detail(&account, own_item).await,
            Err(mydia_library::LibraryError::NotFound)
        ));
    }
}

#[tokio::test]
async fn default_hooks_media_add_uses_instance_and_user_add_defaults() {
    for backend in backends() {
        let f = fixture_with_env(
            backend,
            &[
                ("MONITOR_BY_DEFAULT", "false"),
                ("DEFAULT_SEASON_MONITORING", "first"),
                ("AUTO_SEARCH_ON_ADD", "false"),
            ],
        )
        .await;
        let lp_default = Uuid::from_u128(0x700);
        let lp_user = Uuid::from_u128(0x701);
        let qp_default = Uuid::from_u128(0x702);
        let qp_user = Uuid::from_u128(0x703);
        let ts = "2020-01-01T00:00:00Z";
        let rows = [
            format!(
                "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
                 VALUES ('{qp_default}', 'Any', '{ts}', '{ts}')"
            ),
            format!(
                "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
                 VALUES ('{qp_user}', 'User Pick', '{ts}', '{ts}')"
            ),
            format!(
                "INSERT INTO library_paths (id, path, type, monitored, inserted_at, \
                 updated_at, from_env, disabled, write_nfo, tv_metadata_source, \
                 default_for_movies, default_for_series) VALUES ('{lp_default}', \
                 '/movies/default', 'movies', TRUE, '{ts}', '{ts}', FALSE, FALSE, FALSE, \
                 'tvdb', TRUE, FALSE)"
            ),
            format!(
                "INSERT INTO library_paths (id, path, type, monitored, inserted_at, \
                 updated_at, from_env, disabled, write_nfo, tv_metadata_source, \
                 default_for_movies, default_for_series) VALUES ('{lp_user}', \
                 '/movies/user', 'movies', TRUE, '{ts}', '{ts}', FALSE, FALSE, FALSE, \
                 'tvdb', FALSE, FALSE)"
            ),
        ];
        execute_all(
            f.db_conn(),
            &rows.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .await;
        let config_row = Uuid::new_v4();
        let config_sql = match backend {
            mydia_db::Backend::Sqlite => format!(
                "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                 VALUES ('{config_row}', 'media.default_quality_profile_id', '{qp_default}', \
                 'media', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')"
            ),
            mydia_db::Backend::Postgres => format!(
                "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                 VALUES ('{config_row}', 'media.default_quality_profile_id', '{qp_default}', \
                 'media', '2020-01-01 00:00:00', '2020-01-01 00:00:00')"
            ),
        };
        execute_all(f.db_conn(), &[&config_sql]).await;
        f.config.reload(f.db_conn()).await.unwrap();
        let user_id = f.user(Role::User).await;
        let user = principal(user_id, Role::User, Restrictions::default());

        // Instance settings and the seeded "Any" default profile apply when
        // the account has no add preferences.
        let prepared = f
            .hooks
            .prepare_media_add(&user, "movie", Some(55), None)
            .await
            .unwrap();
        assert_eq!(
            prepared.defaults.library_path_id,
            Some(lp_default.to_string())
        );
        assert_eq!(prepared.defaults.quality_profile_id, Some(qp_default));
        assert!(!prepared.defaults.monitored);
        assert_eq!(prepared.defaults.season_monitoring, "first");
        assert!(!prepared.defaults.search_on_add);
        let created = f.hooks.execute_media_add(&user, &prepared).await.unwrap();
        let detail = f
            .library()
            .detail(&user, created.media_item_id)
            .await
            .unwrap();
        assert!(!detail.monitored);
        assert_eq!(detail.library_path_id, Some(lp_default));
        assert_eq!(detail.quality_profile_id, Some(qp_default));
        let jobs = mydia_jobs::Jobs::new(f.db_conn().clone(), f.clock.clone());
        assert_eq!(
            jobs.count_history(Some("Mydia.Jobs.MovieSearch"), None)
                .await
                .unwrap(),
            0,
            "search_on_add false queues no search"
        );

        // The account's add_* preferences win over the instance settings.
        let accounts = Accounts::new(f.db_conn().clone(), f.clock.clone(), f.events.clone());
        let Value::Object(delta) = json!({
            "add_movie_library_path_id": lp_user.to_string(),
            "add_quality_profile_id": qp_user.to_string(),
            "add_monitored": true,
            "add_season_monitoring": "future",
            "add_search_on_add": true,
        }) else {
            panic!("preferences JSON must be an object");
        };
        accounts.update_preferences(user_id, delta).await.unwrap();
        let prepared = f
            .hooks
            .prepare_media_add(&user, "movie", Some(56), None)
            .await
            .unwrap();
        assert_eq!(prepared.defaults.library_path_id, Some(lp_user.to_string()));
        assert_eq!(prepared.defaults.quality_profile_id, Some(qp_user));
        assert!(prepared.defaults.monitored);
        assert_eq!(prepared.defaults.season_monitoring, "future");
        assert!(prepared.defaults.search_on_add);
        let created = f.hooks.execute_media_add(&user, &prepared).await.unwrap();
        assert!(!created.already_in_library);
        assert_eq!(
            jobs.count_history(Some("Mydia.Jobs.MovieSearch"), None)
                .await
                .unwrap(),
            1,
            "search_on_add true queues MovieSearch"
        );
    }
}

/// A TMDB-keyed show with no TVDB cross-reference resolves TVDB's metadata
/// through the TVDB title/year search before the add is prepared.
#[tokio::test]
async fn default_hooks_media_add_resolves_tvdb_by_title_search_for_a_tmdb_show() {
    for backend in backends() {
        let f = fixture(backend).await;
        let user_id = f.user(Role::User).await;
        let user = principal(user_id, Role::User, Restrictions::default());
        let prepared = f
            .hooks
            .prepare_media_add(&user, "tv_show", Some(101), None)
            .await
            .unwrap();
        assert_eq!(prepared.title, "TVDB Enriched Show");
        assert_eq!(prepared.tmdb_id, Some(101));
        assert_eq!(prepared.tvdb_id, Some(9001));
        assert_eq!(prepared.metadata_source.as_deref(), Some("tvdb"));
        assert_eq!(
            prepared.poster_path.as_deref(),
            Some("https://artworks.example/9001.jpg")
        );
    }
}

/// A movie prepared with no explicit library picks the library most of its
/// TMDB franchise already lives in.
#[tokio::test]
async fn default_hooks_media_add_picks_franchise_library_for_a_movie() {
    for backend in backends() {
        let f = fixture(backend).await;
        let lp = Uuid::from_u128(0x720);
        let sibling = Uuid::from_u128(0x721);
        let ts = "2020-01-01T00:00:00Z";
        let rows = [
            format!(
                "INSERT INTO library_paths (id, path, type, monitored, inserted_at, \
                 updated_at, from_env, disabled, write_nfo, tv_metadata_source) \
                 VALUES ('{lp}', '/movies/franchise', 'movies', TRUE, '{ts}', '{ts}', \
                 FALSE, FALSE, FALSE, 'tvdb')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, year, tmdb_id, metadata, \
                 monitored, library_path_id, category_override, metadata_source_pinned, \
                 inserted_at, updated_at) \
                 VALUES ('{sibling}', 'movie', 'Franchise Sibling', 2020, 70001, \
                 '{{\"collection_id\":700}}', TRUE, '{lp}', FALSE, FALSE, '{ts}', '{ts}')"
            ),
        ];
        execute_all(
            f.db_conn(),
            &rows.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .await;
        let user_id = f.user(Role::User).await;
        let user = principal(user_id, Role::User, Restrictions::default());
        let prepared = f
            .hooks
            .prepare_media_add(&user, "movie", Some(60), None)
            .await
            .unwrap();
        assert_eq!(prepared.title, "Franchise Movie");
        assert_eq!(
            prepared.defaults.library_path_id,
            Some(lp.to_string()),
            "{backend:?}"
        );
    }
}
