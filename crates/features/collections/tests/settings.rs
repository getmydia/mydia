//! The `smart_space.*` setting definitions: Elixir's `SmartSpaceEnv` parses
//! booleans with `Loader.parse_boolean/1` (trimmed, case-insensitive
//! `true`/`false`/`1`/`0` only) and trims and downcases enum values before
//! matching them.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;

use mydia_collections::settings;
use mydia_config::{Config, LoadOptions, load, parse_value};
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends};
use serde_json::{Value, json};

async fn config(backend: Backend, env: &[(&str, &str)]) -> Config {
    let db = TestDb::migrated(backend).await;
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    load(&opts, db.db()).await.unwrap()
}

#[tokio::test]
async fn smart_space_enabled_env_uses_elixirs_strict_boolean() {
    let kind = settings::ENABLED.kind;
    for raw in ["yes", "on", "no", "off", "maybe"] {
        assert!(parse_value(&kind, raw).is_err(), "{raw:?}");
    }
    for (raw, expected) in [
        ("true", true),
        (" TRUE ", true),
        ("1", true),
        ("false", false),
        ("FALSE", false),
        (" 0 ", false),
    ] {
        assert_eq!(
            parse_value(&kind, raw),
            Ok(Value::Bool(expected)),
            "{raw:?}"
        );
    }

    for backend in backends() {
        // `yes` is not a boolean: unlike the lenient `Bool` rule it does not
        // become `true`, so the def default applies.
        let cfg = config(backend, &[("SMART_SPACE_ENABLED", "yes")]).await;
        assert_eq!(
            cfg.typed(&settings::ENABLED),
            Some(json!(false)),
            "{backend:?}"
        );

        let cfg = config(backend, &[("SMART_SPACE_ENABLED", " TRUE ")]).await;
        assert_eq!(
            cfg.typed(&settings::ENABLED),
            Some(json!(true)),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn smart_space_unit_env_case_folds() {
    let kind = settings::UNIT.kind;
    assert_eq!(
        parse_value(&kind, "SEASON"),
        Ok(json!("season")),
        "SEASON folds to season"
    );

    for backend in backends() {
        let cfg = config(backend, &[("SMART_SPACE_UNIT", "SEASON")]).await;
        assert_eq!(
            cfg.resolve_def(&settings::UNIT).value,
            Some(json!("season")),
            "{backend:?}"
        );
        assert_eq!(
            cfg.typed(&settings::UNIT),
            Some(json!("season")),
            "{backend:?}"
        );

        let cfg = config(backend, &[("SMART_SPACE_UNIT", " Episode ")]).await;
        assert_eq!(
            cfg.typed(&settings::UNIT),
            Some(json!("episode")),
            "{backend:?}"
        );

        let cfg = config(backend, &[("SMART_SPACE_UNIT", "weekly")]).await;
        assert_eq!(
            cfg.typed(&settings::UNIT),
            Some(json!("season")),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn smart_space_watched_by_env_case_folds() {
    let kind = settings::WATCHED_BY_SETTING.kind;
    assert_eq!(parse_value(&kind, "ALL_STARTED"), Ok(json!("all_started")));
    assert_eq!(parse_value(&kind, "Selected"), Ok(json!("selected")));
    assert!(parse_value(&kind, "nobody").is_err());

    for backend in backends() {
        for (raw, expected) in [
            ("ALL_STARTED", "all_started"),
            (" All_Started ", "all_started"),
            ("Any", "any"),
            ("SELECTED", "selected"),
        ] {
            let cfg = config(backend, &[("SMART_SPACE_WATCHED_BY", raw)]).await;
            assert_eq!(
                cfg.typed(&settings::WATCHED_BY_SETTING),
                Some(json!(expected)),
                "{backend:?} {raw:?}"
            );
            assert_eq!(
                cfg.resolve_def(&settings::WATCHED_BY_SETTING).value,
                Some(json!(expected)),
                "{backend:?} {raw:?}"
            );
        }

        let cfg = config(backend, &[("SMART_SPACE_WATCHED_BY", "nobody")]).await;
        assert_eq!(
            cfg.typed(&settings::WATCHED_BY_SETTING),
            Some(json!("all_started")),
            "{backend:?}"
        );
    }
}
