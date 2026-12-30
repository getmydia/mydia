//! Two real hosts talking to each other over loopback.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test module: helpers outside #[test] fns are test code too"
)]

use crate::{
    host::Node,
    serve::{PANIC_PROBE, RESPONSE_TIMEOUT},
    Event, GraphQLRequest, Host, HostConfig, MydiaRequest, MydiaResponse, PeerConnectionType,
    RemoteControlRequest,
};
use iroh::{endpoint::Connection, EndpointId, SecretKey};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

impl Host {
    /// Every connection this host holds to `peer`.
    async fn connections(&self, peer: &str) -> Vec<Connection> {
        let node: Arc<Node> = self.node().await.unwrap();
        node.connections(peer.parse::<EndpointId>().unwrap())
    }
}

fn test_config() -> HostConfig {
    HostConfig {
        bind_port: Some(0),
        ..Default::default()
    }
}

async fn wait_for_addr(host: &Host) -> String {
    let addr = host.get_node_addr().await;
    assert!(!addr.is_empty(), "host never published an endpoint address");
    addr
}

/// Read `host`'s events for the rest of the test. The requests among them are
/// kept, unanswered, and returned; everything else is dropped.
fn spawn_event_drain(host: &Host) -> Arc<Mutex<Vec<Event>>> {
    let held = Arc::new(Mutex::new(Vec::new()));
    let (event_rx, requests) = (host.event_rx.clone(), held.clone());
    tokio::spawn(async move {
        let mut rx = event_rx.lock().await;
        while let Some(event) = rx.recv().await {
            if matches!(event, Event::RequestReceived { .. }) {
                requests.lock().unwrap().push(event);
            }
        }
    });
    held
}

/// A free UDP port below the range the system hands out by itself, so no other
/// socket is given it before the caller binds it, or after the caller lets go.
/// Starting from the process id keeps tests running at once apart.
fn free_udp_port() -> u16 {
    let start = std::process::id() % 10_000;
    (0..10_000)
        .map(|i| 10_000 + ((start + i) % 10_000) as u16)
        .find(|port| std::net::UdpSocket::bind(("0.0.0.0", *port)).is_ok())
        .expect("a free UDP port")
}

