//! `/api/v1/library` through the full app on every backend: auth gating,
//! the listing and counts shapes, and the `downloads` slice's activity hook
//! wired through `Services`. The listing rules are tested on the service in
//! `mydia-library`; here because signing in needs `accounts` and the hook
//! needs `downloads`.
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
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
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

impl App {
    async fn new(backend: mydia_db::Backend, extra_env: &[(&str, &str)]) -> App {
        let test_db = TestDb::migrated(backend).await;
        let mut env = HashMap::from([
            // No p2p node in tests (Elixir's `start_remote_access: false`).
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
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
            clock: clock.clone(),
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
        self.restricted_session(username, role, None).await
    }

    /// A signed-in user limited to `categories` when given.
    async fn restricted_session(
        &self,
        username: &str,
        role: Role,
        categories: Option<&[&str]>,
    ) -> String {
        let accounts = Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        );
        let user = accounts
            .create_user(NewUser {
                username: username.to_owned(),
                email: format!("{username}@example.com"),
                display_name: None,
                role,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap();
        if let Some(categories) = categories {
            accounts
                .set_restrictions(
                    user.id,
                    categories.iter().map(|c| (*c).to_owned()).collect(),
                    None,
                )
                .await
                .unwrap();
        }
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
}

const TS: &str = "2026-08-18T21:01:36Z";

async fn movie(db: &mydia_db::Db, title: &str, metadata: Option<&str>) -> Uuid {
    let id = Uuid::new_v4();
    let metadata = metadata.map_or_else(|| "NULL".to_owned(), |m| format!("'{m}'"));
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, category, content_rating_age, metadata, inserted_at, updated_at) \
             VALUES ('{id}', 'movie', '{title}', 2020, TRUE, 'movie', 12, {metadata}, '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

#[tokio::test]
async fn library_api_lists_counts_and_uses_the_download_hook() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        let grabbing = movie(
            &db,
            "Grabbing",
            Some(r#"{"poster_path":"/p.jpg","vote_average":7.5}"#),
        )
        .await;
        movie(&db, "Another", None).await;
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
                 VALUES ('{}', 'tv_show', 'Show', '{TS}', '{TS}')",
                Uuid::new_v4()
            )],
        )
        .await;
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO downloads (id, media_item_id, title, inserted_at, updated_at) \
                 VALUES ('{}', '{grabbing}', 'Release', '{TS}', '{TS}')",
                Uuid::new_v4()
            )],
        )
        .await;

        let (status, body, _) = app
            .call("GET", "/api/v1/library/items?type=movie", None, "")
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{backend:?}");
        assert_eq!(body["error"], "Unauthorized");
        let (status, _, _) = app.call("GET", "/api/v1/library/counts", None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let user = app.session("viewer", Role::Readonly).await;
        let (status, body, _) = app.call("GET", "/api/v1/library/counts", None, &user).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"movies": 2, "tv_shows": 1}));

        let (status, body, _) = app
            .call(
                "GET",
                "/api/v1/library/items?type=movie&sort=bogus&progress=nope&limit=1",
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["total"], 2, "{backend:?}");
        assert_eq!(body["rows"].as_array().unwrap().len(), 1);
        assert_eq!(body["rows"][0]["title"], "Another");
        assert_eq!(body["letter_offsets"], json!({"a": 0, "g": 1}));
        assert_eq!(body["description_match_start"], Value::Null);

        let (status, body, _) = app
            .call(
                "GET",
                "/api/v1/library/items?type=movie&progress=downloading",
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let row = &body["rows"][0];
        assert_eq!(body["total"], 1, "{backend:?} {body}");
        assert_eq!(row["id"], grabbing.to_string());
        assert_eq!(
            row["status"],
            json!({"state": "downloading", "monitored": true})
        );
        assert_eq!(row["poster_path"], "/p.jpg");
        assert_eq!(row["year"], 2020);
        assert_eq!(row["category"], "movie");
        assert_eq!(row["resolutions"], json!([]));
        assert_eq!(row["total_size"], 0);
        assert_eq!(row["episode_count"], Value::Null);
        assert_eq!(row["added_at"], "2026-08-18T21:01:36Z");

        let (status, body, _) = app
            .call(
                "GET",
                "/api/v1/library/items?type=tv_show&monitored=true",
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["total"], 1);
        assert_eq!(
            body["rows"][0]["episode_count"],
            json!({"downloaded": 0, "expected": 0})
        );

        let (status, _, _) = app.call("GET", "/api/v1/library/items", None, &user).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "type is required");
    }
}

