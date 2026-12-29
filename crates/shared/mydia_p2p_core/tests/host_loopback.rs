//! Two in-process Hosts connect and exchange a Ping.
//!
//! `Ping` is answered by the core itself, so no application-level response
//! wiring is needed. This pins the Host lifecycle: spawn, dial, request,
//! response.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration test crate: helpers outside #[test] fns are test code too"
)]

use crate::support;

use mydia_p2p_core::{HostConfig, MydiaRequest, MydiaResponse};
use std::time::Duration;

#[tokio::test]
async fn two_hosts_exchange_ping() {
    let (server, server_id) = support::host(HostConfig::default());
    let (client, _client_id) = support::host(HostConfig::default());

    let server_addr = server.get_node_addr().await;
    assert!(!server_addr.is_empty(), "host never published an address");
    client.dial(server_addr).await.expect("dial should succeed");

    let response = tokio::time::timeout(
        Duration::from_secs(30),
        client.send_request(server_id, MydiaRequest::Ping),
    )
    .await
    .expect("ping timed out")
    .expect("ping returned an error");
    assert_eq!(response, MydiaResponse::Pong);
}

/// The app may call from a runtime of its own that ends before the host does,
/// as a test's or a CLI's does. The connection must not end with it.
#[test]
fn a_connection_outlives_the_runtime_it_was_dialled_from() {
    let runtime = || tokio::runtime::Runtime::new().expect("test runtime");
    let (server, server_id) = support::host(HostConfig::default());
    let (client, _client_id) = support::host(HostConfig::default());

    runtime().block_on(async {
        let server_addr = server.get_node_addr().await;
        client.dial(server_addr).await.expect("dial should succeed");
    });

    #[cfg(feature = "test-introspection")]
    let dials = client.debug_dial_count();

    let response = runtime()
        .block_on(client.send_request(server_id, MydiaRequest::Ping))
        .expect("ping returned an error");
    assert_eq!(response, MydiaResponse::Pong);
    assert_eq!(client.get_network_stats().connected_peers, 1);
    // A request redials when it has to, which would hide a lost connection.
    #[cfg(feature = "test-introspection")]
    assert_eq!(client.debug_dial_count(), dials);
}
