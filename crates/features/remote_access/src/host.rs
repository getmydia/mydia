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

use std::collections::HashMap;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use mydia_config::Config;
use mydia_net::Client;
use mydia_p2p_core::{
    Event, HlsRequest, HlsResponder, Host, HostConfig, LogLevel, MydiaRequest, MydiaResponse,
    PeerConnectionType,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tokio::task::JoinHandle;

use crate::direct_urls::{self, DirectUrlSettings};
use crate::p2p::handler::{HlsSink, write};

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
    /// How this host is connected to it, when known.
    pub connection_type: Option<PeerConnectionType>,
}

/// Serves peer requests. Implemented by the p2p request handlers (pairing,
/// GraphQL, HLS) and installed with [`P2pHost::set_handler`]; with none
/// installed every request but `Ping` is answered with [`OPAQUE_FAILURE`]
/// and every stream is aborted.
#[async_trait]
pub trait P2pHandler: Send + Sync {
    /// Answers one request. Runs under [`REQUEST_TIMEOUT`].
    async fn request(&self, peer: &Peer, request: MydiaRequest) -> MydiaResponse;

    /// Serves one HLS stream through `responder` (header, chunks, then
    /// finish or abort, all keyed by `stream_id`). Not under a deadline.
    async fn hls(
        &self,
        peer: &Peer,
        request: HlsRequest,
        stream_id: String,
        responder: HlsResponder,
    );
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

/// What the pump has learned about the running host.
#[derive(Debug, Clone, Default)]
struct Status {
    running: bool,
    node_id: Option<String>,
    /// Set by the `Ready` event, enriched with this machine's addresses.
    node_addr: Option<String>,
    relay_connected: bool,
    peers: HashMap<String, PeerConnectionType>,
}

/// A snapshot of the host for status displays.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostSnapshot {
    pub running: bool,
    pub node_id: Option<String>,
    pub node_addr: Option<String>,
    pub relay_connected: bool,
    pub connected_peers: usize,
}

struct Running {
    host: Arc<Host>,
    pump: JoinHandle<()>,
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

    /// Starts the host from `config` unless one is running. `direct` says
    /// which addresses the `Ready` node address is enriched with.
    pub async fn start(&self, config: HostConfig, direct: DirectUrlSettings) {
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
        self.run(&mut running, host, node_id, direct);
    }

    /// Runs an already built core host (and its pump) unless one is
    /// running. For tests that need a host without relays
    /// (`Host::new_offline`); the server always goes through
    /// [`start`](Self::start).
    #[doc(hidden)]
    pub async fn start_host(&self, host: Host, direct: DirectUrlSettings) {
        let mut running = self.running.lock().await;
        if running.is_some() {
            return;
        }
        let node_id = Some(host.node_id().to_owned());
        self.run(&mut running, host, node_id, direct);
    }

    fn run(
        &self,
        running: &mut Option<Running>,
        host: Host,
        node_id: Option<String>,
        direct: DirectUrlSettings,
    ) {
        let host = Arc::new(host);
        *lock(&self.status) = Status {
            running: true,
            node_id,
            ..Status::default()
        };
        let pump = tokio::spawn(pump(
            host.clone(),
            self.status.clone(),
            self.handler.clone(),
            self.net.clone(),
            direct,
        ));
        *running = Some(Running { host, pump });
    }

    /// Stops the host, returning once its endpoint is closed. A no-op when
    /// none is running.
    pub async fn stop(&self) {
        let mut running = self.running.lock().await;
        if let Some(Running { host, pump }) = running.take() {
            tracing::info!("P2P Host stopping");
            pump.abort();
            host.shutdown().await;
            *lock(&self.status) = Status::default();
        }
    }

    /// The running core host, for callers that dial or stream through it.
    pub async fn core(&self) -> Option<Arc<Host>> {
        self.running.lock().await.as_ref().map(|r| r.host.clone())
    }

    /// What is known about the host right now.
    pub fn snapshot(&self) -> HostSnapshot {
        let status = lock(&self.status);
        HostSnapshot {
            running: status.running,
            node_id: status.node_id.clone(),
            node_addr: status.node_addr.clone(),
            relay_connected: status.relay_connected,
            connected_peers: status.peers.len(),
        }
    }