async fn wait_until<F, Fut>(mut check: F, timeout: Duration, what: &str)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if check().await {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for: {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Two connected hosts: `(answering, its id, dialling, its id)`.
async fn connected_pair() -> (Host, String, Host, String) {
    let (responder, responder_id) = Host::new_offline(test_config());
    let (dialer, dialer_id) = Host::new_offline(test_config());
    let addr = wait_for_addr(&responder).await;
    dialer.dial(addr).await.expect("dial should succeed");
    (responder, responder_id, dialer, dialer_id)
}

/// A closed connection must leave the peer table, or the peer count could only
/// ever grow.
#[tokio::test(flavor = "multi_thread")]
async fn connected_peers_is_pruned_when_the_connection_closes() {
    let (server, _, client, client_id) = connected_pair().await;
    spawn_event_drain(&server);
    spawn_event_drain(&client);

    wait_until(
        || async { server.get_network_stats().connected_peers == 1 },
        Duration::from_secs(10),
        "server to observe the inbound connection",
    )
    .await;
    // Loopback, and read from the connection as it is now.
    assert_eq!(
        server.get_network_stats().peer_connection_type,
        PeerConnectionType::Direct
    );

    for conn in server.connections(&client_id).await {
        conn.close(0u32.into(), b"test");
    }

    wait_until(
        || async { server.get_network_stats().connected_peers == 0 },
        Duration::from_secs(10),
        "connected_peers to be pruned after the connection closed",
    )
    .await;
    assert_eq!(
        server.get_network_stats().peer_connection_type,
        PeerConnectionType::None
    );
}

/// A request the app takes and never answers ends with an error once
/// `RESPONSE_TIMEOUT` is over, and its `Reply` says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_nobody_answers_times_out() {
    let (responder, responder_id, dialer, _) = connected_pair().await;
    let held = spawn_event_drain(&responder);
    spawn_event_drain(&dialer);

    let started = std::time::Instant::now();
    let response = dialer
        .send_request(responder_id, MydiaRequest::Custom(vec![9]))
        .await;
    assert_eq!(
        response,
        Ok(MydiaResponse::Error("Request timeout".to_string()))
    );
    assert!(started.elapsed() >= RESPONSE_TIMEOUT);

    let held = held.lock().unwrap();
    let [Event::RequestReceived { reply, .. }] = held.as_slice() else {
        panic!("expected one request, got {held:?}");
    };
    assert!(reply.is_closed());
}

/// A request whose `Reply` is dropped is answered at once: the client need not
/// sit out the timeout to learn that nobody will.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_reply_answers_at_once() {
    let (responder, responder_id, dialer, _) = connected_pair().await;
    spawn_event_drain(&dialer);
    let event_rx = responder.event_rx.clone();
    tokio::spawn(async move { while event_rx.lock().await.recv().await.is_some() {} });

    let started = std::time::Instant::now();
    let response = dialer
        .send_request(responder_id, MydiaRequest::Custom(vec![9]))
        .await;
    assert_eq!(
        response,
        Ok(MydiaResponse::Error("server_busy".to_string()))
    );
    assert!(started.elapsed() < RESPONSE_TIMEOUT);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_closes_with_its_connection() {
    let (server, server_id, client, _) = connected_pair().await;
    let events = server.event_rx.clone();
    let asking = tokio::spawn(async move {
        let answer = client
            .send_request(server_id, MydiaRequest::Custom(vec![1]))
            .await;
        (client, answer)
    });
    let reply = {
        let mut events = events.lock().await;
        loop {
            if let Some(Event::RequestReceived { reply, .. }) = events.recv().await {
                break reply;
            }
        }
    };
    assert!(!reply.is_closed());

    asking.abort();
    drop(asking);
    // Well inside even the shortened answer timeout.
    wait_until(
        || async { reply.is_closed() },
        RESPONSE_TIMEOUT / 2,
        "the reply to close with its connection",
    )
    .await;
}

/// The app always hears of a peer before the peer's first request.
#[tokio::test(flavor = "multi_thread")]
async fn connected_comes_before_the_first_request() {
    let (responder, responder_id) = Host::new_offline(test_config());
    let addr = wait_for_addr(&responder).await;
    for _ in 0..10 {
        let (dialer, dialer_id) = Host::new_offline(test_config());
        spawn_event_drain(&dialer);
        dialer.dial(addr.clone()).await.unwrap();
        let id = responder_id.clone();
        let request =
            tokio::spawn(
                async move { dialer.send_request(id, MydiaRequest::Custom(vec![1])).await },
            );

        let mut connected = false;
        let mut events = responder.event_rx.lock().await;
        while let Some(event) = events.recv().await {
            match event {
                Event::Connected { peer_id, .. } if peer_id == dialer_id => connected = true,
                Event::RequestReceived { peer, reply, .. } => {
                    assert_eq!(peer, dialer_id);
                    assert!(connected, "a request came before its peer's Connected");
                    reply.send(MydiaResponse::Pong);
                    break;
                }
                _ => {}
            }
        }
        drop(events);
        assert_eq!(request.await.unwrap(), Ok(MydiaResponse::Pong));
    }
}

/// iroh's router takes a panic in a handler as its own end and closes the
/// endpoint, with every peer on it. One must cost only its own connection.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_while_serving_costs_one_connection() {
    let (server, server_id, bystander, _) = connected_pair().await;
    spawn_event_drain(&server);
    spawn_event_drain(&bystander);
    let (unlucky, unlucky_id) = Host::new_offline(test_config());
    spawn_event_drain(&unlucky);
    unlucky.dial(wait_for_addr(&server).await).await.unwrap();

    let answer = unlucky
        .send_request(
            server_id.clone(),
            MydiaRequest::Custom(PANIC_PROBE.to_vec()),
        )
        .await;
    assert!(answer.is_err(), "the server did not panic: {answer:?}");

    assert_eq!(
        bystander
            .send_request(server_id.clone(), MydiaRequest::Ping)
            .await,
        Ok(MydiaResponse::Pong)
    );
    wait_until(
        || async {
            server.connections(&unlucky_id).await.is_empty()
                && unlucky.connections(&server_id).await.is_empty()
        },
        Duration::from_secs(10),
        "both ends to forget the panicked connection",
    )
    .await;
    // And the server still takes new clients, this one included.
    assert_eq!(
        unlucky.send_request(server_id, MydiaRequest::Ping).await,
        Ok(MydiaResponse::Pong)
    );
}

