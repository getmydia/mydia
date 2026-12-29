//! `/api/v1/library/import/*` through the full app on every backend:
//! auth gating, run lifecycle, candidate/group shapes and the queued review
//! operations. The workers and promotion rules are tested in `mydia-library`.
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
const TS: &str = "2026-08-18T21:01:36Z";
const IMPORT: &str = "/api/v1/library/import";

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
}

impl App {
    async fn new(backend: mydia_db::Backend) -> App {
        let test_db = TestDb::migrated(backend).await;
        mydia_db::migrate(
            test_db.db(),
            mydia_library::imports::run_files::migrations(),
        )
        .await
        .unwrap();
        let env = HashMap::from([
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
        let jobs = mydia_jobs::Jobs::new(ctx.db.clone(), ctx.clock.clone());
        services.insert(Arc::new(jobs)).unwrap();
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
    ) -> (StatusCode, Value) {
        let (status, body, _) = self.call_with_cookie(method, path, body, cookie).await;
        (status, body)
    }

    async fn session(&self, username: &str, role: Role) -> String {
        Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        )
        .create_user(NewUser {
            username: username.to_owned(),
            email: Some(format!("{username}@example.com")),
            display_name: None,
            role,
            password: Some("password1".to_owned()),
        })
        .await
        .unwrap();
        let (status, _, cookie) = self
            .call_with_cookie(
                "POST",
                "/api/v1/accounts/session",
                Some(json!({"username": username, "password": "password1"})),
                "",
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        cookie.unwrap()
    }
}

// `call` needs the session cookie helper to return it; duplicate a small helper.
impl App {
    async fn call_with_cookie(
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
}

async fn insert_library_path(db: &mydia_db::Db, path: &str, kind: &str) -> Uuid {
    let id = Uuid::new_v4();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{id}', '{path}', '{kind}', '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

#[expect(clippy::too_many_arguments, reason = "test helper mirrors the row")]
async fn insert_candidate(
    db: &mydia_db::Db,
    lp: Uuid,
    anchor: &str,
    relative_path: &str,
    media_type: &str,
    provider: Option<(&str, &str, &str)>,
    confidence: Option<f64>,
    parsed_info: &str,
) -> Uuid {
    let id = Uuid::new_v4();
    let (ptype, pid, title, confidence) = match provider {
        Some((pt, pi, title)) => (
            format!("'{pt}'"),
            format!("'{pi}'"),
            format!("'{title}'"),
            confidence.unwrap_or(1.0).to_string(),
        ),
        None => ("NULL".into(), "NULL".into(), "NULL".into(), "NULL".into()),
    };
    execute_all(
        db,
        &[&format!(
            "INSERT INTO import_candidates (id, library_path_id, relative_path, anchor_key, \
             size, parsed_info, provider_type, provider_id, title, media_type, confidence, \
             attempts, discovered_at, inserted_at, updated_at) \
             VALUES ('{id}', '{lp}', '{relative_path}', '{anchor}', 1, '{parsed_info}', \
             {ptype}, {pid}, {title}, '{media_type}', {confidence}, 0, '{TS}', '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

async fn job_workers(app: &App) -> Vec<String> {
    use sea_orm::{ConnectionTrait as _, Statement};
    let rows = app
        .state
        .db
        .conn()
        .query_all_raw(Statement::from_string(
            app.state.db.conn().get_database_backend(),
            "SELECT worker FROM oban_jobs ORDER BY id",
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|r| r.try_get::<String>("", "worker").unwrap())
        .collect()
}

#[tokio::test]
async fn import_api_runs_lifecycle_and_auth() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("elder", Role::User).await;
        let readonly = app.session("viewer", Role::Readonly).await;
        let dir = tempfile::tempdir().unwrap();
        let lp =
            insert_library_path(&app.state.db, &dir.path().display().to_string(), "movies").await;

        // Auth: anonymous 401, readonly 403, user/admin allowed.
        let (status, _) = app.call("GET", &format!("{IMPORT}/runs"), None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = app
            .call("GET", &format!("{IMPORT}/runs"), None, &readonly)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, body) = app
            .call("GET", &format!("{IMPORT}/runs"), None, &user)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!([]));

        // Missing library path is 404.
        let (status, _) = app
            .call(
                "POST",
                &format!("{IMPORT}/runs"),
                Some(json!({"library_path_id": Uuid::new_v4()})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Start review run: 201 and an imports job.
        let (status, run) = app
            .call(
                "POST",
                &format!("{IMPORT}/runs"),
                Some(json!({"library_path_id": lp, "auto_import": false})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{run}");
        assert_eq!(run["status"], "running");
        assert_eq!(run["phase"], "scanning");
        assert_eq!(run["mode"], "review");
        assert_eq!(run["library_path_id"], lp.to_string());
        let run_id = run["id"].as_str().unwrap().to_owned();
        assert_eq!(job_workers(&app).await, ["Mydia.Jobs.ImportRun"]);

        // Second start conflicts with the active run.
        let (status, body) = app
            .call(
                "POST",
                &format!("{IMPORT}/runs"),
                Some(json!({"library_path_id": lp})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "conflict");
        assert_eq!(
            body["error"]["message"],
            "Library path already has an active import run"
        );

        let (status, active) = app
            .call("GET", &format!("{IMPORT}/runs/active"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(active.as_array().unwrap().len(), 1);
        assert_eq!(active[0]["id"], run_id);

        let (status, run_list) = app
            .call(
                "GET",
                &format!("{IMPORT}/runs?library_path_id={lp}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(run_list.as_array().unwrap().len(), 1);

        let (status, last_run_body) = app
            .call(
                "GET",
                &format!("{IMPORT}/runs/last?library_path_id={lp}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(last_run_body["id"], run_id);

        let (status, got) = app
            .call("GET", &format!("{IMPORT}/runs/{run_id}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(got["id"], run_id);

        let titles = format!("{IMPORT}/runs/{run_id}/titles");
        let (status, _) = app.call("GET", &titles, None, &readonly).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, body) = app.call("GET", &titles, None, &user).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"titles": [], "total": 0}));
        let missing = format!("{IMPORT}/runs/{}/titles", Uuid::new_v4());
        let (status, _) = app.call("GET", &missing, None, &user).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, stopping) = app
            .call("POST", &format!("{IMPORT}/runs/{run_id}/stop"), None, &user)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(stopping["status"], "stopping");

        // Stop is only legal from running.
        let (status, body) = app
            .call(
                "POST",
                &format!("{IMPORT}/runs/{run_id}/stop"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

        // Clear refuses while the run is active.
        let (status, body) = app
            .call(
                "POST",
                &format!("{IMPORT}/clear"),
                Some(json!({"library_path_id": lp})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");

        // Terminalize the run, then clear removes candidates and run history.
        let library = mydia_library::Library::from_state(&app.state);
        library
            .finish_import_run(
                Uuid::parse_str(&run_id).unwrap(),
                mydia_library::imports::runs::ImportStatus::Stopped,
                None,
            )
            .await
            .unwrap();
        insert_candidate(
            &app.state.db,
            lp,
            "x",
            "x.mkv",
            "movie",
            None,
            None,
            r#"{"type":"movie"}"#,
        )
        .await;
        let (status, cleared) = app
            .call(
                "POST",
                &format!("{IMPORT}/clear"),
                Some(json!({"library_path_id": lp})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{cleared}");
        assert_eq!(cleared["candidates"], 1);
        let (status, _) = app
            .call("GET", &format!("{IMPORT}/runs/{run_id}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // auto_import true selects unattended mode.
        let (status, unattended) = app
            .call(
                "POST",
                &format!("{IMPORT}/runs"),
                Some(json!({"library_path_id": lp, "auto_import": true})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{unattended}");
        assert_eq!(unattended["mode"], "unattended");
    }
}

#[tokio::test]
async fn import_api_candidates_groups_and_queue_actions() {
    for backend in backends() {
        let app = App::new(backend).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("elder", Role::User).await;
        let readonly = app.session("viewer", Role::Readonly).await;
        let dir = tempfile::tempdir().unwrap();
        let lp =
            insert_library_path(&app.state.db, &dir.path().display().to_string(), "movies").await;

        let matrix_id = insert_candidate(
            &app.state.db,
            lp,
            "the matrix",
            "The.Matrix.1999.mkv",
            "movie",
            Some(("tmdb", "603", "The Matrix")),
            Some(0.95),
            r#"{"type":"movie"}"#,
        )
        .await;
        let _low_id = insert_candidate(
            &app.state.db,
            lp,
            "low confidence",
            "Low.Confidence.2020.mkv",
            "movie",
            Some(("tmdb", "999", "Low")),
            Some(0.5),
            r#"{"type":"movie"}"#,
        )
        .await;
        let unknown_id = insert_candidate(
            &app.state.db,
            lp,
            "unknown",
            "Unknown.Movie.2020.mkv",
            "movie",
            None,
            None,
            r#"{"type":"movie"}"#,
        )
        .await;
        let local_id = insert_candidate(
            &app.state.db,
            lp,
            "local show",
            "Local.Show.S01E01.mkv",
            "tv_show",
            None,
            None,
            r#"{"type":"tv_show","season":1,"episodes":[1]}"#,
        )
        .await;
        let delete_id = insert_candidate(
            &app.state.db,
            lp,
            "delete me",
            "Delete.Me.2020.mkv",
            "movie",
            None,
            None,
            r#"{"type":"movie"}"#,
        )
        .await;

        // Auth gates candidate routes too.
        let (status, _) = app
            .call("GET", &format!("{IMPORT}/candidates"), None, "")
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = app
            .call("GET", &format!("{IMPORT}/candidates"), None, &readonly)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // List with band/status/q/pagination.
        let (status, page) = app
            .call(
                "GET",
                &format!("{IMPORT}/candidates?library_path_id={lp}&band=ready"),
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["total"], 1);
        assert_eq!(page["candidates"][0]["id"], matrix_id.to_string());
        assert_eq!(page["groups"][0]["band"], "ready");
        assert_eq!(page["groups"][0]["anchor_key"], "the matrix");
        assert_eq!(page["band_counts"]["ready"], 1);
        assert_eq!(page["band_counts"]["needs_attention"], 1);
        assert_eq!(page["band_counts"]["no_match"], 3);
        assert_eq!(page["band_counts"]["total"], 5);

        let (_, page) = app
            .call(
                "GET",
                &format!("{IMPORT}/candidates?library_path_id={lp}&band=needs_attention"),
                None,
                &admin,
            )
            .await;
        assert_eq!(page["groups"][0]["anchor_key"], "low confidence");

        let (_, page) = app
            .call(
                "GET",
                &format!("{IMPORT}/candidates?library_path_id={lp}&status=ignored"),
                None,
                &admin,
            )
            .await;
        assert_eq!(page["total"], 0);

        let (_, page) = app
            .call(
                "GET",
                &format!("{IMPORT}/candidates?library_path_id={lp}&q=matrix"),
                None,
                &admin,
            )
            .await;
        assert_eq!(page["total"], 1, "{page}");

        let (_, page) = app
            .call(
                "GET",
                &format!("{IMPORT}/candidates?library_path_id={lp}&limit=1&offset=1"),
                None,
                &admin,
            )
            .await;
        assert_eq!(page["total"], 5);
        assert_eq!(page["candidates"].as_array().unwrap().len(), 1);

        let (status, bands) = app
            .call(
                "GET",
                &format!("{IMPORT}/candidates/bands?library_path_id={lp}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bands["total"], 5);
        assert_eq!(bands["queued"], 0);
        assert_eq!(bands["ignored"], 0);

        let (status, pending) = app
            .call("GET", &format!("{IMPORT}/pending"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(pending["pending"], 5);

        let (status, libraries) = app
            .call("GET", &format!("{IMPORT}/libraries"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(libraries["pending"], 5);
        let entry = libraries["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["library_path_id"] == lp.to_string())
            .unwrap();
        assert_eq!(entry["pending"], 5);
        assert_eq!(entry["ready"], 1);
        assert_eq!(entry["library_type"], "movies");

        // Group + members.
        let (status, group) = app
            .call(
                "GET",
                &format!("{IMPORT}/groups/the%20matrix?library_path_id={lp}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{group}");
        assert_eq!(group["display_title"], "The Matrix");
        assert_eq!(group["file_count"], 1);
        assert_eq!(group["band"], "ready");
        let (status, body) = app
            .call(
                "GET",
                &format!("{IMPORT}/groups/nope?library_path_id={lp}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            body["error"]["message"],
            "That group is no longer available."
        );

        let (status, members) = app
            .call(
                "GET",
                &format!("{IMPORT}/groups/the%20matrix/members?library_path_id={lp}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(members["total"], 1);
        assert_eq!(members["candidates"][0]["id"], matrix_id.to_string());

        // Get/patch/update episode.
        let (status, cand) = app
            .call(
                "GET",
                &format!("{IMPORT}/candidates/{matrix_id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cand["provider_id"], "603");
        let (status, patched) = app
            .call(
                "PATCH",
                &format!("{IMPORT}/candidates/{matrix_id}"),
                Some(json!({"title": "Changed", "year": 2001})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{patched}");
        assert_eq!(patched["title"], "Changed");
        assert_eq!(patched["year"], 2001);
        let (status, body) = app
            .call(
                "PATCH",
                &format!("{IMPORT}/candidates/{matrix_id}"),
                Some(json!({"media_type": "bogus"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, _) = app
            .call(
                "PATCH",
                &format!("{IMPORT}/candidates/{}", Uuid::new_v4()),
                Some(json!({"title": "x"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, updated) = app
            .call(
                "PATCH",
                &format!("{IMPORT}/candidates/{local_id}/episode"),
                Some(json!({"season": "2", "episode": "5"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{updated}");
        assert_eq!(updated["parsed_info"]["season"], 2);
        assert_eq!(updated["parsed_info"]["episodes"], json!([5]));

        // Change group match.
        let (status, changed) = app
            .call(
                "POST",
                &format!("{IMPORT}/groups/the%20matrix/match?library_path_id={lp}"),
                Some(json!({
                    "provider_type": "tvdb",
                    "provider_id": "1234",
                    "title": "The Matrix Show",
                    "year": 1999,
                    "media_type": "tv_show"
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert_eq!(changed["updated"], 1);
        let (_, cand) = app
            .call(
                "GET",
                &format!("{IMPORT}/candidates/{matrix_id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(cand["provider_type"], "tvdb");
        assert_eq!(cand["provider_id"], "1234");
        assert_eq!(cand["confidence"], 1.0);

        // Dismiss + restore.
        let (status, dismissed) = app
            .call(
                "POST",
                &format!("{IMPORT}/candidates/dismiss"),
                Some(json!({
                    "library_path_id": lp,
                    "anchor_keys": ["the matrix"]
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(dismissed["updated"], 1);
        let (_, page) = app
            .call(
                "GET",
                &format!("{IMPORT}/candidates?library_path_id={lp}&band=ignored"),
                None,
                &admin,
            )
            .await;
        assert_eq!(page["total"], 1);
        assert_eq!(page["groups"][0]["dismissed"], true);
        // Deleting from the Ignored view counts the dismissed row too.
        let (status, ignored_count) = app
            .call(
                "POST",
                &format!("{IMPORT}/candidates/delete/count"),
                Some(json!({
                    "library_path_id": lp,
                    "anchor_keys": ["the matrix"],
                    "status": "ignored"
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{ignored_count}");
        assert_eq!(ignored_count["files"], 1);
        let (status, restored) = app
            .call(
                "POST",
                &format!("{IMPORT}/candidates/restore"),
                Some(json!({
                    "library_path_id": lp,
                    "anchor_keys": ["the matrix"],
                    "status": "ignored"
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(restored["updated"], 1);

        // Accept-all queues provider-matched groups, skipping no-match ones.
        let (status, queued) = app
            .call(
                "POST",
                &format!("{IMPORT}/candidates/accept-all"),
                Some(json!({"library_path_id": lp})),
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
        assert_eq!(queued["queued"], 2);
        assert_eq!(queued["skipped"], 3);
        assert_eq!(
            job_workers(&app).await.last().map(String::as_str),
            Some("Mydia.Jobs.ApplyImportCandidates")
        );

        let (status, cancelled) = app
            .call(
                "POST",
                &format!("{IMPORT}/candidates/cancel"),
                Some(json!({
                    "library_path_id": lp,
                    "status": "queued",
                    "all_matching": true
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{cancelled}");
        assert_eq!(cancelled["returned"], 2);

        // Explicit accept selection.
        let (status, queued) = app
            .call(
                "POST",
                &format!("{IMPORT}/candidates/accept"),
                Some(json!({
                    "library_path_id": lp,
                    "anchor_keys": ["the matrix"]
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(queued["queued"], 1);
        assert_eq!(queued["skipped"], 0);

        // Count and queue delete.
        let (status, count) = app
            .call(
                "POST",
                &format!("{IMPORT}/candidates/delete/count"),
                Some(json!({
                    "library_path_id": lp,
                    "anchor_keys": ["unknown"]
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(count["files"], 1);
        let (status, deleted) = app
            .call(
                "POST",
                &format!("{IMPORT}/candidates/delete"),
                Some(json!({
                    "library_path_id": lp,
                    "anchor_keys": ["unknown"],
                    "expected_files": 1
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{deleted}");
        assert_eq!(deleted["files"], 1);
        let (status, body) = app
            .call(
                "POST",
                &format!("{IMPORT}/candidates/delete"),
                Some(json!({
                    "library_path_id": lp,
                    "anchor_keys": ["unknown"],
                    "expected_files": 99
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");

        // Queue rematch.
        let (status, rematched) = app
            .call(
                "POST",
                &format!("{IMPORT}/candidates/rematch"),
                Some(json!({
                    "library_path_id": lp,
                    "anchor_keys": ["low confidence"]
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{rematched}");
        assert_eq!(rematched["queued"], 1);

        // Single candidate delete: editor allowed, readonly forbidden.
        let (status, _) = app
            .call(
                "DELETE",
                &format!("{IMPORT}/candidates/{delete_id}"),
                None,
                &readonly,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, queued_delete) = app
            .call(
                "DELETE",
                &format!("{IMPORT}/candidates/{delete_id}"),
                None,
                &user,
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{queued_delete}");
        assert_eq!(queued_delete["queued_op"], "delete");
        let (status, _) = app
            .call(
                "DELETE",
                &format!("{IMPORT}/candidates/{delete_id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Local show creation from a folder with no provider match.
        let (status, created) = app
            .call(
                "POST",
                &format!("{IMPORT}/groups/local%20show/local-show?library_path_id={lp}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let item_id = created["media_item_id"].as_str().unwrap().to_owned();
        let (_, shows) = app
            .call("GET", "/api/v1/library/items?type=tv_show", None, &admin)
            .await;
        assert!(
            shows["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["id"] == item_id)
        );
        let (status, _) = app
            .call(
                "POST",
                &format!("{IMPORT}/groups/local%20show/local-show?library_path_id={lp}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Other candidate operations still return the queued state.
        let (_, cand) = app
            .call(
                "GET",
                &format!("{IMPORT}/candidates/{unknown_id}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(cand["queued_op"], "delete");
    }
}
