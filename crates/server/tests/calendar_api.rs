//! The calendar REST routes, `/api/v1/library/home` and the iCal feed at
//! `/calendar/feed/{token}` through the full app on every backend. Here
//! because feed tokens and signing in belong to `accounts`.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::panic,
    clippy::case_sensitive_file_extension_comparisons,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode, header};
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
const TS: &str = "2026-08-18T21:01:36Z";

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

impl App {
    async fn new(backend: mydia_db::Backend) -> App {
        Self::with_env(backend, &[]).await
    }

    async fn with_env(backend: mydia_db::Backend, extra_env: &[(&str, &str)]) -> App {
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
            ("URL_SCHEME".to_owned(), "https".to_owned()),
            ("URL_HOST".to_owned(), "media.example".to_owned()),
        ]);
        for (key, value) in extra_env {
            env.insert((*key).to_owned(), (*value).to_owned());
        }
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        // 2027-01-15T08:00:00Z.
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

    async fn request(&self, method: &str, path: &str, cookie: &str, ip: [u8; 4]) -> Reply {
        self.request_with(method, path, cookie, ip, &[]).await
    }

    /// Like [`App::request`], with extra request headers.
    async fn request_with(
        &self,
        method: &str,
        path: &str,
        cookie: &str,
        ip: [u8; 4],
        headers: &[(&str, &str)],
    ) -> Reply {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("x-mydia-csrf", "1")
            .header(header::COOKIE, cookie);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let mut req = builder.body(Body::empty()).unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from((ip, 40000))));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        Reply {
            status,
            headers,
            body: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    async fn get(&self, path: &str, cookie: &str) -> Reply {
        self.request("GET", path, cookie, [127, 0, 0, 1]).await
    }

    /// A signed-in user, limited to `categories` when given.
    async fn session(&self, username: &str, role: Role, categories: Option<&[&str]>) -> String {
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
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/accounts/session")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"username": username, "password": "password1"}).to_string(),
            ))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        res.headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with("mydia_session="))
            .and_then(|c| c.split(';').next())
            .unwrap()
            .to_owned()
    }

    /// The path of a new feed URL for the signed-in user.
    async fn feed_path(&self, cookie: &str) -> String {
        let reply = self
            .request(
                "POST",
                "/api/v1/accounts/me/calendar-feed",
                cookie,
                [127, 0, 0, 1],
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let url = reply.json()["url"].as_str().unwrap().to_owned();
        url.strip_prefix("https://media.example")
            .unwrap_or_else(|| panic!("{url}"))
            .to_owned()
    }
}

