//! The accepting side of a connection: answering a peer's streams, and
//! watching the paths the connection takes.

#[cfg(feature = "host")]
use futures::FutureExt as _;
use futures::StreamExt as _;
use iroh::endpoint::{Connection, SendStream};
#[cfg(feature = "host")]
use iroh::protocol::{AcceptError, IncomingFilter, IncomingFilterOutcome, ProtocolHandler};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

use crate::{
    hls::duration_ms, host::Node, peers::ConnectionId, runtime, Event, HlsResponder, MydiaRequest,
    MydiaResponse, PeerConnectionType,
};

/// How long a request may wait for the app's [`Reply`] before it is answered
/// with an error. Shrunk under `cfg(test)` so the test for it does not have to
/// burn 30 real seconds.
#[cfg(not(test))]
pub(crate) const RESPONSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
#[cfg(test)]
pub(crate) const RESPONSE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(300);

/// The error sent for a request the app is not there to take.
const SERVER_BUSY: &str = "server_busy";

/// How many of one connection's requests may wait for the host app to take
/// them off the shared event channel before more are refused.
///
/// The event channel holds 100 events for every connection the host has, so
/// this bounds what one peer can pile up behind a host that has stopped
/// draining. A peer that gets this far ahead is sent `server_busy` for each
/// further request until the host catches up.
const CONNECTION_EVENT_QUEUE: usize = 64;

/// Answers one request. Dropping it unused tells the peer `server_busy`, so a
/// request nobody takes fails at once instead of after a timeout.
#[derive(Debug)]
pub struct Reply(oneshot::Sender<MydiaResponse>);

impl Reply {
    /// A reply and the receiving end of its answer. Public so a bridge crate
    /// can build an [`Event`] of its own in tests.
    pub fn new() -> (Self, oneshot::Receiver<MydiaResponse>) {
        let (tx, rx) = oneshot::channel();
        (Self(tx), rx)
    }

    /// Send the answer. Does nothing when the request is no longer waiting.
    pub fn send(self, response: MydiaResponse) {
        let _ = self.0.send(response);
    }

    /// Whether the request stopped waiting: it timed out, or its connection
    /// or host is gone.
    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// Hands every accepted connection to [`serve`]. iroh's `Router` runs each one,
/// handshake included, in a task of its own, so a client that stalls half way
/// through connecting holds up nobody else.
#[cfg(feature = "host")]
pub(crate) struct Handler {
    node: Arc<Node>,
    handshakes: tokio::sync::Semaphore,
}

#[cfg(feature = "host")]
impl Handler {
    pub(crate) fn new(node: Arc<Node>) -> Self {
        Self {
            node,
            handshakes: tokio::sync::Semaphore::new(MAX_HANDSHAKES),
        }
    }
}

/// How long an incoming connection may take to finish its handshake.
#[cfg(feature = "host")]
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Incoming handshakes in progress at once; more are refused, so strangers
/// that start connecting and stop cannot pile up.
#[cfg(feature = "host")]
const MAX_HANDSHAKES: usize = 256;

/// Runs one handshake under both limits.
#[cfg(feature = "host")]
async fn limited<T, E>(
    slots: &tokio::sync::Semaphore,
    handshake: impl std::future::IntoFuture<Output = Result<T, E>>,
) -> Result<T, AcceptError>
where
    AcceptError: From<E>,
{
    let Ok(_slot) = slots.try_acquire() else {
        return Err(std::io::Error::other("too many handshakes in progress").into());
    };
    match runtime::time::timeout(HANDSHAKE_TIMEOUT, handshake.into_future()).await {
        Ok(done) => Ok(done?),
        Err(_) => Err(std::io::Error::other("the handshake timed out").into()),
    }
}

#[cfg(feature = "host")]
impl std::fmt::Debug for Handler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handler")
    }
}

#[cfg(feature = "host")]
impl ProtocolHandler for Handler {
    async fn on_accepting(
        &self,
        accepting: iroh::endpoint::Accepting,
    ) -> Result<Connection, AcceptError> {
        // Paired with the client's "Dial to ... connected in" line, this splits
        // a launch's connect time between the relay path and the handshake.
        self.node
            .handshakes_started
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let started = runtime::time::Instant::now();
        let remote_addr = accepting.remote_addr();
        let conn = limited(&self.handshakes, accepting).await?;
        tracing::info!(
            "Accepted connection from {} at {remote_addr:?} in {}ms",
            conn.remote_id(),
            started.elapsed().as_millis()
        );
        Ok(conn)
    }

    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        // The router takes a panic here as its own end and closes the whole
        // endpoint, with every other peer on it. Only this one is to go.
        let peer = conn.remote_id();
        let served = std::panic::AssertUnwindSafe(self.node.clone().serve(conn));
        if served.catch_unwind().await.is_err() {
            tracing::error!("Serving {peer} panicked; its connection was closed");
        }
        Ok(())
    }
}

