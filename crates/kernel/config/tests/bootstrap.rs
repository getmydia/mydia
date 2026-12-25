//! Bootstrap configuration: defaults < YAML < environment, no overlay.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::collections::HashMap;
use std::path::PathBuf;

#[cfg(any(target_os = "macos", windows))]
use mydia_config::data_root;
use mydia_config::{
    ConfigError, DatabaseConfig, LoadOptions, ServerConfig, default_config_file, load_bootstrap,
};

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

/// The SQLite URL for the default database path with `pairs` as the
/// environment: relative on Linux, under the per-OS data root on macOS and
/// Windows.
fn default_db_url(pairs: &[(&str, &str)]) -> String {
    let environment = env(pairs);
    #[cfg(any(target_os = "macos", windows))]
    {
        format!(
            "sqlite://{}",
            data_root(&environment).join("mydia_dev.db").display()
        )
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = environment;
        "sqlite://mydia_dev.db".to_owned()
    }
}

fn opts(file: Option<&str>, pairs: &[(&str, &str)]) -> (LoadOptions, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yml");
    if let Some(yaml) = file {
        std::fs::write(&path, yaml).unwrap();
    }
    (
        LoadOptions {
            config_file: path,
            env: env(pairs),
        },
        dir,
    )
}

#[test]
fn defaults_match_elixir() {
    let (o, _d) = opts(None, &[]);
    let b = load_bootstrap(&o).unwrap();
    assert_eq!(b.server.port, 4000);
    assert_eq!(b.server.host, "0.0.0.0");
    assert_eq!(b.server.url_scheme, "http");
    assert_eq!(b.server.url_host, "localhost");
    assert_eq!(b.server.secret_key_base, None);
    assert_eq!(b.database.path, PathBuf::from("mydia_dev.db"));
    assert_eq!(b.database.pool_size, None);
    assert_eq!(b.db.url, default_db_url(&[]));
    assert_eq!(b.db.pool_size, 5);
    assert_eq!(
        default_config_file(&env(&[])),
        PathBuf::from("config/config.yml")
    );
}

#[test]
fn config_file_comes_from_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.yml");
    let named = env(&[("MYDIA_CONFIG_FILE", path.to_str().unwrap())]);
    std::fs::write(&path, "").unwrap();
    assert_eq!(default_config_file(&named), path);

    for unset in [env(&[]), env(&[("MYDIA_CONFIG_FILE", "")])] {
        assert_eq!(
            default_config_file(&unset),
            PathBuf::from("config/config.yml")
        );
    }
}

#[test]
fn yaml_overrides_defaults() {
    let (o, _d) = opts(Some("server:\n  port: 4100\n"), &[]);
    let b = load_bootstrap(&o).unwrap();
    assert_eq!(b.server.port, 4100);
    assert_eq!(b.server.host, "0.0.0.0");
}

#[test]
fn yaml_keys_are_case_insensitive_and_empty_file_is_fine() {
    let (o, _d) = opts(Some("Server:\n  PORT: 4101\n"), &[]);
    assert_eq!(load_bootstrap(&o).unwrap().server.port, 4101);
    let (o, _d) = opts(Some(""), &[]);
    assert_eq!(load_bootstrap(&o).unwrap().server.port, 4000);
}

#[test]
fn invalid_yaml_names_the_file() {
    let (o, _d) = opts(Some("server: [unclosed"), &[]);
    let err = load_bootstrap(&o).unwrap_err();
    assert!(err.to_string().contains("config.yml"), "{err}");
}

#[test]
fn yaml_type_error_names_key_and_source() {
    let (o, _d) = opts(Some("server:\n  port: nope\n"), &[]);
    let msg = load_bootstrap(&o).unwrap_err().to_string();
    assert!(msg.contains("server.port"), "{msg}");
    assert!(msg.contains("config.yml"), "{msg}");
}

#[test]
fn env_overrides_yaml() {
    let (o, _d) = opts(Some("server:\n  port: 4100\n"), &[("PORT", "4200")]);
    assert_eq!(load_bootstrap(&o).unwrap().server.port, 4200);
}

#[test]
fn empty_env_values_are_ignored_like_elixir() {
    let (o, _d) = opts(Some("server:\n  port: 4100\n"), &[("PORT", "")]);
    assert_eq!(load_bootstrap(&o).unwrap().server.port, 4100);
}

#[test]
fn url_host_beats_phx_host() {
    // Elixir: loader.ex puts PHX_HOST first, then URL_HOST, so URL_HOST wins.
    let (o, _d) = opts(
        None,
        &[("PHX_HOST", "phx.example"), ("URL_HOST", "url.example")],
    );
    assert_eq!(load_bootstrap(&o).unwrap().server.url_host, "url.example");
    let (o, _d) = opts(None, &[("PHX_HOST", "phx.example")]);
    assert_eq!(load_bootstrap(&o).unwrap().server.url_host, "phx.example");
}