#[tokio::test]
async fn legacy_media_show_404_body() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        let film = movie(&db, "Film", Some(r#"{"poster_path":"/p.jpg"}"#)).await;
        let path = format!("/api/v1/media/{film}");

        let (status, body, _) = app.call("GET", &path, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{backend:?}");
        assert_eq!(body["error"], "Unauthorized");

        let user = app.session("viewer", Role::Readonly).await;
        let (status, body, _) = app.call("GET", &path, None, &user).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["id"], film.to_string());
        assert_eq!(
            body["data"]["poster_url"],
            "https://image.tmdb.org/t/p/w500/p.jpg"
        );
        assert_eq!(body["data"]["episodes"], json!([]));

        let missing = format!("/api/v1/media/{}", Uuid::new_v4());
        for path in [missing.as_str(), "/api/v1/media/not-a-uuid"] {
            let (status, body, _) = app.call("GET", path, None, &user).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
            assert_eq!(body, json!({"error": "Media item not found"}));
        }

        let kid = app
            .restricted_session("kid", Role::User, Some(&["anime_movie"]))
            .await;
        let (status, body, _) = app.call("GET", &path, None, &kid).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, json!({"error": "Media item not found"}));
    }
}

#[tokio::test]
async fn library_detail_and_edit_routes() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        let film = movie(&db, "Film", Some(r#"{"overview":"O"}"#)).await;
        let show = Uuid::new_v4();
        let ep = Uuid::new_v4();
        execute_all(
            &db,
            &[
                &format!(
                    "INSERT INTO media_items (id, type, title, category, monitored, inserted_at, updated_at) \
                     VALUES ('{show}', 'tv_show', 'Show', 'tv_show', TRUE, '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO episodes (id, media_item_id, season_number, episode_number, air_date, monitored, inserted_at, updated_at) \
                     VALUES ('{ep}', '{show}', 1, 1, '2020-01-01', TRUE, '{TS}', '{TS}')"
                ),
            ],
        )
        .await;
        let item = format!("/api/v1/library/items/{film}");

        let (status, _, _) = app.call("GET", &item, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let viewer = app.session("viewer", Role::Readonly).await;
        let (status, body, _) = app.call("GET", &item, None, &viewer).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["title"], "Film");
        assert_eq!(body["type"], "movie");
        assert_eq!(body["overview"], "O");
        assert_eq!(body["seasons"], json!([]));
        let (status, body, _) = app
            .call("PATCH", &item, Some(json!({"monitored": false})), &viewer)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(
            body,
            json!({"error": "Forbidden", "message": "You do not have permission to access this resource"})
        );
        let (status, _, _) = app
            .call("GET", "/api/v1/library/items/nope", None, &viewer)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let editor = app.session("editor", Role::User).await;
        let mut events = app.state.events.subscribe::<mydia_library::ItemUpdated>();
        let (status, body, _) = app
            .call(
                "PATCH",
                &item,
                Some(json!({"monitored": false, "category": "anime_movie"})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["monitored"], false);
        assert_eq!(body["category"], "anime_movie");
        assert_eq!(body["category_override"], true);
        assert_eq!(events.try_recv().unwrap().id, film);
        let (status, body, _) = app
            .call("PATCH", &item, Some(json!({"category": "music"})), &editor)
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, body, _) = app
            .call("POST", &format!("{item}/category/reset"), None, &editor)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["category_override"], false);
        assert_eq!(body["category"], "anime_movie");

        let (status, body, _) = app
            .call(
                "POST",
                &format!("/api/v1/library/items/{show}/episode-monitoring"),
                Some(json!({"preset": "none"})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"updated": 1}));
        let (status, body, _) = app
            .call(
                "POST",
                &format!("/api/v1/library/items/{show}/seasons/1/monitoring"),
                Some(json!({"monitored": true})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"updated": 1}));
        let (status, body, _) = app
            .call(
                "PATCH",
                &format!("/api/v1/library/episodes/{ep}"),
                Some(json!({"monitored": false})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let (_, body, _) = app
            .call(
                "GET",
                &format!("/api/v1/library/items/{show}"),
                None,
                &editor,
            )
            .await;
        assert_eq!(body["seasons"][0]["episodes"][0]["monitored"], false);
        assert_eq!(body["seasons"][0]["episodes"][0]["status"], "missing");

        // A restricted editor: hidden items are not found, the batch skips them.
        let kid = app
            .restricted_session("kid", Role::User, Some(&["tv_show"]))
            .await;
        let (status, _, _) = app.call("GET", &item, None, &kid).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = app
            .call("PATCH", &item, Some(json!({"monitored": true})), &kid)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, body, _) = app
            .call(
                "POST",
                "/api/v1/library/items/batch/monitored",
                Some(json!({"ids": [film, show], "monitored": false})),
                &kid,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"updated": 1}));

        // Like Elixir, a restricted editor may move a visible item to a
        // category they cannot see; the item is then hidden, so the change
        // answers 204 instead of the item.
        let show_path = format!("/api/v1/library/items/{show}");
        let (status, body, _) = app
            .call(
                "PATCH",
                &show_path,
                Some(json!({"category": "anime_series"})),
                &kid,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let (status, _, _) = app.call("GET", &show_path, None, &kid).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, body, _) = app.call("GET", &show_path, None, &editor).await;
        assert_eq!(body["category"], "anime_series");
    }
}