/// Drops packets that only look like a new client.
///
/// The endpoint takes any Initial packet with an unknown destination ID for a
/// new client and opens it with the client keys, which derive from that ID
/// alone. A client's first packet is sealed with exactly those. What does not
/// open is typically a late answer to a connection we opened ourselves: iroh
/// probes the relays for address discovery (UDP 7842) from this same endpoint
/// and drops the probes it no longer needs. Left to the router, each would be
/// logged as a failed connection.
#[cfg(feature = "host")]
pub(crate) fn ignore_stray_packets() -> IncomingFilter {
    Arc::new(|incoming| {
        if incoming.decrypt().is_some() {
            IncomingFilterOutcome::Accept
        } else {
            tracing::debug!("Ignored a stray packet from {:?}", incoming.remote_addr());
            IncomingFilterOutcome::Ignore
        }
    })
}

/// A registered connection. Dropping it, however serving ended, closes the
/// connection, forgets it and announces what that changes. Closing matters
/// after a panic: left open, the peer would wait on streams nobody reads.
pub(crate) struct Registration {
    node: Arc<Node>,
    conn: Connection,
    id: ConnectionId,
    /// Resolves once the app has been handed this connection's `Connected`.
    announced: oneshot::Receiver<()>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let peer = self.conn.remote_id();
        self.conn.close(1u32.into(), b"no longer served");
        self.node.update_peers(|peers| peers.remove(peer, self.id));
    }
}

impl Node {
    /// Record a connection and announce it. Its streams are answered once the
    /// result is passed to [`Registration::serve`].
    pub(crate) fn register(self: Arc<Self>, conn: Connection) -> Registration {
        let (told, announced) = oneshot::channel();
        let id = self.insert_peer(&conn, told);
        Registration {
            node: self,
            conn,
            id,
            announced,
        }
    }

    #[cfg(feature = "host")]
    async fn serve(self: Arc<Self>, conn: Connection) {
        self.register(conn).serve().await;
    }
}

impl Registration {
    /// Answer the peer's streams until the connection closes.
    pub(crate) async fn serve(mut self) {
        // The forwarder ends once `queue` is dropped, after it has passed on
        // whatever was still queued.
        let (queue, queued) = mpsc::channel(CONNECTION_EVENT_QUEUE);
        let (_, never) = oneshot::channel();
        let announced = std::mem::replace(&mut self.announced, never);
        runtime::spawn(forward_requests(
            self.node.events.clone(),
            queued,
            announced,
            self.conn.remote_id().to_string(),
        ));
        tokio::select! {
            () = accept_streams(&self.conn, &queue) => {}
            () = watch_paths(&self.node, &self.conn) => {}
        }
    }
}

/// Moves one connection's requests onto the shared event channel, in order and
/// after the event announcing the connection.
///
/// Apart from the accept loop because that must never wait on the host app:
/// it would stop answering the `Ping`s a client sends to tell a stalled path
/// from a slow server (see `request::STALL_PROBE_AFTER`), and the client would
/// close a connection that was perfectly alive.
async fn forward_requests(
    events: mpsc::Sender<Event>,
    mut queued: mpsc::Receiver<Event>,
    announced: oneshot::Receiver<()>,
    peer: String,
) {
    let _ = announced.await;
    while let Some(event) = queued.recv().await {
        let started = runtime::time::Instant::now();
        let _ = events.send(event).await;
        let waited = started.elapsed();
        if waited >= std::time::Duration::from_secs(1) {
            tracing::warn!(
                "Host app took {}ms to accept a request event from {}",
                waited.as_millis(),
                peer
            );
        }
    }
}

