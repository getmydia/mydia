//! `TorrentRemoval`: the library's client-torrent cleanup hook inserts
//! `Mydia.Jobs.RemoveClientTorrent` jobs in the caller's delete transaction.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use mydia_db::DbError;
use mydia_db::harness::backends;
use mydia_downloads::DownloadsTorrentRemoval;
use mydia_library::hooks::{ClientTorrentRef, TorrentRemoval};
use serde_json::json;
use uuid::Uuid;

fn sample_torrents() -> Vec<ClientTorrentRef> {
    vec![
        ClientTorrentRef {
            client: "qbittorrent".into(),
            client_id: "hash-1".into(),
        },
        ClientTorrentRef {
            client: "transmission".into(),
            client_id: "hash-2".into(),
        },
    ]
}

#[tokio::test]
async fn hook_enqueues_remove_client_torrent_jobs_inside_the_transaction() {
    for backend in backends() {
        let ctx = common::ctx(backend).await;
        let hook = DownloadsTorrentRemoval::new(ctx.db.db().clone(), ctx.clock.clone());
        let torrents = sample_torrents();
        ctx.db
            .db()
            .clone()
            .write_txn(move |txn| {
                Box::pin(async move {
                    hook.enqueue_removals_in(txn, Uuid::nil(), &[], &torrents, true)
                        .await
                        .map_err(|error| DbError::Query(sea_orm::DbErr::Custom(error)))
                })
            })
            .await
            .unwrap();

        let rows = common::job_rows(&ctx.db).await;
        assert_eq!(rows.len(), 2, "{backend:?}");
        for (row, expected) in rows
            .iter()
            .zip([("qbittorrent", "hash-1"), ("transmission", "hash-2")])
        {
            let (worker, queue, state, args) = row;
            assert_eq!(worker, "Mydia.Jobs.RemoveClientTorrent", "{backend:?}");
            assert_eq!(queue, "client_removals", "{backend:?}");
            assert_eq!(state, "available", "{backend:?}");
            assert_eq!(
                args,
                &json!({
                    "client": expected.0,
                    "client_id": expected.1,
                    "delete_files": true,
                }),
                "{backend:?}"
            );
        }

        // A rolled-back caller transaction takes the enqueued jobs with it.
        let hook = DownloadsTorrentRemoval::new(ctx.db.db().clone(), ctx.clock.clone());
        let torrents = sample_torrents();
        let result = ctx
            .db
            .db()
            .clone()
            .write_txn(move |txn| {
                Box::pin(async move {
                    hook.enqueue_removals_in(txn, Uuid::nil(), &[], &torrents, false)
                        .await
                        .map_err(|error| DbError::Query(sea_orm::DbErr::Custom(error)))?;
                    Err::<(), DbError>(DbError::UnknownState("roll back".into()))
                })
            })
            .await;
        assert!(result.is_err(), "{backend:?}");
        assert_eq!(common::job_rows(&ctx.db).await.len(), 2, "{backend:?}");
    }
}