#[test]
fn secrets_load_from_the_new_and_the_deprecated_names() {
    let secrets = |pairs: &[(&str, &str)]| {
        let (o, _d) = opts(None, pairs);
        let server = load_bootstrap(&o).unwrap().server;
        (server.secret_key_base, server.guardian_secret_key)
    };
    let some = |a: &str, b: &str| (Some(a.to_owned()), Some(b.to_owned()));
    assert_eq!(
        secrets(&[("SECRET_KEY", "new"), ("JWT_SECRET_KEY", "new-jwt")]),
        some("new", "new-jwt")
    );
    assert_eq!(
        secrets(&[
            ("SECRET_KEY_BASE", "old"),
            ("GUARDIAN_SECRET_KEY", "old-jwt")
        ]),
        some("old", "old-jwt")
    );
    assert_eq!(
        secrets(&[
            ("SECRET_KEY_BASE", "old"),
            ("SECRET_KEY", "new"),
            ("GUARDIAN_SECRET_KEY", "old-jwt"),
            ("JWT_SECRET_KEY", "new-jwt"),
        ]),
        some("new", "new-jwt")
    );
    // An empty variable counts as unset, so the old name still applies.
    assert_eq!(
        secrets(&[
            ("SECRET_KEY_BASE", "old"),
            ("SECRET_KEY", ""),
            ("GUARDIAN_SECRET_KEY", "old-jwt"),
            ("JWT_SECRET_KEY", ""),
        ]),
        some("old", "old-jwt")
    );
}

#[test]
fn valid_url_schemes_load_from_env_and_yaml() {
    for scheme in ["http", "https"] {
        let (o, _d) = opts(None, &[("URL_SCHEME", scheme)]);
        assert_eq!(
            load_bootstrap(&o).unwrap().server.url_scheme,
            scheme,
            "env {scheme}"
        );
        let yaml = format!("server:\n  url_scheme: \"{scheme}\"\n");
        let (o, _d) = opts(Some(&yaml), &[]);
        assert_eq!(
            load_bootstrap(&o).unwrap().server.url_scheme,
            scheme,
            "yaml {scheme}"
        );
    }
    // An empty variable is unset, as elsewhere.
    let (o, _d) = opts(None, &[("URL_SCHEME", "")]);
    assert_eq!(load_bootstrap(&o).unwrap().server.url_scheme, "http");
}

#[test]
fn invalid_url_scheme_from_env_fails_config_load() {
    for scheme in ["ftp", "HTTPS", "https:", " https", "https ", "http\n"] {
        let (o, _d) = opts(None, &[("URL_SCHEME", scheme)]);
        let err = load_bootstrap(&o).unwrap_err();
        assert!(
            matches!(err, ConfigError::InvalidValue { .. }),
            "{scheme:?}: {err}"
        );
        let msg = err.to_string();
        assert!(msg.contains("server.url_scheme"), "{scheme:?}: {msg}");
        assert!(msg.contains("URL_SCHEME"), "{scheme:?}: {msg}");
        assert!(msg.contains("http, https"), "{scheme:?}: {msg}");
    }
}

#[test]
fn invalid_url_scheme_from_yaml_fails_config_load() {
    for scheme in ["ftp", "HTTPS", "https:", " https", "https "] {
        let yaml = format!("server:\n  url_scheme: \"{scheme}\"\n");
        let (o, _d) = opts(Some(&yaml), &[]);
        let err = load_bootstrap(&o).unwrap_err();
        assert!(
            matches!(err, ConfigError::Section { .. }),
            "{scheme:?}: {err}"
        );
        let msg = err.to_string();
        assert_eq!(
            msg,
            "invalid configuration for section `server`: `server.url_scheme` must be one of: http, https",
            "{scheme:?}"
        );
    }
}

#[test]
fn numeric_looking_secret_stays_a_string() {
    let (o, _d) = opts(None, &[("SECRET_KEY_BASE", "1e5")]);
    assert_eq!(
        load_bootstrap(&o)
            .unwrap()
            .server
            .secret_key_base
            .as_deref(),
        Some("1e5")
    );
}

#[test]
fn postgres_from_elixir_env_vars() {
    let (o, _d) = opts(
        None,
        &[
            ("DATABASE_TYPE", "postgres"),
            ("DATABASE_HOST", "db"),
            ("DATABASE_PASSWORD", "pw"),
        ],
    );
    let b = load_bootstrap(&o).unwrap();
    assert_eq!(
        b.db.url,
        "postgres://postgres:pw@db:5432/mydia?sslmode=prefer"
    );
}

