//! The library slice's admin routes through the full app on every backend:
//! `/api/v1/library/storage-backends` (against the in-process fake S3) and
//! `/api/v1/library/trash`: auth gating, response shapes and error bodies.
//! The storage and trash rules are tested on the service in `mydia-library`.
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
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use serde_json::{Value, json};
use tower::ServiceExt as _;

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

use mydia_db::harness::execute_all;
use mydia_library::Library;
use mydia_library::test_support::FakeS3;
use mydia_library::trash::{TrashActionDone, TrashReason};
use uuid::Uuid;

const BACKENDS: &str = "/api/v1/library/storage-backends";
const TRASH: &str = "/api/v1/library/trash";
const TS: &str = "2026-08-18T21:01:36Z";

#[tokio::test]
async fn storage_backends_api_gates_validates_and_tests() {
    for backend in backends() {
        let fake = FakeS3::start("media").await;
        let app = App::new(
            backend,
            &[
                ("STORAGE_BACKEND_1_NAME", "declared"),
                ("STORAGE_BACKEND_1_BUCKET", "media"),
                ("STORAGE_BACKEND_1_ACCESS_KEY_ID", "AK"),
                ("STORAGE_BACKEND_1_SECRET_ACCESS_KEY", "declared-secret"),
                ("STORAGE_BACKEND_1_ENDPOINT", fake.endpoint()),
            ],
        )
        .await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("viewer", Role::User).await;

        let (status, _, _) = app.call("GET", BACKENDS, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = app.call("GET", BACKENDS, None, &user).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Field errors with Elixir's messages.
        let (status, body, _) = app
            .call(
                "POST",
                BACKENDS,
                Some(json!({"name": "bad name", "endpoint": "ftp://x", "bucket": ""})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["error"]["code"], "invalid");
        assert_eq!(
            body["errors"]["name"],
            json!(["use letters, digits, dot, dash or underscore"])
        );
        assert_eq!(
            body["errors"]["endpoint"],
            json!(["must be http(s)://host[:port]"])
        );
        assert_eq!(body["errors"]["bucket"], json!(["can't be blank"]));

        let input = json!({
            "name": "minio",
            "endpoint": fake.endpoint(),
            "region": "us-east-1",
            "bucket": "media",
            "access_key_id": "AKIDEXAMPLE",
            "secret_access_key": "top-secret",
            "path_style": true
        });
        let (status, _, _) = app.call("POST", BACKENDS, Some(input.clone()), &user).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, created, _) = app.call("POST", BACKENDS, Some(input), &admin).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["id"].as_str().unwrap().to_owned();
        assert_eq!(created["runtime"], false);

        // The secret never leaves the server.
        let (status, list, _) = app.call("GET", BACKENDS, None, &admin).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!list.to_string().contains("secret"), "{list}");
        let names: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["minio", "declared"]);
        let declared = list[1]["id"].as_str().unwrap().to_owned();
        assert_eq!(declared, "runtime::storage_backend::declared");
        assert_eq!(list[1]["runtime"], true);

        // A blank secret on update keeps the stored one (the test still
        // signs with it).
        let (status, body, _) = app
            .call(
                "PATCH",
                &format!("{BACKENDS}/{id}"),
                Some(json!({"secret_access_key": "", "region": "eu-west-1"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["region"], "eu-west-1");
        let (status, body, _) = app
            .call("POST", &format!("{BACKENDS}/{id}/test"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"name": "minio", "ok": true, "error": null}));
        fake.set_status_override(Some(403));
        let (_, body, _) = app
            .call("POST", &format!("{BACKENDS}/{id}/test"), None, &admin)
            .await;
        fake.set_status_override(None);
        assert_eq!(body["ok"], false);
        assert!(body["error"].as_str().is_some(), "{body}");
        let encoded = declared.replace(':', "%3A");
        let (_, body, _) = app
            .call("POST", &format!("{BACKENDS}/{encoded}/test"), None, &admin)
            .await;
        assert_eq!(body["ok"], true, "{body}");
        let (status, _, _) = app
            .call(
                "POST",
                &format!("{BACKENDS}/{}/test", Uuid::new_v4()),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Declared backends are read-only.
        let (status, body, _) = app
            .call(
                "PATCH",
                &format!("{BACKENDS}/{encoded}"),
                Some(json!({"region": "x"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(
            body["error"]["message"],
            "That storage backend cannot be edited"
        );
        let (status, body, _) = app
            .call("DELETE", &format!("{BACKENDS}/{encoded}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            body["error"]["message"],
            "That storage backend cannot be deleted"
        );

        // In use by a library path: refused with Elixir's reason.
        let (status, body, _) = app
            .call(
                "POST",
                "/api/v1/settings/library-paths",
                Some(json!({"path": "s3://minio/movies", "type": "movies"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let lib = body["id"].as_str().unwrap().to_owned();
        let (status, body, _) = app
            .call("DELETE", &format!("{BACKENDS}/{id}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(
            body["error"]["message"],
            "it is still used by 1 library path(s); remove or move them first"
        );
        let (status, _, _) = app
            .call(
                "DELETE",
                &format!("/api/v1/settings/library-paths/{lib}"),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, _) = app
            .call("DELETE", &format!("{BACKENDS}/{id}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, _) = app
            .call("DELETE", &format!("{BACKENDS}/{id}"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

/// A movie with one file at `f/<id>.mkv` in library `lib`, written under
/// `root`.
async fn movie_file(app: &App, lib: &str, root: &std::path::Path, title: &str) -> Uuid {
    let movie = Uuid::new_v4();
    let file = Uuid::new_v4();
    execute_all(
        &app.state.db,
        &[
            &format!(
                "INSERT INTO media_items (id, type, title, library_path_id, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', '{title}', '{lib}', '{TS}', '{TS}')"
            ),
            &format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, size, \
                 inserted_at, updated_at) \
                 VALUES ('{file}', '{movie}', '{lib}', 'f/{file}.mkv', 4, '{TS}', '{TS}')"
            ),
        ],
    )
    .await;
    let path = root.join("f").join(format!("{file}.mkv"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"data").unwrap();
    file
}

#[tokio::test]
async fn trash_api_lists_restores_purges_and_bulk() {
    for backend in backends() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("films");
        std::fs::create_dir_all(&root).unwrap();
        let app = App::new(backend, &[("TRASH_RETENTION_DAYS", "7")]).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("viewer", Role::User).await;
        let (status, body, _) = app
            .call(
                "POST",
                "/api/v1/settings/library-paths",
                Some(json!({"path": root.to_string_lossy(), "type": "movies"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let lib = body["id"].as_str().unwrap().to_owned();

        let library = Library::from_state(&app.state);
        let mut ids = Vec::new();
        for (title, reason) in [
            ("Alpha", TrashReason::Upgraded),
            ("Beta", TrashReason::Pruned),
            ("Gamma", TrashReason::Pruned),
        ] {
            let id = movie_file(&app, &lib, &root, title).await;
            library
                .trash_media_file(id, Some(reason), true)
                .await
                .unwrap();
            ids.push(id);
        }

        let (status, _, _) = app.call("GET", TRASH, None, &user).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, page, _) = app.call("GET", TRASH, None, &admin).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["total_matching"], 3);
        assert_eq!(page["page_size"], 50);
        assert_eq!(page["retention_days"], 7);
        assert_eq!(page["summary"], json!({"count": 3, "bytes": 12}));
        assert_eq!(
            page["counts"],
            json!([{"reason": "pruned", "count": 2}, {"reason": "upgraded", "count": 1}])
        );
        let (_, page, _) = app
            .call(
                "GET",
                &format!("{TRASH}?reason=pruned&page=9"),
                None,
                &admin,
            )
            .await;
        assert_eq!(page["total_matching"], 2);
        assert_eq!(page["page"], 0, "clamped to the last page");
        let labels: Vec<&str> = page["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels.len(), 2);
        assert!(labels.contains(&"Beta") && labels.contains(&"Gamma"));

        let (status, body, _) = app
            .call("POST", &format!("{TRASH}/{}/restore", ids[0]), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"status": "restored", "label": "Alpha"}));
        let (status, body, _) = app
            .call("POST", &format!("{TRASH}/{}/restore", ids[0]), None, &admin)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            body["error"]["message"],
            "That file is no longer in the trash."
        );

        let (status, body, _) = app
            .call("DELETE", &format!("{TRASH}/{}", ids[1]), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["label"], "Beta");

        // Bulk restore in the background, reported by an event.
        let mut done = app.state.events.subscribe::<TrashActionDone>();
        let (status, _, _) = app
            .call(
                "POST",
                &format!("{TRASH}/bulk"),
                Some(json!({"action": "restore", "selection": {"type": "all_matching", "reason": "pruned"}})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let event = tokio::time::timeout(std::time::Duration::from_secs(10), done.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((event.result.ok, event.result.failed), (1, 0));
        let (status, _, _) = app
            .call(
                "POST",
                &format!("{TRASH}/bulk"),
                Some(json!({"action": "purge", "selection": {"type": "ids", "ids": []}})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        // Empty, audit and sweep.
        library.trash_media_file(ids[2], None, true).await.unwrap();
        let (status, body, _) = app
            .call("POST", &format!("{TRASH}/empty"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["count"], 1);
        let (status, audit, _) = app
            .call("POST", &format!("{TRASH}/audit"), None, &admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{audit}");
        assert_eq!(audit, json!({"retained": [], "orphaned": []}));
        let (status, body, _) = app
            .call("POST", &format!("{TRASH}/sweep"), Some(audit), &admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"swept": 0, "bytes": 0, "skipped": 0}));
    }
}

#[tokio::test]
async fn unrated_count_is_admin_only_and_skips_rated_titles() {
    const PATH: &str = "/api/v1/library/unrated/count";
    for backend in backends() {
        let app = App::new(backend, &[]).await;
        let admin = app.session("admin", Role::Admin).await;
        let user = app.session("viewer", Role::User).await;
        for (title, age) in [
            ("Quiet Harbor", "NULL"),
            ("Paper Moons", "12"),
            ("Tin Sky", "0"),
        ] {
            execute_all(
                &app.state.db,
                &[&format!(
                    "INSERT INTO media_items (id, type, title, monitored, content_rating_age, inserted_at, updated_at) \
                     VALUES ('{}', 'movie', '{title}', true, {age}, '{TS}', '{TS}')",
                    Uuid::new_v4()
                )],
            )
            .await;
        }
        assert_eq!(
            app.call("GET", PATH, None, "").await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            app.call("GET", PATH, None, &user).await.0,
            StatusCode::FORBIDDEN
        );
        let (status, body, _) = app.call("GET", PATH, None, &admin).await;
        assert_eq!((status, body), (StatusCode::OK, json!({"count": 1})));
    }
}
