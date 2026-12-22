//! Cross-key `auth` validation: at least one sign-in method, OIDC credentials
//! when enabled, and the OIDC default role, from env, YAML and the overlay.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::collections::HashMap;

use mydia_config::{ConfigError, ConfigHandle, LoadOptions, load};
use mydia_db::harness::{TestDb, backends};
use mydia_db::{Backend, Db};
use sea_orm::{ConnectionTrait, Statement};

fn opts(yaml: &str, env: &[(&str, &str)]) -> (LoadOptions, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yml");
    std::fs::write(&path, yaml).unwrap();
    (
        LoadOptions {
            config_file: path,
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<HashMap<_, _>>(),
        },
        dir,
    )
}

async fn insert(db: &Db, key: &str, value: &str) {
    let id = format!("{:032x}", key.len() as u128 * 7919 + value.len() as u128);
    let id = format!(
        "{}-{}-4{}-8{}-{}",
        &id[0..8],
        &id[8..12],
        &id[13..16],
        &id[17..20],
        &id[20..32]
    );
    let (cast, ts) = match db.backend() {
        Backend::Sqlite => ("", "2026-01-01T00:00:00Z"),
        Backend::Postgres => ("::uuid", "2026-01-01 00:00:00"),
    };
    db.conn()
        .execute_raw(Statement::from_string(
            db.conn().get_database_backend(),
            format!(
                "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                 VALUES ('{id}'{cast}, '{key}', '{value}', 'auth', '{ts}', '{ts}')"
            ),
        ))
        .await
        .unwrap();
}

async fn load_error(yaml: &str, env: &[(&str, &str)]) -> ConfigError {
    let t = TestDb::migrated(Backend::Sqlite).await;
    let (o, _d) = opts(yaml, env);
    load(&o, t.db()).await.expect_err("config must fail")
}

async fn loads_ok(yaml: &str, env: &[(&str, &str)]) {
    let t = TestDb::migrated(Backend::Sqlite).await;
    let (o, _d) = opts(yaml, env);
    load(&o, t.db()).await.unwrap();
}

const OIDC_CREDS: &[(&str, &str)] = &[
    ("OIDC_ENABLED", "true"),
    ("OIDC_ISSUER", "https://issuer.example.test"),
    ("OIDC_CLIENT_ID", "mydia-client"),
    ("OIDC_CLIENT_SECRET", "secret"),
];

#[tokio::test]
async fn at_least_one_authentication_method_must_be_enabled() {
    let err = load_error("", &[("LOCAL_AUTH_ENABLED", "false")]).await;
    assert!(
        err.to_string()
            .contains("at least one authentication method (local or OIDC) must be enabled"),
        "{err}"
    );

    let yaml = "auth:\n  local_enabled: false\n  oidc_enabled: false\n";
    let err = load_error(yaml, &[]).await;
    assert!(
        err.to_string()
            .contains("at least one authentication method (local or OIDC) must be enabled"),
        "{err}"
    );

    // Turning local off is valid once OIDC is enabled and configured.
    let mut env = OIDC_CREDS.to_vec();
    env.push(("LOCAL_AUTH_ENABLED", "false"));
    loads_ok("", &env).await;

    // OIDC enabled with local on is also valid.
    loads_ok("", OIDC_CREDS).await;
}

#[tokio::test]
async fn oidc_enabled_requires_client_credentials_and_an_issuer_or_discovery_uri() {
    let err = load_error("", &[("OIDC_ENABLED", "true")]).await;
    let msg = err.to_string();
    assert!(msg.contains("auth.oidc_client_id"), "{msg}");
    assert!(msg.contains("auth.oidc_client_secret"), "{msg}");
    assert!(
        msg.contains("either oidc_issuer or oidc_discovery_document_uri must be provided when OIDC is enabled"),
        "{msg}"
    );

    let err = load_error(
        "",
        &[
            ("OIDC_ENABLED", "true"),
            ("OIDC_ISSUER", "https://issuer.example.test"),
        ],
    )
    .await;
    let msg = err.to_string();
    assert!(msg.contains("auth.oidc_client_id"), "{msg}");
    assert!(msg.contains("auth.oidc_client_secret"), "{msg}");

    // Discovery document URI is accepted instead of issuer.
    loads_ok(
        "",
        &[
            ("OIDC_ENABLED", "true"),
            (
                "OIDC_DISCOVERY_DOCUMENT_URI",
                "https://issuer.example.test/.well-known/openid-configuration",
            ),
            ("OIDC_CLIENT_ID", "mydia-client"),
            ("OIDC_CLIENT_SECRET", "secret"),
        ],
    )
    .await;
}

