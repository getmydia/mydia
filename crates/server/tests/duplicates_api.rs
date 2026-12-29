//! `/api/v1/library/duplicates` through the full app on every backend:
//! admin gating, the plan, execute and undo on a real library root, and the
//! misfiled scan. The rules themselves are tested on the service in
//! `mydia-library` (`tests/duplicates.rs`); here because signing in needs
//! `accounts` and the library roots come from `settings`.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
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
use sea_orm::ConnectionTrait as _;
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

    /// The home tile's count, without a plan.
    async fn count(&self, cookie: &str) -> (StatusCode, Value) {
        let path = "/api/v1/library/duplicates/count";
        let (status, body, _) = self.call("GET", path, None, cookie).await;
        (status, body)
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

async fn movie(db: &mydia_db::Db, title: &str, lib: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, library_path_id, inserted_at, updated_at) \
             VALUES ('{id}', 'movie', '{title}', 2020, TRUE, '{lib}', '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

/// A file of `item` at `rel` under the root `dir`, written to disk.
async fn file(
    db: &mydia_db::Db,
    dir: &Path,
    item: Uuid,
    lib: Uuid,
    rel: &str,
    resolution: &str,
    size: i64,
) -> Uuid {
    let id = Uuid::new_v4();
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, rel).unwrap();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, resolution, \
             codec, bitrate, size, metadata, analyzed_at, inserted_at, updated_at) \
             VALUES ('{id}', '{item}', '{lib}', '{rel}', '{resolution}', 'h264', 4000000, {size}, \
             '{{\"duration\":1320}}', '{TS}', '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

#[tokio::test]
async fn duplicates_api_is_admin_only() {
    for backend in backends() {
        let app = App::new(backend).await;
        for path in [
            "/api/v1/library/duplicates/plan",
            "/api/v1/library/duplicates/execute",
            "/api/v1/library/duplicates/undo",
            "/api/v1/library/duplicates/misfiled/scan",
            "/api/v1/library/duplicates/send-to-review",
            "/api/v1/library/duplicates/misfiled/send-to-review",
        ] {
            let body = json!({"file_ids": [], "keepers": {}});
            let (status, body_out, _) = app.call("POST", path, Some(body), "").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{backend:?} {path}");
            assert_eq!(body_out["error"], "Unauthorized");
        }
        let editor = app.session("editor", Role::User).await;
        let (status, _, _) = app
            .call(
                "POST",
                "/api/v1/library/duplicates/plan",
                Some(json!({})),
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{backend:?}");
        assert_eq!(app.count("").await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(app.count(&editor).await.0, StatusCode::FORBIDDEN);
        let (status, _, _) = app
            .call(
                "POST",
                "/api/v1/library/duplicates/misfiled/scan",
                None,
                &editor,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{backend:?}");
    }
}

#[tokio::test]
async fn duplicates_api_plans_trashes_and_undoes() {
    for backend in backends() {
        let app = App::new(backend).await;
        let db = app.state.db.clone();
        let root = tempfile::tempdir().unwrap();
        let lib = Uuid::new_v4();
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{lib}', '{}', 'movies', '{TS}', '{TS}')",
                root.path().display()
            )],
        )
        .await;
        let film = movie(&db, "Film", lib).await;
        let best = file(
            &db,
            root.path(),
            film,
            lib,
            "Film (2020)/Film.2020.1080p.mkv",
            "1080p",
            2_000,
        )
        .await;
        let worse = file(
            &db,
            root.path(),
            film,
            lib,
            "Film (2020)/Film.2020.720p.mkv",
            "720p",
            1_000,
        )
        .await;
        let admin = app.session("admin", Role::Admin).await;

        let (status, plan, _) = app
            .call(
                "POST",
                "/api/v1/library/duplicates/plan",
                Some(json!({})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {plan}");
        assert_eq!(plan["decisions"].as_array().unwrap().len(), 1);
        assert_eq!(
            app.count(&admin).await,
            (StatusCode::OK, json!({"count": 1}))
        );
        assert_eq!(plan["refusals"], json!([]), "{plan}");
        assert_eq!(plan["retention_days"], 30);
        let decision = &plan["decisions"][0];
        assert_eq!(decision["subject_id"], film.to_string());
        assert_eq!(decision["subject_type"], "movie");
        assert_eq!(decision["label"], "Film");
        assert_eq!(decision["ranker"], "fallback");
        assert_eq!(decision["keeper"]["id"], best.to_string());
        assert_eq!(decision["losers"][0]["id"], worse.to_string());
        assert_eq!(decision["losers"][0]["resolution"], "720p");

        // The keeper is never trashed, and an unknown id is in no group.
        let stranger = Uuid::new_v4();
        let (status, out, _) = app
            .call(
                "POST",
                "/api/v1/library/duplicates/execute",
                Some(json!({"file_ids": [best, worse, stranger]})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{out}");
        assert_eq!(out["trashed"][0]["id"], worse.to_string(), "{out}");
        assert_eq!(out["trashed"].as_array().unwrap().len(), 1);
        assert_eq!(out["bytes"], 1_000);
        assert_eq!(out["failed"], json!([]));
        assert_eq!(
            out["aborted"],
            json!([
                {"id": best, "reason": "would_leave_no_file"},
                {"id": stranger, "reason": "not_in_any_group"},
            ])
        );
        let worse_path = root.path().join("Film (2020)/Film.2020.720p.mkv");
        assert!(!worse_path.exists(), "{backend:?}: trashed file moved away");
        assert!(root.path().join("Film (2020)/Film.2020.1080p.mkv").exists());

        let (_, plan, _) = app
            .call(
                "POST",
                "/api/v1/library/duplicates/plan",
                Some(json!({})),
                &admin,
            )
            .await;
        assert_eq!(plan["decisions"], json!([]), "one file left: {plan}");
        assert_eq!(app.count(&admin).await.1, json!({"count": 0}));

        let (status, out, _) = app
            .call(
                "POST",
                "/api/v1/library/duplicates/undo",
                Some(json!({"file_ids": [worse, best]})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{out}");
        assert_eq!(out["restored"][0]["id"], worse.to_string(), "{out}");
        assert_eq!(out["restored"].as_array().unwrap().len(), 1);
        assert_eq!(out["failed"], json!([]));
        assert!(worse_path.exists(), "{backend:?}: restored in place");
    }
}

#[tokio::test]
async fn duplicates_api_scans_for_misfiled_files() {
    for backend in backends() {
        let app = App::new(backend).await;
        let db = app.state.db.clone();
        let root = tempfile::tempdir().unwrap();
        let lib = Uuid::new_v4();
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{lib}', '{}', 'movies', '{TS}', '{TS}')",
                root.path().display()
            )],
        )
        .await;
        let film = movie(&db, "Film", lib).await;
        file(
            &db,
            root.path(),
            film,
            lib,
            "Film (2020)/Film.2020.1080p.mkv",
            "1080p",
            2_000,
        )
        .await;
        let stray_item = movie(&db, "Garden", lib).await;
        let stray = file(
            &db,
            root.path(),
            stray_item,
            lib,
            "Totally Different Picture (1999)/Totally.Different.Picture.1999.720p.mkv",
            "720p",
            1_000,
        )
        .await;
        let admin = app.session("admin", Role::Admin).await;

        let (status, out, _) = app
            .call(
                "POST",
                "/api/v1/library/duplicates/misfiled/scan",
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {out}");
        let findings = out["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 1, "{out}");
        assert_eq!(findings[0]["media_item_id"], stray_item.to_string());
        assert_eq!(findings[0]["title"], "Garden");
        assert_eq!(findings[0]["file_count"], 1);
        assert_eq!(findings[0]["nothing_binds"], true);
        assert_eq!(findings[0]["suspects"][0]["file"]["id"], stray.to_string());
        assert_eq!(findings[0]["suspects"][0]["reason"], "unbound");
    }
}

#[tokio::test]
async fn duplicates_api_sends_a_misfiled_file_to_review() {
    for backend in backends() {
        let app = App::new(backend).await;
        let db = app.state.db.clone();
        let root = tempfile::tempdir().unwrap();
        let lib = Uuid::new_v4();
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{lib}', '{}', 'movies', '{TS}', '{TS}')",
                root.path().display()
            )],
        )
        .await;
        let garden = movie(&db, "Garden", lib).await;
        let own = file(
            &db,
            root.path(),
            garden,
            lib,
            "Garden (2020)/Garden.2020.1080p.mkv",
            "1080p",
            2_000,
        )
        .await;
        let stray = file(
            &db,
            root.path(),
            garden,
            lib,
            "Totally Different Picture (1999)/Totally.Different.Picture.1999.720p.mkv",
            "720p",
            1_000,
        )
        .await;
        let admin = app.session("admin", Role::Admin).await;

        let (status, out, _) = app
            .call(
                "POST",
                "/api/v1/library/duplicates/misfiled/send-to-review",
                Some(json!({"file_ids": [own, stray]})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {out}");
        assert_eq!(out["returned"][0]["id"], stray.to_string(), "{out}");
        assert_eq!(out["returned"].as_array().unwrap().len(), 1);
        assert_eq!(out["aborted"][0]["id"], own.to_string());
        assert_eq!(out["aborted"][0]["reason"], "not_a_suspect");
        // The bytes stay where they were.
        assert!(
            root.path()
                .join("Totally Different Picture (1999)/Totally.Different.Picture.1999.720p.mkv")
                .exists()
        );
        let candidates = app
            .state
            .db
            .conn()
            .query_all_raw(sea_orm::Statement::from_string(
                app.state.db.conn().get_database_backend(),
                "SELECT relative_path, queued_op FROM import_candidates",
            ))
            .await
            .unwrap();
        assert_eq!(candidates.len(), 1, "{backend:?}");
    }
}
