// crates/shared/mydia_p2p_core/tests/two_node_control.rs
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration test crate: helpers outside #[test] fns are test code too"
)]

use crate::support;

use mydia_p2p_core::{Event, Host, HostConfig, MydiaRequest, MydiaResponse};
use std::time::Duration;

/// `Host::dial` is bounded only by iroh's own connect timeout, so each exchange
/// carries a bound of its own.
const TEST_TIMEOUT: Duration = Duration::from_mins(1);

fn test_config() -> HostConfig {
    HostConfig {
        relay_urls: Vec::new(),
        bind_port: Some(0),
        keypair_path: None,
        keypair_bytes: None,
    }
}

/// Two hosts, one dials the other by its endpoint address and sends a request.
///
/// This is deliberately not a discovery test. Dialing by node ID alone depends
/// on n0's DNS, which is real network and would make CI flaky.
///
/// `Custom` rather than `Ping`, which the core answers itself: it takes the same
/// path as every request the app answers.
#[tokio::test]
async fn two_hosts_exchange_a_request() {
    tokio::time::timeout(TEST_TIMEOUT, two_hosts_exchange_a_request_body())
        .await
        .expect(
            "two_hosts_exchange_a_request timed out after 60s — dial() or send_request() \
             never completed; see the TEST_TIMEOUT doc comment for why this test carries its \
             own bound instead of relying on the crate's internal timeouts",
        );
}

async fn two_hosts_exchange_a_request_body() {
    let (responder, responder_id) = support::host(test_config());
    let (dialer, _dialer_id) = support::host(test_config());

    // Wait for the responder to be ready and learn its address.
    let responder_addr = wait_for_ready(&responder).await;

    // `Reply::send` hands the answer over; it goes out on the wire after that.
    // So the task hands `responder` back rather than dropping it, which would
    // close the endpoint and could cut the answer off.
    let responder_handle = tokio::spawn(async move {
        {
            let mut rx = responder.event_rx.lock().await;
            while let Some(event) = rx.recv().await {
                if let Event::RequestReceived { reply, .. } = event {
                    reply.send(MydiaResponse::Custom(vec![2]));
                    break;
                }
            }
        }
        responder
    });

    dialer.dial(responder_addr).await.expect("dial failed");

    let response = dialer
        .send_request(responder_id, MydiaRequest::Custom(vec![1]))
        .await
        .expect("send_request failed");

    assert_eq!(response, MydiaResponse::Custom(vec![2]));

    // Dropped only now that the dialer has read the whole response.
    let _responder = responder_handle.await.unwrap();
}

/// A response larger than 64 KiB must reach the dialer. GraphQL answers travel
/// back through `send_request`, and a season with many subtitle tracks came to
/// 254 KB on a real library; with the old 64 KiB read cap every such request
/// failed with "Failed to read response: stream too long".
#[tokio::test]
async fn a_response_larger_than_64_kib_reaches_the_dialer() {
    tokio::time::timeout(TEST_TIMEOUT, large_response_body())
        .await
        .expect("large response exchange timed out after 60s");
}

async fn large_response_body() {
    const SIZE: usize = 256 * 1024;

    let (responder, responder_id) = support::host(test_config());
    let (dialer, _dialer_id) = support::host(test_config());
    let responder_addr = wait_for_ready(&responder).await;

    // See two_hosts_exchange_a_request_body for why the responder is handed
    // back out rather than dropped inside the task.
    let responder_handle = tokio::spawn(async move {
        {
            let mut rx = responder.event_rx.lock().await;
            while let Some(event) = rx.recv().await {
                if let Event::RequestReceived { reply, .. } = event {
                    reply.send(MydiaResponse::Custom(vec![0xAB; SIZE]));
                    break;
                }
            }
        }
        responder
    });

    dialer.dial(responder_addr).await.expect("dial failed");

    let response = dialer
        .send_request(responder_id, MydiaRequest::Custom(vec![1]))
        .await
        .expect("send_request failed");

    match response {
        MydiaResponse::Custom(bytes) => assert_eq!(bytes.len(), SIZE),
        other => panic!("expected the large Custom response, got {other:?}"),
    }

    let _responder = responder_handle.await.unwrap();
}

async fn wait_for_ready(host: &Host) -> String {
    let mut rx = host.event_rx.lock().await;
    while let Some(event) = rx.recv().await {
        if let Event::Ready { node_addr } = event {
            return node_addr;
        }
    }
    panic!("host never became ready");
}