    /// The relay and peer connection details the admin page shows
    /// (`Mydia.P2p.Server`'s `:status`): the core's network stats, the relay
    /// URL falling back to the first `Relay` entry of the node address, and
    /// the first connected peer's connection type (`None` without one).
    pub async fn network(&self) -> NetworkInfo {
        let snapshot = self.snapshot();
        let stats = match self.core().await {
            Some(host) => host.get_network_stats().await,
            None => mydia_p2p_core::NetworkStats::default(),
        };
        let connection_type = match stats.peer_connection_type {
            PeerConnectionType::None => None,
            other => Some(other.as_str().to_owned()),
        };
        NetworkInfo {
            relay_connected: stats.relay_connected || snapshot.relay_connected,
            relay_url: stats.relay_url.or_else(|| {
                snapshot
                    .node_addr
                    .as_deref()
                    .and_then(relay_url_from_node_addr)
            }),
            connection_type,
        }
    }

    /// Marks the host running with `node_addr`, as a `Ready` event would,
    /// without starting a node. For tests of what needs a ready host
    /// (claim codes); never called by the server.
    #[doc(hidden)]
    pub fn simulate_ready(&self, node_addr: &str) {
        let mut status = lock(&self.status);
        status.running = true;
        status.node_addr = Some(node_addr.to_owned());
    }
}

/// [`P2pHost::network`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkInfo {
    pub relay_connected: bool,
    pub relay_url: Option<String>,
    /// `direct`, `relay` or `mixed`.
    pub connection_type: Option<String>,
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

