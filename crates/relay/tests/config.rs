//! Ports of `config_test.exs` and the configuration parts of
//! `client_config_env_test.exs`, plus the `runtime.exs` rules.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "ported tests are named <elixir file stem>__<test name>"
)]

use std::collections::HashMap;
use std::path::PathBuf;

use mydia_relay::config::{Config, ConfigError, RelayEnv, get_non_blank};

fn load(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let map: HashMap<String, String> = vars
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    Config::from_env(|name| map.get(name).cloned())
}

fn prod(extra: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let mut vars = vec![
        ("MYDIA_RELAY_ENV", "prod"),
        ("DASHBOARD_USERNAME", "u"),
        ("DASHBOARD_PASSWORD", "p"),
        ("RENDEZVOUS_MASTER_PEPPER", "pepper"),
    ];
    vars.extend_from_slice(extra);
    load(&vars)
}

fn dev(extra: &[(&str, &str)]) -> Config {
    load(extra).expect("dev config loads")
}

// config_test.exs: get_non_blank/1

#[test]
fn config_test__get_non_blank_returns_none_for_an_unset_variable() {
    assert_eq!(get_non_blank(|_| None, "X"), None);
}

#[test]
fn config_test__get_non_blank_returns_none_for_an_explicitly_empty_string() {
    assert_eq!(get_non_blank(|_| Some(String::new()), "X"), None);
}

#[test]
fn config_test__get_non_blank_returns_none_for_a_whitespace_only_string() {
    assert_eq!(get_non_blank(|_| Some("   ".into()), "X"), None);
}

#[test]
fn config_test__get_non_blank_returns_the_trimmed_value_when_set_to_something_real() {
    assert_eq!(
        get_non_blank(|_| Some("  hunter2  ".into()), "X"),
        Some("hunter2".into())
    );
}

// config_test.exs: fetch_credential!/3, exercised through the dashboard credentials

#[test]
fn config_test__fetch_credential_raises_in_prod_when_the_env_var_is_unset() {
    let err = prod(&[("DASHBOARD_USERNAME", "")]).unwrap_err();
    assert_eq!(err.to_string(), "DASHBOARD_USERNAME not set");
    let vars = [
        ("MYDIA_RELAY_ENV", "prod"),
        ("DASHBOARD_PASSWORD", "p"),
        ("RENDEZVOUS_MASTER_PEPPER", "x"),
    ];
    assert_eq!(
        load(&vars).unwrap_err().to_string(),
        "DASHBOARD_USERNAME not set"
    );
}

#[test]
fn config_test__fetch_credential_raises_in_prod_when_the_env_var_is_set_to_an_empty_string() {
    let err = prod(&[("DASHBOARD_PASSWORD", "")]).unwrap_err();
    assert_eq!(err.to_string(), "DASHBOARD_PASSWORD not set");
}

#[test]
fn config_test__fetch_credential_raises_in_prod_when_the_env_var_is_whitespace_only() {
    let err = prod(&[("DASHBOARD_PASSWORD", "   ")]).unwrap_err();
    assert_eq!(err.to_string(), "DASHBOARD_PASSWORD not set");
}

#[test]
fn config_test__fetch_credential_falls_back_to_the_default_outside_prod_when_unset_or_blank() {
    let config = dev(&[]);
    assert_eq!(config.dashboard_username, "admin");
    assert_eq!(config.dashboard_password, "admin");
    let config = dev(&[("DASHBOARD_USERNAME", ""), ("DASHBOARD_PASSWORD", " ")]);
    assert_eq!(config.dashboard_username, "admin");
    assert_eq!(config.dashboard_password, "admin");
}

#[test]
fn config_test__fetch_credential_returns_the_real_value_when_genuinely_set_in_any_env() {
    let creds = [
        ("DASHBOARD_USERNAME", "hunter"),
        ("DASHBOARD_PASSWORD", "hunter2"),
    ];
    let config = prod(&creds).unwrap();
    assert_eq!(config.dashboard_username, "hunter");
    assert_eq!(config.dashboard_password, "hunter2");
    let config = dev(&creds);
    assert_eq!(config.dashboard_password, "hunter2");
}

