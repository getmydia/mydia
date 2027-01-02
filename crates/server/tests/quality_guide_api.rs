//! `/api/v1/quality/guide` through the full app on every backend: the answers
//! become the default profile, the library is read and compared, and the
//! whole library can be made to follow. The rules themselves are tested in
//! `mydia-quality` (`tests/guide.rs`); here because the files come from
//! `library` and the answers are stored by `settings`.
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
    async fn new(backend: mydia_db::Backend) -> App {
        let test_db = TestDb::migrated(backend).await;
        let env = HashMap::from([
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
        let accounts = Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        );
        accounts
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
}

const TS: &str = "2026-08-18T21:01:36Z";
const GB: i64 = 1024 * 1024 * 1024;

/// A title, with a quality profile of its own when `profile` is set.
async fn title(db: &mydia_db::Db, kind: &str, title: &str, profile: Option<&str>) -> Uuid {
    let id = Uuid::new_v4();
    let profile = profile.map_or_else(|| "NULL".to_owned(), |id| format!("'{id}'"));
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, quality_profile_id, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', 2020, TRUE, {profile}, '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

/// An analyzed file, with the columns in `extra` set as well.
async fn file(
    db: &mydia_db::Db,
    item: Option<Uuid>,
    resolution: &str,
    extra: (&str, &str),
) -> Uuid {
    let id = Uuid::new_v4();
    let item = item.map_or_else(|| "NULL".to_owned(), |id| format!("'{id}'"));
    let (column, value) = extra;
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, relative_path, resolution, codec, \
             audio_codec, size, analyzed_at, inserted_at, updated_at, {column}) \
             VALUES ('{id}', {item}, 'f/{id}.mkv', '{resolution}', 'H.264', 'AAC 5.1', {}, \
             '{TS}', '{TS}', '{TS}', {value})",
            8 * GB
        )],
    )
    .await;
    id
}

async fn two_episode_file(db: &mydia_db::Db, show: Uuid) {
    let episodes = [Uuid::new_v4(), Uuid::new_v4()];
    for (index, episode) in episodes.iter().enumerate() {
        execute_all(
            db,
            &[&format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, inserted_at, updated_at) \
                 VALUES ('{episode}', '{show}', 1, {}, TRUE, '{TS}', '{TS}')",
                index + 1
            )],
        )
        .await;
    }
    let first = format!("'{}'", episodes[0]);
    let file = file(db, None, "720p", ("episode_id", &first)).await;
    for episode in episodes {
        execute_all(
            db,
            &[&format!(
                "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at) \
                 VALUES ('{}', '{file}', '{episode}', '{TS}', '{TS}')",
                Uuid::new_v4()
            )],
        )
        .await;
    }
}

fn answers(resolution: &str) -> Value {
    json!({
        "resolution": resolution, "size": "balanced", "codec": "any", "hdr": "sdr",
        "audio": "any", "upgrades": "target",
    })
}