/// The address and stats are read from the endpoint, so what it learns late is
/// in them, and the app is told.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_external_address_is_published() {
    let (host, _) = Host::new_offline(test_config());
    // Taken in before `Ready` goes out, the address would be in that instead.
    let mut events = host.event_rx.lock().await;
    let before = loop {
        if let Some(Event::Ready { node_addr }) = events.recv().await {
            break node_addr;
        }
    };
    assert!(!before.contains("203.0.113.7"));

    host.add_external_ip("203.0.113.7".parse().unwrap()).await;

    let announced = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(Event::AddressChanged { node_addr }) = events.recv().await {
                if node_addr.contains("203.0.113.7") {
                    return node_addr;
                }
            }
        }
    })
    .await
    .expect("the new address was never announced");
    assert_eq!(host.current_node_addr(), Some(announced.clone()));

    // On the port the endpoint is bound to.
    let addr: iroh::EndpointAddr = serde_json::from_str(&announced).unwrap();
    let ports: Vec<u16> = addr
        .ip_addrs()
        .filter(|a| a.is_ipv4())
        .map(std::net::SocketAddr::port)
        .collect();
    assert!(ports.iter().all(|port| *port == ports[0]), "{addr:?}");
}

/// A host app that stops draining its events must not stop its core
/// answering `Ping`. The client's stall probe reads an unanswered ping as
/// a dead path and closes the connection, so a serve loop that waited on
/// the shared event channel would turn a busy host into dropped clients.
///
/// The responder's events are never read. Requests fill its 100-item event
/// channel, then this connection's queue, until the core starts refusing them with
/// `server_busy`. A `Ping` sent after that must still come straight back.
#[tokio::test(flavor = "multi_thread")]
async fn ping_is_answered_while_the_host_app_is_not_draining_events() {
    let (responder, responder_id) = Host::new_offline(test_config());
    let (dialer, _dialer_id) = Host::new_offline(test_config());
    spawn_event_drain(&dialer);

    let responder_addr = wait_for_addr(&responder).await;
    dialer
        .dial(responder_addr)
        .await
        .expect("dial should succeed");

    // Waves of 40 stay below QUIC's limit of 100 open streams. Each
    // request is either refused at once or times out after the test
    // `RESPONSE_TIMEOUT`, so a wave finishes well inside the bound below.
    let dialer = Arc::new(dialer);
    let mut refused = false;
    for _ in 0..10 {
        let wave: Vec<_> = (0..40u8)
            .map(|i| {
                let dialer = dialer.clone();
                let responder_id = responder_id.clone();
                tokio::spawn(async move {
                    dialer
                        .send_request(responder_id, MydiaRequest::Custom(vec![i]))
                        .await
                })
            })
            .collect();
        for task in wave {
            let response = tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .expect("a request went unanswered: the serve loop is waiting on the host app")
                .expect("send task panicked")
                .expect("send_request itself should not error");
            if response == MydiaResponse::Error("server_busy".to_string()) {
                refused = true;
            }
        }
        if refused {
            break;
        }
    }
    assert!(
        refused,
        "the responder never refused a request, so its event channel never filled"
    );

    let pong = tokio::time::timeout(
        Duration::from_secs(1),
        dialer.send_request(responder_id, MydiaRequest::Ping),
    )
    .await
    .expect("the Ping went unanswered while the host app was not draining")
    .expect("send_request itself should not error");
    assert_eq!(pong, MydiaResponse::Pong);
}