// client_config_env_test.exs: the CLIENT_CONFIG_RELAYS value reaches the config (parsing is the /client-config task's)

#[test]
fn client_config_env_test__client_config_relays_is_none_when_unset_or_blank() {
    assert_eq!(dev(&[]).client_config_relays, None);
    assert_eq!(
        dev(&[("CLIENT_CONFIG_RELAYS", "  ")]).client_config_relays,
        None
    );
}

#[test]
fn client_config_env_test__client_config_relays_keeps_the_trimmed_raw_value() {
    let raw = " https://cae1-1.relay.mydia.dev,https://cae1-2.relay.mydia.dev ";
    assert_eq!(
        dev(&[("CLIENT_CONFIG_RELAYS", raw)])
            .client_config_relays
            .as_deref(),
        Some("https://cae1-1.relay.mydia.dev,https://cae1-2.relay.mydia.dev")
    );
    // An invalid value is not a boot error: it is rejected when served.
    assert!(prod(&[("CLIENT_CONFIG_RELAYS", "http://relay.example.test")]).is_ok());
}

// runtime.exs

#[test]
fn prod_requires_dashboard_credentials() {
    let vars = [
        ("MYDIA_RELAY_ENV", "prod"),
        ("RENDEZVOUS_MASTER_PEPPER", "x"),
    ];
    let err = load(&vars).unwrap_err();
    assert!(err.to_string().contains("DASHBOARD_USERNAME"));
}

#[test]
fn prod_requires_rendezvous_pepper() {
    let vars = [
        ("MYDIA_RELAY_ENV", "prod"),
        ("DASHBOARD_USERNAME", "u"),
        ("DASHBOARD_PASSWORD", "p"),
    ];
    assert_eq!(
        load(&vars).unwrap_err().to_string(),
        "RENDEZVOUS_MASTER_PEPPER not set"
    );
}

#[test]
fn prod_feedback_email_requires_smtp_host() {
    let err = prod(&[("FEEDBACK_EMAIL_TO", "m@example.com")]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "SMTP_HOST must be set when FEEDBACK_EMAIL_TO is configured"
    );
    // Outside prod it is allowed and the mail has no SMTP settings.
    let config = dev(&[("FEEDBACK_EMAIL_TO", "m@example.com")]);
    let mail = config.feedback.expect("feedback configured");
    assert!(mail.smtp.is_none());
    assert_eq!(mail.recipient, "m@example.com");
    assert_eq!(mail.from, "metadata-relay@localhost");
}

#[test]
fn feedback_mail_reads_smtp_settings() {
    let config = dev(&[
        ("FEEDBACK_EMAIL_TO", "m@example.com"),
        ("FEEDBACK_EMAIL_FROM", "relay@example.com"),
        ("FEEDBACK_DASHBOARD_URL", "https://relay.example.com"),
        ("SMTP_HOST", "smtp.example.com"),
        ("SMTP_USERNAME", "user"),
        ("SMTP_PASSWORD", "pw"),
    ]);
    let mail = config.feedback.unwrap();
    assert_eq!(mail.from, "relay@example.com");
    assert_eq!(
        mail.dashboard_url.as_deref(),
        Some("https://relay.example.com")
    );
    let smtp = mail.smtp.unwrap();
    assert_eq!(smtp.host, "smtp.example.com");
    assert_eq!(smtp.port, 587);
    assert_eq!(smtp.username.as_deref(), Some("user"));
    assert_eq!(smtp.password.as_deref(), Some("pw"));
}

#[test]
fn feedback_is_off_without_a_recipient() {
    assert!(dev(&[("SMTP_HOST", "smtp.example.com")]).feedback.is_none());
}