async fn show(db: &mydia_db::Db, title: &str, category: Option<&str>) -> Uuid {
    let id = Uuid::new_v4();
    let category = category.map_or_else(|| "NULL".to_owned(), |c| format!("'{c}'"));
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, monitored, category, inserted_at, updated_at) \
             VALUES ('{id}', 'tv_show', '{title}', TRUE, {category}, '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

async fn episode(db: &mydia_db::Db, show: Uuid, n: i32, air_date: &str) -> Uuid {
    let id = Uuid::new_v4();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, air_date, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', 1, {n}, 'Episode {n}', '{air_date}', TRUE, '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

#[tokio::test]
async fn restricted_user_calendar_and_feed_hide_items() {
    for backend in backends() {
        let app = App::new(backend).await;
        let db = app.state.db.clone();
        let visible = show(&db, "Visible", Some("tv_show")).await;
        let hidden = show(&db, "Hidden", None).await;
        let seen = episode(&db, visible, 1, "2027-01-10").await;
        episode(&db, hidden, 1, "2027-01-10").await;

        let restricted = app.session("kid", Role::User, Some(&["tv_show"])).await;
        let admin = app.session("boss", Role::Admin, None).await;

        // REST calendar.
        let path = "/api/v1/library/calendar?from=2027-01-01&to=2027-01-31";
        let reply = app.get(path, "").await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        let reply = app.get(path, &restricted).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let body = reply.json();
        let entries = body.as_array().unwrap();
        assert_eq!(entries.len(), 1, "{backend:?} {body}");
        assert_eq!(entries[0]["id"], seen.to_string());
        assert_eq!(entries[0]["type"], "episode");
        assert_eq!(entries[0]["media_item_type"], "tv_show");
        assert_eq!(entries[0]["air_date"], "2027-01-10");
        assert_eq!(entries[0]["status"], "missing");
        let reply = app.get(path, &admin).await;
        assert_eq!(reply.json().as_array().unwrap().len(), 2, "{backend:?}");
        let reply = app
            .get(&format!("{path}&type=movie&monitored=true"), &admin)
            .await;
        assert_eq!(reply.json(), json!([]), "{backend:?}");

        // The range is checked.
        for bad in [
            "from=2027-01-01&to=2027-03-05",
            "from=2027-01-31&to=2027-01-01",
            "from=nope&to=2027-01-01",
            "to=2027-01-01",
        ] {
            let reply = app
                .get(&format!("/api/v1/library/calendar?{bad}"), &admin)
                .await;
            assert_eq!(
                reply.status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{bad}: {}",
                reply.body
            );
        }
        let reply = app
            .get(
                "/api/v1/library/calendar?from=2027-01-01&to=2027-03-04",
                &admin,
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "62 days: {}", reply.body);

        // Missing list.
        let reply = app
            .get("/api/v1/library/calendar/missing", &restricted)
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let body = reply.json();
        assert_eq!(body["total"], 1, "{backend:?} {body}");
        assert_eq!(body["entries"][0]["media_item_title"], "Visible");

        // Home.
        let reply = app.get("/api/v1/library/home", &restricted).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let body = reply.json();
        assert_eq!(body["stats"]["tv_shows"], 1, "{backend:?} {body}");
        assert_eq!(body["episodes_recent"].as_array().unwrap().len(), 1);
        assert_eq!(body["recently_added"], json!([]));

        // The feed, with no cookie.
        let feed = app.feed_path(&restricted).await;
        assert!(feed.starts_with("/calendar/feed/") && feed.ends_with(".ics"));
        let reply = app.get(&feed, "").await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?} {}", reply.body);
        assert_eq!(
            reply.headers[header::CONTENT_TYPE],
            "text/calendar; charset=utf-8"
        );
        assert_eq!(reply.headers[header::CACHE_CONTROL], "private, max-age=900");
        let body = &reply.body;
        assert!(body.starts_with("BEGIN:VCALENDAR\r\n"), "{body}");
        assert!(
            body.contains(&format!(
                "UID:mydia-episode-{seen}@media.example\r\nDTSTAMP:20270115T080000Z\r\n\
                 DTSTART;VALUE=DATE:20270110\r\nDTEND;VALUE=DATE:20270111\r\n\
                 SUMMARY:Visible · S01E01 · Episode 1\r\nDESCRIPTION:Missing\r\n\
                 URL:https://media.example/media/{visible}\r\n"
            )),
            "{body}"
        );
        assert!(!body.contains("Hidden"), "{body}");
        assert_eq!(body.matches("BEGIN:VEVENT").count(), 1);
        // Without the `.ics` suffix too.
        let reply = app.get(feed.trim_end_matches(".ics"), "").await;
        assert_eq!(reply.status, StatusCode::OK);

        let admin_feed = app.feed_path(&admin).await;
        let reply = app.get(&admin_feed, "").await;
        assert_eq!(reply.body.matches("BEGIN:VEVENT").count(), 2, "{backend:?}");
    }
}

/// Generate in a tab opened before the feed was turned on elsewhere must not
/// revoke the link in use (`CalendarFeeds.create/1`); only a POST does.
#[tokio::test]
async fn creating_a_feed_keeps_an_existing_link() {
    const PATH: &str = "/api/v1/accounts/me/calendar-feed";
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.session("feeduser", Role::Admin, None).await;
        let ip = [127, 0, 0, 1];

        let first = app.request("PUT", PATH, &user, ip).await;
        assert_eq!(first.status, StatusCode::OK, "{}", first.body);
        let url = first.json()["url"].as_str().unwrap().to_owned();
        let feed = url.strip_prefix("https://media.example").unwrap();

        let again = app.request("PUT", PATH, &user, ip).await;
        assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);
        assert_eq!(app.get(feed, "").await.status, StatusCode::OK);

        let rotated = app.feed_path(&user).await;
        assert_eq!(app.get(feed, "").await.status, StatusCode::NOT_FOUND);
        assert_eq!(app.get(&rotated, "").await.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn feed_bad_token_404_then_429() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.session("viewer", Role::Readonly, None).await;
        let feed = app.feed_path(&user).await;
        let bad_ip = [10, 0, 0, 1];
        for n in 0..10 {
            let reply = app
                .request("GET", &format!("/calendar/feed/bogus{n}.ics"), "", bad_ip)
                .await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{backend:?} #{n}");
            assert_eq!(reply.body, "");
        }
        let reply = app
            .request("GET", "/calendar/feed/bogus.ics", "", bad_ip)
            .await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS, "{backend:?}");
        assert_eq!(reply.body, "");
        // Another address is not limited.
        let reply = app
            .request("GET", "/calendar/feed/bogus.ics", "", [10, 0, 0, 2])
            .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        // A valid token is always served, even from the limited address.
        let reply = app.request("GET", &feed, "", bad_ip).await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?}");
        // A revoked token is not found.
        let reply = app
            .request(
                "DELETE",
                "/api/v1/accounts/me/calendar-feed",
                &user,
                [127, 0, 0, 1],
            )
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        let reply = app.request("GET", &feed, "", [10, 0, 0, 3]).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
}

