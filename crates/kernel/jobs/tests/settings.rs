//! The `oban` config section: defaults, environment variables and stored
//! `config_settings` rows, as `Mydia.Jobs.ObanConfig` applies them.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use mydia_config::{LoadOptions, load};
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_jobs::JobsConfig;
use mydia_jobs::settings::{MAX_AGE_DAYS, POLL_INTERVAL, settings};

async fn config(db: &TestDb, env: &[(&str, &str)]) -> JobsConfig {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    JobsConfig::from_config(&load(&opts, db.db()).await.unwrap())
}

#[test]
fn defs_match_elixir_schema() {
    assert_eq!(POLL_INTERVAL.key, "oban.poll_interval");
    assert_eq!(
        POLL_INTERVAL.env,
        ["JOBS_POLL_INTERVAL", "OBAN_POLL_INTERVAL"]
    );
    assert_eq!(POLL_INTERVAL.default, Some("1000"));
    assert_eq!(POLL_INTERVAL.category, "oban");
    assert_eq!(MAX_AGE_DAYS.key, "oban.max_age_days");
    assert_eq!(MAX_AGE_DAYS.env, ["JOBS_MAX_AGE_DAYS", "OBAN_MAX_AGE_DAYS"]);
    assert_eq!(MAX_AGE_DAYS.default, Some("7"));
    assert_eq!(settings().len(), 2);
}

#[tokio::test]
async fn defaults_env_and_stored_rows() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        assert_eq!(
            config(&db, &[]).await,
            JobsConfig {
                poll_interval: Duration::from_secs(1),
                max_age_days: 7
            }
        );
        let env = config(
            &db,
            &[("OBAN_POLL_INTERVAL", "250"), ("OBAN_MAX_AGE_DAYS", "3")],
        )
        .await;
        assert_eq!(env.poll_interval, Duration::from_millis(250));
        assert_eq!(env.max_age_days, 3);
        let renamed = config(
            &db,
            &[
                ("JOBS_POLL_INTERVAL", "500"),
                ("OBAN_POLL_INTERVAL", "250"),
                ("JOBS_MAX_AGE_DAYS", "5"),
                ("OBAN_MAX_AGE_DAYS", "3"),
            ],
        )
        .await;
        assert_eq!(renamed.poll_interval, Duration::from_millis(500));
        assert_eq!(renamed.max_age_days, 5);
        // Not a positive integer: ignored, as ObanConfig ignores it.
        let bad = config(
            &db,
            &[("OBAN_POLL_INTERVAL", "0"), ("OBAN_MAX_AGE_DAYS", "-2")],
        )
        .await;
        assert_eq!(bad, JobsConfig::default(), "{backend:?}");

        execute_all(
            db.db(),
            &["INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) VALUES \
               ('00000000-0000-0000-0000-000000000001', 'oban.max_age_days', '14', 'oban', \
               '2026-12-16T00:00:00Z', '2026-12-16T00:00:00Z')"],
        )
        .await;
        assert_eq!(config(&db, &[]).await.max_age_days, 14, "{backend:?}");
        // The environment wins over the stored row.
        assert_eq!(
            config(&db, &[("OBAN_MAX_AGE_DAYS", "2")])
                .await
                .max_age_days,
            2
        );
    }
}