/// A GraphQL request the server is slow to answer must not be mistaken
/// for a dead path: the probe's `Ping` is answered by the core itself, so
/// the request keeps waiting and the connection survives.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_graphql_answer_is_not_treated_as_a_stall() {
    let (responder, responder_id) = Host::new_offline(test_config());
    let (dialer, _dialer_id) = Host::new_offline(test_config());
    spawn_event_drain(&responder);
    spawn_event_drain(&dialer);

    let responder_addr = wait_for_addr(&responder).await;
    dialer
        .dial(responder_addr)
        .await
        .expect("dial should succeed");

    let request = MydiaRequest::GraphQL(GraphQLRequest {
        query: "{ slow }".to_string(),
        variables: None,
        operation_name: None,
        auth_token: None,
        device_profile: None,
    });
    let result = dialer.send_request(responder_id.clone(), request).await;
    assert!(
        matches!(result, Ok(MydiaResponse::Error(_))),
        "expected the responder's own timeout Error, got {result:?}"
    );
    assert_eq!(dialer.connections(&responder_id).await.len(), 1);
}

/// A request issued right after a connection closed must not pick the dead
/// connection while it is still listed: it dials a
/// fresh one and succeeds.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_right_after_a_close_uses_a_fresh_connection() {
    let (responder, responder_id) = Host::new_offline(test_config());
    let (dialer, _dialer_id) = Host::new_offline(test_config());
    spawn_event_drain(&responder);
    spawn_event_drain(&dialer);

    let responder_addr = wait_for_addr(&responder).await;
    dialer
        .dial(responder_addr)
        .await
        .expect("dial should succeed");
    for conn in dialer.connections(&responder_id).await {
        conn.close(0u32.into(), b"test");
    }

    let result = dialer
        .send_request(responder_id.clone(), MydiaRequest::Ping)
        .await;
    assert_eq!(result, Ok(MydiaResponse::Pong));
}

/// A controller resuming from suspension holds a connection its target
/// dropped long ago. Before this, a control request on it hung until
/// QUIC's idle timer fired, and so did every request after it, because
/// the dead connection stayed the peer's current one. Nothing answers
/// `RemoteControl` in this test, which stands in for that silence.
#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_control_request_closes_its_connection() {
    let (responder, responder_id) = Host::new_offline(test_config());
    let (dialer, _dialer_id) = Host::new_offline(test_config());
    spawn_event_drain(&responder);
    spawn_event_drain(&dialer);

    let responder_addr = wait_for_addr(&responder).await;
    dialer
        .dial(responder_addr)
        .await
        .expect("dial should succeed");
    assert_eq!(dialer.connections(&responder_id).await.len(), 1);

    let request = MydiaRequest::RemoteControl(RemoteControlRequest::GetState);
    let result = dialer.send_request(responder_id.clone(), request).await;
    assert_eq!(result, Err("control request timed out".to_string()));

    wait_until(
        || async { dialer.connections(&responder_id).await.is_empty() },
        Duration::from_secs(10),
        "the unanswered connection to be pruned, so the next request dials a fresh one",
    )
    .await;
}

/// Dropping the host has to end its task and close the endpoint. Seen from
/// outside: only then can its UDP port be bound again.
#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_host_frees_its_bound_udp_port() {
    let port = free_udp_port();

    let (host, _host_id) = Host::new_offline(HostConfig {
        bind_port: Some(port),
        ..test_config()
    });
    spawn_event_drain(&host);
    wait_for_addr(&host).await;

    drop(host);

    wait_until(
        || async { std::net::UdpSocket::bind(("0.0.0.0", port)).is_ok() },
        Duration::from_secs(10),
        "the endpoint's UDP port to be released after the Host was dropped",
    )
    .await;
}