/// Event `URL`s use the origin the request came in on (Host, then
/// `X-Forwarded-Port` and `X-Forwarded-Proto`, as Elixir's
/// `Plug.RewriteOn`), so LAN subscribers get working links; the `UID` keeps
/// the configured host. Without a `Host` header, the configured origin.
#[tokio::test]
async fn feed_urls_use_the_request_origin() {
    for backend in backends() {
        let app = App::new(backend).await;
        let db = app.state.db.clone();
        let item = show(&db, "Lan", None).await;
        let ep = episode(&db, item, 1, "2027-01-10").await;
        let user = app.session("lan", Role::Admin, None).await;
        let feed = app.feed_path(&user).await;
        let cases: [(&[(&str, &str)], &str); 6] = [
            (&[("host", "192.168.1.5:4000")], "http://192.168.1.5:4000"),
            (&[("host", "mydia.lan")], "http://mydia.lan"),
            (
                &[("host", "mydia.lan"), ("x-forwarded-proto", "https")],
                "https://mydia.lan",
            ),
            (
                &[
                    ("host", "mydia.lan:8080"),
                    ("x-forwarded-proto", "https"),
                    ("x-forwarded-port", "8443"),
                ],
                "https://mydia.lan:8443",
            ),
            (
                &[("host", "[fd00::5]:4000"), ("x-forwarded-proto", "bogus")],
                "http://[fd00::5]:4000",
            ),
            (&[], "https://media.example"),
        ];
        for (headers, origin) in cases {
            let reply = app
                .request_with("GET", &feed, "", [127, 0, 0, 1], headers)
                .await;
            assert_eq!(reply.status, StatusCode::OK, "{backend:?} {headers:?}");
            assert!(
                reply
                    .body
                    .contains(&format!("UID:mydia-episode-{ep}@media.example\r\n")),
                "{backend:?} {headers:?}: {}",
                reply.body
            );
            assert!(
                reply
                    .body
                    .contains(&format!("URL:{origin}/media/{item}\r\n")),
                "{backend:?} {headers:?}: {}",
                reply.body
            );
        }
    }
}

/// A database failure while checking the token is a 500, not the empty 404
/// of an unknown token (Elixir raises), and is not counted as a bad token.
#[tokio::test]
async fn feed_database_error_is_500() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.session("broken", Role::Admin, None).await;
        let feed = app.feed_path(&user).await;
        execute_all(&app.state.db, &["DROP TABLE calendar_feed_tokens"]).await;
        let reply = app.get(&feed, "").await;
        assert_eq!(
            reply.status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{backend:?} {}",
            reply.body
        );
        assert_eq!(
            reply.json(),
            json!({"error": {"code": "internal", "message": "internal error"}}),
            "{backend:?}"
        );
    }
}

/// `media.minimum_availability` (default `released`, `MINIMUM_AVAILABILITY`
/// override) drives the missing list's movie availability gate.
#[tokio::test]
async fn calendar_missing_uses_configured_minimum_availability() {
    for backend in backends() {
        let insert_movie = |db: &mydia_db::Db, title: &str| {
            let title = title.to_owned();
            let db = db.clone();
            async move {
                let id = Uuid::new_v4();
                execute_all(
                    &db,
                    &[&format!(
                        "INSERT INTO media_items (id, type, title, monitored, category, metadata, inserted_at, updated_at) \
                         VALUES ('{id}', 'movie', '{title}', TRUE, 'movie', \
                         '{{\"release_date\":\"2027-01-05\"}}', '{TS}', '{TS}')"
                    )],
                )
                .await;
                id
            }
        };

        // Default `released`: the theatrical + 90 days gate excludes it.
        let app = App::new(backend).await;
        insert_movie(&app.state.db, "Unreleased Film").await;
        let admin = app.session("min-admin", Role::Admin, None).await;
        let reply = app.get("/api/v1/library/calendar/missing", &admin).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        assert_eq!(reply.json()["total"], 0, "{backend:?} {}", reply.body);

        // `MINIMUM_AVAILABILITY=announced` never waits.
        let app = App::with_env(backend, &[("MINIMUM_AVAILABILITY", "announced")]).await;
        let film = insert_movie(&app.state.db, "Announced Film").await;
        let admin = app.session("announced-admin", Role::Admin, None).await;
        let reply = app.get("/api/v1/library/calendar/missing", &admin).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let body = reply.json();
        assert_eq!(body["total"], 1, "{backend:?} {body}");
        assert_eq!(body["entries"][0]["id"], film.to_string());

        // `in_cinemas` waits for the theatrical date (2027-01-05 already past).
        let app = App::with_env(backend, &[("MINIMUM_AVAILABILITY", "in_cinemas")]).await;
        let film = insert_movie(&app.state.db, "In Cinemas Film").await;
        let admin = app.session("cinemas-admin", Role::Admin, None).await;
        let reply = app.get("/api/v1/library/calendar/missing", &admin).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let body = reply.json();
        assert_eq!(body["total"], 1, "{backend:?} {body}");
        assert_eq!(body["entries"][0]["id"], film.to_string());
    }
}
