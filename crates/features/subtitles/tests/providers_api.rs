//! The provider configurations: the merged list (rows, YAML, built-in
//! defaults) and the admin REST routes under `/api/v1/subtitles`.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use axum::http::StatusCode;
use common::{Env, Options};
use mydia_core::auth::Role;
use mydia_db::harness::backends;
use serde_json::{Value, json};

const YAML: &str = "\
subtitle_providers:
  - name: Yaml OS
    type: opensubtitles
    priority: 40
    api_key: k
    username: u
    password: p
  - name: Yaml Off
    type: gestdown
    enabled: false
    priority: 1
  - name: Broken
    type: nonsense
";

async fn env(backend: mydia_db::Backend, yaml: &str) -> Env {
    Env::with(
        backend,
        Options {
            yaml: Some(yaml.to_owned()),
            ..Options::default()
        },
    )
    .await
}

fn summary(list: &Value) -> Vec<(String, String, String, bool, i64)> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["name"].as_str().unwrap().to_owned(),
                p["type"].as_str().unwrap().to_owned(),
                p["source"].as_str().unwrap().to_owned(),
                p["enabled"].as_bool().unwrap(),
                p["priority"].as_i64().unwrap(),
            )
        })
        .collect()
}

fn s(v: &str) -> String {
    v.to_owned()
}

#[tokio::test]
async fn list_merges_rows_yaml_and_builtin_defaults() {
    for backend in backends() {
        let env = env(backend, YAML).await;
        let admin = env.user_with_role(Role::Admin, None).await;
        let list = env
            .send("GET", "/api/v1/subtitles/providers", Some(&admin), None)
            .await;
        assert_eq!(list.status, StatusCode::OK);
        let body = list.json();
        // The invalid YAML entry is skipped; a YAML entry of a type replaces
        // its default (Gestdown); OpenSubtitles and SubDL are off by default,
        // so only the enabled built-ins appear.
        assert_eq!(
            summary(&body),
            [
                (s("Yaml OS"), s("opensubtitles"), s("runtime"), true, 40),
                (s("Mydia Relay"), s("relay"), s("registry"), true, 30),
                (s("Yaml Off"), s("gestdown"), s("runtime"), false, 1),
            ]
        );
        let enabled: Vec<_> = env
            .search()
            .providers(true)
            .await
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(enabled, ["Yaml OS", "Mydia Relay"]);
        assert_eq!(body[0]["id"], "runtime::subtitle_provider::Yaml OS");
        assert_eq!(body[0]["has_api_key"], true);
        assert_eq!(body[0]["has_password"], true);
        assert_eq!(body[0]["username"], "u");
        assert!(body[0].get("password").is_none() && body[0].get("api_key").is_none());
        assert_eq!(body[1]["id"], "registry::relay");
        assert_eq!(body[1]["available"], true);

        // A row of a type replaces that type's default.
        env.provider_row("My Relay", "relay", 5, &[]).await;
        let body = env
            .send("GET", "/api/v1/subtitles/providers", Some(&admin), None)
            .await
            .json();
        assert_eq!(
            summary(&body),
            [
                (s("Yaml OS"), s("opensubtitles"), s("runtime"), true, 40),
                (s("My Relay"), s("relay"), s("database"), true, 5),
                (s("Yaml Off"), s("gestdown"), s("runtime"), false, 1),
            ]
        );

        let user = env.user(None).await;
        let denied = env
            .send("GET", "/api/v1/subtitles/providers", Some(&user), None)
            .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
        let anonymous = env
            .send("GET", "/api/v1/subtitles/providers", None, None)
            .await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);

        let types = env
            .send(
                "GET",
                "/api/v1/subtitles/provider-types",
                Some(&admin),
                None,
            )
            .await
            .json();
        assert_eq!(
            types,
            json!([
                {"type": "relay", "name": "Mydia Relay", "requires_credentials": false},
                {"type": "opensubtitles", "name": "OpenSubtitles", "requires_credentials": true},
                {"type": "gestdown", "name": "Gestdown", "requires_credentials": false},
                {"type": "subdl", "name": "SubDL", "requires_credentials": true},
            ])
        );
    }
}