/// Follows the connection's paths for as long as it lives, so the app hears of
/// every move between the relay and a direct path, however late.
async fn watch_paths(node: &Node, conn: &Connection) {
    let peer = conn.remote_id();
    let mut selected = None;
    let mut paths = conn.paths_stream();
    while let Some(paths) = paths.next().await {
        if let Some(path) = paths.iter().find(iroh::endpoint::Path::is_selected) {
            if selected.as_ref() != Some(path.remote_addr()) {
                tracing::info!(
                    "Path selected for {peer}: {} (rtt {:?})",
                    path.remote_addr(),
                    path.rtt()
                );
                selected = Some(path.remote_addr().clone());
            }
        }
        node.update_peers(|peers| peers.recheck(peer));
    }
}

/// Write `response` on `send` and finish the stream, ignoring write errors:
/// a peer that has gone away has nothing left to tell.
async fn respond(mut send: SendStream, response: MydiaResponse) {
    if let Ok(response_data) = serde_cbor::to_vec(&response) {
        let _ = send.write_all(&response_data).await;
        let _ = send.finish();
    }
}

/// Waits for the app's answer to one request and sends it. The clock starts
/// when the request is queued, so time a slow app takes to pick it up counts.
/// Gives up with the connection, which is what closes the [`Reply`] then.
async fn respond_later(
    conn: Connection,
    send: SendStream,
    answer: oneshot::Receiver<MydiaResponse>,
    peer: String,
) {
    let answered = tokio::select! {
        answered = runtime::time::timeout(RESPONSE_TIMEOUT, answer) => answered,
        _ = conn.closed() => return,
    };
    let response = match answered {
        Ok(Ok(response)) => response,
        Ok(Err(_)) => {
            tracing::warn!("The host app took no request from {peer}");
            MydiaResponse::Error(SERVER_BUSY.to_string())
        }
        Err(_) => {
            tracing::warn!("The host app did not answer a request from {peer}");
            MydiaResponse::Error("Request timeout".to_string())
        }
    };
    respond(send, response).await;
}

/// Accepts one connection's streams, in order, until it closes.
async fn accept_streams(conn: &Connection, queue: &mpsc::Sender<Event>) {
    let peer = conn.remote_id().to_string();
    loop {
        let (send, mut recv) = match conn.accept_bi().await {
            Ok(stream) => stream,
            Err(e) => {
                tracing::info!("Connection closed for peer {}: {}", peer, e);
                return;
            }
        };
        let started = runtime::time::Instant::now();
        let data = match recv.read_to_end(64 * 1024).await {
            Ok(data) => data,
            Err(e) => {
                tracing::warn!("Failed to read request from {}: {}", peer, e);
                continue;
            }
        };
        let request: MydiaRequest = match serde_cbor::from_slice(&data) {
            Ok(request) => request,
            Err(e) => {
                tracing::warn!("Failed to decode request from {}: {}", peer, e);
                continue;
            }
        };
        // The kind only: requests carry access tokens, claim codes and
        // passwords.
        tracing::debug!("Received {} request from {}", request.kind(), peer);

        let connection_type = PeerConnectionType::from_connection(conn);
        match request {
            // Answered here, whatever state the host app is in. This is what
            // the client's stall probe relies on.
            MydiaRequest::Ping => respond(send, MydiaResponse::Pong).await,

            // `ReadMedia` is legacy dead surface. No client has ever sent one,
            // and the Phoenix handler behind it read whatever path the peer
            // named, with no auth token at all, so refuse it here before it can
            // reach a host. The variant deliberately stays in `MydiaRequest`
            // so this answers with an error rather than failing to decode,
            // which would drop the stream and leave the caller waiting out a
            // timeout. See getmydia/mydia#687.
            MydiaRequest::ReadMedia(_) => {
                let refusal = MydiaResponse::Error("unsupported_request_type".to_string());
                respond(send, refusal).await;
            }

            #[cfg(test)]
            MydiaRequest::Custom(ref payload) if payload == PANIC_PROBE => {
                panic!("a panic while serving a connection, asked for by a test")
            }

            // Everything else goes to the host app.
            request => {
                let Ok(slot) = queue.try_reserve() else {
                    tracing::warn!(
                        "Refusing a request from {}: {} are already waiting for the host app",
                        peer,
                        CONNECTION_EVENT_QUEUE
                    );
                    respond(send, MydiaResponse::Error(SERVER_BUSY.to_string())).await;
                    continue;
                };
                if let MydiaRequest::HlsStream(request) = request {
                    tracing::info!(
                        "p2p_metrics_server: request_intake request_read_ms={} session={} path={}",
                        duration_ms(started.elapsed()),
                        request.session_id,
                        request.path
                    );
                    slot.send(Event::HlsStreamRequest {
                        peer: peer.clone(),
                        connection_type,
                        request,
                        responder: HlsResponder::new(send),
                    });
                } else {
                    let (reply, answer) = Reply::new();
                    slot.send(Event::RequestReceived {
                        peer: peer.clone(),
                        connection_type,
                        request,
                        reply,
                    });
                    runtime::spawn(respond_later(conn.clone(), send, answer, peer.clone()));
                }
            }
        }
    }
}