/// Reads the host's events until it stops (the task is aborted on stop:
/// the core's log channel keeps the event channel open).
async fn pump(
    host: Arc<Host>,
    status: Arc<Mutex<Status>>,
    handler: Arc<RwLock<Option<Arc<dyn P2pHandler>>>>,
    net: Client,
    direct: DirectUrlSettings,
) {
    let requests = Arc::new(Semaphore::new(MAX_REQUESTS));
    let streams = Arc::new(Semaphore::new(MAX_STREAMS));
    let events = host.event_rx.clone();
    let mut events = events.lock().await;
    while let Some(event) = events.recv().await {
        match event {
            Event::Ready { node_addr } => {
                tracing::info!("P2P Event: Ready with address");
                lock(&status).node_addr = Some(node_addr.clone());
                let (status, net, direct) = (status.clone(), net.clone(), direct.clone());
                tokio::spawn(async move {
                    let ips = direct_urls::detect_all_ips(&net, &direct).await;
                    let enriched = direct_urls::enrich_node_addr(&node_addr, &ips);
                    let mut status = lock(&status);
                    if status.node_addr.as_deref() == Some(node_addr.as_str()) {
                        status.node_addr = Some(enriched);
                    }
                });
            }
            Event::RelayConnected => {
                tracing::info!("P2P Event: Relay Connected");
                lock(&status).relay_connected = true;
            }
            Event::Connected {
                peer_id,
                connection_type,
            } => {
                tracing::info!(
                    "P2P Event: Peer Connected {peer_id} ({})",
                    connection_type.as_str()
                );
                lock(&status).peers.insert(peer_id, connection_type);
            }
            Event::ConnectionTypeChanged {
                peer_id,
                connection_type,
            } => {
                tracing::info!(
                    "P2P Event: Connection type changed for {peer_id}: {}",
                    connection_type.as_str()
                );
                lock(&status).peers.insert(peer_id, connection_type);
            }
            Event::Disconnected(peer_id) => {
                tracing::info!("P2P Event: Peer Disconnected {peer_id}");
                lock(&status).peers.remove(&peer_id);
            }
            Event::RequestReceived {
                peer,
                request,
                request_id,
            } => {
                let peer = peer_of(&status, peer);
                let handler = current(&handler);
                serve_request(&host, &requests, handler, peer, request, request_id);
            }
            Event::HlsStreamRequest {
                peer,
                request,
                stream_id,
            } => {
                let peer = peer_of(&status, peer);
                let responder = host.hls_responder();
                match admit_stream(current(&handler), &streams) {
                    Ok((handler, permit)) => {
                        tokio::spawn(async move {
                            handler.hls(&peer, request, stream_id, responder).await;
                            drop(permit);
                        });
                    }
                    Err(refusal) => {
                        match refusal {
                            StreamRefusal::TooMany => {
                                tracing::warn!(
                                    "P2P HLS stream refused: too many streams in flight"
                                );
                            }
                            StreamRefusal::FailedToStart => {
                                tracing::error!("P2P HLS stream could not be started");
                            }
                        }
                        tokio::spawn(async move {
                            refuse_stream(&responder, stream_id, refusal).await;
                        });
                    }
                }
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
async fn refuse_stream(sink: &dyn HlsSink, stream_id: String, refusal: StreamRefusal) {
    let reply = crate::p2p::hls::error(503, refusal.message());
    write(sink, stream_id, reply).await;
}

fn peer_of(status: &Mutex<Status>, id: String) -> Peer {
    let connection_type = lock(status).peers.get(&id).copied();
    Peer {
        id,
        connection_type,
    }
}

/// Answers `Ping` at once; anything else goes to the handler under the
/// request limit and deadline, with [`OPAQUE_FAILURE`] when it cannot run.
fn serve_request(
    host: &Arc<Host>,
    limit: &Arc<Semaphore>,
    handler: Option<Arc<dyn P2pHandler>>,
    peer: Peer,
    request: MydiaRequest,
    request_id: String,
) {
    let host = host.clone();
    let failure = || MydiaResponse::Error(OPAQUE_FAILURE.to_owned());
    if request == MydiaRequest::Ping {
        tokio::spawn(async move { host.send_response(request_id, MydiaResponse::Pong).await });
        return;
    }
    let (Some(handler), Ok(permit)) = (handler, limit.clone().try_acquire_owned()) else {
        tracing::warn!(
            "P2P request from {} refused: no handler or too many requests",
            peer.id
        );
        tokio::spawn(async move { host.send_response(request_id, failure()).await });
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
        if let Err(error) = host.send_response(request_id, response).await {
            tracing::debug!("P2P response not sent: {error}");
        }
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

        async fn hls(
            &self,
            _peer: &Peer,
            _request: HlsRequest,
            _stream_id: String,
            _responder: HlsResponder,
        ) {
        }
    }

    #[derive(Default)]
    struct Recording {
        header: Mutex<Option<HlsResponseHeader>>,
        body: Mutex<Vec<u8>>,
        finished: Mutex<bool>,
        aborted: Mutex<bool>,
    }

    #[async_trait]
    impl HlsSink for Recording {
        async fn send_header(
            &self,
            _stream_id: String,
            header: HlsResponseHeader,
        ) -> Result<(), String> {
            *self.header.lock().unwrap() = Some(header);
            Ok(())
        }

        async fn send_chunk(&self, _stream_id: String, data: Vec<u8>) -> Result<(), String> {
            self.body.lock().unwrap().extend(data);
            Ok(())
        }

        async fn stream_file_range(
            &self,
            _stream_id: String,
            _file_path: String,
            _offset: u64,
            _length: u64,
        ) -> Result<(), String> {
            panic!("a refusal has no file range");
        }

        async fn finish(&self, _stream_id: String) -> Result<(), String> {
            *self.finished.lock().unwrap() = true;
            Ok(())
        }

        async fn abort(&self, _stream_id: String) -> Result<(), String> {
            *self.aborted.lock().unwrap() = true;
            Ok(())
        }
    }

    async fn answer(refusal: StreamRefusal) -> Recording {
        let sink = Recording::default();
        refuse_stream(&sink, "stream".to_owned(), refusal).await;
        sink
    }

    fn assert_refusal(sink: &Recording, message: &str) {
        let header = sink.header.lock().unwrap().clone().unwrap();
        assert_eq!(header.status, 503);
        assert_eq!(header.content_type, "text/plain");
        assert_eq!(header.content_length, message.len() as u64);
        assert_eq!(header.content_range, None);
        assert_eq!(header.cache_control, None);
        assert_eq!(sink.body.lock().unwrap().as_slice(), message.as_bytes());
        assert!(*sink.finished.lock().unwrap());
        assert!(!*sink.aborted.lock().unwrap());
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
