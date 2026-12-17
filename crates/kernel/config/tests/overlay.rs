//! The `config_settings` overlay: above YAML, below env, never for `database`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::collections::HashMap;

use mydia_config::{ConfigError, DatabaseConfig, LoadOptions, ServerConfig, load, load_bootstrap};
use mydia_db::harness::{TestDb, backends};
use mydia_db::{Backend, Db};
use sea_orm::{ConnectionTrait, Statement};

async fn insert(db: &Db, key: &str, value: &str) {
    let id = uuid_like(key);
    let sql = match db.backend() {
        Backend::Sqlite => format!(
            "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
             VALUES ('{id}', '{key}', '{value}', 'test', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
        ),
        Backend::Postgres => format!(
            "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
             VALUES ('{id}'::uuid, '{key}', '{value}', 'test', '2026-01-01 00:00:00', '2026-01-01 00:00:00')"
        ),
    };
    db.conn()
        .execute_raw(Statement::from_string(
            db.conn().get_database_backend(),
            sql,
        ))
        .await
        .unwrap();
}

fn uuid_like(seed: &str) -> String {
    let mut h: u128 = 0xcbf2_9ce4_8422_2325;
    for b in seed.bytes() {
        h = h.wrapping_mul(0x1000_0000_01b3).wrapping_add(u128::from(b));
    }
    let hex = format!("{h:032x}");
    format!(
        "{}-{}-4{}-8{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}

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

#[tokio::test]
async fn overlay_overrides_yaml_but_not_env() {
    for backend in backends() {
        let t = TestDb::migrated(backend).await;
        insert(t.db(), "server.url_host", "overlay.example").await;
        insert(t.db(), "server.port", "4300").await;
        let yaml = "server:\n  url_host: yaml.example\n  port: 4100\n  host: 127.0.0.1\n";

        let (o, _d) = opts(yaml, &[]);
        let cfg = load(&o, t.db()).await.unwrap();
        let s: ServerConfig = cfg.section().unwrap();
        assert_eq!(s.url_host, "overlay.example", "{backend:?}");
        assert_eq!(s.port, 4300, "numeric overlay value, {backend:?}");
        assert_eq!(s.host, "127.0.0.1", "yaml still applies, {backend:?}");

        let (o, _d) = opts(yaml, &[("URL_HOST", "env.example")]);
        let cfg = load(&o, t.db()).await.unwrap();
        let s: ServerConfig = cfg.section().unwrap();
        assert_eq!(s.url_host, "env.example", "{backend:?}");
        assert_eq!(s.port, 4300, "{backend:?}");
    }
}

#[tokio::test]
async fn overlay_never_applies_to_database_section() {
    for backend in backends() {
        let t = TestDb::migrated(backend).await;
        insert(t.db(), "database.pool_size", "99").await;
        let (o, _d) = opts("", &[]);
        assert_eq!(load_bootstrap(&o).unwrap().database.pool_size, None);
        let cfg = load(&o, t.db()).await.unwrap();
        let d: DatabaseConfig = cfg.section().unwrap();
        assert_eq!(d.pool_size, None, "{backend:?}");
    }
}

#[tokio::test]
async fn unusable_overlay_rows_are_skipped_like_elixir() {
    let t = TestDb::migrated(Backend::Sqlite).await;
    insert(t.db(), "server.port", "not-a-port").await;
    insert(t.db(), "server.url_host", "db.example").await;
    let (o, _d) = opts("", &[]);
    let cfg = load(&o, t.db()).await.unwrap();
    let s = cfg.section::<ServerConfig>().unwrap();
    assert_eq!(s.port, 4000, "the bad row is skipped");
    assert_eq!(s.url_host, "db.example", "the good row still applies");

    // A value that casts but does not fit the field (u16) is skipped too.
    let t = TestDb::migrated(Backend::Sqlite).await;
    insert(t.db(), "server.port", "99999").await;
    let cfg = load(&o, t.db()).await.unwrap();
    assert_eq!(cfg.section::<ServerConfig>().unwrap().port, 4000);
}

#[tokio::test]
async fn valid_url_scheme_rows_apply_and_invalid_ones_fail_load() {
    let t = TestDb::migrated(Backend::Sqlite).await;
    insert(t.db(), "server.url_scheme", "https").await;
    let (o, _d) = opts("", &[]);
    let cfg = load(&o, t.db()).await.unwrap();
    assert_eq!(cfg.section::<ServerConfig>().unwrap().url_scheme, "https");

    // Elixir's `server.url_scheme` row casts to string and then fails the
    // schema's inclusion check on reload, unlike an uncastable row.
    for bad in ["ftp", "HTTPS", " https", "https "] {
        let t = TestDb::migrated(Backend::Sqlite).await;
        insert(t.db(), "server.url_scheme", bad).await;
        let (o, _d) = opts("", &[]);
        let cfg = load(&o, t.db()).await.unwrap();
        let err = cfg.section::<ServerConfig>().unwrap_err();
        let msg = err.to_string();
        assert!(matches!(err, ConfigError::Section { .. }), "{bad:?}: {err}");
        assert_eq!(
            msg,
            "invalid configuration for section `server`: `server.url_scheme`: expected one of: http, https",
            "{bad:?}"
        );
    }
}

#[tokio::test]
async fn invalid_env_value_still_fails_and_names_the_variable() {
    let t = TestDb::migrated(Backend::Sqlite).await;
    let (o, _d) = opts("", &[("PORT", "not-a-port")]);
    let cfg = load(&o, t.db()).await.unwrap();
    let msg = cfg.section::<ServerConfig>().unwrap_err().to_string();
    assert!(msg.contains("server.port"), "{msg}");
    assert!(msg.contains("PORT"), "{msg}");
}

#[tokio::test]
async fn postgres_built_from_elixir_vars_connects() {
    use mydia_db::{DbConfig, connect};
    let Some(t) = pg().await else { return };
    let u = url::Url::parse(t.url()).unwrap();
    let mut env = HashMap::new();
    env.insert("DATABASE_TYPE".to_owned(), "postgres".to_owned());
    env.insert("DATABASE_HOST".to_owned(), u.host_str().unwrap().to_owned());
    env.insert(
        "DATABASE_PORT".to_owned(),
        u.port().unwrap_or(5432).to_string(),
    );
    env.insert(
        "DATABASE_NAME".to_owned(),
        u.path().trim_start_matches('/').to_owned(),
    );
    env.insert("DATABASE_USER".to_owned(), u.username().to_owned());
    if let Some(p) = u.password() {
        env.insert("DATABASE_PASSWORD".to_owned(), p.to_owned());
    }
    let cfg: DbConfig = DatabaseConfig::default().resolve(&env).unwrap();
    let db = connect(&cfg).await.expect("connect via Elixir-style vars");
    assert_eq!(db.backend(), Backend::Postgres);
}

async fn pg() -> Option<TestDb> {
    backends()
        .into_iter()
        .any(|b| b == Backend::Postgres)
        .then_some(())?;
    Some(TestDb::migrated(Backend::Postgres).await)
}

#[tokio::test]
async fn raw_env_and_yaml_list_accessors() {
    let t = TestDb::migrated(Backend::Sqlite).await;
    let yaml = "LIBRARY_PATHS:\n  - path: /a\n    type: movies\n";
    let (o, _d) = opts(yaml, &[("LIBRARY_PATH_1_PATH", "/b"), ("PORT", "4000")]);
    let cfg = load(&o, t.db()).await.unwrap();
    let vars = cfg.env_with_prefix("LIBRARY_PATH_");
    assert_eq!(vars.len(), 1, "{vars:?}");
    assert_eq!(
        vars.get("LIBRARY_PATH_1_PATH").map(String::as_str),
        Some("/b")
    );
    assert!(cfg.env_with_prefix("").is_empty());
    assert_eq!(
        cfg.yaml_raw("library_paths"),
        Some(serde_json::json!([{"path": "/a", "type": "movies"}]))
    );
    assert_eq!(cfg.yaml_raw("nothing"), None);
}

/// `Config::db_config` resolves the connection as boot does, the overlay
/// never taking part.
#[tokio::test]
async fn db_config_resolves_like_bootstrap() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        insert(test_db.db(), "database.path", "/overlay.db").await;
        let (o, _d) = opts(
            "database:\n  path: /yaml.db\n",
            &[("DATABASE_TYPE", "postgres"), ("DATABASE_HOST", "db.lan")],
        );
        let config = load(&o, test_db.db()).await.unwrap();
        assert_eq!(
            config.db_config().unwrap(),
            load_bootstrap(&o).unwrap().db,
            "{backend:?}"
        );
        assert_eq!(config.db_config().unwrap().location(), "db.lan:5432/mydia");
        let (o, _d) = opts("database:\n  path: /yaml.db\n", &[]);
        let config = load(&o, test_db.db()).await.unwrap();
        assert_eq!(config.db_config().unwrap().url, "sqlite:///yaml.db");
    }
}

/// `TZ` names the instance zone; unset or not a zone name is UTC.
#[tokio::test]
async fn instance_time_zone_comes_from_tz() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    for (tz, expected) in [
        (Some("America/New_York"), "America/New_York"),
        (Some(":Europe/Rome"), "Europe/Rome"),
        (Some("EST5EDT,M3.2.0,M11.1.0"), "Etc/UTC"),
        (Some(""), "Etc/UTC"),
        (None, "Etc/UTC"),
    ] {
        let env: Vec<(&str, &str)> = tz.map(|tz| ("TZ", tz)).into_iter().collect();
        let (o, _d) = opts("", &env);
        let config = load(&o, test_db.db()).await.unwrap();
        assert_eq!(config.instance_time_zone(), expected, "{tz:?}");
    }
}
