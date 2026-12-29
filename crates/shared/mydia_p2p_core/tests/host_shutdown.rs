//! `Host::shutdown` closes the endpoint and stops the host, so one
//! that has been shut down answers every later call the way a dropped one
//! does. This is what lets the server switch remote access off without
//! leaving an iroh endpoint on the network.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration test crate: helpers outside #[test] fns are test code too"
)]

use crate::support;

use mydia_p2p_core::{Host, HostConfig, MydiaRequest};
use std::time::Duration;

async fn wait_for_addr(host: &Host) -> String {
    let addr = host.get_node_addr().await;
    assert!(!addr.is_empty(), "host never published an endpoint address");
    addr
}

#[tokio::test]
async fn shutdown_closes_the_endpoint_and_ends_the_loop() {
    let (host, _node_id) = support::host(HostConfig::default());
    wait_for_addr(&host).await;

    host.shutdown().await;

    assert_eq!(host.get_node_addr().await, "");
}

#[tokio::test]
async fn a_second_shutdown_returns_instead_of_hanging() {
    let (host, _node_id) = support::host(HostConfig::default());
    wait_for_addr(&host).await;

    host.shutdown().await;
    host.shutdown().await;

    assert_eq!(host.get_node_addr().await, "");
}

/// The event channel closes once the host has stopped, whether it was shut
/// down or dropped: an app's event loop ends with it.
#[tokio::test]
async fn the_event_channel_closes_when_the_host_is_dropped() {
    let (host, _node_id) = support::host(HostConfig::default());
    wait_for_addr(&host).await;
    let events = host.event_rx.clone();
    drop(host);

    let mut events = events.lock().await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while events.recv().await.is_some() {}
    })
    .await
    .expect("the event channel stayed open after the host was dropped");
}

#[tokio::test]
async fn a_stopped_host_refuses_calls() {
    let (peer, peer_id) = support::host(HostConfig::default());
    let peer_addr = wait_for_addr(&peer).await;
    let (host, _node_id) = support::host(HostConfig::default());
    wait_for_addr(&host).await;
    host.shutdown().await;

    assert_eq!(host.dial(peer_addr).await, Err("send_failed".to_string()));
    assert_eq!(
        host.send_request(peer_id, MydiaRequest::Ping).await,
        Err("send_failed".to_string())
    );
    assert_eq!(host.get_network_stats().connected_peers, 0);
    assert_eq!(host.current_node_addr(), None);
}

/// A host still waiting for its relay shuts down at once instead of
/// after the wait, which lasts up to 30 s when the relay cannot be reached.
/// `Host::new_without_relays` disables relays but keeps the full 30 s wait,
/// so the host is guaranteed to be in it, offline and deterministically.
/// (`support::host` skips the wait, which would make this test vacuous.)
#[cfg(feature = "test-introspection")]
#[tokio::test]
async fn shutdown_during_the_relay_wait_returns_promptly() {
    let (host, _node_id) = Host::new_without_relays(HostConfig::default());
    let started = std::time::Instant::now();

    host.shutdown().await;

    assert!(
        started.elapsed() < Duration::from_secs(10),
        "shutdown took {:?}",
        started.elapsed()
    );
    assert_eq!(host.get_node_addr().await, "");
}