/// An HLS write to a client that stopped reading lasts as long as the client
/// likes. Shutdown must not wait for it: the server's own stop waits on
/// `Host::shutdown`.
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_does_not_wait_for_a_stalled_stream() {
    let port = free_udp_port();
    let (host, host_id) = Host::new_offline(HostConfig {
        bind_port: Some(port),
        ..test_config()
    });
    let (client, _) = Host::new_offline(test_config());
    spawn_event_drain(&client);
    client.dial(wait_for_addr(&host).await).await.unwrap();

    let request = crate::HlsRequest {
        session_id: "s".into(),
        path: "p".into(),
        range_start: None,
        range_end: None,
        auth_token: None,
    };
    let reading = tokio::spawn(async move {
        client
            .send_hls_request(host_id, request)
            .await
            .map(|r| (client, r))
    });
    let mut responder = {
        let mut events = host.event_rx.lock().await;
        loop {
            if let Some(Event::HlsStreamRequest { responder, .. }) = events.recv().await {
                break responder;
            }
        }
    };
    responder
        .send_header(crate::HlsResponseHeader {
            status: 200,
            content_type: "video/mp4".into(),
            content_length: 0,
            content_range: None,
            cache_control: None,
        })
        .await
        .unwrap();
    // Kept and never read, so the write below fills the window and stops.
    let _client = reading.await.unwrap().unwrap();
    let writing =
        tokio::spawn(async move { responder.send_chunk(&vec![0; 200 * 1024 * 1024]).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!writing.is_finished(), "the write did not stall");

    tokio::time::timeout(Duration::from_secs(5), host.shutdown())
        .await
        .expect("shutdown waited for the stalled write");
    assert!(writing.await.unwrap().is_err());

    wait_until(
        || async { std::net::UdpSocket::bind(("0.0.0.0", port)).is_ok() },
        Duration::from_secs(10),
        "the endpoint's UDP port to be released after shutdown returned",
    )
    .await;
}

/// Like `spawn_event_drain`, but keeps a count of the `Disconnected`
/// events seen for `peer_id`.
fn spawn_disconnect_counter(host: &Host, peer_id: String) -> Arc<AtomicUsize> {
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = seen.clone();
    let event_rx = host.event_rx.clone();

    tokio::spawn(async move {
        let mut rx = event_rx.lock().await;
        while let Some(event) = rx.recv().await {
            if matches!(&event, Event::Disconnected(id) if *id == peer_id) {
                counter.fetch_add(1, Ordering::SeqCst);
            }
        }
    });

    seen
}

/// A peer that holds more than one connection at a time must not be
/// reported as disconnected until its *last* one goes away.
///
/// The player routinely opens several connections at once (production has
/// caught it opening eight inside 100ms). When an older one died, the peer
/// was announced gone while it was still being served on the newer one.
///
/// Two clients share one secret key here, which is what makes both
/// connections land under a single `peer_id` on the server.
///
/// The key is random per run, so that no other host can claim the same id.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_connection_closing_does_not_report_a_live_peer_as_gone() {
    let shared_key = SecretKey::generate().to_bytes();
    let client_config = || HostConfig {
        keypair_bytes: Some(shared_key),
        ..test_config()
    };

    let (server, _server_id) = Host::new_offline(test_config());
    let (client_one, client_id) = Host::new_offline(client_config());
    spawn_event_drain(&client_one);
    let disconnects = spawn_disconnect_counter(&server, client_id.clone());

    let server_addr = wait_for_addr(&server).await;
    wait_for_addr(&client_one).await;
    client_one
        .dial(server_addr.clone())
        .await
        .expect("first dial should succeed");
    wait_until(
        || async { server.get_network_stats().connected_peers == 1 },
        Duration::from_secs(10),
        "the server to observe the first connection",
    )
    .await;

    // The second client under the shared key starts only now, once the
    // first is connected, rather than racing it to the relay.
    let (client_two, client_two_id) = Host::new_offline(client_config());
    assert_eq!(
        client_id, client_two_id,
        "both clients must present the same node id for this to exercise \
         two connections under one peer_id"
    );
    spawn_event_drain(&client_two);
    wait_for_addr(&client_two).await;

    client_two
        .dial(server_addr)
        .await
        .expect("second dial should succeed");

    // `dial` returns once the *client* has connected; the server
    // registers the connection a little later. Waiting for the server
    // to hold both is what makes the assertions below mean anything: drop
    // `client_one` too early and the server may still have only one
    // connection, so the silence proves nothing. `connected_peers` counts
    // peers, so it stays 1 throughout and cannot answer this.
    wait_until(
        || async { server.connections(&client_id).await.len() == 2 },
        Duration::from_secs(10),
        "the server to hold both connections for the peer",
    )
    .await;

    // Both connections are now live under one `peer_id`. Dropping the
    // first closes its connection; the server's task for it ends.
    drop(client_one);

    // The peer is still there on the surviving connection, so the count
    // must stay at 1 and nothing may be announced.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        disconnects.load(Ordering::SeqCst),
        0,
        "a stale connection closing must not report the peer gone while it \
         is still connected on another"
    );
    assert_eq!(
        server.get_network_stats().connected_peers,
        1,
        "the surviving connection should still be counted"
    );

    // And the announcement must still happen when the peer really does
    // leave, otherwise the assertion above would pass on a broken event
    // path just as happily.
    drop(client_two);
    wait_until(
        || async { disconnects.load(Ordering::SeqCst) == 1 },
        Duration::from_secs(30),
        "the peer's last connection closing to report it disconnected",
    )
    .await;
}

