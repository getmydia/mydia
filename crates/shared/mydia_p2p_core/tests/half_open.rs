//! A client that stalls half way through connecting must hold up nobody else.
//!
//! The host used to finish each incoming handshake before it looked at
//! anything else. A client whose replies got lost then froze every other peer
//! and call for up to a minute: measured at 59.5 s with the client below.
#![cfg(feature = "test-introspection")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration test crate: helpers outside #[test] fns are test code too"
)]

use crate::support;

use iroh::{endpoint::presets, Endpoint, EndpointAddr, RelayMode, TransportAddr};
use mydia_p2p_core::{HostConfig, MydiaRequest, MydiaResponse};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

/// A UDP proxy that passes a client's packets to `target` and loses the
/// answers, so `target` has a client whose handshake never completes. Returns
/// its address and how many packets it has passed on.
async fn one_way_proxy(target: SocketAddr) -> (SocketAddr, Arc<AtomicUsize>) {
    let proxy = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let out = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = proxy.local_addr().unwrap();
    let passed = Arc::new(AtomicUsize::new(0));
    let count = passed.clone();
    tokio::spawn(async move {
        let mut packet = [0u8; 2048];
        while let Ok((len, _)) = proxy.recv_from(&mut packet).await {
            out.send_to(&packet[..len], target).await.unwrap();
            count.fetch_add(1, Ordering::SeqCst);
        }
    });
    (addr, passed)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_half_open_client_does_not_hold_up_the_host() {
    let (server, server_id) = support::host(HostConfig::default());
    let addr: EndpointAddr = serde_json::from_str(&server.get_node_addr().await).unwrap();
    let port = addr.ip_addrs().find(|a| a.is_ipv4()).unwrap().port();
    let (proxy, passed) = one_way_proxy(([127, 0, 0, 1], port).into()).await;

    let half_open = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await
        .unwrap();
    let connecting = tokio::spawn({
        let via_proxy = EndpointAddr::from_parts(addr.id, [TransportAddr::Ip(proxy)]);
        let half_open = half_open.clone();
        async move { half_open.connect(via_proxy, b"/mydia/1.0.0").await }
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while passed.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the half-open client never sent anything");
    // Long enough for the host to have taken the packet up.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let started = Instant::now();
    let (client, _client_id) = support::host(HostConfig::default());
    let exchange = async {
        let server_addr = server.get_node_addr().await;
        client.dial(server_addr).await.expect("dial should succeed");
        client.send_request(server_id, MydiaRequest::Ping).await
    };
    let response = tokio::time::timeout(Duration::from_secs(10), exchange)
        .await
        .expect("the half-open client held up everyone else");
    assert_eq!(response, Ok(MydiaResponse::Pong));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "another client took {:?} to get an answer",
        started.elapsed()
    );
    assert!(
        !connecting.is_finished(),
        "the first client is no longer half open, so this proved nothing"
    );

    connecting.abort();
    half_open.close().await;
}
