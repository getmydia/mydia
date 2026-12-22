//! `PUT /api/v1/accounts/me/avatar` and `GET /generated/avatars/{name}`.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use mydia_accounts::MAX_AVATAR_BYTES;
use mydia_config::GeneratedMediaBase;
use mydia_core::auth::Role;
use serde_json::{Value, json};

use crate::common::{App, Resp, backends_or_sqlite};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really a picture";
const GIF: &[u8] = b"GIF89a not really a picture";

async fn app(backend: mydia_db::Backend, base: &Path) -> App {
    let base = base.to_owned();
    App::with_env(backend, &[], move |services| {
        services.insert(Arc::new(GeneratedMediaBase(base))).unwrap();
    })
    .await
}

async fn upload(app: &App, bytes: Vec<u8>, cookie: Option<&str>) -> Resp {
    let mut req = Request::put("/api/v1/accounts/me/avatar")
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header("x-mydia-csrf", "1");
    if let Some(cookie) = cookie {
        req = req.header(header::COOKIE, cookie);
    }
    app.send(req.body(Body::from(bytes)).unwrap()).await
}

fn stored(base: &Path) -> Vec<String> {
    std::fs::read_dir(base.join("avatars"))
        .map(|dir| {
            dir.map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

fn url(res: &Resp) -> String {
    res.body["avatar_url"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn an_upload_is_served_and_replaced_and_removed() {
    for backend in backends_or_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(backend, dir.path()).await;
        let id = app.create_user("viewer", Role::User, "password1").await;
        let cookie = app.session_for("viewer", "password1").await;

        let first = upload(&app, PNG.to_vec(), Some(&cookie)).await;
        assert_eq!(first.status, StatusCode::OK, "{}", first.body);
        let first_url = url(&first);
        assert!(first_url.starts_with(&format!("/generated/avatars/avatar-{id}-")));
        assert!(
            Path::new(&first_url)
                .extension()
                .is_some_and(|e| e == "png")
        );

        let served = app.get(&first_url, None).await;
        assert_eq!(served.status, StatusCode::OK);
        assert_eq!(served.header("content-type"), Some("image/png"));
        assert_eq!(served.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(
            served.header("cache-control"),
            Some("public, max-age=31536000")
        );

        // A new upload replaces the file.
        let second = upload(&app, GIF.to_vec(), Some(&cookie)).await;
        let second_url = url(&second);
        assert_eq!(stored(dir.path()).len(), 1);
        assert_eq!(
            app.get(&first_url, None).await.status,
            StatusCode::NOT_FOUND
        );
        let served = app.get(&second_url, None).await;
        assert_eq!(served.header("content-type"), Some("image/gif"));

        // Saving the profile with the same avatar keeps it; clearing it
        // deletes the file.
        let kept = app
            .json(
                "PATCH",
                "/api/v1/accounts/me",
                json!({"display_name": "V", "avatar_url": second_url}),
                Some(&cookie),
            )
            .await;
        assert_eq!(kept.status, StatusCode::OK, "{}", kept.body);
        assert_eq!(stored(dir.path()).len(), 1);
        let cleared = app
            .json(
                "PATCH",
                "/api/v1/accounts/me",
                json!({"avatar_url": ""}),
                Some(&cookie),
            )
            .await;
        assert_eq!(cleared.body["avatar_url"], Value::Null);
        assert!(stored(dir.path()).is_empty());
    }
}

#[tokio::test]
async fn refuses_what_is_not_a_small_image() {
    for backend in backends_or_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(backend, dir.path()).await;
        app.create_user("viewer", Role::User, "password1").await;
        let cookie = app.session_for("viewer", "password1").await;

        let svg = upload(&app, b"<svg onload='x()'/>".to_vec(), Some(&cookie)).await;
        assert_eq!(svg.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            svg.body["error"]["message"],
            "Unacceptable file type. Please upload a JPG, PNG, WebP, or GIF."
        );
        let mut large = PNG.to_vec();
        large.resize(MAX_AVATAR_BYTES + 1, 0);
        let large = upload(&app, large, Some(&cookie)).await;
        assert_eq!(large.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            large.body["error"]["message"],
            "Image is too large (maximum 5MB)"
        );
        let anonymous = upload(&app, PNG.to_vec(), None).await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
        assert!(stored(dir.path()).is_empty());
    }
}

#[tokio::test]
async fn serves_nothing_but_avatars_and_spares_other_users_files() {
    for backend in backends_or_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(backend, dir.path()).await;
        app.create_user("one", Role::User, "password1").await;
        app.create_user("two", Role::User, "password1").await;
        let one = app.session_for("one", "password1").await;
        let two = app.session_for("two", "password1").await;
        let theirs = url(&upload(&app, PNG.to_vec(), Some(&one)).await);
        std::fs::write(dir.path().join("secret.png"), PNG).unwrap();
        std::fs::write(dir.path().join("avatars/note.html"), "x").unwrap();
        for path in [
            "/generated/avatars/..%2Fsecret.png",
            "/generated/avatars/note.html",
            "/generated/avatars/avatar-missing.png",
        ] {
            assert_eq!(
                app.get(path, None).await.status,
                StatusCode::NOT_FOUND,
                "{path}"
            );
        }

        // Pointing at someone else's upload, then away from it, keeps it.
        for avatar in [theirs.as_str(), ""] {
            app.json(
                "PATCH",
                "/api/v1/accounts/me",
                json!({ "avatar_url": avatar }),
                Some(&two),
            )
            .await;
        }
        assert_eq!(app.get(&theirs, None).await.status, StatusCode::OK);
    }
}