#[test]
fn dev_defaults() {
    let config = dev(&[]);
    assert_eq!(config.env, RelayEnv::Dev);
    assert_eq!(config.port, 4001);
    assert_eq!(config.sqlite_db_path, PathBuf::from("./metadata_relay.db"));
    assert_eq!(config.dashboard_username, "admin");
    assert_eq!(config.dashboard_password, "admin");
    assert_eq!(config.player_logs_dir, PathBuf::from("./player_logs"));
    assert_eq!(config.player_logs_max_bytes, 2_147_483_648);
    assert_eq!(config.player_logs_report_budget_bytes, 268_435_456);
    assert_eq!(config.backup_dir, PathBuf::from("./backup"));
    assert_eq!(config.backup_max_bytes, 10_737_418_240);
    assert_eq!(config.backup_max_vaults, 100_000);
    assert!(!config.proxy_rate_limit_enabled);
    assert!(!config.backup_address_limits);
    assert!(config.redis_url.is_none());
    assert!(config.subdl_api_key.is_none());
    assert!(config.rendezvous_master_pepper.is_none());
    assert!(config.feedback.is_none());
    assert_eq!(config.upstream.tmdb, "https://api.themoviedb.org/3");
    assert_eq!(config.upstream.tvdb, "https://api4.thetvdb.com/v4");
    assert_eq!(config.upstream.musicbrainz, "https://musicbrainz.org/ws/2");
    assert_eq!(config.upstream.coverart, "https://coverartarchive.org");
    assert_eq!(config.upstream.openlibrary, "https://openlibrary.org");
    assert_eq!(config.upstream.subdl_api, "https://api.subdl.com");
    assert_eq!(config.upstream.subdl_dl, "https://dl.subdl.com");
    assert_eq!(
        config.upstream.github,
        "https://api.github.com/repos/getmydia/mydia/releases"
    );
}

#[test]
fn relay_env_parses_prod_dev_test_and_defaults_to_dev() {
    assert_eq!(dev(&[("MYDIA_RELAY_ENV", "test")]).env, RelayEnv::Test);
    assert_eq!(dev(&[("MYDIA_RELAY_ENV", "dev")]).env, RelayEnv::Dev);
    assert_eq!(dev(&[("MYDIA_RELAY_ENV", "")]).env, RelayEnv::Dev);
    assert!(load(&[("MYDIA_RELAY_ENV", "staging")]).is_err());
}

#[test]
fn directories_follow_the_database_directory() {
    let config = dev(&[("SQLITE_DB_PATH", "/data/relay.db")]);
    assert_eq!(config.player_logs_dir, PathBuf::from("/data/player_logs"));
    assert_eq!(config.backup_dir, PathBuf::from("/data/backup"));
    let config = dev(&[
        ("SQLITE_DB_PATH", "/data/relay.db"),
        ("PLAYER_LOGS_DIR", "/logs"),
        ("BACKUP_DIR", "/vaults"),
    ]);
    assert_eq!(config.player_logs_dir, PathBuf::from("/logs"));
    assert_eq!(config.backup_dir, PathBuf::from("/vaults"));
    // A bare file name has the directory ".".
    let config = dev(&[("SQLITE_DB_PATH", "relay.db")]);
    assert_eq!(config.player_logs_dir, PathBuf::from("./player_logs"));
}

#[test]
fn blank_and_invalid_numbers_fall_back() {
    for bad in ["", "-3", "12x", "0", " "] {
        let config = dev(&[
            ("PLAYER_LOGS_MAX_BYTES", bad),
            ("PLAYER_LOGS_REPORT_BUDGET_BYTES", bad),
            ("BACKUP_MAX_BYTES", bad),
            ("BACKUP_MAX_VAULTS", bad),
        ]);
        assert_eq!(config.player_logs_max_bytes, 2_147_483_648, "{bad:?}");
        assert_eq!(
            config.player_logs_report_budget_bytes, 268_435_456,
            "{bad:?}"
        );
        assert_eq!(config.backup_max_bytes, 10_737_418_240, "{bad:?}");
        assert_eq!(config.backup_max_vaults, 100_000, "{bad:?}");
    }
    let config = dev(&[("PLAYER_LOGS_MAX_BYTES", " 5 "), ("BACKUP_MAX_VAULTS", "7")]);
    assert_eq!(config.player_logs_max_bytes, 5);
    assert_eq!(config.backup_max_vaults, 7);
}

