//! The download gauges of `GET /metrics` (`Mydia.Metrics.ContextCountsTest`
//! and `MeasurementsTest`).
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::BTreeMap;

use mydia_db::harness::backends;
use mydia_downloads::model::ClientConfigInput;
use mydia_system::hooks::{DownloadCounts, DownloadMetricsSource as _};
use serde_json::json;

use crate::activity::{download, item};
use crate::common::{Ctx, ctx};

#[tokio::test]
async fn download_counts_derive_the_state_of_what_is_not_imported() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        assert_eq!(
            ctx.service.download_counts().await.unwrap(),
            DownloadCounts::default()
        );
        let db = ctx.db.db();
        let movie = Some(item(db, "movie").await);
        for set in [
            // Active.
            &[] as &[&str],
            // Awaiting import, the second with a retry scheduled.
            &["completed_at"],
            &["completed_at", "import_failed_at", "import_next_retry_at"],
            // Failed: by the client, and an import with no retry left.
            &["error_message"],
            &["completed_at", "error_message"],
            &["completed_at", "import_failed_at"],
            // Imported, whatever came after.
            &["completed_at", "imported_at"],
            &["completed_at", "imported_at", "error_message"],
        ] {
            download(db, movie, None, set).await;
        }
        assert_eq!(
            ctx.service.download_counts().await.unwrap(),
            DownloadCounts {
                active: 1,
                failed: 3,
                awaiting_import: 2,
            },
            "{backend:?}"
        );
    }
}

async fn blackhole(ctx: &Ctx, name: &str, watch: &str, enabled: bool) -> String {
    let input = ClientConfigInput {
        name: Some(name.to_owned()),
        client_type: Some("blackhole".to_owned()),
        enabled: Some(enabled),
        connection_settings: Some(json!({"watch_folder": watch, "completed_folder": watch})),
        ..ClientConfigInput::default()
    };
    ctx.service.create_client_config(input).await.unwrap().id
}

#[tokio::test]
async fn clients_up_reports_cached_health_by_name_and_never_checks() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let folder = tempfile::tempdir().unwrap();
        let good = folder.path().to_string_lossy();
        let gone = folder.path().join("gone");
        let up = blackhole(&ctx, "Attic Seedbox", &good, true).await;
        let down = blackhole(&ctx, "Basement Usenet", &gone.to_string_lossy(), true).await;
        blackhole(&ctx, "Garage Seedbox", &good, true).await;
        blackhole(&ctx, "Attic Usenet", &good, false).await;

        // Asking twice changes nothing: reading does not run a check.
        for _ in 0..2 {
            assert_eq!(ctx.service.clients_up().await.unwrap(), BTreeMap::new());
        }
        for id in [&up, &down] {
            ctx.service.check_client_health(id, true).await.unwrap();
        }
        // The never checked and the disabled client have no answer to give.
        assert_eq!(
            ctx.service.clients_up().await.unwrap(),
            BTreeMap::from([
                ("Attic Seedbox".to_owned(), true),
                ("Basement Usenet".to_owned(), false),
            ]),
            "{backend:?}"
        );
    }
}
