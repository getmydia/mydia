//! The p2p host (`Mydia.P2p.Server`): the iroh node from `mydia_p2p_core`,
//! its identity, and the pump that turns its events into status and hands
//! peer requests to the [`P2pHandler`].
//!
//! Identity: the secret key is the raw 32 bytes of the keypair file
//! (`P2P_KEYPAIR_PATH`, else `<data root>/p2p_keypair.bin`, where the data
//! root is `MYDIA_DATA_DIR`, else the per-OS default from
//! `mydia_config::data_root`), created only when absent. Paired players
//! store the node address, so the same file must always give the same node
//! id; a file of the wrong size is refused rather than replaced.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use mydia_config::Config;
use mydia_net::Client;
use mydia_p2p_core::pairing_seal::ClaimPayload;
use mydia_p2p_core::{
    Event, HlsRequest, HlsResponder, Host, HostConfig, LogLevel, MydiaRequest, MydiaResponse,
    PeerConnectionType, Reply,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tokio::task::JoinHandle;

use crate::p2p::handler::{HlsSink, write};
use crate::public_ip;

/// What a peer is told when its request could not be served. Says nothing
/// on purpose: the peer need not have authenticated (`@opaque_failure`).
pub const OPAQUE_FAILURE: &str = "Request failed";

/// How long one peer request may run before it is abandoned and answered
/// with [`OPAQUE_FAILURE`]: under the core's 30 s response timeout, so the
/// host always gets to answer (`@request_timeout`).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);

/// Peer requests served at once; more are refused, not queued
/// (`Mydia.P2p.RequestSupervisor`, two children per request of 512).
pub const MAX_REQUESTS: usize = 256;

/// HLS streams served at once (`Mydia.P2p.StreamSupervisor`).
pub const MAX_STREAMS: usize = 256;

/// The peer a request came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    /// The peer's node id.
    pub id: String,
    /// How the connection the request came on reached it at that moment.
    pub connection_type: PeerConnectionType,
}

/// Serves peer requests. Implemented by the p2p request handlers (pairing,
/// GraphQL, HLS) and installed with [`P2pHost::set_handler`]; with none
/// installed every request but `Ping` is answered with [`OPAQUE_FAILURE`]
/// and every stream with a 503.
#[async_trait]
pub trait P2pHandler: Send + Sync {
    /// Answers one request. Runs under [`REQUEST_TIMEOUT`].
    async fn request(&self, peer: &Peer, request: MydiaRequest) -> MydiaResponse;

    /// Serves one HLS stream through `responder` (header, chunks, then
    /// finish; dropped before that, the peer sees a failed stream). Not under
    /// a deadline.
    async fn hls(&self, peer: &Peer, request: HlsRequest, responder: HlsResponder);
}

/// Where the host's identity and socket come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSettings {
    pub keypair_path: PathBuf,
    /// `P2P_BIND_PORT`; `None` picks a random port.
    pub bind_port: Option<u16>,
}

impl HostSettings {
    pub fn from_config(config: &Config) -> Self {
        let env = |name: &str| {
            config
                .env_with_prefix(name)
                .get(name)
                .filter(|v| !v.is_empty())
                .cloned()
        };
        let keypair_path = env("P2P_KEYPAIR_PATH")
            .map_or_else(|| config.data_root().join("p2p_keypair.bin"), PathBuf::from);
        let bind_port = env("P2P_BIND_PORT").and_then(|raw| {
            let port = raw.trim().parse::<u16>().ok();
            if port.is_none() {
                tracing::warn!("P2P_BIND_PORT={raw:?} is not a port; using a random one");
            }
            port
        });
        Self {
            keypair_path,
            bind_port,
        }
    }

    /// The directory holding the keypair, and the relay list cache.
    pub fn data_dir(&self) -> &Path {
        self.keypair_path.parent().unwrap_or_else(|| Path::new("."))
    }
}

/// The secret key in `path`, written there first when the file is absent.
/// A file that is not exactly 32 bytes is an error, never overwritten.
pub fn load_or_create_keypair(path: &Path) -> io::Result<[u8; 32]> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::read(path) {
        Ok(bytes) => return to_key(&bytes, path),
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        Err(_) => {}
    }
    let key = iroh::SecretKey::generate().to_bytes();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    // SIMPLIFIED(remote_access): Windows has no mode bits; the keypair is
    // created with the default ACL. A full port sets an owner-only ACL.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(path) {
        Ok(mut file) => {
            file.write_all(&key)?;
            file.sync_all()?;
            tracing::info!("Generated a new p2p keypair at {}", path.display());
            Ok(key)
        }
        // Another start wrote it first: that one is the identity.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            to_key(&std::fs::read(path)?, path)
        }
        Err(error) => Err(error),
    }
}