#[test]
fn postgres_all_variables_and_ssl_disable() {
    let e = env(&[
        ("DATABASE_TYPE", "postgresql"),
        ("DATABASE_HOST", "pg.internal"),
        ("DATABASE_PORT", "6543"),
        ("DATABASE_NAME", "media"),
        ("DATABASE_USER", "mydia"),
        ("DATABASE_PASSWORD", "pw"),
        ("DATABASE_SSL_MODE", "disable"),
    ]);
    let cfg = DatabaseConfig::default().resolve(&e).unwrap();
    assert_eq!(
        cfg.url,
        "postgres://mydia:pw@pg.internal:6543/media?sslmode=disable"
    );
}

/// An absolute path is the directory of the server's Unix socket.
#[test]
fn postgres_host_can_be_a_socket_directory() {
    let e = env(&[
        ("DATABASE_TYPE", "postgres"),
        ("DATABASE_HOST", "/run/postgresql"),
        ("DATABASE_USER", "mydia"),
        ("DATABASE_SSL_MODE", "disable"),
    ]);
    let cfg = DatabaseConfig::default().resolve(&e).unwrap();
    assert_eq!(
        cfg.url,
        "postgres://mydia@localhost:5432/mydia?sslmode=disable&host=%2Frun%2Fpostgresql"
    );
}

/// Only libpq's strict modes are passed on; any other value keeps `prefer`.
#[test]
fn postgres_strict_ssl_modes_are_honoured() {
    for (mode, expected) in [
        ("require", "require"),
        ("verify-ca", "verify-ca"),
        ("verify-full", "verify-full"),
        ("verify", "prefer"),
        ("", "prefer"),
    ] {
        let e = env(&[("DATABASE_TYPE", "postgres"), ("DATABASE_SSL_MODE", mode)]);
        let cfg = DatabaseConfig::default().resolve(&e).unwrap();
        assert_eq!(
            cfg.url,
            format!("postgres://postgres@localhost:5432/mydia?sslmode={expected}"),
            "{mode}"
        );
    }
}

#[test]
fn postgres_credentials_are_url_encoded() {
    let e = env(&[
        ("DATABASE_TYPE", "postgres"),
        ("DATABASE_USER", "us@er"),
        ("DATABASE_PASSWORD", "p@ss:w/rd?#%"),
    ]);
    let cfg = DatabaseConfig::default().resolve(&e).unwrap();
    let url = url::Url::parse(&cfg.url).unwrap();
    assert_eq!(url.host_str(), Some("localhost"));
    assert_eq!(url.port(), Some(5432));
    assert_eq!(url.path(), "/mydia");
    assert_eq!(
        percent_decode(url.username()),
        "us@er",
        "raw url: {}",
        cfg.url
    );
    assert_eq!(percent_decode(url.password().unwrap()), "p@ss:w/rd?#%");
}

fn percent_decode(s: &str) -> String {
    url::form_urlencoded::parse(format!("k={}", s.replace('+', "%2B")).as_bytes())
        .next()
        .unwrap()
        .1
        .into_owned()
}

#[test]
fn postgres_without_password_omits_it() {
    let e = env(&[("DATABASE_TYPE", "postgres")]);
    let cfg = DatabaseConfig::default().resolve(&e).unwrap();
    assert_eq!(
        cfg.url,
        "postgres://postgres@localhost:5432/mydia?sslmode=prefer"
    );
}

#[test]
fn database_url_wins() {
    let (o, _d) = opts(
        None,
        &[
            ("DATABASE_URL", "postgres://u:p@h/d"),
            ("DATABASE_TYPE", "postgres"),
            ("DATABASE_HOST", "ignored"),
            ("DATABASE_PATH", "/ignored.db"),
        ],
    );
    assert_eq!(load_bootstrap(&o).unwrap().db.url, "postgres://u:p@h/d");
}

#[test]
fn sqlite_path_from_env() {
    let (o, _d) = opts(None, &[("DATABASE_PATH", "/config/mydia.db")]);
    let b = load_bootstrap(&o).unwrap();
    assert_eq!(b.db.url, "sqlite:///config/mydia.db");
    assert_eq!(b.database.path, PathBuf::from("/config/mydia.db"));
}