/// A `Custom` payload that makes [`accept_streams`] panic, for the test that a
/// panic takes down one connection and not the endpoint.
#[cfg(test)]
pub(crate) const PANIC_PROBE: &[u8] = b"panic while serving";

#[cfg(test)]
#[cfg(feature = "host")]
mod handshake_limit_tests {
    use super::*;
    use std::io::Error;

    #[tokio::test(start_paused = true)]
    async fn a_handshake_that_stalls_gives_its_slot_back() {
        let slots = tokio::sync::Semaphore::new(1);
        let stalled = limited(&slots, std::future::pending::<Result<(), Error>>());
        assert!(stalled.await.is_err());
        let next = limited(&slots, async { Ok::<_, Error>(()) });
        assert!(next.await.is_ok());
    }

    #[tokio::test]
    async fn a_handshake_over_the_limit_is_refused() {
        let slots = tokio::sync::Semaphore::new(1);
        let _held = slots.acquire().await.unwrap();
        let refused = limited(&slots, async { Ok::<_, Error>(()) });
        assert!(refused.await.is_err());
    }
}

#[cfg(test)]
#[cfg(feature = "host")]
mod stray_packet_tests {
    use super::*;
    use crate::ALPN;
    use iroh::{
        endpoint::{presets, Incoming},
        Endpoint, RelayMode,
    };
    use std::net::{Ipv4Addr, SocketAddr};
    use std::time::Duration;

    /// A QUIC v1 Initial packet for a connection ID the endpoint does not know,
    /// sealed with keys the endpoint does not derive for it.
    fn foreign_initial(seed: u8) -> Vec<u8> {
        let mut packet = vec![0xc3, 0, 0, 0, 1, 8];
        packet.extend([seed; 8]); // destination connection ID
        packet.push(8);
        packet.extend([0xee; 8]); // source connection ID
        packet.push(0); // no token
        let length = 1200 - packet.len() - 2;
        packet.extend((0x4000 | u16::try_from(length).unwrap()).to_be_bytes());
        packet.resize(1200, seed.wrapping_mul(31));
        packet
    }

    async fn endpoint() -> (Endpoint, u16) {
        let endpoint = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .expect("endpoint binds");
        let port = endpoint
            .bound_sockets()
            .into_iter()
            .find(SocketAddr::is_ipv4)
            .expect("an IPv4 socket")
            .port();
        (endpoint, port)
    }

    async fn next_incoming(endpoint: &Endpoint) -> Incoming {
        tokio::time::timeout(Duration::from_secs(10), endpoint.accept())
            .await
            .expect("a packet reaches accept")
            .expect("the endpoint is open")
    }

    #[tokio::test]
    async fn a_packet_no_client_sent_is_ignored() {
        let (endpoint, port) = endpoint().await;
        let sender = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        // Two header bits must come out right by chance for the packet to get
        // as far as `accept`, so one in four does.
        for seed in 0..=u8::MAX {
            sender
                .send_to(&foreign_initial(seed), (Ipv4Addr::LOCALHOST, port))
                .await
                .unwrap();
        }
        let incoming = next_incoming(&endpoint).await;
        let outcome = ignore_stray_packets()(&incoming);
        assert!(matches!(outcome, IncomingFilterOutcome::Ignore));
        incoming.ignore();
        endpoint.close().await;
    }

    #[tokio::test]
    async fn a_client_s_packet_is_accepted() {
        let (server, port) = endpoint().await;
        let (client, _) = endpoint().await;
        let addr =
            iroh::EndpointAddr::new(server.id()).with_ip_addr((Ipv4Addr::LOCALHOST, port).into());
        let connecting = tokio::spawn(async move { client.connect(addr, ALPN).await });
        let incoming = next_incoming(&server).await;
        let outcome = ignore_stray_packets()(&incoming);
        assert!(matches!(outcome, IncomingFilterOutcome::Accept));
        drop(incoming);
        connecting.abort();
        server.close().await;
    }
}