#[tokio::test]
async fn unknown_default_role_is_rejected_not_mapped_to_guest() {
    let err = load_error("", &[("OIDC_DEFAULT_ROLE", "admin")]).await;
    assert!(
        err.to_string()
            .contains("auth.oidc_default_role: \"admin\" is not one of guest, readonly, user"),
        "{err}"
    );
    let yaml = "auth:\n  oidc_default_role: superuser\n";
    assert!(
        load_error(yaml, &[])
            .await
            .to_string()
            .contains("oidc_default_role")
    );
    for role in ["guest", "readonly", "user"] {
        loads_ok("", &[("OIDC_DEFAULT_ROLE", role)]).await;
    }
}

#[tokio::test]
async fn overlay_auth_rules_and_invalid_rows() {
    for backend in backends() {
        let t = TestDb::migrated(backend).await;
        // A stored row disabling local auth with OIDC off is invalid.
        insert(t.db(), "auth.local_enabled", "false").await;
        let (o, _d) = opts("", &[]);
        let err = load(&o, t.db()).await.expect_err("must fail");
        assert!(
            err.to_string()
                .contains("at least one authentication method (local or OIDC) must be enabled"),
            "{err}"
        );

        // Usable rows making a valid OIDC config load.
        insert(t.db(), "auth.oidc_enabled", "yes").await;
        insert(t.db(), "auth.oidc_issuer", "https://issuer.example.test").await;
        insert(t.db(), "auth.oidc_client_id", "mydia-client").await;
        insert(t.db(), "auth.oidc_client_secret", "secret").await;
        let cfg = load(&o, t.db()).await.unwrap();

        // Previewing a change without writing: disabling local auth is valid
        // now, but removing the OIDC client secret is not.
        cfg.validate_auth_with_overlay_change("auth.local_enabled", Some("true"))
            .unwrap();
        let err = cfg
            .validate_auth_with_overlay_change("auth.oidc_client_secret", None)
            .unwrap_err();
        assert!(err.to_string().contains("auth.oidc_client_secret"), "{err}");

        // An unusable stored default role is skipped like Elixir's merge.
        let t = TestDb::migrated(backend).await;
        insert(t.db(), "auth.oidc_default_role", "admin").await;
        let (o, _d) = opts("", &[]);
        load(&o, t.db()).await.unwrap();
    }
}

#[tokio::test]
async fn boolean_tokens_accept_no_and_off_and_invalid_env_fails() {
    // local=false + oidc=true creds, with off/no forms.
    loads_ok(
        "",
        &[
            ("LOCAL_AUTH_ENABLED", "off"),
            ("OIDC_ENABLED", "on"),
            ("OIDC_ISSUER", "https://issuer.example.test"),
            ("OIDC_CLIENT_ID", "mydia-client"),
            ("OIDC_CLIENT_SECRET", "secret"),
        ],
    )
    .await;
    loads_ok(
        "",
        &[
            ("LOCAL_AUTH_ENABLED", "NO"),
            ("OIDC_ENABLED", "YES"),
            ("OIDC_ISSUER", "https://issuer.example.test"),
            ("OIDC_CLIENT_ID", "mydia-client"),
            ("OIDC_CLIENT_SECRET", "secret"),
        ],
    )
    .await;
    let err = load_error("", &[("LOCAL_AUTH_ENABLED", "maybe")]).await;
    assert!(matches!(err, ConfigError::InvalidValue { .. }), "{err}");
}

#[tokio::test]
async fn config_handle_reload_rejects_an_invalid_auth_combination() {
    for backend in backends() {
        let t = TestDb::migrated(backend).await;
        let (o, _d) = opts("", &[]);
        let handle = ConfigHandle::new(load(&o, t.db()).await.unwrap(), o);
        insert(t.db(), "auth.local_enabled", "false").await;
        assert!(handle.reload(t.db()).await.is_err());
    }
}