fn to_key(bytes: &[u8], path: &Path) -> io::Result<[u8; 32]> {
    <[u8; 32]>::try_from(bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} holds {} bytes, not a 32-byte p2p keypair; refusing to replace it",
                path.display(),
                bytes.len()
            ),
        )
    })
}

/// The `mydia_p2p_core` host configuration: the keypair (loaded or created)
/// passed as raw bytes, so the core never writes the file itself.
pub fn host_config(settings: &HostSettings, relay_urls: Vec<String>) -> io::Result<HostConfig> {
    Ok(HostConfig {
        relay_urls,
        bind_port: settings.bind_port,
        keypair_path: None,
        keypair_bytes: Some(load_or_create_keypair(&settings.keypair_path)?),
    })
}

/// The node id a host started from `config` has: its public key.
pub fn node_id(config: &HostConfig) -> Option<String> {
    config
        .keypair_bytes
        .map(|bytes| iroh::SecretKey::from_bytes(&bytes).public().to_string())
}

/// What [`P2pHost::snapshot`] reports on. The host itself knows the rest.
#[derive(Default)]
enum Status {
    #[default]
    Stopped,
    Running(Arc<Host>),
    /// A test's stand-in for a ready host with this node address.
    Simulated {
        node_addr: String,
        /// The codes "published"; `None` when that fails.
        published: Option<Arc<Mutex<Vec<String>>>>,
    },
}

/// The host as it is right now, for status displays.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostSnapshot {
    pub running: bool,
    pub node_id: Option<String>,
    /// Where peers reach the host. `None` until its relay wait is over.
    pub node_addr: Option<String>,
    pub relay_connected: bool,
    /// The home relay, connected or not.
    pub relay_url: Option<String>,
    pub connected_peers: usize,
    /// How the most recent peer connection reaches its peer (`direct` or
    /// `relay`); `None` without one.
    pub connection_type: Option<String>,
}

struct Running {
    host: Arc<Host>,
    tasks: [JoinHandle<()>; 2],
}

/// Starts, stops and reports on the p2p host. One per server.
pub struct P2pHost {
    status: Arc<Mutex<Status>>,
    handler: Arc<RwLock<Option<Arc<dyn P2pHandler>>>>,
    running: tokio::sync::Mutex<Option<Running>>,
    net: Client,
}

