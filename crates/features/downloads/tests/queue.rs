//! Queue actor attribution (`Mydia.Downloads.Queue`'s `:actor_type` /
//! `:actor_id` options): user actions and the Library API environment key.
#![allow(
    clippy::float_cmp,
    clippy::match_same_arms,
    clippy::unnecessary_get_then_check,
    clippy::unused_async,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
)]

mod common;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;
use common::{ctx, spawn_router};
use mydia_db::harness::backends;
use mydia_downloads::history::NewDownload;
use mydia_downloads::model::ClientConfigInput;
use mydia_events::activity::ActivityRecord;
use tokio::sync::broadcast::Receiver;

async fn qbit_ok() -> StatusCode {
    StatusCode::OK
}

async fn spawn_qbit() -> String {
    let app = Router::new().route("/api/v2/torrents/delete", post(qbit_ok));
    spawn_router(app).await
}

async fn add_client(service: &mydia_downloads::Downloads, url: &str) -> String {
    let parsed = url::Url::parse(url).unwrap();
    service
        .create_client_config(ClientConfigInput {
            name: Some("qbit-queue".to_owned()),
            client_type: Some("qbittorrent".to_owned()),
            host: Some(parsed.host_str().unwrap().to_owned()),
            port: Some(i32::from(parsed.port().unwrap())),
            api_key: Some("test-key".to_owned()),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap()
        .name
}

fn drain(events: &mut Receiver<ActivityRecord>, kind: &str) -> Vec<ActivityRecord> {
    let mut out = Vec::new();
    while let Ok(event) = events.try_recv() {
        if event.kind == kind {
            out.push(event);
        }
    }
    out
}

#[tokio::test]
async fn cancel_and_reject_attribute_both_user_and_library_api_key() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let url = spawn_qbit().await;
        let client = add_client(&ctx.service, &url).await;
        let mut events = ctx.events.subscribe::<ActivityRecord>();

        for (actor_type, actor_id) in [("user", "user-42"), ("system", "library_api_key")] {
            let download = ctx
                .service
                .create_download(NewDownload {
                    title: format!("Cancel {actor_type}"),
                    download_client: Some(client.clone()),
                    download_client_id: Some("hash-cancel".to_owned()),
                    ..NewDownload::default()
                })
                .await
                .unwrap();
            ctx.service
                .cancel_download(download, false, actor_type, actor_id)
                .await
                .unwrap();
            let records = drain(&mut events, "download.cancelled");
            assert_eq!(records.len(), 1, "{backend:?} {actor_type}");
            assert_eq!(records[0].actor_type.as_deref(), Some(actor_type));
            assert_eq!(records[0].actor_id.as_deref(), Some(actor_id));
        }

        for (actor_type, actor_id) in [("user", "user-42"), ("system", "library_api_key")] {
            let download = ctx
                .service
                .create_download(NewDownload {
                    title: format!("Reject {actor_type}"),
                    ..NewDownload::default()
                })
                .await
                .unwrap();
            ctx.service
                .reject_release(download, "rejected_by_user", None, actor_type, actor_id)
                .await
                .unwrap();
            let records = drain(&mut events, "download.cancelled");
            assert_eq!(records.len(), 1, "{backend:?} {actor_type}");
            assert_eq!(records[0].actor_type.as_deref(), Some(actor_type));
            assert_eq!(records[0].actor_id.as_deref(), Some(actor_id));
        }
    }
}