#[tokio::test]
async fn admin_creates_edits_toggles_tests_and_deletes_providers() {
    for backend in backends() {
        // Only the first YAML entry: Gestdown keeps its built-in default.
        let yaml = YAML.split("  - name: Yaml Off").next().unwrap();
        let env = env(backend, yaml).await;
        let admin = env.user_with_role(Role::Admin, None).await;
        let send = |method: &'static str, uri: String, body: Option<Value>| {
            let env = &env;
            let admin = admin.clone();
            async move { env.send(method, &uri, Some(&admin), body).await }
        };
        let base = "/api/v1/subtitles/providers";

        let invalid = send(
            "POST",
            s(base),
            Some(json!({"name": "SubDL", "type": "subdl"})),
        )
        .await;
        assert_eq!(invalid.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            invalid.json()["error"]["message"],
            "SubDL requires an API key"
        );
        let invalid = send(
            "POST",
            s(base),
            Some(json!({"name": "", "type": "bogus", "priority": -1})),
        )
        .await;
        assert_eq!(
            invalid.json()["error"]["message"],
            "name can't be blank; type is invalid; priority must be greater than or equal to 0"
        );
        let invalid = send(
            "POST",
            s(base),
            Some(json!({"name": "OS", "type": "opensubtitles", "api_key": "k"})),
        )
        .await;
        assert_eq!(
            invalid.json()["error"]["message"],
            "OpenSubtitles requires an API key, a username and a password"
        );

        let created = send(
            "POST",
            s(base),
            Some(json!({"name": "SubDL", "type": "subdl", "api_key": "secret", "priority": 15})),
        )
        .await;
        assert_eq!(created.status, StatusCode::CREATED);
        let created = created.json();
        assert_eq!(created["source"], "database");
        assert_eq!(created["has_api_key"], true);
        assert_eq!(created["enabled"], true);
        let id = created["id"].as_str().unwrap().to_owned();
        let duplicate = send(
            "POST",
            s(base),
            Some(json!({"name": "SubDL", "type": "gestdown"})),
        )
        .await;
        assert_eq!(
            duplicate.json()["error"]["message"],
            "name has already been taken"
        );

        let tested = send("POST", format!("{base}/{id}/test"), None).await.json();
        assert_eq!(
            tested,
            json!({"valid": true, "message": "Provider configuration is valid"})
        );

        // Absent keeps, an empty secret clears.
        let edited = send(
            "PATCH",
            format!("{base}/{id}"),
            Some(json!({"priority": 3})),
        )
        .await
        .json();
        assert_eq!(edited["priority"], 3);
        assert_eq!(edited["has_api_key"], true);
        let cleared = send(
            "PATCH",
            format!("{base}/{id}"),
            Some(json!({"api_key": ""})),
        )
        .await;
        assert_eq!(cleared.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            cleared.json()["error"]["message"],
            "SubDL requires an API key"
        );

        // Editing a built-in default stores a row from its values.
        let relay = send(
            "PATCH",
            format!("{base}/registry::relay"),
            Some(json!({"priority": 99})),
        )
        .await;
        assert_eq!(relay.status, StatusCode::OK);
        let relay = relay.json();
        assert_eq!(relay["source"], "database");
        assert_eq!(relay["name"], "Mydia Relay");
        assert_eq!(relay["priority"], 99);
        assert_ne!(relay["id"], "registry::relay");
        let gone = send("PATCH", format!("{base}/registry::relay"), Some(json!({}))).await;
        assert_eq!(gone.status, StatusCode::NOT_FOUND);
        assert_eq!(gone.json()["error"]["message"], "Provider not found");

        let toggled = send("POST", format!("{base}/registry::gestdown/toggle"), None)
            .await
            .json();
        assert_eq!(toggled["enabled"], false);
        assert_eq!(toggled["source"], "database");
        let gestdown = toggled["id"].as_str().unwrap().to_owned();
        let back = send("POST", format!("{base}/{gestdown}/toggle"), None)
            .await
            .json();
        assert_eq!(back["enabled"], true);

        let runtime = format!("{base}/runtime::subtitle_provider::Yaml%20OS");
        let refused = send("PATCH", runtime.clone(), Some(json!({"priority": 1}))).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            refused.json()["error"]["message"],
            "Cannot edit a runtime-configured provider. Configure it in the database instead."
        );
        let refused = send("POST", format!("{runtime}/toggle"), None).await;
        assert_eq!(
            refused.json()["error"]["message"],
            "Cannot toggle a runtime-configured provider from the UI"
        );
        let refused = send("DELETE", runtime.clone(), None).await;
        assert_eq!(
            refused.json()["error"]["message"],
            "Cannot delete a built-in or runtime provider"
        );
        let tested = send("POST", format!("{runtime}/test"), None).await.json();
        assert_eq!(tested["valid"], true);

        let deleted = send("DELETE", format!("{base}/{id}"), None).await;
        assert_eq!(deleted.status, StatusCode::NO_CONTENT);
        let again = send("DELETE", format!("{base}/{id}"), None).await;
        assert_eq!(again.status, StatusCode::NOT_FOUND);

        let user = env.user(None).await;
        let denied = env
            .send(
                "POST",
                base,
                Some(&user),
                Some(json!({"name": "x", "type": "gestdown"})),
            )
            .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
    }
}
