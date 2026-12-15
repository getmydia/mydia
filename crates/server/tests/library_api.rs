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
        Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        )
        .create_user(NewUser {
            username: username.to_owned(),
            email: format!("{username}@example.com"),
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