/// The same guarantee in the other ordering: the peer's *newest*
/// connection closes first while an older one is still live.
///
/// With one connection slot per peer the newest was the one in it, so its
/// close announced the peer gone while the older one was still in use.
#[tokio::test(flavor = "multi_thread")]
async fn the_newest_connection_closing_does_not_report_a_live_peer_as_gone() {
    // Random per run for the reason given on the test above.
    let shared_key = SecretKey::generate().to_bytes();
    let client_config = || HostConfig {
        keypair_bytes: Some(shared_key),
        ..test_config()
    };

    let (server, _server_id) = Host::new_offline(test_config());
    let (client_one, client_id) = Host::new_offline(client_config());
    spawn_event_drain(&client_one);
    let disconnects = spawn_disconnect_counter(&server, client_id.clone());

    let server_addr = wait_for_addr(&server).await;
    wait_for_addr(&client_one).await;
    client_one
        .dial(server_addr.clone())
        .await
        .expect("first dial should succeed");
    wait_until(
        || async { server.get_network_stats().connected_peers == 1 },
        Duration::from_secs(10),
        "the server to observe the first connection",
    )
    .await;

    // As in the test above, the second client under the shared key starts
    // only once the first is connected.
    let (client_two, _) = Host::new_offline(client_config());
    spawn_event_drain(&client_two);
    wait_for_addr(&client_two).await;
    client_two
        .dial(server_addr)
        .await
        .expect("second dial should succeed");

    wait_until(
        || async { server.connections(&client_id).await.len() == 2 },
        Duration::from_secs(10),
        "the server to hold both connections for the peer",
    )
    .await;

    // Drop the *second* client, whose connection is the newest.
    drop(client_two);

    wait_until(
        || async { server.connections(&client_id).await.len() == 1 },
        Duration::from_secs(30),
        "the newest connection to be pruned",
    )
    .await;

    assert_eq!(
        disconnects.load(Ordering::SeqCst),
        0,
        "the newest connection closing must not report the peer gone while \
         an older connection is still live"
    );
    assert_eq!(
        server.get_network_stats().connected_peers,
        1,
        "the peer should still be counted on its remaining connection"
    );
}

/// A connection this host dialled is served outside the router, so nothing but
/// its own cleanup closes it after a panic.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_while_serving_a_dialled_connection_closes_it() {
    let (server, _, client, client_id) = connected_pair().await;
    spawn_event_drain(&server);
    spawn_event_drain(&client);

    let answer = tokio::time::timeout(
        Duration::from_secs(5),
        server.send_request(client_id, MydiaRequest::Custom(PANIC_PROBE.to_vec())),
    )
    .await
    .expect("the peer must hear of it at once");
    assert!(answer.is_err(), "the client did not panic: {answer:?}");
}