impl Default for P2pHost {
    fn default() -> Self {
        Self::new()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl P2pHost {
    pub fn new() -> Self {
        Self {
            status: Arc::default(),
            handler: Arc::default(),
            running: tokio::sync::Mutex::new(None),
            net: Client::direct(),
        }
    }

    /// Installs the handler peer requests go to (replacing any before it).
    pub fn set_handler(&self, handler: Arc<dyn P2pHandler>) {
        *self.handler.write().unwrap_or_else(PoisonError::into_inner) = Some(handler);
    }

    /// Starts the host from `config` unless one is running. `public_ip`
    /// says whether to look up this machine's public IP for the node address.
    pub async fn start(&self, config: HostConfig, public_ip: bool) {
        let mut running = self.running.lock().await;
        if running.is_some() {
            return;
        }
        let node_id = node_id(&config);
        let bind_port = config.bind_port;
        let (host, _) = Host::new(config);
        tracing::info!(
            "P2P Host started with NodeID: {} ({})",
            node_id.as_deref().unwrap_or("?"),
            bind_port.map_or_else(|| "random UDP port".to_owned(), |p| format!("UDP port {p}"))
        );
        self.run(&mut running, host, public_ip);
    }

    /// Runs an already built core host (and its pump) unless one is
    /// running. For tests that need a host without relays
    /// (`Host::new_offline`); the server always goes through
    /// [`start`](Self::start).
    #[doc(hidden)]
    pub async fn start_host(&self, host: Host, public_ip: bool) {
        let mut running = self.running.lock().await;
        if running.is_some() {
            return;
        }
        self.run(&mut running, host, public_ip);
    }

    fn run(&self, running: &mut Option<Running>, host: Host, public_ip: bool) {
        let host = Arc::new(host);
        *lock(&self.status) = Status::Running(host.clone());
        let pump = tokio::spawn(pump(host.clone(), self.handler.clone()));
        let publish = tokio::spawn(publish_public_ip(host.clone(), self.net.clone(), public_ip));
        *running = Some(Running {
            host,
            tasks: [pump, publish],
        });
    }

    /// Stops the host, returning once its endpoint is closed. A no-op when
    /// none is running.
    pub async fn stop(&self) {
        let mut running = self.running.lock().await;
        if let Some(Running { host, tasks }) = running.take() {
            tracing::info!("P2P Host stopping");
            for task in tasks {
                task.abort();
            }
            host.shutdown().await;
            *lock(&self.status) = Status::Stopped;
        }
    }

    /// The running core host, for callers that dial or stream through it.
    pub async fn core(&self) -> Option<Arc<Host>> {
        self.running.lock().await.as_ref().map(|r| r.host.clone())
    }

    /// The host as it is right now, read from the endpoint.
    pub fn snapshot(&self) -> HostSnapshot {
        match &*lock(&self.status) {
            Status::Stopped => HostSnapshot::default(),
            Status::Running(host) => {
                let stats = host.get_network_stats();
                HostSnapshot {
                    running: true,
                    node_id: Some(host.node_id().to_owned()),
                    node_addr: host.current_node_addr(),
                    relay_connected: stats.relay_connected,
                    relay_url: stats.relay_url,
                    connected_peers: stats.connected_peers,
                    connection_type: match stats.peer_connection_type {
                        PeerConnectionType::None => None,
                        known => Some(known.as_str().to_owned()),
                    },
                }
            }
            Status::Simulated { node_addr, .. } => HostSnapshot {
                running: true,
                relay_url: relay_url_from_node_addr(node_addr),
                node_addr: Some(node_addr.clone()),
                ..HostSnapshot::default()
            },
        }
    }

    /// Reports a running host reachable at `node_addr` without starting one.
    /// For tests of what needs a ready host (claim codes); never called by the
    /// server.
    #[doc(hidden)]
    pub fn simulate_ready(&self, node_addr: &str) {
        *lock(&self.status) = Status::Simulated {
            node_addr: node_addr.to_owned(),
            published: None,
        };
    }

    /// [`simulate_ready`](Self::simulate_ready) on a host whose codes reach the
    /// public lookup. Returns the codes published from now on.
    #[doc(hidden)]
    pub fn simulate_publishing(&self, node_addr: &str) -> Arc<Mutex<Vec<String>>> {
        let codes = Arc::<Mutex<Vec<String>>>::default();
        *lock(&self.status) = Status::Simulated {
            node_addr: node_addr.to_owned(),
            published: Some(codes.clone()),
        };
        codes
    }

    /// Publishes where `code` leads, so that a player finds this server by the
    /// code alone, without Mydia's relay. Whether that worked.
    pub async fn publish_code(&self, code: &str, payload: &ClaimPayload) -> bool {
        let host = match &*lock(&self.status) {
            Status::Running(host) => host.clone(),
            Status::Stopped => return false,
            Status::Simulated { published, .. } => {
                return published
                    .as_ref()
                    .map(|codes| lock(codes).push(code.to_owned()))
                    .is_some();
            }
        };
        match host.publish_pairing_code(code, payload).await {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!("Pairing code not published: {error}");
                false
            }
        }
    }
}

/// The first `{"Relay": url}` address of an `EndpointAddr` JSON
/// (`extract_relay_url_from_node_addr/1`).
fn relay_url_from_node_addr(node_addr: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(node_addr).ok()?;
    value
        .get("addrs")?
        .as_array()?
        .iter()
        .find_map(|a| a.get("Relay")?.as_str().map(str::to_owned))
}

/// Adds this machine's public IP to the address the host publishes, on the
/// port the host is bound to (`P2p.Server.enrich_node_addr/1`): the address
/// that works where the router forwards `P2P_BIND_PORT`. iroh finds the local
/// ones, and the public one behind a router that opens ports, by itself.
async fn publish_public_ip(host: Arc<Host>, net: Client, enabled: bool) {
    if let Some(ip) = public_ip::public_ip(&net, enabled).await {
        host.add_external_ip(ip).await;
    }
}

/// Reads the host's events until it stops.
async fn pump(host: Arc<Host>, handler: Arc<RwLock<Option<Arc<dyn P2pHandler>>>>) {
    let requests = Arc::new(Semaphore::new(MAX_REQUESTS));
    let streams = Arc::new(Semaphore::new(MAX_STREAMS));
    let events = host.event_rx.clone();
    // Its events end with the host, which must not wait for this task to go.
    drop(host);
    let mut events = events.lock().await;
    while let Some(event) = events.recv().await {
        match event {
            Event::Ready { .. } => tracing::info!("P2P Event: Ready with address"),
            Event::AddressChanged { .. } => tracing::info!("P2P Event: Address changed"),
            Event::RelayConnected => tracing::info!("P2P Event: Relay Connected"),
            Event::RelayDisconnected => tracing::info!("P2P Event: Relay Disconnected"),
            Event::Connected {
                peer_id,
                connection_type,
            } => tracing::info!(
                "P2P Event: Peer Connected {peer_id} ({})",
                connection_type.as_str()
            ),
            Event::ConnectionTypeChanged {
                peer_id,
                connection_type,
            } => tracing::info!(
                "P2P Event: Connection type changed for {peer_id}: {}",
                connection_type.as_str()
            ),
            Event::Disconnected(peer_id) => {
                tracing::info!("P2P Event: Peer Disconnected {peer_id}");
            }
            Event::RequestReceived {
                peer,
                connection_type,
                request,
                reply,
            } => {
                let peer = Peer {
                    id: peer,
                    connection_type,
                };
                serve_request(&requests, current(&handler), peer, request, reply);
            }
            Event::HlsStreamRequest {
                peer,
                connection_type,
                request,
                responder,
            } => {
                let peer = Peer {
                    id: peer,
                    connection_type,
                };
                serve_stream(&streams, current(&handler), peer, request, responder);
            }
            Event::Log {
                level,
                target,
                message,
            } => log(level, &target, &message),
        }
    }
}

fn current(handler: &RwLock<Option<Arc<dyn P2pHandler>>>) -> Option<Arc<dyn P2pHandler>> {
    handler
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Why an HLS stream request was refused (`Mydia.P2p.Server.stream_hls_response/3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamRefusal {
    /// Every stream slot is in use; the peer retries.
    TooMany,
    /// No handler is installed, or no stream slot could be started.
    FailedToStart,
}

impl StreamRefusal {
    fn message(self) -> &'static str {
        match self {
            Self::TooMany => "Too many streams in flight",
            Self::FailedToStart => "Stream failed to start",
        }
    }
}

/// Takes a handler and a stream slot for one HLS stream, or says why it
/// cannot run.
fn admit_stream(
    handler: Option<Arc<dyn P2pHandler>>,
    streams: &Arc<Semaphore>,
) -> Result<(Arc<dyn P2pHandler>, OwnedSemaphorePermit), StreamRefusal> {
    let Some(handler) = handler else {
        return Err(StreamRefusal::FailedToStart);
    };
    match streams.clone().try_acquire_owned() {
        Ok(permit) => Ok((handler, permit)),
        Err(TryAcquireError::NoPermits) => Err(StreamRefusal::TooMany),
        Err(TryAcquireError::Closed) => Err(StreamRefusal::FailedToStart),
    }
}

/// Answers a refused stream with the same 503 `HlsResponse.send_error/4`
/// sends, instead of resetting it.
async fn refuse_stream(sink: impl HlsSink, refusal: StreamRefusal) {
    let reply = crate::p2p::hls::error(503, refusal.message());
    write(sink, reply).await;
}

/// Hands one stream to the handler, or refuses it.
fn serve_stream(
    limit: &Arc<Semaphore>,
    handler: Option<Arc<dyn P2pHandler>>,
    peer: Peer,
    request: HlsRequest,
    responder: HlsResponder,
) {
    match admit_stream(handler, limit) {
        Ok((handler, permit)) => {
            tokio::spawn(async move {
                handler.hls(&peer, request, responder).await;
                drop(permit);
            });
        }
        Err(refusal) => {
            match refusal {
                StreamRefusal::TooMany => {
                    tracing::warn!("P2P HLS stream refused: too many streams in flight");
                }
                StreamRefusal::FailedToStart => {
                    tracing::error!("P2P HLS stream could not be started");
                }
            }
            tokio::spawn(refuse_stream(responder, refusal));
        }
    }
}

/// Answers `Ping` at once; anything else goes to the handler under the
/// request limit and deadline, with [`OPAQUE_FAILURE`] when it cannot run.
fn serve_request(
    limit: &Arc<Semaphore>,
    handler: Option<Arc<dyn P2pHandler>>,
    peer: Peer,
    request: MydiaRequest,
    reply: Reply,
) {
    let failure = || MydiaResponse::Error(OPAQUE_FAILURE.to_owned());
    if request == MydiaRequest::Ping {
        reply.send(MydiaResponse::Pong);
        return;
    }
    let (Some(handler), Ok(permit)) = (handler, limit.clone().try_acquire_owned()) else {
        tracing::warn!(
            "P2P request from {} refused: no handler or too many requests",
            peer.id
        );
        reply.send(failure());
        return;
    };
    tokio::spawn(async move {
        let response = tokio::time::timeout(REQUEST_TIMEOUT, handler.request(&peer, request))
            .await
            .unwrap_or_else(|_| {
                tracing::error!("P2P request from {} timed out", peer.id);
                failure()
            });
        drop(permit);
        reply.send(response);
    });
}

fn log(level: LogLevel, target: &str, message: &str) {
    match level {
        LogLevel::Error => tracing::error!(target: "mydia_p2p", "[{target}] {message}"),
        LogLevel::Warn => tracing::warn!(target: "mydia_p2p", "[{target}] {message}"),
        LogLevel::Info => tracing::info!(target: "mydia_p2p", "[{target}] {message}"),
        LogLevel::Debug | LogLevel::Trace => {
            tracing::debug!(target: "mydia_p2p", "[{target}] {message}");
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use super::*;
    use mydia_p2p_core::HlsResponseHeader;

    struct Handler;

    #[async_trait]
    impl P2pHandler for Handler {
        async fn request(&self, _peer: &Peer, _request: MydiaRequest) -> MydiaResponse {
            MydiaResponse::Error(OPAQUE_FAILURE.to_owned())
        }

        async fn hls(&self, _peer: &Peer, _request: HlsRequest, _responder: HlsResponder) {}
    }

    #[derive(Default)]
    struct Recording {
        header: Option<HlsResponseHeader>,
        body: Vec<u8>,
        finished: bool,
    }

    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Recording>>);

    #[async_trait]
    impl HlsSink for Sink {
        async fn send_header(&mut self, header: HlsResponseHeader) -> Result<(), String> {
            self.0.lock().unwrap().header = Some(header);
            Ok(())
        }

        async fn send_chunk(&mut self, data: &[u8]) -> Result<(), String> {
            self.0.lock().unwrap().body.extend(data);
            Ok(())
        }

        async fn stream_file_range(
            self,
            _file_path: String,
            _offset: u64,
            _length: u64,
        ) -> Result<(), String> {
            panic!("a refusal has no file range");
        }

        async fn finish(self) -> Result<(), String> {
            self.0.lock().unwrap().finished = true;
            Ok(())
        }
    }

    async fn answer(refusal: StreamRefusal) -> Recording {
        let sink = Sink::default();
        refuse_stream(sink.clone(), refusal).await;
        std::mem::take(&mut *sink.0.lock().unwrap())
    }

    fn assert_refusal(sink: &Recording, message: &str) {
        let header = sink.header.clone().unwrap();
        assert_eq!(header.status, 503);
        assert_eq!(header.content_type, "text/plain");
        assert_eq!(header.content_length, message.len() as u64);
        assert_eq!(header.content_range, None);
        assert_eq!(header.cache_control, None);
        assert_eq!(sink.body.as_slice(), message.as_bytes());
        assert!(sink.finished);
    }

    #[tokio::test]
    async fn stream_bound_refuses_with_503_too_many_streams_in_flight() {
        let streams = Arc::new(Semaphore::new(MAX_STREAMS));
        let _held: Vec<_> = (0..MAX_STREAMS)
            .map(|_| streams.clone().try_acquire_owned().unwrap())
            .collect();
        let refusal = admit_stream(Some(Arc::new(Handler)), &streams)
            .err()
            .expect("the stream bound is full");
        assert_eq!(refusal, StreamRefusal::TooMany);
        let sink = answer(refusal).await;
        assert_refusal(&sink, "Too many streams in flight");
    }

    #[tokio::test]
    async fn a_stream_that_cannot_start_answers_503_stream_failed_to_start() {
        let streams = Arc::new(Semaphore::new(MAX_STREAMS));
        let refusal = admit_stream(None, &streams)
            .err()
            .expect("no handler cannot start a stream");
        assert_eq!(refusal, StreamRefusal::FailedToStart);
        let sink = answer(refusal).await;
        assert_refusal(&sink, "Stream failed to start");

        streams.close();
        let refusal = admit_stream(Some(Arc::new(Handler)), &streams)
            .err()
            .expect("a closed stream bound cannot start a stream");
        assert_eq!(refusal, StreamRefusal::FailedToStart);
        let sink = answer(refusal).await;
        assert_refusal(&sink, "Stream failed to start");
    }
}