#[test]
fn sqlite_default_follows_the_platform_data_root_on_macos_and_windows() {
    #[cfg(target_os = "macos")]
    {
        let (o, _d) = opts(None, &[("HOME", "/Users/me")]);
        assert_eq!(
            load_bootstrap(&o).unwrap().db.url,
            "sqlite:///Users/me/Library/Application Support/mydia/mydia_dev.db"
        );
    }
    #[cfg(windows)]
    {
        let (o, _d) = opts(None, &[("ProgramData", r"C:\ProgramData")]);
        let expected = format!(
            "sqlite://{}",
            PathBuf::from(r"C:\ProgramData")
                .join("mydia")
                .join("mydia_dev.db")
                .display()
        );
        assert_eq!(load_bootstrap(&o).unwrap().db.url, expected);
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        // Linux keeps the relative default even with HOME set.
        let (o, _d) = opts(None, &[("HOME", "/home/me")]);
        assert_eq!(load_bootstrap(&o).unwrap().db.url, "sqlite://mydia_dev.db");
    }
}

#[test]
fn sqlite_default_uses_mydia_data_dir_on_macos_and_windows() {
    let dir = tempfile::tempdir().unwrap();
    let dir_text = dir.path().display().to_string();
    let (o, _d) = opts(None, &[("MYDIA_DATA_DIR", &dir_text)]);
    let b = load_bootstrap(&o).unwrap();
    #[cfg(any(target_os = "macos", windows))]
    assert_eq!(
        b.db.url,
        format!("sqlite://{}", dir.path().join("mydia_dev.db").display())
    );
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        // On Linux the data root does not move the relative default.
        assert_eq!(b.db.url, "sqlite://mydia_dev.db");
    }
}

#[test]
fn database_path_and_yaml_path_win_over_the_data_root() {
    let (o, _d) = opts(
        None,
        &[
            ("MYDIA_DATA_DIR", "/srv/mydia"),
            ("DATABASE_PATH", "/config/my.db"),
        ],
    );
    assert_eq!(load_bootstrap(&o).unwrap().db.url, "sqlite:///config/my.db");

    let (o, _d) = opts(
        Some("database:\n  path: custom.db\n"),
        &[("MYDIA_DATA_DIR", "/srv/mydia")],
    );
    assert_eq!(load_bootstrap(&o).unwrap().db.url, "sqlite://custom.db");
}

#[test]
fn pool_size_from_env() {
    let (o, _d) = opts(None, &[("POOL_SIZE", "12")]);
    let b = load_bootstrap(&o).unwrap();
    assert_eq!(b.database.pool_size, Some(12));
    assert_eq!(b.db.pool_size, 12);
    // An explicit size wins on Postgres too.
    let (o, _d) = opts(None, &[("POOL_SIZE", "3"), ("DATABASE_TYPE", "postgres")]);
    assert_eq!(load_bootstrap(&o).unwrap().db.pool_size, 3);
}

#[test]
fn pool_size_defaults_per_backend() {
    // Elixir config/runtime.exs: POOL_SIZE defaults to 10 on Postgres.
    for pg in [
        vec![("DATABASE_TYPE", "postgres")],
        vec![("DATABASE_URL", "postgres://u:p@h/db")],
    ] {
        let (o, _d) = opts(None, &pg);
        let b = load_bootstrap(&o).unwrap();
        assert_eq!(b.database.pool_size, None);
        assert_eq!(b.db.pool_size, 10, "{pg:?}");
    }
    for sqlite in [vec![], vec![("DATABASE_URL", "sqlite:///x.db")]] {
        let (o, _d) = opts(None, &sqlite);
        assert_eq!(load_bootstrap(&o).unwrap().db.pool_size, 5, "{sqlite:?}");
    }
}

#[test]
fn pool_size_from_yaml_wins_over_backend_default() {
    let (o, _d) = opts(
        Some("database:\n  pool_size: 7\n"),
        &[("DATABASE_TYPE", "postgres")],
    );
    let b = load_bootstrap(&o).unwrap();
    assert_eq!(b.database.pool_size, Some(7));
    assert_eq!(b.db.pool_size, 7);
}

#[test]
fn invalid_pool_size_names_key_and_source() {
    let (o, _d) = opts(None, &[("POOL_SIZE", "lots")]);
    let err = load_bootstrap(&o).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("POOL_SIZE"), "{msg}");
    assert!(msg.contains("an integer"), "{msg}");
}

#[test]
fn invalid_port_names_key_and_source() {
    let (o, _d) = opts(None, &[("PORT", "abc")]);
    let err = load_bootstrap(&o).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("PORT"), "{msg}");
    assert!(msg.contains("server.port"), "{msg}");
    assert!(matches!(err, ConfigError::InvalidValue { .. }));
}

#[test]
fn invalid_database_port_is_an_error() {
    let e = env(&[("DATABASE_TYPE", "postgres"), ("DATABASE_PORT", "x")]);
    let err = DatabaseConfig::default().resolve(&e).unwrap_err();
    assert!(err.to_string().contains("DATABASE_PORT"), "{err}");
}

#[test]
fn server_defaults_type() {
    let _ = ServerConfig::default();
}