#[tokio::test]
async fn the_quality_guide_reads_the_library_and_sets_the_default_profile() {
    for backend in backends() {
        let app = App::new(backend).await;
        let db = app.state.db.clone();
        let admin = app.session("boss", Role::Admin).await;
        let user = app.session("viewer", Role::User).await;
        let get = async |path: &str| {
            let (status, body, _) = app.call("GET", path, None, &admin).await;
            assert_eq!(status, StatusCode::OK, "{backend:?} {path}: {body}");
            body
        };
        let (status, _, _) = app.call("GET", "/api/v1/quality/guide", None, &user).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let empty = get("/api/v1/quality/guide").await;
        assert_eq!(empty["answers"], Value::Null);
        let library = get("/api/v1/quality/guide/library").await;
        assert_eq!(library["suggestion"], Value::Null);

        // A profile somebody made, used by one of the titles.
        let (status, own, _) = app
            .call(
                "POST",
                "/api/v1/quality/profiles",
                Some(json!({"name": "My quality", "quality_standards": {"preferred_resolutions": ["1080p"]}})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{own}");
        let good = title(&db, "movie", "Good", own["id"].as_str()).await;
        file(&db, Some(good), "1080p", ("bitrate", "1")).await;
        file(&db, Some(good), "2160p", ("trashed_at", &format!("'{TS}'"))).await;
        file(&db, Some(good), "2160p", ("extra_kind", "'trailer'")).await;
        let low = title(&db, "movie", "Low", None).await;
        file(&db, Some(low), "720p", ("bitrate", "1")).await;
        let show = title(&db, "tv_show", "Show", None).await;
        two_episode_file(&db, show).await;

        let library = get("/api/v1/quality/guide/library").await;
        assert_eq!(library["summary"]["movies"], 2, "{backend:?} {library}");
        assert_eq!(library["summary"]["episodes"], 2, "{backend:?}");
        assert_eq!(library["suggestion"]["answers"]["audio"], "surround");
        assert_eq!(library["current"], Value::Null);

        let (status, preview, _) = app
            .call(
                "POST",
                "/api/v1/quality/guide/preview",
                Some(answers("1080p")),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{preview}");
        assert_eq!(preview["library"]["checked"], 4);
        assert_eq!(preview["library"]["matching"], 1);
        assert_eq!(preview["library"]["upgradable"], 3);
        assert_eq!(
            get("/api/v1/quality/guide").await,
            empty_after_profile(&empty)
        );

        let save = async |answers: Value, apply: bool| {
            let body = json!({"answers": answers, "apply_to_library": apply});
            let (status, body, _) = app
                .call("PUT", "/api/v1/quality/guide", Some(body), &admin)
                .await;
            assert_eq!(status, StatusCode::OK, "{backend:?}: {body}");
            body
        };
        let saved = save(answers("1080p"), false).await;
        assert_eq!(saved["answers"], answers("1080p"));
        assert_eq!(saved["profile"]["name"], "My quality 2");
        assert_eq!(saved["profile"]["is_default"], true);
        assert_eq!(saved["profile"]["customized"], false);
        assert_eq!(saved["titles_with_other_profile"], 1);
        let current = get("/api/v1/quality/guide/library").await;
        assert_eq!(current["current"]["matching"], 1);

        // Answering again changes the same profile, and the whole library
        // follows when asked to.
        let again = save(answers("prefer_2160p"), true).await;
        assert_eq!(again["profile"]["id"], saved["profile"]["id"]);
        assert_eq!(again["titles_with_other_profile"], 0);
        let profile_path = format!(
            "/api/v1/quality/profiles/{}",
            saved["profile"]["id"].as_str().unwrap()
        );
        let profile = get(&profile_path).await;
        assert_eq!(profile["quality_standards"]["target_resolution"], "2160p");
        assert!(
            profile["custom_format_scores"]
                .as_array()
                .unwrap()
                .iter()
                .any(|score| score["format_slug"] == "full-disc" && score["reject"] == true)
        );

        // The answers are the guide's own, not a row of the settings page.
        let general = get("/api/v1/settings/general").await;
        assert!(!general.to_string().contains("quality.guide"));

        // An edit in the profile editor is noticed; deleting the profile
        // forgets the answers.
        let patch = json!({"min_upgrade_margin": 30});
        let (status, _, _) = app.call("PATCH", &profile_path, Some(patch), &admin).await;
        assert_eq!(status, StatusCode::OK);
        let edited = get("/api/v1/quality/guide").await;
        assert_eq!(edited["profile"]["customized"], true);
        let (status, _, _) = app.call("DELETE", &profile_path, None, &admin).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(get("/api/v1/quality/guide").await["answers"], Value::Null);
    }
}

/// A preview stores nothing: the status is as before, apart from the title
/// that got a profile of its own meanwhile.
fn empty_after_profile(empty: &Value) -> Value {
    let mut status = empty.clone();
    status["titles_with_other_profile"] = json!(1);
    status
}
