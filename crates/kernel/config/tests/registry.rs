//! Resolution with provenance, value parsing, the registry and reloading.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::collections::HashMap;

use mydia_config::{
    ConfigHandle, LoadOptions, ServerConfig, SettingDef, SettingKind, SettingsRegistry, Source,
    load, parse_value,
};
use mydia_db::harness::{TestDb, backends};
use mydia_db::{Backend, Db};
use sea_orm::{ConnectionTrait, Statement};
use serde_json::json;

async fn exec(db: &Db, sql: String) {
    db.conn()
        .execute_raw(Statement::from_string(
            db.conn().get_database_backend(),
            sql,
        ))
        .await
        .unwrap();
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
    exec(
        db,
        format!(
            "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
             VALUES ('{id}'{cast}, '{key}', '{value}', 'server', '{ts}', '{ts}')"
        ),
    )
    .await;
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

const YAML: &str = "server:\n  url_host: yaml.example\n";

#[tokio::test]
async fn resolve_reports_env_over_database_over_yaml_over_default() {
    let kind = SettingKind::String;
    let vars = ["URL_HOST", "PHX_HOST"];
    for backend in backends() {
        let t = TestDb::migrated(backend).await;
        insert(t.db(), "server.url_host", "db.example").await;

        let (o, _d) = opts(YAML, &[("PHX_HOST", "env.example")]);
        let cfg = load(&o, t.db()).await.unwrap();
        let r = cfg.resolve("server.url_host", &kind, &vars);
        assert_eq!(r.value, Some(json!("env.example")), "{backend:?}");
        assert_eq!(r.source, Source::Env);
        assert_eq!(r.env_var, Some("PHX_HOST"));

        let (o, _d) = opts(YAML, &[]);
        let cfg = load(&o, t.db()).await.unwrap();
        let r = cfg.resolve("server.url_host", &kind, &vars);
        assert_eq!(r.value, Some(json!("db.example")), "{backend:?}");
        assert_eq!(r.source, Source::Database);
        assert_eq!(r.env_var, None);

        exec(t.db(), "DELETE FROM config_settings".to_owned()).await;
        let cfg = load(&o, t.db()).await.unwrap();
        let r = cfg.resolve("server.url_host", &kind, &vars);
        assert_eq!(r.value, Some(json!("yaml.example")), "{backend:?}");
        assert_eq!(r.source, Source::Yaml);

        let (o, _d) = opts("", &[]);
        let cfg = load(&o, t.db()).await.unwrap();
        let r = cfg.resolve("server.url_host", &kind, &vars);
        assert_eq!(r.value, Some(json!("localhost")), "{backend:?}");
        assert_eq!(r.source, Source::Default);

        let r = cfg.resolve("server.guardian_secret_key", &kind, &[]);
        assert_eq!((r.value, r.source), (None, Source::Default));
        let r = cfg.resolve("auth.unknown", &kind, &[]);
        assert_eq!((r.value, r.source), (None, Source::Default));
    }
}

#[test]
fn source_serializes_like_elixir() {
    let names: Vec<_> = [Source::Env, Source::Database, Source::Yaml, Source::Default]
        .iter()
        .map(|s| serde_json::to_value(s).unwrap())
        .collect();
    assert_eq!(
        names,
        [
            json!("environment_variable"),
            json!("database"),
            json!("yaml"),
            json!("default")
        ]
    );
}

#[test]
fn parse_value_matches_elixir_casts() {
    assert_eq!(parse_value(&SettingKind::Bool, "yes"), Ok(json!(true)));
    assert_eq!(parse_value(&SettingKind::Bool, "on"), Ok(json!(true)));
    assert_eq!(parse_value(&SettingKind::Bool, "1"), Ok(json!(true)));
    assert_eq!(parse_value(&SettingKind::Bool, "no"), Ok(json!(false)));
    assert_eq!(parse_value(&SettingKind::Bool, "off"), Ok(json!(false)));
    assert_eq!(parse_value(&SettingKind::Bool, "0"), Ok(json!(false)));
    assert_eq!(parse_value(&SettingKind::Bool, " FALSE "), Ok(json!(false)));
    assert!(parse_value(&SettingKind::Bool, "maybe").is_err());
    assert_eq!(
        parse_value(&SettingKind::StrictBool, " TRUE "),
        Ok(json!(true))
    );
    assert_eq!(parse_value(&SettingKind::StrictBool, "1"), Ok(json!(true)));
    assert_eq!(parse_value(&SettingKind::StrictBool, "0"), Ok(json!(false)));
    for bad in ["yes", "on", "no", "off", "maybe"] {
        assert!(
            parse_value(&SettingKind::StrictBool, bad).is_err(),
            "{bad:?}"
        );
    }
    assert_eq!(parse_value(&SettingKind::Int, "12"), Ok(json!(12)));
    assert!(parse_value(&SettingKind::Int, "12x").is_err());
    assert_eq!(
        parse_value(&SettingKind::List, " a, ,b "),
        Ok(json!(["a", "b"]))
    );
    let select = SettingKind::Select(&["x", "y"]);
    assert_eq!(parse_value(&select, "y"), Ok(json!("y")));
    assert!(parse_value(&select, "z").is_err());
    // Selects compare exact strings: no trimming or case folding.
    assert!(parse_value(&select, " y").is_err());
    assert!(parse_value(&select, "Y").is_err());
    let folded = SettingKind::CaseFoldingSelect(&["all_started", "any", "selected"]);
    assert_eq!(
        parse_value(&folded, " ALL_STARTED "),
        Ok(json!("all_started"))
    );
    assert_eq!(parse_value(&folded, "Selected"), Ok(json!("selected")));
    assert!(parse_value(&folded, "watched_by").is_err());
    let url_scheme = SettingKind::Select(mydia_config::URL_SCHEMES);
    for ok in ["http", "https"] {
        assert_eq!(parse_value(&url_scheme, ok), Ok(json!(ok)));
    }
    for bad in ["ftp", "HTTPS", " https", "https ", "https:"] {
        assert!(parse_value(&url_scheme, bad).is_err(), "{bad:?}");
    }
    assert_eq!(parse_value(&SettingKind::String, "hi"), Ok(json!("hi")));
}

fn def(key: &'static str) -> SettingDef {
    SettingDef::new(key, "server", "Label", SettingKind::String)
}

#[test]
fn builder_sets_every_field() {
    let d = SettingDef::new("a.b", "general", "A", SettingKind::Int)
        .env(&["A_B"])
        .default("3")
        .placeholder("none")
        .secret()
        .read_only()
        .db_over_env();
    assert_eq!(d.env, &["A_B"]);
    assert_eq!(d.default, Some("3"));
    assert_eq!(d.default_value(), Some(json!(3)));
    assert_eq!(d.placeholder, Some("none"));
    assert!(d.secret && !d.editable && d.db_over_env);
    let plain = def("a.c");
    assert!(plain.editable && !plain.secret && !plain.db_over_env);
    assert_eq!((plain.default, plain.placeholder), (None, None));
    assert!(plain.normalize.is_none());
    assert_eq!(plain.normalized(" x "), " x ");
}

#[tokio::test]
async fn check_change_normalises_and_check_removal_drops_the_row() {
    for backend in backends() {
        let t = TestDb::migrated(backend).await;
        let (o, _d) = opts("", &[]);
        insert(t.db(), "x.name", "old").await;
        let cfg = load(&o, t.db()).await.unwrap();

        let checked = SettingDef::new("x.name", "general", "Name", SettingKind::String)
            .normalize_with(|raw| raw.trim().to_ascii_lowercase())
            .validate_with(|candidate, _key, _raw| {
                if candidate.overlay_rows().contains_key("x.name") {
                    Ok(())
                } else {
                    Err("must be set".to_owned())
                }
            });
        assert_eq!(checked.normalized("  AbC  "), "abc");
        assert_eq!(checked.check_change(&cfg, "  AbC  "), Ok(()));
        assert_eq!(checked.check_removal(&cfg), Err("must be set".to_owned()));
    }
}

#[tokio::test]
async fn resolve_def_uses_the_def_default_and_db_over_env() {
    for backend in backends() {
        let t = TestDb::migrated(backend).await;
        let flag = SettingDef::new("x.flag", "general", "Flag", SettingKind::Bool)
            .env(&["X_FLAG"])
            .default("true");
        let (o, _d) = opts("", &[]);
        let cfg = load(&o, t.db()).await.unwrap();
        let r = cfg.resolve_def(&flag);
        assert_eq!((r.value, r.source), (Some(json!(true)), Source::Default));

        // A kernel default still wins over a def default.
        let port = SettingDef::new("server.port", "server", "Port", SettingKind::Int).default("1");
        assert_eq!(cfg.resolve_def(&port).value, Some(json!(4000)));

        insert(t.db(), "x.flag", "false").await;
        let (o, _d) = opts("", &[("X_FLAG", "true")]);
        let cfg = load(&o, t.db()).await.unwrap();
        let r = cfg.resolve_def(&flag);
        assert_eq!(
            (r.value, r.source),
            (Some(json!(true)), Source::Env),
            "{backend:?}"
        );
        let r = cfg.resolve_def(&flag.clone().db_over_env());
        assert_eq!(
            (r.value, r.source),
            (Some(json!(false)), Source::Database),
            "{backend:?}"
        );

        // `typed` replaces an unparseable stored value with the default.
        insert(t.db(), "x.count", "abc").await;
        let count = SettingDef::new("x.count", "general", "Count", SettingKind::Int).default("10");
        let cfg = load(&o, t.db()).await.unwrap();
        assert_eq!(cfg.resolve_def(&count).value, Some(json!("abc")));
        assert_eq!(cfg.typed(&count), Some(json!(10)));
        assert_eq!(cfg.typed(&flag), Some(json!(true)));
    }
}

#[tokio::test]
async fn read_only_ignores_stored_rows_and_env_only_the_yaml_file_too() {
    for backend in backends() {
        let t = TestDb::migrated(backend).await;
        insert(t.db(), "x.addr", "stored").await;
        let read_only = SettingDef::new("x.addr", "general", "Address", SettingKind::String)
            .env(&["X_ADDR"])
            .default("fallback")
            .read_only();
        let env_only = read_only.clone().env_only();

        let (o, _d) = opts("x:\n  addr: file\n", &[]);
        let cfg = load(&o, t.db()).await.unwrap();
        let r = cfg.resolve_def(&read_only);
        assert_eq!((r.value, r.source), (Some(json!("file")), Source::Yaml));
        let r = cfg.resolve_def(&env_only);
        assert_eq!(
            (r.value, r.source),
            (Some(json!("fallback")), Source::Default)
        );

        let (o, _d) = opts("x:\n  addr: file\n", &[("X_ADDR", "env")]);
        let cfg = load(&o, t.db()).await.unwrap();
        let r = cfg.resolve_def(&env_only);
        assert_eq!((r.value, r.source), (Some(json!("env")), Source::Env));
    }
}

#[test]
fn registry_rejects_duplicate_keys() {
    assert!(SettingsRegistry::new(vec![def("a.b"), def("a.b")]).is_err());
    let reg = SettingsRegistry::new(vec![def("a.b"), def("a.c")]).unwrap();
    assert_eq!(reg.all().len(), 2);
    assert!(reg.get("a.c").is_some());
    assert!(reg.get("a.d").is_none());
}

#[tokio::test]
async fn reload_picks_up_new_overlay_rows_and_keeps_old_config_on_error() {
    for backend in backends() {
        let t = TestDb::migrated(backend).await;
        let (o, _d) = opts("", &[]);
        let yaml_path = o.config_file.clone();
        let handle = ConfigHandle::new(load(&o, t.db()).await.unwrap(), o);
        let host = |h: &ConfigHandle| h.current().section::<ServerConfig>().unwrap().url_host;
        assert_eq!(host(&handle), "localhost");

        insert(t.db(), "server.url_host", "new.example").await;
        let clone = handle.clone();
        handle.reload(t.db()).await.unwrap();
        assert_eq!(host(&clone), "new.example", "{backend:?}");

        // An unusable row is skipped (Elixir), not a reload failure.
        insert(t.db(), "server.port", "notanumber").await;
        handle.reload(t.db()).await.unwrap();
        assert_eq!(
            handle.current().section::<ServerConfig>().unwrap().port,
            4000
        );

        // The listener keeps the port it bound until a restart, whatever the
        // file says now; the rest of the file applies.
        std::fs::write(&yaml_path, "server:\n  port: 4100\n  url_scheme: https\n").unwrap();
        handle.reload(t.db()).await.unwrap();
        let server = handle.current().section::<ServerConfig>().unwrap();
        assert_eq!((server.port, server.url_scheme.as_str()), (4000, "https"));
        let port = SettingDef::new("server.port", "server", "Port", SettingKind::Int).read_only();
        let r = handle.current().resolve_def(&port);
        assert_eq!((r.value, r.source), (Some(json!(4000)), Source::Default));

        // A broken YAML file fails the reload and keeps the old config.
        std::fs::write(&yaml_path, "server: [").unwrap();
        assert!(handle.reload(t.db()).await.is_err());
        assert_eq!(host(&handle), "new.example", "{backend:?}");
    }
}