#[test]
fn rate_limit_flag_accepts_1_true_yes_on_only() {
    for yes in ["1", "true", "yes", "on", " on "] {
        let config = dev(&[
            ("RELAY_PROXY_RATE_LIMIT", yes),
            ("RELAY_BACKUP_ADDRESS_LIMITS", yes),
        ]);
        assert!(config.proxy_rate_limit_enabled, "{yes:?}");
        assert!(config.backup_address_limits, "{yes:?}");
    }
    for no in ["", "0", "false", "no", "off", "TRUE", "On", "2"] {
        let config = dev(&[
            ("RELAY_PROXY_RATE_LIMIT", no),
            ("RELAY_BACKUP_ADDRESS_LIMITS", no),
        ]);
        assert!(!config.proxy_rate_limit_enabled, "{no:?}");
        assert!(!config.backup_address_limits, "{no:?}");
    }
}

#[test]
fn trusted_proxy_cidrs_default_to_loopback_and_private_ranges() {
    let cidrs: Vec<String> = dev(&[])
        .trusted_proxy_cidrs
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        cidrs,
        [
            "127.0.0.0/8",
            "10.0.0.0/8",
            "172.16.0.0/12",
            "192.168.0.0/16",
            "::1/128"
        ]
    );
    for blank in ["", "  ", " , ,"] {
        assert_eq!(
            dev(&[("RELAY_TRUSTED_PROXY_CIDRS", blank)])
                .trusted_proxy_cidrs
                .len(),
            5
        );
    }
}

#[test]
fn trusted_proxy_cidrs_replace_default() {
    let config = dev(&[(
        "RELAY_TRUSTED_PROXY_CIDRS",
        " 100.64.0.0/10 , fd00::/8,bogus,1.2.3.4/33,5.6.7.8 ",
    )]);
    let cidrs: Vec<String> = config
        .trusted_proxy_cidrs
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(cidrs, ["100.64.0.0/10", "fd00::/8"]);
    // All entries invalid: the trusted set is empty, the default is not restored.
    let config = dev(&[("RELAY_TRUSTED_PROXY_CIDRS", "bogus")]);
    assert!(config.trusted_proxy_cidrs.is_empty());
}

#[test]
fn keys_ports_and_urls() {
    let config = dev(&[
        ("PORT", "8080"),
        ("TMDB_API_KEY", "tmdb"),
        ("TVDB_API_KEY", "tvdb"),
        ("SUBDL_API_KEY", "  "),
        ("REDIS_URL", "redis://localhost:6379"),
        ("RELAY_UPSTREAM_TMDB_URL", "http://127.0.0.1:9/3"),
        ("RELAY_UPSTREAM_GITHUB_URL", "http://127.0.0.1:9/releases"),
    ]);
    assert_eq!(config.port, 8080);
    assert_eq!(config.tmdb_api_key.as_deref(), Some("tmdb"));
    assert_eq!(config.tvdb_api_key.as_deref(), Some("tvdb"));
    assert_eq!(config.subdl_api_key, None);
    assert_eq!(config.redis_url.as_deref(), Some("redis://localhost:6379"));
    assert_eq!(config.upstream.tmdb, "http://127.0.0.1:9/3");
    assert_eq!(config.upstream.github, "http://127.0.0.1:9/releases");
    assert!(load(&[("PORT", "abc")]).is_err());
}

#[test]
fn test_env_defaults_the_pepper_like_test_exs() {
    let config = dev(&[("MYDIA_RELAY_ENV", "test")]);
    assert_eq!(
        config.rendezvous_master_pepper.as_deref(),
        Some("test-pepper-not-for-production")
    );
    let config = dev(&[
        ("MYDIA_RELAY_ENV", "test"),
        ("RENDEZVOUS_MASTER_PEPPER", "mine"),
    ]);
    assert_eq!(config.rendezvous_master_pepper.as_deref(), Some("mine"));
}
