//! `/api/v1/collections` through the full app on every backend: CRUD of
//! manual and smart collections, the rules preview, sections and the
//! `SectionExclusions` hook that hides an exclusive section's items from
//! `/api/v1/library`. Rule semantics are tested on the service in
//! `mydia-collections`.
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
                email: Some(format!("{username}@example.com")),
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

async fn item(
    db: &mydia_db::Db,
    kind: &str,
    title: &str,
    year: i32,
    category: &str,
    genres: &str,
) -> Uuid {
    let id = Uuid::new_v4();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, category, metadata, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', {year}, TRUE, '{category}', \
             '{{\"genres\":{genres},\"poster_path\":\"/{year}.jpg\"}}', '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

fn titles(v: &Value, key: &str) -> Vec<String> {
    assert!(v.is_array(), "{v}");
    v.as_array()
        .unwrap()
        .iter()
        .map(|i| i[key].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn collections_api_crud_items_and_preview() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        let arrival = item(&db, "movie", "Arrival", 2016, "movie", r#"["Drama"]"#).await;
        let blade = item(&db, "movie", "Blade", 1998, "movie", r#"["Action"]"#).await;
        item(&db, "tv_show", "Dark", 2017, "tv_show", r#"["Drama"]"#).await;

        let (status, _, _) = app.call("GET", "/api/v1/collections", None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let user = app.session("viewer", Role::User).await;
        let (status, body, _) = app
            .call(
                "POST",
                "/api/v1/collections",
                Some(json!({"name": "Mine", "visibility": "shared"})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

        let (status, body, _) = app
            .call(
                "POST",
                "/api/v1/collections",
                Some(json!({"name": ""})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

        let (status, manual, _) = app
            .call(
                "POST",
                "/api/v1/collections",
                Some(json!({"name": "Mine"})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{manual}");
        assert_eq!(manual["type"], "manual");
        assert_eq!(manual["owned"], true);
        let id = manual["id"].as_str().unwrap().to_owned();

        let (status, body, _) = app
            .call(
                "POST",
                &format!("/api/v1/collections/{id}/items"),
                Some(json!({"media_item_ids": [blade, arrival, blade]})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["added"], 2);
        let (_, body, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/{id}/items"),
                None,
                &user,
            )
            .await;
        assert_eq!(titles(&body["items"], "title"), ["Blade", "Arrival"]);
        assert_eq!(body["total"], 2);

        let (status, _, _) = app
            .call(
                "PUT",
                &format!("/api/v1/collections/{id}/items/order"),
                Some(json!({"media_item_ids": [arrival, blade]})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, _) = app
            .call(
                "DELETE",
                &format!("/api/v1/collections/{id}/items/{blade}"),
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, body, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/{id}/items"),
                None,
                &user,
            )
            .await;
        assert_eq!(titles(&body["items"], "title"), ["Arrival"]);
        let (_, body, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/for-item/{arrival}"),
                None,
                &user,
            )
            .await;
        assert_eq!(titles(&body, "name"), ["Mine"]);

        // The heart: on, then off; a hidden or unknown item is not found.
        let heart = format!("/api/v1/collections/favorites/{arrival}/toggle");
        for favorite in [true, false] {
            let (status, body, _) = app.call("POST", &heart, None, &user).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body, json!({"favorite": favorite}));
        }
        let (status, _, _) = app
            .call(
                "POST",
                "/api/v1/collections/favorites/nope/toggle",
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Smart: the editor's form, the preview and the listing.
        let rules = json!({
            "match_type": "all",
            "conditions": [{"field": "metadata.genres", "operator": "contains", "value": "Drama"}],
            "sort_field": "title", "sort_direction": "desc", "limit": ""
        });
        let (status, body, _) = app
            .call(
                "POST",
                "/api/v1/collections/rules/preview",
                Some(rules.clone()),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["errors"], json!([]));
        assert_eq!(body["count"], 2);
        assert_eq!(titles(&body["items"], "title"), ["Dark", "Arrival"]);

        let (status, body, _) = app
            .call(
                "POST",
                "/api/v1/collections/rules/preview",
                Some(json!({"conditions": [{"field": "year", "operator": "gt", "value": "soon"}]})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["count"], 0);
        assert!(!body["errors"].as_array().unwrap().is_empty(), "{body}");

        let (status, smart, _) = app
            .call(
                "POST",
                "/api/v1/collections",
                Some(json!({"name": "Dramas", "type": "smart", "rules": rules})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{smart}");
        assert_eq!(smart["item_count"], 2);
        assert_eq!(smart["exclusive_eligible"], true);
        let sid = smart["id"].as_str().unwrap().to_owned();
        let (_, body, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/{sid}/items?limit=1&offset=1"),
                None,
                &user,
            )
            .await;
        assert_eq!(titles(&body["items"], "title"), ["Arrival"]);
        assert_eq!(body["total"], 2);
        let (status, body, _) = app
            .call(
                "POST",
                &format!("/api/v1/collections/{sid}/items"),
                Some(json!({"media_item_ids": [blade]})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

        let (_, list, _) = app
            .call("GET", "/api/v1/collections?type=smart", None, &user)
            .await;
        assert_eq!(titles(&list, "name"), ["Dramas"]);

        // Another user sees neither private collection.
        let other = app.session("other", Role::User).await;
        let (status, _, _) = app
            .call("GET", &format!("/api/v1/collections/{id}"), None, &other)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = app
            .call("DELETE", &format!("/api/v1/collections/{id}"), None, &other)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = app
            .call("GET", "/api/v1/collections/not-a-uuid", None, &other)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, body, _) = app
            .call(
                "PATCH",
                &format!("/api/v1/collections/{id}"),
                Some(json!({"name": "Renamed"})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["name"], "Renamed");
        let (status, _, _) = app
            .call("DELETE", &format!("/api/v1/collections/{id}"), None, &user)
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
}

#[tokio::test]
async fn exclusive_sections_hide_items_from_the_library() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        item(&db, "movie", "Arrival", 2016, "movie", "[]").await;
        item(&db, "movie", "Akira", 1988, "anime_movie", "[]").await;
        item(&db, "tv_show", "Bebop", 1998, "anime_series", "[]").await;
        item(&db, "tv_show", "Dark", 2017, "tv_show", "[]").await;

        let user = app.session("viewer", Role::User).await;
        let (_, presets, _) = app
            .call("GET", "/api/v1/collections/sections/presets", None, &user)
            .await;
        assert!(
            titles(&presets, "key").contains(&"anime".to_owned()),
            "{presets}"
        );

        let (status, section, _) = app
            .call(
                "POST",
                "/api/v1/collections/sections",
                Some(json!({"preset": "anime"})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{section}");
        assert_eq!(section["pinned"], true);
        let id = section["id"].as_str().unwrap().to_owned();
        // Adding it again returns the same section.
        let (_, again, _) = app
            .call(
                "POST",
                "/api/v1/collections/sections",
                Some(json!({"preset": "anime"})),
                &user,
            )
            .await;
        assert_eq!(again["id"], section["id"]);

        let (_, sections, _) = app
            .call("GET", "/api/v1/collections/sections", None, &user)
            .await;
        assert_eq!(sections.as_array().unwrap().len(), 1, "{sections}");
        assert_eq!(sections[0]["count"], 2);

        // A search over the whole library still finds what the section claims,
        // within what the account may see.
        let search = |include| {
            format!("/api/v1/library/items?type=tv_show&q=bebop&include_claimed={include}")
        };
        for (include, expected) in [("false", vec![]), ("true", vec!["Bebop".to_owned()])] {
            let (status, page, _) = app.call("GET", &search(include), None, &user).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            assert_eq!(titles(&page["rows"], "title"), expected);
        }

        let (_, page, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/sections/{id}/items"),
                None,
                &user,
            )
            .await;
        assert_eq!(page["total"], 2, "{page}");

        let exclusive = section["exclusive"].as_bool().unwrap();
        if !exclusive {
            let (status, body, _) = app
                .call(
                    "PATCH",
                    &format!("/api/v1/collections/sections/{id}"),
                    Some(json!({"name": "Anime", "sidebar_icon": section["sidebar_icon"], "exclusive": true})),
                    &user,
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["exclusive"], true, "{body}");
        }

        let (_, counts, _) = app.call("GET", "/api/v1/library/counts", None, &user).await;
        assert_eq!(counts, json!({"movies": 1, "tv_shows": 1}));
        let (_, movies, _) = app
            .call("GET", "/api/v1/library/items?type=movie", None, &user)
            .await;
        assert_eq!(titles(&movies["rows"], "title"), ["Arrival"]);
        // The section's own page still lists its items.
        let (_, page, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/sections/{id}/items"),
                None,
                &user,
            )
            .await;
        assert_eq!(page["total"], 2, "{page}");

        // Another user's library is untouched.
        let other = app.session("other", Role::User).await;
        let (_, counts, _) = app
            .call("GET", "/api/v1/library/counts", None, &other)
            .await;
        assert_eq!(counts, json!({"movies": 2, "tv_shows": 2}));

        // Unpinning gives the items back.
        let (status, _, _) = app
            .call(
                "DELETE",
                &format!("/api/v1/collections/{id}/pin"),
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let (_, counts, _) = app.call("GET", "/api/v1/library/counts", None, &user).await;
        assert_eq!(counts, json!({"movies": 2, "tv_shows": 2}));
        let (status, _, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/sections/{id}"),
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
    }
}

#[tokio::test]
async fn smart_space_lists_upcoming_and_manages_keeps() {
    for backend in backends() {
        let app = App::new(backend, &[("SMART_SPACE_ENABLED", "true")]).await;
        let db = app.state.db.clone();
        let admin = app.session("admin", Role::Admin).await;
        let viewer = app.session("viewer", Role::Readonly).await;
        let (status, _, _) = app
            .call("GET", "/api/v1/collections/smart-space", None, &viewer)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let show = item(&db, "tv_show", "Dark", 2017, "tv_show", "[]").await;
        let movie = item(&db, "movie", "Arrival", 2016, "movie", "[]").await;
        let ep = Uuid::new_v4();
        let file = Uuid::new_v4();
        let user: String = {
            use sea_orm::{ConnectionTrait as _, Statement};
            let conn = db.conn();
            let row = conn
                .query_one_raw(Statement::from_string(
                    conn.get_database_backend(),
                    "SELECT CAST(id AS TEXT) AS id FROM users WHERE username = 'viewer'".to_owned(),
                ))
                .await
                .unwrap()
                .unwrap();
            row.try_get::<String>("", "id").unwrap()
        };
        execute_all(
            &db,
            &[
                &format!(
                    "INSERT INTO episodes (id, media_item_id, season_number, episode_number, air_date, monitored, inserted_at, updated_at) \
                     VALUES ('{ep}', '{show}', 1, 1, '2026-01-01', TRUE, '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO media_files (id, episode_id, path, size, inserted_at, updated_at) \
                     VALUES ('{file}', '{ep}', '/tv/dark/s01e01.mkv', 1000, '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO playback_progress (id, user_id, episode_id, position_seconds, duration_seconds, \
                     completion_percentage, watched, last_watched_at, inserted_at, updated_at) \
                     VALUES ('{}', '{user}', '{ep}', 100, 100, 100.0, TRUE, '{TS}', '{TS}', '{TS}')",
                    Uuid::new_v4()
                ),
            ],
        )
        .await;

        let (status, body, _) = app
            .call("GET", "/api/v1/collections/smart-space", None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["enabled"], true);
        assert_eq!(body["last_run_at"], Value::Null);
        assert_eq!(body["bytes_due"], 1000, "{backend:?} {body}");
        assert_eq!(body["upcoming"][0]["title"], "Dark");
        assert_eq!(body["upcoming"][0]["unit"], "season");
        assert_eq!(body["upcoming"][0]["season_number"], 1);
        assert_eq!(body["keeps"], json!([]));

        // A movie is not a valid target.
        let (status, body, _) = app
            .call(
                "POST",
                "/api/v1/collections/smart-space/keeps",
                Some(json!({"media_item_id": movie, "unit": "show"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, keep, _) = app
            .call(
                "POST",
                "/api/v1/collections/smart-space/keeps",
                Some(json!({"media_item_id": show, "unit": "season", "season_number": 1})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{keep}");
        assert_eq!(keep["title"], "Dark");
        let (_, again, _) = app
            .call(
                "POST",
                "/api/v1/collections/smart-space/keeps",
                Some(json!({"media_item_id": show, "unit": "season", "season_number": 1})),
                &admin,
            )
            .await;
        assert_eq!(again["id"], keep["id"]);
        let (_, body, _) = app
            .call("GET", "/api/v1/collections/smart-space", None, &admin)
            .await;
        assert_eq!(body["upcoming"], json!([]), "{body}");
        assert_eq!(body["keeps"].as_array().unwrap().len(), 1);

        let (status, _, _) = app
            .call(
                "DELETE",
                &format!(
                    "/api/v1/collections/smart-space/keeps/{}",
                    keep["id"].as_str().unwrap()
                ),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        // An editor who may not see the show can neither read nor change it.
        let kid = app
            .restricted_session("kid", Role::User, Some(&["movie"]))
            .await;
        let show_url = format!("/api/v1/collections/smart-space/shows/{show}");
        for (method, url, body, expected) in [
            ("GET", show_url.clone(), None, StatusCode::NOT_FOUND),
            (
                "PUT",
                format!("{show_url}/override"),
                Some(json!({"mode": "off"})),
                StatusCode::NOT_FOUND,
            ),
            (
                "POST",
                "/api/v1/collections/smart-space/keeps".to_owned(),
                Some(json!({"media_item_id": show, "unit": "show"})),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let (status, body, _) = app.call(method, &url, body, &kid).await;
            assert_eq!(status, expected, "{method} {url}: {body}");
        }

        // A show override turns it off for this show.
        let (status, body, _) = app
            .call(
                "PUT",
                &format!("/api/v1/collections/smart-space/shows/{show}/override"),
                Some(json!({"mode": "custom"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, body, _) = app
            .call(
                "PUT",
                &format!("/api/v1/collections/smart-space/shows/{show}/override"),
                Some(json!({"mode": "off"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["mode"], "off");
        let (_, body, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/smart-space/shows/{show}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(body["rule"], Value::Null, "{body}");
        assert_eq!(body["override"]["mode"], "off");
        let (_, body, _) = app
            .call("GET", "/api/v1/collections/smart-space", None, &admin)
            .await;
        assert_eq!(body["upcoming"], json!([]));
        let (status, body, _) = app
            .call(
                "PUT",
                &format!("/api/v1/collections/smart-space/shows/{show}/override"),
                Some(json!({"mode": "inherit"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, Value::Null);
        let (_, body, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/smart-space/shows/{show}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(body["rule"], json!({"unit": "season", "grace_days": 7}));
        assert_eq!(body["due"].as_array().unwrap().len(), 1);

        // A custom override, then a partial update of it: Elixir casts the
        // attrs onto the existing row (`Override.changeset/2`), so the stored
        // unit is kept and only the grace changes (GAP-32).
        let override_url = format!("/api/v1/collections/smart-space/shows/{show}/override");
        let (status, body, _) = app
            .call(
                "PUT",
                &override_url,
                Some(json!({"mode": "custom", "unit": "episode", "grace_days": 3})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["mode"], "custom", "{body}");
        assert_eq!(body["unit"], "episode", "{body}");
        assert_eq!(body["grace_days"], 3, "{body}");

        let (status, body, _) = app
            .call(
                "PUT",
                &override_url,
                Some(json!({"mode": "custom", "grace_days": 14})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["mode"], "custom", "{body}");
        assert_eq!(body["unit"], "episode", "{body}");
        assert_eq!(body["grace_days"], 14, "{body}");
        let (_, body, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/smart-space/shows/{show}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(body["override"]["unit"], "episode", "{body}");
        assert_eq!(body["override"]["grace_days"], 14, "{body}");
        assert_eq!(
            body["rule"],
            json!({"unit": "episode", "grace_days": 14}),
            "{body}"
        );

        // Only the unit sent: the stored grace is kept.
        let (status, body, _) = app
            .call(
                "PUT",
                &override_url,
                Some(json!({"mode": "custom", "unit": "season"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["mode"], "custom", "{body}");
        assert_eq!(body["unit"], "season", "{body}");
        assert_eq!(body["grace_days"], 14, "{body}");
        let (status, body, _) = app
            .call(
                "PUT",
                &override_url,
                Some(json!({"mode": "inherit"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, Value::Null);
    }
}

/// Play All (`Collections.get_playable_items/3`): a movie with its best file
/// and a show's episodes by season and number; items without a file drop out.
#[tokio::test]
async fn playable_lists_best_files_for_play_all() {
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let db = app.state.db.clone();
        let arrival = item(&db, "movie", "Arrival", 2016, "movie", "[]").await;
        let blade = item(&db, "movie", "Blade", 1998, "movie", "[]").await;
        let dark = item(&db, "tv_show", "Dark", 2017, "tv_show", "[]").await;
        let (ep1, ep2, ep3) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (low, high) = (Uuid::new_v4(), Uuid::new_v4());
        let (f1, f2) = (Uuid::new_v4(), Uuid::new_v4());
        let mut sql = vec![
            format!(
                "INSERT INTO media_files (id, media_item_id, relative_path, resolution, inserted_at, updated_at) \
                 VALUES ('{low}', '{arrival}', 'a-720.mkv', '720p', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, relative_path, resolution, inserted_at, updated_at) \
                 VALUES ('{high}', '{arrival}', 'a-1080.mkv', '1080p', '{TS}', '{TS}')"
            ),
        ];
        for (ep, n, title) in [(ep1, 1, "'Secrets'"), (ep2, 2, "NULL"), (ep3, 3, "'Lies'")] {
            sql.push(format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, monitored, inserted_at, updated_at) \
                 VALUES ('{ep}', '{dark}', 1, {n}, {title}, TRUE, '{TS}', '{TS}')"
            ));
        }
        for (file, ep) in [(f1, ep1), (f2, ep2)] {
            sql.push(format!(
                "INSERT INTO media_files (id, episode_id, relative_path, inserted_at, updated_at) \
                 VALUES ('{file}', '{ep}', '{file}.mkv', '{TS}', '{TS}')"
            ));
        }
        let sql: Vec<&str> = sql.iter().map(String::as_str).collect();
        execute_all(&db, &sql).await;

        let user = app.session("viewer", Role::User).await;
        let (_, made, _) = app
            .call(
                "POST",
                "/api/v1/collections",
                Some(json!({"name": "Mine"})),
                &user,
            )
            .await;
        let id = made["id"].as_str().unwrap().to_owned();
        let (status, body, _) = app
            .call(
                "PUT",
                &format!("/api/v1/collections/{id}/items/order"),
                Some(json!({"media_item_ids": []})),
                &user,
            )
            .await;
        assert!(status.is_success(), "{backend:?} {body}");
        let (status, body, _) = app
            .call(
                "POST",
                &format!("/api/v1/collections/{id}/items"),
                Some(json!({"media_item_ids": [dark, blade, arrival]})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let (status, body, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/{id}/playable"),
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 3, "{body}");
        assert_eq!(items[0]["type"], "episode");
        assert_eq!(items[0]["id"], ep1.to_string());
        assert_eq!(items[0]["file_id"], f1.to_string());
        assert_eq!(items[0]["title"], "Dark - S01E01 - Secrets");
        assert_eq!(items[1]["title"], "Dark - S01E02");
        // Blade has no file; Arrival plays its better file.
        assert_eq!(items[2]["type"], "movie");
        assert_eq!(items[2]["id"], arrival.to_string());
        assert_eq!(items[2]["file_id"], high.to_string());

        let (status, _, _) = app
            .call(
                "GET",
                &format!("/api/v1/collections/{}/playable", Uuid::new_v4()),
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
