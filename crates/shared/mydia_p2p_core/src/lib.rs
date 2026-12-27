//! `mydia_p2p_core` - Iroh-based P2P networking for Mydia
//!
//! This crate provides the core P2P functionality using iroh for
//! NAT traversal and QUIC-based connections.

use futures::StreamExt;
// Both are server role: `Incoming` is a connection being accepted, and a
// `SendStream` is only held onto to answer an HLS request. A client opens
// streams, it never parks one waiting to write a response.
#[cfg(feature = "host")]
use iroh::endpoint::{ConnectionError, Incoming, SendStream, TransportErrorCode};
use iroh::{
    address_lookup::memory::MemoryLookup,
    defaults::prod as default_relays,
    endpoint::{presets, Connection, PathEvent, RecvStream},
    Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey,
};
// A browser has no DNS resolver to configure: iroh resolves peers over HTTPS
// pkarr there and gates the whole type out. Not a role split, a platform one.
#[cfg(not(target_arch = "wasm32"))]
use iroh::dns::DnsResolver;
use iroh_relay::RelayQuicConfig;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::{Once, RwLock};
use tokio::sync::{mpsc, oneshot, watch, Mutex};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter, Layer};

/// Whole milliseconds in `d`. A `u64` of milliseconds spans hundreds of
/// millions of years, so saturating never changes a real measurement.
fn duration_ms(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Megabits per second for `bytes` moved in `elapsed_ms`, or 0 for a zero
/// interval. Used only in log lines.
#[expect(
    clippy::cast_precision_loss,
    reason = "log-only throughput figure; 52 bits of mantissa far exceed its precision"
)]
fn throughput_mbps(bytes: u64, elapsed_ms: u64) -> f64 {
    if elapsed_ms > 0 {
        (bytes as f64 * 8.0) / (elapsed_ms as f64 * 1000.0)
    } else {
        0.0
    }
}

/// Whole nanoseconds in `d`. A `u64` of nanoseconds spans about 584 years, far
/// beyond any timed transfer, so saturating never changes a real measurement.
#[cfg(feature = "host")]
fn duration_nanos(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

// Gated at the declaration site rather than inside the file: on wasm a
// mistaken caller should be told the module does not exist, not that it is
// empty.
#[cfg(not(target_arch = "wasm32"))]
pub mod blocking;
pub mod pairing_seal;
pub mod peer_files;
pub mod peer_sync;
pub mod remote_control;
pub mod runtime;
#[cfg(not(target_arch = "wasm32"))]
mod trace_file;

pub use peer_files::*;
pub use peer_sync::*;
pub use remote_control::{
    LoadContentRequest, PlaybackSnapshot, PlaybackState, RemoteControlRequest,
    RemoteControlResponse, TargetCapabilities, TrackInfo, PROTOCOL_VERSION,
};

// Protocol identifier for mydia connections
const ALPN: &[u8] = b"/mydia/1.0.0";

// Request/Response Types (using Serde/CBOR)
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum MydiaRequest {
    Ping,
    Pairing(PairingRequest),
    ReadMedia(ReadMediaRequest),
    GraphQL(GraphQLRequest),
    HlsStream(HlsRequest),
    Custom(Vec<u8>),
    RemoteControl(RemoteControlRequest),
    PeerSync(PeerSyncRequest),
    PeerFiles(PeerFilesRequest),
}

impl MydiaRequest {
    /// The variant's name, for logs.
    fn kind(&self) -> &'static str {
        match self {
            Self::Ping => "Ping",
            Self::Pairing(_) => "Pairing",
            Self::ReadMedia(_) => "ReadMedia",
            Self::GraphQL(_) => "GraphQL",
            Self::HlsStream(_) => "HlsStream",
            Self::Custom(_) => "Custom",
            Self::RemoteControl(_) => "RemoteControl",
            Self::PeerSync(_) => "PeerSync",
            Self::PeerFiles(_) => "PeerFiles",
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PairingRequest {
    pub claim_code: String,
    pub device_name: String,
    pub device_type: String,
    pub device_os: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReadMediaRequest {
    pub file_path: String,
    pub offset: u64,
    pub length: u32,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GraphQLRequest {
    pub query: String,
    pub variables: Option<String>, // JSON-encoded
    pub operation_name: Option<String>,
    pub auth_token: Option<String>, // Access token for authorization
    // Base64url-encoded JSON describing what this client can decode. Carried
    // here rather than as a header because the p2p transport has none. The
    // server applies the same caps and validation it applies to the HTTP
    // X-Mydia-Device-Profile header.
    pub device_profile: Option<String>,
}

/// HLS request for streaming manifests and segments over P2P
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HlsRequest {
    pub session_id: String,
    pub path: String,             // "index.m3u8" or "segment_001.ts"
    pub range_start: Option<u64>, // For HTTP Range requests
    pub range_end: Option<u64>,
    pub auth_token: Option<String>,
}

/// HLS response header (sent first, then raw bytes stream)
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HlsResponseHeader {
    pub status: u16,
    pub content_type: String,
    pub content_length: u64,
    pub content_range: Option<String>, // e.g., "bytes 0-1023/4096"
    pub cache_control: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GraphQLResponse {
    pub data: Option<String>,   // JSON-encoded
    pub errors: Option<String>, // JSON-encoded array
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum MydiaResponse {
    Pong,
    Pairing(PairingResponse),
    MediaChunk(Vec<u8>),
    GraphQL(GraphQLResponse),
    HlsHeader(HlsResponseHeader),
    Custom(Vec<u8>),
    Error(String),
    RemoteControl(RemoteControlResponse),
    PeerSync(PeerSyncResponse),
    PeerFiles(PeerFilesResponse),
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PairingResponse {
    pub success: bool,
    pub media_token: Option<String>,
    pub access_token: Option<String>,
    pub device_token: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub direct_urls: Vec<String>,
}

/// Streaming response for HLS requests on client side
pub struct HlsStreamResponse {
    /// Response header
    pub header: HlsResponseHeader,
    /// Receiver for data chunks. Dropping it ends the stream.
    ///
    /// `chunk_rx` closing only means there is no more data. Read `outcome`
    /// to learn whether the data was complete.
    pub chunk_rx: mpsc::Receiver<Vec<u8>>,
    /// How the stream ended, sent once the reading task stops: `Ok(())` when
    /// the server's zero-length terminator arrived (or the consumer dropped
    /// `chunk_rx`), `Err` when the stream was cut short by a read error,
    /// a reset, a lost connection or a cancel.
    pub outcome: oneshot::Receiver<Result<(), String>>,
    /// Ends the stream without dropping `chunk_rx`.
    pub cancel: HlsCancel,
}

/// Cancels a client-side HLS stream.
///
/// Cancelling stops the task reading the stream, tells the server to stop
/// sending, and ends `chunk_rx`. It is idempotent and never blocks. Dropping
/// every clone without calling `cancel` does not cancel anything; dropping
/// `chunk_rx` does.
#[derive(Clone, Debug)]
pub struct HlsCancel(Arc<watch::Sender<bool>>);

impl HlsCancel {
    /// A handle and the receiver the reading task watches. Public so a bridge
    /// crate can build an `HlsStreamResponse` of its own in tests.
    pub fn new() -> (Self, watch::Receiver<bool>) {
        let (tx, rx) = watch::channel(false);
        (Self(Arc::new(tx)), rx)
    }

    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
}

/// Prefix of the error `Host::stream_file_range` returns when the client
/// stopped reading. Players do this on every seek, so callers can treat it
/// as the normal end of a transfer nobody wants any more.
pub const HLS_PEER_STOPPED: &str = "peer_stopped";

/// Commands that can be sent to the Host
enum Command {
    Dial {
        endpoint_addr_json: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Seed an address for a peer we were told about out of band, so a later
    /// dial by bare node ID resolves without a discovery lookup.
    AddAddressHint {
        endpoint_addr_json: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// How many connects this host has started, by `dial` or on demand for a
    /// request. Test-only introspection.
    #[cfg(feature = "test-introspection")]
    DebugDialCount {
        reply: oneshot::Sender<u64>,
    },
    SendRequest {
        node_id: String,
        request: MydiaRequest,
        reply: oneshot::Sender<Result<MydiaResponse, String>>,
    },
    SendResponse {
        request_id: String,
        response: MydiaResponse,
    },
    #[cfg(feature = "host")]
    SendHlsHeader {
        stream_id: String,
        header: HlsResponseHeader,
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(feature = "host")]
    SendHlsChunk {
        stream_id: String,
        data: Vec<u8>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(feature = "host")]
    FinishHlsStream {
        stream_id: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(feature = "host")]
    AbortHlsStream {
        stream_id: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    #[cfg(feature = "host")]
    StreamFileRange {
        stream_id: String,
        file_path: String,
        offset: u64,
        length: u64,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SendHlsRequest {
        node_id: String,
        request: HlsRequest,
        reply: oneshot::Sender<Result<HlsStreamResponse, String>>,
    },
    GetNodeAddr {
        reply: oneshot::Sender<String>,
    },
    GetNetworkStats {
        reply: oneshot::Sender<NetworkStats>,
    },
    /// Stop the event loop and close the endpoint. `run_event_loop` takes this
    /// before dispatch and answers `reply` only after `Endpoint::close`
    /// returns, so the caller knows the UDP socket is free again. Sent by
    /// `Host::shutdown`.
    Shutdown {
        reply: oneshot::Sender<()>,
    },
    /// Test-only introspection/control, compiled out of every real build.
    /// `Host` has no production need to report `pending_responses.len()` or
    /// to force-close a specific peer's connection, but the T-808/T-809
    /// regression tests need both: `Host` is otherwise the only
    /// proven-reliable way to establish a real connection in this crate's
    /// test environment (a hand-rolled pair of bare `Endpoint`s times out on
    /// `connect()` here for reasons unrelated to either leak), and neither
    /// `pending_responses` nor a way to explicitly close a connection is
    /// otherwise reachable from outside `run_event_loop`.
    #[cfg(test)]
    DebugPendingResponseCount {
        reply: oneshot::Sender<usize>,
    },
    #[cfg(test)]
    DebugCloseConnection {
        peer_id: String,
        reply: oneshot::Sender<bool>,
    },
    /// How many live connections one peer currently holds. `connected_peers`
    /// counts peers, not connections, so nothing else can distinguish a peer
    /// connected once from the same peer connected twice.
    #[cfg(test)]
    DebugConnectionCount {
        peer_id: String,
        reply: oneshot::Sender<usize>,
    },
    /// A command that never finishes, standing in for one waiting on a peer
    /// that has stopped reading. `started` fires once the loop is inside it.
    #[cfg(test)]
    DebugStall {
        started: oneshot::Sender<()>,
    },
}

/// Events emitted by the Host
#[derive(Debug)]
pub enum Event {
    Connected {
        peer_id: String,
        connection_type: PeerConnectionType,
    },
    Disconnected(String),
    RequestReceived {
        peer: String,
        request: MydiaRequest,
        request_id: String,
    },
    /// HLS streaming request - requires streaming response via `send_hls_header/chunk/finish`
    HlsStreamRequest {
        peer: String,
        request: HlsRequest,
        stream_id: String,
    },
    /// Connection type changed (e.g. relay -> direct after hole-punching)
    ConnectionTypeChanged {
        peer_id: String,
        connection_type: PeerConnectionType,
    },
    RelayConnected,
    Ready {
        node_addr: String,
    },
    /// Log message from Rust/iroh
    Log {
        level: LogLevel,
        target: String,
        message: String,
    },
}

/// Log level for forwarded logs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl From<tracing::Level> for LogLevel {
    fn from(level: tracing::Level) -> Self {
        match level {
            tracing::Level::TRACE => LogLevel::Trace,
            tracing::Level::DEBUG => LogLevel::Debug,
            tracing::Level::INFO => LogLevel::Info,
            tracing::Level::WARN => LogLevel::Warn,
            tracing::Level::ERROR => LogLevel::Error,
        }
    }
}

/// Connection type for a peer (relay vs direct)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PeerConnectionType {
    /// Direct peer-to-peer connection
    Direct,
    /// Connection via relay server
    Relay,
    /// Using both relay and direct paths
    Mixed,
    /// No active connection
    #[default]
    None,
}

impl PeerConnectionType {
    /// Determine connection type from a Connection's paths
    pub fn from_connection(conn: &Connection) -> Self {
        let paths = conn.paths();
        if paths.is_empty() {
            return PeerConnectionType::None;
        }
        let has_relay = paths.iter().any(|p| p.is_relay());
        let has_direct = paths.iter().any(|p| p.is_ip());
        match (has_direct, has_relay) {
            (true, true) => PeerConnectionType::Mixed,
            (true, false) => PeerConnectionType::Direct,
            (false, true) => PeerConnectionType::Relay,
            (false, false) => PeerConnectionType::None,
        }
    }

    /// Return a string representation of the connection type
    pub fn as_str(&self) -> &'static str {
        match self {
            PeerConnectionType::Direct => "direct",
            PeerConnectionType::Relay => "relay",
            PeerConnectionType::Mixed => "mixed",
            PeerConnectionType::None => "none",
        }
    }
}

/// Global log channel for forwarding logs to Elixir.
///
/// Owned by the newest host: `init_tracing` swaps the sender in every time a
/// host starts. A host started after another one stopped (remote access
/// switched off and on again) therefore receives the logs, and dropping the
/// old sender lets the old event channel close, which is what ends the old
/// host's listener thread in the NIF.
static LOG_TX: RwLock<Option<mpsc::Sender<Event>>> = RwLock::new(None);

/// The tracing subscriber can only be installed once per process.
static TRACING_INIT: Once = Once::new();

/// Custom tracing layer that forwards logs to Elixir via the event channel
struct ElixirLogLayer;

impl<S> Layer<S> for ElixirLogLayer
where
    S: tracing::Subscriber,
{
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let tx = LOG_TX.read().ok().and_then(|guard| guard.clone());

        if let Some(tx) = tx {
            // Extract message from event
            let mut message = String::new();
            let mut visitor = MessageVisitor(&mut message);
            event.record(&mut visitor);

            let log_event = Event::Log {
                level: (*event.metadata().level()).into(),
                target: event.metadata().target().to_string(),
                message,
            };

            // Non-blocking send - drop if channel is full
            let _ = tx.try_send(log_event);
        }
    }
}

/// The layer that turns `tracing` events into `Event::Log` on the newest
/// host's event channel.
///
/// `init_tracing` installs it itself when the process has no subscriber yet,
/// which is the NIF's case. A process that installs its own subscriber first,
/// as the Flutter player does in `init_app`, must add this layer to it, or its
/// hosts never produce `Event::Log`.
pub fn event_log_layer<S>() -> impl Layer<S>
where
    S: tracing::Subscriber,
{
    ElixirLogLayer
}

/// Visitor to extract the message field from a tracing event
struct MessageVisitor<'a>(&'a mut String);

impl tracing::field::Visit for MessageVisitor<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            *self.0 = format!("{value:?}");
        } else if self.0.is_empty() {
            // If no message field, use the first field
            *self.0 = format!("{}: {:?}", field.name(), value);
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            *self.0 = value.to_string();
        } else if self.0.is_empty() {
            *self.0 = format!("{}: {}", field.name(), value);
        }
    }
}

/// Point the Elixir log layer at this host's event channel, installing the
/// subscriber on first use.
fn init_tracing(event_tx: mpsc::Sender<Event>) {
    if let Ok(mut current) = LOG_TX.write() {
        *current = Some(event_tx);
    }

    TRACING_INIT.call_once(|| {
        // Env filter defaults to info and can be overridden with RUST_LOG.
        let filter = EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new("info,iroh=info,noq=warn,rustls=warn"));

        // Each layer carries its own filter, so the opt-in trace file can run
        // at `trace` while the Elixir forwarding stays at the level above.
        let registry = tracing_subscriber::registry().with(ElixirLogLayer.with_filter(filter));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let trace_file = trace_file::layer();
            let trace_requested = trace_file.is_some();
            if let Err(e) = registry.with(trace_file).try_init() {
                // Another subscriber got there first, so the requested trace
                // file will stay empty. Nothing else would say so.
                if trace_requested {
                    #[expect(
                        clippy::print_stderr,
                        reason = "the subscriber that would carry this failed to install"
                    )]
                    {
                        eprintln!("mydia_p2p_core: MYDIA_P2P_TRACE_FILE is set but tracing could not be installed: {e}");
                    }
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = registry.try_init();
    });
}

/// Network statistics
#[derive(Debug, Clone, Default)]
pub struct NetworkStats {
    pub connected_peers: usize,
    pub relay_connected: bool,
    /// The relay URL currently in use (None if using iroh defaults)
    pub relay_url: Option<String>,
    /// Connection type for the first connected peer (for UI display)
    pub peer_connection_type: PeerConnectionType,
}

/// Configuration for the Host
#[derive(Clone, Default)]
pub struct HostConfig {
    /// Custom relay URLs for NAT traversal, in preference order. Empty means
    /// use iroh's default relays. Entries that do not parse as a `RelayUrl` are
    /// dropped; if that leaves nothing, the defaults are used rather than an
    /// empty custom map, which Endpoint rejects.
    pub relay_urls: Vec<String>,
    /// UDP port for direct connections. If None or 0, uses a random port.
    pub bind_port: Option<u16>,
    /// Path to store/load keypair (optional). If not set, a new random keypair is generated.
    pub keypair_path: Option<String>,
    /// Raw 32-byte secret key. Wins over `keypair_path` when set. The browser
    /// uses this because wasm has no filesystem.
    pub keypair_bytes: Option<[u8; 32]>,
}

/// Load or generate an Ed25519 keypair for the node identity.
///
/// `keypair_bytes` wins when set. That is the browser's path: wasm has no
/// filesystem, so the caller reads the secret out of `IndexedDB` and hands it
/// in. `keypair_path` is the native path and is compiled out without the
/// `host` feature.
fn load_or_generate_keypair(config: &HostConfig) -> SecretKey {
    if let Some(bytes) = config.keypair_bytes {
        return SecretKey::from_bytes(&bytes);
    }

    #[cfg(feature = "host")]
    if let Some(path) = config.keypair_path.as_deref() {
        if let Ok(bytes) = std::fs::read(path) {
            if bytes.len() == 32 {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(&bytes);
                tracing::info!("Loaded keypair from {}", path);
                return SecretKey::from_bytes(&arr);
            }
        }
    }

    let secret_key = SecretKey::generate();

    #[cfg(feature = "host")]
    if let Some(path) = config.keypair_path.as_deref() {
        if let Err(e) = std::fs::write(path, secret_key.to_bytes()) {
            tracing::warn!("Failed to save keypair to {}: {}", path, e);
        } else {
            tracing::info!("Generated and saved new keypair to {}", path);
        }
    }

    secret_key
}

/// Serialize `EndpointAddr` to JSON for sharing
fn endpoint_addr_to_json(addr: &EndpointAddr) -> String {
    serde_json::to_string(addr).unwrap_or_default()
}

/// Deserialize `EndpointAddr` from JSON
fn endpoint_addr_from_json(json: &str) -> Result<EndpointAddr, String> {
    serde_json::from_str(json).map_err(|e| format!("Invalid EndpointAddr JSON: {e}"))
}

/// Extract actual node ID from either a bare node ID string or an `EndpointAddr` JSON.
fn resolve_node_id(node_id: &str) -> String {
    if node_id.starts_with('{') {
        match endpoint_addr_from_json(node_id) {
            Ok(addr) => addr.id.to_string(),
            Err(_) => node_id.to_string(),
        }
    } else {
        node_id.to_string()
    }
}

/// The core Host struct that manages the iroh Endpoint
pub struct Host {
    pub(crate) cmd_tx: mpsc::Sender<Command>,
    /// Set by `shutdown`. The loop watches it next to the command channel,
    /// because a command stuck on a peer keeps the channel from being read.
    shutdown_tx: watch::Sender<bool>,
    pub event_rx: Arc<Mutex<mpsc::Receiver<Event>>>,
    node_id: String,
}

/// How long the event loop waits for a home relay before emitting `Ready`
/// without one.
const RELAY_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// How a host's endpoint treats relays. Every real host uses `PRODUCTION`;
/// the other shapes exist only for tests.
#[derive(Clone, Copy)]
struct RelaySetup {
    disabled: bool,
    online_wait: std::time::Duration,
}

impl RelaySetup {
    const PRODUCTION: Self = Self {
        disabled: false,
        online_wait: RELAY_WAIT,
    };
}

impl Host {
    pub fn new(config: HostConfig) -> (Self, String) {
        Self::spawn(config, RelaySetup::PRODUCTION)
    }

    /// A host whose endpoint has relays disabled, so `endpoint.online()`
    /// never resolves and the loop sits in its relay wait for the full 30s
    /// cap. Test-only: it is how a test observes what the loop serves before
    /// a home relay is chosen.
    #[cfg(feature = "test-introspection")]
    pub fn new_without_relays(config: HostConfig) -> (Self, String) {
        Self::spawn(
            config,
            RelaySetup {
                disabled: true,
                online_wait: RELAY_WAIT,
            },
        )
    }

    /// A host that never touches a relay: relays are disabled and the relay
    /// wait is skipped, so `Ready` follows the bind at once. Peers reach it
    /// over the direct addresses in its `EndpointAddr`. Test-only: it keeps
    /// the tests off iroh's public relays, which a sandboxed build cannot
    /// reach and where every host would otherwise sit out the full 30s wait.
    #[cfg(any(test, feature = "test-introspection"))]
    pub fn new_offline(config: HostConfig) -> (Self, String) {
        Self::spawn(
            config,
            RelaySetup {
                disabled: true,
                online_wait: std::time::Duration::ZERO,
            },
        )
    }

    fn spawn(config: HostConfig, relays: RelaySetup) -> (Self, String) {
        let secret_key = load_or_generate_keypair(&config);
        let node_id_str = secret_key.public().to_string();

        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(256);
        let (event_tx, event_rx) = mpsc::channel::<Event>(100);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        // Spawn the event loop. On native this lands on the shared tokio
        // runtime; in a browser it lands on the microtask queue.
        //
        // The guard is required: `Host::new` is called from threads with no
        // ambient runtime (BEAM schedulers, the Dart isolate thread) and
        // `spawn` panics without a reactor. Entering rather than blocking is
        // what keeps this function compilable for wasm.
        let _guard = runtime::enter();
        runtime::spawn(run_event_loop(
            secret_key,
            config,
            cmd_rx,
            shutdown_rx,
            event_tx,
            relays,
        ));

        (
            Host {
                cmd_tx,
                shutdown_tx,
                event_rx: Arc::new(Mutex::new(event_rx)),
                node_id: node_id_str.clone(),
            },
            node_id_str,
        )
    }

    /// Dial a peer using their `EndpointAddr` JSON
    pub async fn dial(&self, endpoint_addr_json: String) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::Dial {
                endpoint_addr_json,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    /// Seed a peer's address so a later dial by bare node ID resolves locally.
    ///
    /// Additive: the hint sits alongside pkarr resolution rather than
    /// replacing it, and a peer with no hint still resolves through discovery.
    pub async fn add_address_hint(&self, endpoint_addr_json: String) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::AddAddressHint {
                endpoint_addr_json,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    /// How many connects this host has started, by `dial` or on demand for a
    /// request. Test-only introspection, behind the `test-introspection`
    /// feature.
    #[cfg(feature = "test-introspection")]
    pub async fn debug_dial_count(&self) -> u64 {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(Command::DebugDialCount { reply: tx })
            .await
            .is_err()
        {
            return 0;
        }
        rx.await.unwrap_or(0)
    }

    /// Get this node's address as JSON for sharing
    pub async fn get_node_addr(&self) -> String {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(Command::GetNodeAddr { reply: tx })
            .await
            .is_err()
        {
            return String::new();
        }
        rx.await.unwrap_or_default()
    }

    /// Send a request to a peer and wait for a response
    pub async fn send_request(
        &self,
        node_id: String,
        request: MydiaRequest,
    ) -> Result<MydiaResponse, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::SendRequest {
                node_id,
                request,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    /// Send a response to an incoming request
    pub async fn send_response(
        &self,
        request_id: String,
        response: MydiaResponse,
    ) -> Result<(), String> {
        self.cmd_tx
            .send(Command::SendResponse {
                request_id,
                response,
            })
            .await
            .map_err(|_| "send_failed".to_string())
    }

    /// Get network statistics
    pub async fn get_network_stats(&self) -> NetworkStats {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(Command::GetNetworkStats { reply: tx })
            .await
            .is_err()
        {
            return NetworkStats::default();
        }
        rx.await.unwrap_or_default()
    }

    /// Stop the event loop and close the endpoint, returning once the endpoint
    /// is closed. Afterwards every call answers the way it does on a host
    /// whose loop has ended: `send_failed`, an empty address, default stats.
    /// Calling it again returns at once.
    ///
    /// The signal goes first so a command stuck on a peer is abandoned, not
    /// waited for. The `Shutdown` that follows carries the reply the loop
    /// sends once the endpoint is closed.
    pub async fn shutdown(&self) {
        self.shutdown_tx.send_replace(true);
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(Command::Shutdown { reply: tx })
            .await
            .is_ok()
        {
            let _ = rx.await;
        }
    }

    /// Test-only: number of entries currently in `pending_responses`. See
    /// the doc comment on `Command::DebugPendingResponseCount`.
    #[cfg(test)]
    async fn debug_pending_response_count(&self) -> usize {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(Command::DebugPendingResponseCount { reply: tx })
            .await
            .is_err()
        {
            return 0;
        }
        rx.await.unwrap_or(0)
    }

    /// Test-only: force-close this host's connection to `peer_id`, if any.
    /// Returns whether a connection was found. See the doc comment on
    /// `Command::DebugCloseConnection`.
    #[cfg(test)]
    async fn debug_close_connection(&self, peer_id: &str) -> bool {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(Command::DebugCloseConnection {
                peer_id: peer_id.to_string(),
                reply: tx,
            })
            .await
            .is_err()
        {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    /// Test-only: how many live connections this host holds for `peer_id`.
    /// See the doc comment on `Command::DebugConnectionCount`.
    #[cfg(test)]
    async fn debug_connection_count(&self, peer_id: &str) -> usize {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(Command::DebugConnectionCount {
                peer_id: peer_id.to_string(),
                reply: tx,
            })
            .await
            .is_err()
        {
            return 0;
        }
        rx.await.unwrap_or(0)
    }

    /// Test-only: start a command that never finishes, returning once the
    /// event loop is inside it. See `Command::DebugStall`.
    #[cfg(test)]
    async fn debug_stall(&self) {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(Command::DebugStall { started: tx })
            .await
            .is_ok()
        {
            let _ = rx.await;
        }
    }

    /// Get this node's ID
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    /// Send an HLS response header for a streaming request.
    /// Must be called before any `send_hls_chunk` calls.
    #[cfg(feature = "host")]
    pub async fn send_hls_header(
        &self,
        stream_id: String,
        header: HlsResponseHeader,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::SendHlsHeader {
                stream_id,
                header,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    /// Send a chunk of HLS data.
    /// Must be called after `send_hls_header` and before `finish_hls_stream`.
    #[cfg(feature = "host")]
    pub async fn send_hls_chunk(&self, stream_id: String, data: Vec<u8>) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::SendHlsChunk {
                stream_id,
                data,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    /// Finish an HLS stream.
    /// Must be called after all chunks have been sent.
    #[cfg(feature = "host")]
    pub async fn finish_hls_stream(&self, stream_id: String) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::FinishHlsStream {
                stream_id,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    /// Abort an HLS stream the host cannot complete, such as a storage read
    /// that failed part way. The stream is reset rather than finished, so the
    /// client's next read errors instead of ending on a short body.
    #[cfg(feature = "host")]
    pub async fn abort_hls_stream(&self, stream_id: String) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::AbortHlsStream {
                stream_id,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    /// Stream a file range directly to a QUIC stream.
    /// Reads the file in Rust and writes length-prefixed chunks, avoiding per-chunk NIF overhead.
    /// The stream is finished automatically after all data is written.
    #[cfg(feature = "host")]
    pub async fn stream_file_range(
        &self,
        stream_id: String,
        file_path: String,
        offset: u64,
        length: u64,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::StreamFileRange {
                stream_id,
                file_path,
                offset,
                length,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    /// Send an HLS streaming request to a peer (client-side).
    /// Returns a streaming response with header and chunk receiver.
    pub async fn send_hls_request(
        &self,
        node_id: String,
        request: HlsRequest,
    ) -> Result<HlsStreamResponse, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::SendHlsRequest {
                node_id,
                request,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }
}

/// Clone-able handle for sending HLS requests from spawned threads.
///
/// Wraps a cloned `cmd_tx` so callers can issue `SendHlsRequest` commands
/// without access to the private `Command` enum.
#[derive(Clone)]
pub struct HlsRequester {
    cmd_tx: mpsc::Sender<Command>,
}

impl HlsRequester {
    /// Send an HLS streaming request to a peer.
    /// Returns a streaming response with header and chunk receiver.
    pub async fn send_hls_request(
        &self,
        node_id: String,
        request: HlsRequest,
    ) -> Result<HlsStreamResponse, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::SendHlsRequest {
                node_id,
                request,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }
}

impl Host {
    /// Create a clone-able HLS requester handle.
    ///
    /// The returned `HlsRequester` can be moved into spawned threads and
    /// used to issue streaming HLS requests without holding a reference
    /// to the `Host`.
    pub fn hls_requester(&self) -> HlsRequester {
        HlsRequester {
            cmd_tx: self.cmd_tx.clone(),
        }
    }
}

/// Clone-able handle for answering HLS streams from spawned tasks.
///
/// Wraps a cloned `cmd_tx` so a responder can write a stream's header, chunks
/// and end without holding the `Host`. Each method sends the same command the
/// `Host` method of the same purpose sends.
///
/// The sender is weak. A responder lives inside the player's event
/// dispatcher, which runs until the event channel closes, and the event
/// channel closes only when the loop ends, which needs every strong command
/// sender gone. A strong clone here would keep a dropped host's loop and iroh
/// endpoint alive for the life of the process. Once the `Host` is dropped
/// every call answers `send_failed`, as a call on a dropped host does.
#[cfg(feature = "host")]
#[derive(Clone)]
pub struct HlsResponder {
    cmd_tx: mpsc::WeakSender<Command>,
}

#[cfg(feature = "host")]
impl HlsResponder {
    /// A strong sender for one call, or `send_failed` once the host is gone.
    fn sender(&self) -> Result<mpsc::Sender<Command>, String> {
        self.cmd_tx
            .upgrade()
            .ok_or_else(|| "send_failed".to_string())
    }

    pub async fn send_header(
        &self,
        stream_id: String,
        header: HlsResponseHeader,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.sender()?
            .send(Command::SendHlsHeader {
                stream_id,
                header,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    pub async fn send_chunk(&self, stream_id: String, data: Vec<u8>) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.sender()?
            .send(Command::SendHlsChunk {
                stream_id,
                data,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    pub async fn finish(&self, stream_id: String) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.sender()?
            .send(Command::FinishHlsStream {
                stream_id,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    pub async fn abort(&self, stream_id: String) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.sender()?
            .send(Command::AbortHlsStream {
                stream_id,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }

    pub async fn stream_file_range(
        &self,
        stream_id: String,
        file_path: String,
        offset: u64,
        length: u64,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.sender()?
            .send(Command::StreamFileRange {
                stream_id,
                file_path,
                offset,
                length,
                reply: tx,
            })
            .await
            .map_err(|_| "send_failed".to_string())?;
        rx.await.map_err(|_| "recv_failed".to_string())?
    }
}

#[cfg(feature = "host")]
impl Host {
    /// Create a clone-able HLS responder handle for spawned tasks.
    pub fn hls_responder(&self) -> HlsResponder {
        HlsResponder {
            cmd_tx: self.cmd_tx.downgrade(),
        }
    }
}

/// Shared state for pending responses
struct SharedState {
    pending_responses: HashMap<String, oneshot::Sender<MydiaResponse>>,
}

#[cfg(feature = "host")]
enum StreamCmd {
    Header {
        header: HlsResponseHeader,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Chunk {
        data: Vec<u8>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    StreamFileRange {
        file_path: String,
        offset: u64,
        length: u64,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Finish {
        reply: oneshot::Sender<Result<(), String>>,
    },
}

/// The way to one stream's worker. An abort has its own channel: the worker
/// takes commands in order, and one the peer does not read would hold it up.
#[cfg(feature = "host")]
#[derive(Clone)]
struct StreamHandle {
    commands: mpsc::Sender<StreamCmd>,
    abort: mpsc::Sender<oneshot::Sender<Result<(), String>>>,
}

#[cfg(feature = "host")]
type HlsStreamRegistry = Arc<Mutex<HashMap<String, StreamHandle>>>;

/// Create a DNS resolver using the system default.
#[cfg(not(target_arch = "wasm32"))]
fn create_dns_resolver() -> DnsResolver {
    DnsResolver::default()
}

/// Build the relay mode for a config, or None to leave iroh's preset alone.
///
/// mydia's own relays come first and n0's four production relays follow as
/// fallbacks, so losing a mydia relay degrades to a slower path rather than
/// taking remote access down.
///
/// The fallback set must stay in step with `iroh::defaults::prod::default_relay_map`,
/// which is what a node gets when no custom relay is configured at all. Listing
/// them individually rather than calling that function is deliberate: the
/// configured relays have to come first. An earlier revision omitted
/// `default_na_west_relay`, which silently cost NA-west nodes their nearest
/// fallback and made the custom-relay path strictly worse than the preset.
fn build_relay_mode(config: &HostConfig) -> Option<RelayMode> {
    let configured: Vec<RelayConfig> = config
        .relay_urls
        .iter()
        .filter_map(|raw| match raw.parse::<RelayUrl>() {
            Ok(url) => Some(RelayConfig::new(url, Some(RelayQuicConfig::default()))),
            Err(e) => {
                tracing::warn!("Ignoring unparseable relay URL {raw:?}: {e}");
                None
            }
        })
        .collect();

    if configured.is_empty() {
        return None;
    }

    let relay_map: RelayMap = configured
        .into_iter()
        .chain([
            default_relays::default_na_east_relay(),
            default_relays::default_na_west_relay(),
            default_relays::default_eu_relay(),
            default_relays::default_ap_relay(),
        ])
        .collect();

    Some(RelayMode::Custom(relay_map))
}

/// Internal messages sent by background workers to the main event loop.
enum InternalMessage {
    /// A connect started by `spawn_dial` finished, either way. `attempt`
    /// identifies which `spawn_dial` call this is: a `Dial` can replace an
    /// in-flight addressless attempt with one carrying an address (see
    /// `InFlightDial::with_addrs`), so a failure is only acted on while it
    /// is still the attempt the peer's entry is waiting on. A success is
    /// always taken, from whichever attempt lands first, and answers
    /// everyone waiting: `Dial` callers and queued requests alike.
    DialFinished {
        node_id: String,
        attempt: u64,
        result: Result<Connection, String>,
    },
    /// A peer that dialed this host finished its handshake. The permit goes
    /// with it, so connections waiting in the queue count too.
    #[cfg(feature = "host")]
    Accepted(Connection, tokio::sync::OwnedSemaphorePermit),
}

/// Everything waiting on one peer's in-flight connect.
#[derive(Default)]
struct InFlightDial {
    /// `Command::Dial` callers.
    dial_replies: Vec<oneshot::Sender<Result<(), String>>>,
    /// Requests that arrived with no route to the peer.
    requests: Vec<(MydiaRequest, oneshot::Sender<Result<MydiaResponse, String>>)>,
    /// Whether the running attempt carries a full address, i.e. it was
    /// started by a `Command::Dial` rather than an on-demand connect from a
    /// bare node ID. An addressless attempt relies on discovery lookup and
    /// can fail (no address found, a 10s timeout) even when a `Dial`
    /// arriving for the same peer carries an address that would have
    /// worked; adding the address as a hint does not help a connect
    /// already under way, so the `Dial` arm starts a replacement attempt
    /// instead and flips this to `true`.
    with_addrs: bool,
    /// Which `spawn_dial` attempt this entry is currently waiting on.
    /// `handle_dial_finished` matches an `Err` against this and ignores it
    /// when it does not match, since that means the attempt was superseded
    /// by a replacement. Reuses the loop's `dials_started` counter as the
    /// attempt id.
    attempt: u64,
}

/// In-flight connects, keyed by peer. An entry exists exactly while its
/// connect runs, which is what makes it the "already dialing" flag: a second
/// dial or request to the same peer joins it instead of opening another
/// connection.
type InFlightDials = HashMap<String, InFlightDial>;

/// How long an on-demand dial may run before it is abandoned.
///
/// Bounds the core only. A controller's probe keeps its own, shorter budget
/// and lists a device as offline well before this expires. iroh's own connect
/// timeout is 30 seconds, which this deliberately shortens.
const ON_DEMAND_DIAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Connect to `addr` in the background and report back as `DialFinished`.
///
/// `timeout` bounds the attempt; `None` leaves iroh's own 30s connect
/// timeout, which is what a `Dial` has always had. `attempt` is echoed back
/// on `DialFinished` so the event loop can tell whether this is still the
/// attempt its `InFlightDial` entry is waiting on, or one a replacement
/// superseded. The timing lines are how a launch's connect time is split
/// between relay and handshake in the logs.
fn spawn_dial(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    timeout: Option<std::time::Duration>,
    attempt: u64,
    internal_tx: mpsc::Sender<InternalMessage>,
) {
    let endpoint = endpoint.clone();
    let node_id = addr.id.to_string();
    runtime::spawn(async move {
        tracing::info!("Dial to {} started", node_id);
        let started = runtime::time::Instant::now();

        let connect = endpoint.connect(addr, ALPN);
        let result = match timeout {
            Some(limit) => match runtime::time::timeout(limit, connect).await {
                Ok(connected) => connected.map_err(|e| e.to_string()),
                Err(_) => Err(format!("dial timed out after {}s", limit.as_secs())),
            },
            None => connect.await.map_err(|e| e.to_string()),
        };

        let elapsed_ms = started.elapsed().as_millis();
        match &result {
            Ok(conn) => tracing::info!(
                "Dial to {} connected in {}ms ({:?})",
                node_id,
                elapsed_ms,
                PeerConnectionType::from_connection(conn)
            ),
            Err(e) => tracing::warn!("Dial to {} failed after {}ms: {}", node_id, elapsed_ms, e),
        }

        let _ = internal_tx
            .send(InternalMessage::DialFinished {
                node_id,
                attempt,
                result,
            })
            .await;
    });
}

/// Main event loop that runs in a background thread
#[expect(
    clippy::too_many_lines,
    reason = "single select loop over every event source; splitting it is a refactor, not a lint fix"
)]
async fn run_event_loop(
    secret_key: SecretKey,
    config: HostConfig,
    mut cmd_rx: mpsc::Receiver<Command>,
    mut shutdown_rx: watch::Receiver<bool>,
    event_tx: mpsc::Sender<Event>,
    relays: RelaySetup,
) {
    // Initialize tracing to forward logs to Elixir
    init_tracing(event_tx.clone());

    // Build the endpoint with the N0 production preset (DNS + default relay fallbacks).
    // When a custom relay is configured below, RelayMode::Custom overrides the preset's relays.
    let mut builder = Endpoint::builder(presets::N0)
        .secret_key(secret_key)
        .alpns(vec![ALPN.to_vec()]);

    // Out-of-band addresses, seeded by `Host::add_address_hint`. The N0 preset
    // already resolves over pkarr; this is additive and answers first for a
    // peer we were handed directly, which is what lets a caller dial by node
    // ID with no discovery lookup at all.
    let address_hints = MemoryLookup::new();
    builder = builder.address_lookup(address_hints.clone());

    #[cfg(not(target_arch = "wasm32"))]
    {
        builder = builder.dns_resolver(create_dns_resolver());
    }

    // Configure relay
    if relays.disabled {
        builder = builder.relay_mode(RelayMode::Disabled);
    } else if let Some(mode) = build_relay_mode(&config) {
        builder = builder.relay_mode(mode);
    }

    // Configure bind port. A browser owns no UDP socket, so iroh compiles the
    // knob out there. Platform-specific rather than role-specific: a native
    // client still binds one.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(port) = config.bind_port {
        if port > 0 {
            match builder.bind_addr(std::net::SocketAddrV4::new(
                std::net::Ipv4Addr::UNSPECIFIED,
                port,
            )) {
                Ok(b) => builder = b,
                Err(e) => {
                    tracing::error!("Failed to set bind address: {}", e);
                    return;
                }
            }
        }
    }

    let endpoint = match builder.bind().await {
        Ok(ep) => ep,
        Err(e) => {
            tracing::error!("Failed to bind iroh endpoint: {}", e);
            return;
        }
    };

    let endpoint_id = endpoint.id();
    tracing::info!("Iroh endpoint bound, endpoint_id: {}", endpoint_id);

    // Track state
    let mut connected_peers: HashMap<String, PeerConnections> = HashMap::new();
    let shared_state = Arc::new(Mutex::new(SharedState {
        pending_responses: HashMap::new(),
    }));
    #[cfg(feature = "host")]
    let hls_registry: HlsStreamRegistry = Arc::new(Mutex::new(HashMap::new()));
    let mut relay_connected = false;

    // Set by a `Command::Shutdown` and answered after the endpoint closes.
    let mut shutdown_reply: Option<oneshot::Sender<()>> = None;

    // `connected_peers` is only ever touched from this loop, so pruning it
    // stays lock-free: each `handle_connection` task (one per accepted or
    // dialed connection) reports its own closure back here as
    // `(peer_id, stable_id)` instead of mutating the map itself. The
    // `stable_id` -- fixed for a connection's lifetime, per iroh's docs --
    // guards against a stale disconnect signal evicting a *fresh*
    // reconnection under the same peer_id that raced ahead of it.
    let (disconnect_tx, mut disconnect_rx) = mpsc::channel::<(String, ConnectionId)>(64);
    // Type rechecks come back here for the same reason: only this loop knows
    // which of a peer's connections is current (see `announce_current_type`).
    let (type_recheck_tx, mut type_recheck_rx) = mpsc::channel::<TypeRecheck>(64);
    let announced_types = AnnouncedTypes::default();
    let (internal_tx, mut internal_rx) = mpsc::channel::<InternalMessage>(64);

    // Connects in flight, with everyone waiting on each.
    let mut dials: InFlightDials = HashMap::new();

    // How many connects have been started, by `Dial` or on demand. Read back
    // by `debug_dial_count` to prove concurrent dials to one peer share one.
    let mut dials_started: u64 = 0;

    // Wait for the endpoint to come online (a home relay connected), bounded
    // so an unreachable relay cannot hold `Ready` forever. The wait is an arm
    // of the loop below rather than a gate in front of it: a dial names the
    // peer's relay and iroh opens that relay on demand, so nothing but
    // `GetNodeAddr` needs our own home relay first. Holding every command
    // here cost a player ~3s of launch time before its first request.
    tracing::info!("Waiting for relay connection...");
    let online = runtime::time::timeout(relays.online_wait, endpoint.online());
    let mut online = std::pin::pin!(online);
    let mut online_done = false;
    // `GetNodeAddr` asked before the wait ends, answered right after `Ready`:
    // the address is what a server publishes, so it has to carry our relay.
    let mut node_addr_waiters: Vec<oneshot::Sender<String>> = Vec::new();

    let mut running = true;

    #[cfg(feature = "host")]
    let handshakes = Arc::new(tokio::sync::Semaphore::new(MAX_HANDSHAKES));

    let ctx = LoopCtx {
        endpoint: &endpoint,
        address_hints: &address_hints,
        shared_state: &shared_state,
        event_tx: &event_tx,
        disconnect_tx: &disconnect_tx,
        type_recheck_tx: &type_recheck_tx,
        announced_types: &announced_types,
        internal_tx: &internal_tx,
        #[cfg(feature = "host")]
        hls_registry: &hls_registry,
    };

    while running {
        // A host both accepts inbound connections and serves commands; a
        // client only serves commands. `tokio::select!` takes no `#[cfg]` on
        // a branch, so the two loop bodies are spelled out separately. Both
        // call the same handlers, so only the set of arms differs.
        // `cmd_rx.recv()` returning `None` is the shutdown signal: it means
        // every `Command` sender (all owned, directly or via clone, by the
        // `Host` handle) has been dropped. That must end the loop on its
        // own. It cannot be left to the `else` arm: `disconnect_rx` never
        // observes closure while this function still holds `disconnect_tx`
        // above, and `endpoint.accept()` simply stays pending with no more
        // peers dialing in, so `else` would require both of those to also
        // resolve to a non-matching value in the very same poll -- which
        // they never do. Matching `cmd_rx.recv()`'s `Option` explicitly
        // (instead of `Some(cmd) = cmd_rx.recv()`, which just disables the
        // arm on `None` rather than ending the loop) makes shutdown fire
        // directly off that one authoritative signal.
        //
        // `Host::shutdown` also raises `shutdown_rx`, and every await
        // below that can wait on a peer (a handshake, a command writing
        // to a stalled stream) races it through `unless_shutdown`.
        #[cfg(feature = "host")]
        {
            running = tokio::select! {
                () = shutdown_requested(&mut shutdown_rx) => false,

                result = &mut online, if !online_done => {
                    online_done = true;
                    relay_connected = finish_relay_wait(
                        result.is_ok(),
                        &endpoint,
                        &event_tx,
                        &mut node_addr_waiters,
                    )
                    .await;
                    true
                }

                Some(incoming) = endpoint.accept() => {
                    spawn_accept(incoming, &handshakes, internal_tx.clone());
                    true
                }

                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(Command::Shutdown { reply }) => {
                            shutdown_reply = Some(reply);
                            false
                        }
                        Some(Command::GetNodeAddr { reply }) if !online_done => {
                            node_addr_waiters.push(reply);
                            true
                        }
                        Some(cmd) => {
                            unless_shutdown(
                                &mut shutdown_rx,
                                handle_command(
                                    cmd,
                                    &mut connected_peers,
                                    &mut dials,
                                    &mut dials_started,
                                    relay_connected,
                                    &ctx,
                                ),
                            )
                            .await
                        }
                        None => false,
                    }
                }

                // Both arms await `event_tx`, which a consumer that stops
                // draining can hold up indefinitely; racing shutdown keeps
                // `Host::shutdown` answerable meanwhile.
                Some((peer_id, stable_id)) = disconnect_rx.recv() => {
                    unless_shutdown(
                        &mut shutdown_rx,
                        prune_disconnected_peer(&mut connected_peers, &ctx, &peer_id, stable_id),
                    )
                    .await
                }

                Some(recheck) = type_recheck_rx.recv() => {
                    unless_shutdown(
                        &mut shutdown_rx,
                        announce_current_type(&connected_peers, &ctx, &recheck.peer_id),
                    )
                    .await
                }

                Some(message) = internal_rx.recv() => match message {
                    InternalMessage::DialFinished { node_id, attempt, result } => {
                        unless_shutdown(
                            &mut shutdown_rx,
                            handle_dial_finished(
                                node_id,
                                attempt,
                                result,
                                &mut connected_peers,
                                &mut dials,
                                &ctx,
                            ),
                        )
                        .await
                    }
                    InternalMessage::Accepted(conn, _permit) => {
                        let peer_id = conn.remote_id().to_string();
                        unless_shutdown(
                            &mut shutdown_rx,
                            register_connection(conn, peer_id, &mut connected_peers, &ctx),
                        )
                        .await
                    }
                },
            };
        }

        #[cfg(not(feature = "host"))]
        {
            running = tokio::select! {
                () = shutdown_requested(&mut shutdown_rx) => false,

                result = &mut online, if !online_done => {
                    online_done = true;
                    relay_connected = finish_relay_wait(
                        result.is_ok(),
                        &endpoint,
                        &event_tx,
                        &mut node_addr_waiters,
                    )
                    .await;
                    true
                }

                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(Command::Shutdown { reply }) => {
                            shutdown_reply = Some(reply);
                            false
                        }
                        Some(Command::GetNodeAddr { reply }) if !online_done => {
                            node_addr_waiters.push(reply);
                            true
                        }
                        Some(cmd) => {
                            unless_shutdown(
                                &mut shutdown_rx,
                                handle_command(
                                    cmd,
                                    &mut connected_peers,
                                    &mut dials,
                                    &mut dials_started,
                                    relay_connected,
                                    &ctx,
                                ),
                            )
                            .await
                        }
                        None => false,
                    }
                }

                // Both arms await `event_tx`, which a consumer that stops
                // draining can hold up indefinitely; racing shutdown keeps
                // `Host::shutdown` answerable meanwhile.
                Some((peer_id, stable_id)) = disconnect_rx.recv() => {
                    unless_shutdown(
                        &mut shutdown_rx,
                        prune_disconnected_peer(&mut connected_peers, &ctx, &peer_id, stable_id),
                    )
                    .await
                }

                Some(recheck) = type_recheck_rx.recv() => {
                    unless_shutdown(
                        &mut shutdown_rx,
                        announce_current_type(&connected_peers, &ctx, &recheck.peer_id),
                    )
                    .await
                }

                Some(InternalMessage::DialFinished { node_id, attempt, result }) = internal_rx.recv() => {
                    unless_shutdown(
                        &mut shutdown_rx,
                        handle_dial_finished(
                            node_id,
                            attempt,
                            result,
                            &mut connected_peers,
                            &mut dials,
                            &ctx,
                        ),
                    )
                    .await
                }
            };
        }
    }

    // 1.0 removed best-effort cleanup on Endpoint drop; close explicitly so peers see proper close frames.
    tracing::info!("Event loop terminated, closing endpoint gracefully");
    endpoint.close().await;
    tracing::info!("Endpoint closed");

    // Last, so `Host::shutdown` returns only once the socket is released.
    if let Some(reply) = shutdown_reply {
        let _ = reply.send(());
    }

    // A shutdown that got in through `shutdown_rx` left its `Shutdown`
    // queued, or still being sent. Closing fails a send still in progress,
    // and draining answers the queued ones.
    cmd_rx.close();
    while let Ok(cmd) = cmd_rx.try_recv() {
        if let Command::Shutdown { reply } = cmd {
            let _ = reply.send(());
        }
    }
}

/// Resolves once `Host::shutdown` has been called. A `Host` dropped without
/// calling it closes the command channel, which ends the loop by itself, so
/// a closed signal is never taken for a shutdown.
async fn shutdown_requested(shutdown_rx: &mut watch::Receiver<bool>) {
    if shutdown_rx.wait_for(|requested| *requested).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Runs `work` unless a shutdown comes first, returning whether the loop
/// should keep going. Abandoning `work` drops it mid-flight, so its caller
/// sees its reply channel close.
async fn unless_shutdown(
    shutdown_rx: &mut watch::Receiver<bool>,
    work: impl std::future::Future<Output = ()>,
) -> bool {
    tokio::select! {
        biased;
        () = shutdown_requested(shutdown_rx) => false,
        () = work => true,
    }
}

/// Ends the relay wait: reports how it went, emits `Ready`, then answers
/// every `GetNodeAddr` that arrived during it. Returns whether a home relay
/// is connected.
async fn finish_relay_wait(
    online: bool,
    endpoint: &Endpoint,
    event_tx: &mpsc::Sender<Event>,
    waiters: &mut Vec<oneshot::Sender<String>>,
) -> bool {
    if online {
        tracing::info!("Relay connection established");
        let _ = event_tx.send(Event::RelayConnected).await;
    } else {
        tracing::warn!("Relay connection timed out after 30s - continuing without relay");
    }

    let addr_json = endpoint_addr_to_json(&endpoint.addr());
    let _ = event_tx
        .send(Event::Ready {
            node_addr: addr_json.clone(),
        })
        .await;
    for reply in waiters.drain(..) {
        let _ = reply.send(addr_json.clone());
    }
    online
}

/// Every live connection a peer currently holds, keyed by `ConnectionId`.
///
/// A peer is routinely connected more than once. Keying only by `peer_id`, as
/// this did, meant a second connection evicted the first from the map while
/// the first stayed live and served requests: the host then believed it had no
/// route to a peer it was still talking to, and `handle_send_request` answered
/// "Not connected to peer" for a connection that was working.
type PeerConnections = HashMap<ConnectionId, Connection>;

/// Identifies one connection instance, for the lifetime of the process.
type ConnectionId = u64;

static NEXT_CONNECTION_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Hand out the next `ConnectionId`.
///
/// Deliberately not `Connection::stable_id()`. That is stable for a single
/// connection's lifetime, which is all iroh promises: nothing says the value
/// is not handed out again once the connection is dropped. Since a closing
/// connection is matched against the map by this id, a reused one would let a
/// dead connection evict a live one. A counter that only ever increments
/// cannot collide.
fn next_connection_id() -> ConnectionId {
    NEXT_CONNECTION_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The connection to use when talking to a peer: its most recent open one.
///
/// A connection that has closed but is not yet pruned from the map (the prune
/// runs on a task of its own) is skipped. Without that, a retry issued right
/// after a stall close would pick the dead connection and fail at once, rather
/// than dial a fresh one.
fn current_connection<'a>(
    connected_peers: &'a HashMap<String, PeerConnections>,
    peer_id: &str,
) -> Option<&'a Connection> {
    newest_open(connected_peers.get(peer_id)?, |conn| {
        conn.close_reason().is_none()
    })
    .map(|(_, conn)| conn)
}

/// The highest-numbered entry of `conns` that `is_open` accepts. Generic over
/// the connection so the choice can be tested without a live endpoint.
fn newest_open<T>(
    conns: &HashMap<ConnectionId, T>,
    is_open: impl Fn(&T) -> bool,
) -> Option<(ConnectionId, &T)> {
    conns
        .iter()
        .filter(|(_, conn)| is_open(conn))
        .max_by_key(|(id, _)| **id)
        .map(|(id, conn)| (*id, conn))
}

/// A connection's watcher asking the event loop to recheck its peer's type:
/// one of the connection's paths opened, closed or was selected.
#[derive(Debug)]
struct TypeRecheck {
    peer_id: String,
}

/// The type last announced to consumers for each peer, by `Event::Connected`
/// or `Event::ConnectionTypeChanged`. Only the event loop touches it, and no
/// guard is held across an await; the lock is there because handlers borrow
/// it through the shared `LoopCtx`.
type AnnouncedTypes = std::sync::Mutex<HashMap<String, PeerConnectionType>>;

/// Record that `peer_id` is now announced as `connection_type`, returning
/// whether that differs from what consumers were last told.
fn note_announced<T: PartialEq>(
    announced: &mut HashMap<String, T>,
    peer_id: &str,
    connection_type: T,
) -> bool {
    if announced.get(peer_id) == Some(&connection_type) {
        return false;
    }
    announced.insert(peer_id.to_string(), connection_type);
    true
}

/// Announce the peer's type as its current connection has it right now, if
/// that differs from what consumers were last told.
///
/// Consumers keep one type per peer, but a peer routinely holds several
/// connections, each with its own watcher. Forwarding each watcher's own
/// transitions let a connection the peer had already replaced overwrite the
/// live one's type as it died: in production a player relaunch left its old
/// connection to lose its direct path ten seconds later, that watcher reported
/// `Relay`, and the server kept believing the peer was on a relay. Its
/// streaming resolver offers only a transcode to a relayed peer, so every file
/// re-encoded until the player reconnected.
///
/// So a watcher only asks for a recheck, and this samples the peer's current
/// connection (see [`current_connection`]) when it runs. Every path event
/// queues a recheck after the change it describes, so the last one handled
/// always sees the final state whatever order the loop takes its arms in, and
/// a recheck prompted by a superseded connection is harmless: it reads the
/// current one.
async fn announce_current_type(
    connected_peers: &HashMap<String, PeerConnections>,
    ctx: &LoopCtx<'_>,
    peer_id: &str,
) {
    let Some(conn) = current_connection(connected_peers, peer_id) else {
        return;
    };
    let connection_type = PeerConnectionType::from_connection(conn);
    let changed = {
        let mut announced = ctx
            .announced_types
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        note_announced(&mut announced, peer_id, connection_type)
    };
    if !changed {
        return;
    }

    tracing::info!(
        "Announcing connection type for {}: {:?}",
        peer_id,
        connection_type
    );
    let _ = ctx
        .event_tx
        .send(Event::ConnectionTypeChanged {
            peer_id: peer_id.to_string(),
            connection_type,
        })
        .await;
}

/// Record a newly established connection, and report whether the peer was
/// already connected on another one.
fn insert_connection(
    connected_peers: &mut HashMap<String, PeerConnections>,
    peer_id: &str,
    conn_id: ConnectionId,
    conn: Connection,
) {
    connected_peers
        .entry(peer_id.to_string())
        .or_default()
        .insert(conn_id, conn);
}

/// Remove a `connected_peers` entry once its connection has closed, and
/// announce the peer's departure if that was its last live connection.
///
/// Removes just the connection that closed, and announces the peer only once
/// nothing of its is left.
///
/// `Event::Disconnected` is emitted from here rather than from
/// `handle_connection`. A peer routinely holds several connections at once,
/// production has seen one open eight inside 100ms, and each is served by its
/// own `handle_connection` task, which knows only that *its* connection ended.
/// Announcing from there reported the peer gone every time any one of its
/// connections closed, while the peer was still connected and serving requests
/// on another. Consumers act on that: the Elixir host drops the peer from
/// `state.connected_peers`, and a player redials a link that never actually
/// broke, which is what an operator sees as the connection dropping and coming
/// back for no reason. Only the event loop owns `connected_peers`, so only the
/// event loop can tell the difference.
///
/// Answering that question is also why `connected_peers` holds every live
/// connection per peer rather than only the newest. With one slot per peer, a
/// second connection displaced the first, and whichever ordering the closes
/// happened to arrive in decided whether the peer was wrongly announced gone:
/// the displaced connection closing last was handled, the *current* one
/// closing first was not.
async fn prune_disconnected_peer(
    connected_peers: &mut HashMap<String, PeerConnections>,
    ctx: &LoopCtx<'_>,
    peer_id: &str,
    conn_id: ConnectionId,
) {
    let std::collections::hash_map::Entry::Occupied(mut entry) =
        connected_peers.entry(peer_id.to_string())
    else {
        // Already pruned: whichever close emptied it announced the peer then.
        return;
    };

    entry.get_mut().remove(&conn_id);

    if !entry.get().is_empty() {
        // The peer is still here on another connection, so it is not
        // announced gone. If the connection that closed was the one whose
        // type consumers hold, the survivor's is announced in its place: its
        // own watcher stays silent unless its paths change, and may already
        // have stopped (it gives up after two minutes).
        announce_current_type(connected_peers, ctx, peer_id).await;
        return;
    }

    entry.remove();
    ctx.announced_types
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(peer_id);
    let _ = ctx
        .event_tx
        .send(Event::Disconnected(peer_id.to_string()))
        .await;
}

/// Borrows `run_event_loop` holds for its whole life and lends to every
/// handler. The mutable per-loop state (`connected_peers`, `dials`,
/// `dials_started`) stays a separate argument so the borrow checker sees each
/// `&mut` on its own.
struct LoopCtx<'a> {
    endpoint: &'a Endpoint,
    address_hints: &'a MemoryLookup,
    shared_state: &'a Arc<Mutex<SharedState>>,
    event_tx: &'a mpsc::Sender<Event>,
    disconnect_tx: &'a mpsc::Sender<(String, ConnectionId)>,
    type_recheck_tx: &'a mpsc::Sender<TypeRecheck>,
    announced_types: &'a AnnouncedTypes,
    internal_tx: &'a mpsc::Sender<InternalMessage>,
    #[cfg(feature = "host")]
    hls_registry: &'a HlsStreamRegistry,
}

/// Record a newly established connection, announce its arrival, and spawn its stream handler and type monitor.
/// Answer everything waiting on one peer's connect: `Dial` callers and
/// queued requests alike. A dial that did not land fails `Dial` callers with
/// a `Failed to connect:` prefix and requests with a `dial_failed:` prefix,
/// which is how a controller tells an unreachable target from one that
/// refused it.
///
/// `attempt` identifies which `spawn_dial` call this is. A peer can have two
/// attempts racing (see `InFlightDial::with_addrs`): an `Ok` is taken from
/// whichever lands first, since a caller wants a working connection and not
/// specifically the one it started, and the connection is registered even
/// when the peer's entry is already gone (the other attempt answered it
/// first) -- a live connection is harmless, `PeerConnections` already holds
/// several per peer. An `Err` only fails the waiters when `attempt` still
/// matches the entry's; a superseded attempt's failure is logged and
/// otherwise ignored, since its waiters now belong to the replacement.
async fn handle_dial_finished(
    node_id: String,
    attempt: u64,
    result: Result<Connection, String>,
    connected_peers: &mut HashMap<String, PeerConnections>,
    dials: &mut InFlightDials,
    ctx: &LoopCtx<'_>,
) {
    match result {
        Ok(conn) => {
            register_connection(conn.clone(), node_id.clone(), connected_peers, ctx).await;

            // Whichever attempt lands first answers everyone waiting, not
            // just the ones this particular attempt started. If no entry is
            // left (this was the superseded attempt, and the replacement
            // already answered everyone), there is nothing left to do but
            // keep the connection just registered above.
            if let Some(waiting) = dials.remove(&node_id) {
                for reply in waiting.dial_replies {
                    let _ = reply.send(Ok(()));
                }
                for (request, reply) in waiting.requests {
                    let conn = conn.clone();
                    runtime::spawn(async move {
                        let _ = reply.send(send_request_on(conn, request).await);
                    });
                }
            }
        }
        Err(e) => {
            let current_attempt = dials.get(&node_id).map(|entry| entry.attempt);
            if current_attempt != Some(attempt) {
                tracing::info!(
                    "Dial to {} (attempt {}) failed after being superseded: {}",
                    node_id,
                    attempt,
                    e
                );
                return;
            }
            let waiting = dials.remove(&node_id).unwrap_or_default();
            for reply in waiting.dial_replies {
                let _ = reply.send(Err(format!("Failed to connect: {e}")));
            }
            for (_, reply) in waiting.requests {
                let _ = reply.send(Err(format!("dial_failed: {e}")));
            }
        }
    }
}

async fn register_connection(
    conn: Connection,
    peer_id: String,
    connected_peers: &mut HashMap<String, PeerConnections>,
    ctx: &LoopCtx<'_>,
) {
    let event_tx = ctx.event_tx;
    let shared_state = ctx.shared_state;
    let disconnect_tx = ctx.disconnect_tx;
    #[cfg(feature = "host")]
    let hls_registry = ctx.hls_registry;

    let connection_type = PeerConnectionType::from_connection(&conn);
    tracing::info!("Peer connected: {} ({:?})", peer_id, connection_type);

    let conn_id = next_connection_id();
    insert_connection(connected_peers, &peer_id, conn_id, conn.clone());
    // Consumers take `Event::Connected` as the peer's type, so it is what was
    // last announced. The newest connection is the current one, so this
    // matches what `announce_current_type` would report.
    ctx.announced_types
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(peer_id.clone(), connection_type);
    let _ = event_tx
        .send(Event::Connected {
            peer_id: peer_id.clone(),
            connection_type,
        })
        .await;

    // Spawn a task to handle incoming streams from this peer
    let event_tx_clone = event_tx.clone();
    let peer_id_clone = peer_id.clone();
    let shared_state_clone = shared_state.clone();
    let conn_clone = conn.clone();
    let disconnect_tx_clone = disconnect_tx.clone();
    #[cfg(feature = "host")]
    let hls_registry_clone = hls_registry.clone();
    runtime::spawn(async move {
        handle_connection(
            conn_clone,
            peer_id_clone,
            conn_id,
            event_tx_clone,
            shared_state_clone,
            disconnect_tx_clone,
            #[cfg(feature = "host")]
            hls_registry_clone,
        )
        .await;
    });

    // Monitor connection type changes (relay -> direct). Reported to the
    // event loop rather than to consumers: see `announce_current_type`.
    let type_recheck_tx = ctx.type_recheck_tx.clone();
    runtime::spawn(async move {
        monitor_connection_type(conn, peer_id, conn_id, type_recheck_tx).await;
    });
}

/// Whether `error` means the "incoming connection" was never one, but a late
/// packet of a connection this endpoint has already forgotten.
///
/// The endpoint takes any Initial packet with an unknown destination ID for a
/// new client and opens it with the client keys, which derive from that ID
/// alone. A client's first packet is sealed with exactly those, so it opens. A
/// server's Initial is not, so what fails here is typically the answer to a
/// connection we opened ourselves: iroh probes the relays for address
/// discovery (UDP 7842) from this same endpoint, and drops the probes it no
/// longer needs. noq names the case only by this reason text.
#[cfg(feature = "host")]
fn is_stray_packet(error: &ConnectionError) -> bool {
    matches!(
        error,
        ConnectionError::TransportError(e)
            if e.code == TransportErrorCode::PROTOCOL_VIOLATION && e.reason == "authentication failed"
    )
}

/// How long an inbound connection may take to finish its handshake.
#[cfg(feature = "host")]
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Inbound handshakes in progress at once; more are refused.
#[cfg(feature = "host")]
const MAX_HANDSHAKES: usize = 256;

/// Runs one inbound handshake in its own task, which hands the connection to
/// the event loop when it is done. The loop never waits for it: a stranger
/// that starts a handshake and stops would otherwise hold up every command
/// and every other peer.
///
/// Host role only. A browser endpoint has nothing listening, so a client build
/// has no accept arm at all rather than one that never fires.
#[cfg(feature = "host")]
fn spawn_accept(
    incoming: Incoming,
    handshakes: &Arc<tokio::sync::Semaphore>,
    internal_tx: mpsc::Sender<InternalMessage>,
) {
    let Ok(permit) = handshakes.clone().try_acquire_owned() else {
        tracing::warn!("Refused a connection: too many handshakes in progress");
        incoming.refuse();
        return;
    };
    runtime::spawn(async move {
        let remote_addr = incoming.remote_addr();
        let accepted = runtime::time::timeout(HANDSHAKE_TIMEOUT, accept_inbound(incoming)).await;
        match accepted {
            Ok(Some(conn)) => {
                let _ = internal_tx
                    .send(InternalMessage::Accepted(conn, permit))
                    .await;
            }
            Ok(None) => {}
            Err(_) => tracing::warn!("Handshake with {remote_addr:?} timed out"),
        }
    });
}

/// Completes the handshake of one inbound connection; `None`, logged, when it
/// fails or speaks another protocol.
#[cfg(feature = "host")]
async fn accept_inbound(incoming: Incoming) -> Option<Connection> {
    // Paired with the client's "Dial to ... connected in" line, this splits a
    // launch's connect time between the relay path and the handshake here.
    let started = runtime::time::Instant::now();
    let remote_addr = incoming.remote_addr();
    let accepted = incoming.accept();
    if matches!(&accepted, Err(e) if is_stray_packet(e)) {
        tracing::debug!("Ignored a stray packet from {remote_addr:?}");
        return None;
    }
    tracing::info!("Incoming connection from {remote_addr:?}");

    let mut accepting = match accepted {
        Ok(accepting) => accepting,
        Err(e) => {
            tracing::warn!(
                "Failed to accept connection after {}ms: {}",
                started.elapsed().as_millis(),
                e
            );
            return None;
        }
    };

    // Check ALPN
    let alpn = match accepting.alpn().await {
        Ok(alpn) => alpn,
        Err(e) => {
            tracing::warn!(
                "Failed to get ALPN after {}ms: {}",
                started.elapsed().as_millis(),
                e
            );
            return None;
        }
    };

    if alpn.as_slice() != ALPN {
        tracing::warn!("Unknown ALPN: {:?}", alpn);
        return None;
    }

    // Complete the connection
    let conn = match accepting.await {
        Ok(conn) => conn,
        Err(e) => {
            tracing::warn!(
                "Connection failed after {}ms: {}",
                started.elapsed().as_millis(),
                e
            );
            return None;
        }
    };

    tracing::info!(
        "Accepted connection from {} in {}ms",
        conn.remote_id(),
        started.elapsed().as_millis()
    );

    Some(conn)
}

#[cfg(feature = "host")]
async fn dispatch_stream_cmd(hls_registry: &HlsStreamRegistry, stream_id: &str, cmd: StreamCmd) {
    let stream_tx = {
        let registry = hls_registry.lock().await;
        registry.get(stream_id).map(|s| s.commands.clone())
    };
    if let Some(stream_tx) = stream_tx {
        if let Err(mpsc::error::SendError(failed_cmd)) = stream_tx.send(cmd).await {
            let reply = match failed_cmd {
                StreamCmd::Header { reply, .. }
                | StreamCmd::Chunk { reply, .. }
                | StreamCmd::StreamFileRange { reply, .. }
                | StreamCmd::Finish { reply } => reply,
            };
            let _ = reply.send(Err(format!("HLS stream not found: {stream_id}")));
        }
    } else {
        let reply = match cmd {
            StreamCmd::Header { reply, .. }
            | StreamCmd::Chunk { reply, .. }
            | StreamCmd::StreamFileRange { reply, .. }
            | StreamCmd::Finish { reply } => reply,
        };
        let _ = reply.send(Err(format!("HLS stream not found: {stream_id}")));
    }
}

/// Aborts a stream whatever its worker is doing. Never waits: a second abort
/// of a stream that has one pending is refused.
#[cfg(feature = "host")]
async fn dispatch_stream_abort(
    hls_registry: &HlsStreamRegistry,
    stream_id: &str,
    reply: oneshot::Sender<Result<(), String>>,
) {
    let stream = hls_registry.lock().await.get(stream_id).cloned();
    let refused = match stream {
        Some(stream) => stream
            .abort
            .try_send(reply)
            .err()
            .map(mpsc::error::TrySendError::into_inner),
        None => Some(reply),
    };
    if let Some(reply) = refused {
        let _ = reply.send(Err(format!("HLS stream not found: {stream_id}")));
    }
}

/// Dispatch a single command from a `Host` handle.
#[expect(
    clippy::too_many_lines,
    reason = "one match arm per Command variant; splitting it is a refactor, not a lint fix"
)]
async fn handle_command(
    cmd: Command,
    connected_peers: &mut HashMap<String, PeerConnections>,
    dials: &mut InFlightDials,
    dials_started: &mut u64,
    relay_connected: bool,
    ctx: &LoopCtx<'_>,
) {
    match cmd {
        Command::Dial {
            endpoint_addr_json,
            reply,
        } => {
            let endpoint_addr = match endpoint_addr_from_json(&endpoint_addr_json) {
                Ok(addr) => addr,
                Err(e) => {
                    let _ = reply.send(Err(e));
                    return;
                }
            };
            let node_id = endpoint_addr.id.to_string();

            // Seeded so a later on-demand dial by bare node ID resolves this
            // address without a discovery lookup.
            ctx.address_hints.add_endpoint_info(endpoint_addr.clone());

            if current_connection(connected_peers, &node_id).is_some() {
                let _ = reply.send(Ok(()));
                return;
            }
            match dials.entry(node_id) {
                std::collections::hash_map::Entry::Occupied(mut in_flight) => {
                    let entry = in_flight.get_mut();
                    if !entry.with_addrs {
                        // The running attempt is addressless (an on-demand
                        // dial from a bare node ID) and may fail even
                        // though this `Dial`'s address would work, and
                        // adding it as a hint does not help a connect
                        // already under way. Start a replacement attempt
                        // that carries it instead.
                        *dials_started += 1;
                        entry.attempt = *dials_started;
                        entry.with_addrs = true;
                        spawn_dial(
                            ctx.endpoint,
                            endpoint_addr,
                            None,
                            entry.attempt,
                            ctx.internal_tx.clone(),
                        );
                    }
                    entry.dial_replies.push(reply);
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    *dials_started += 1;
                    let attempt = *dials_started;
                    slot.insert(InFlightDial {
                        dial_replies: vec![reply],
                        with_addrs: true,
                        attempt,
                        ..Default::default()
                    });
                    spawn_dial(
                        ctx.endpoint,
                        endpoint_addr,
                        None,
                        attempt,
                        ctx.internal_tx.clone(),
                    );
                }
            }
        }
        Command::AddAddressHint {
            endpoint_addr_json,
            reply,
        } => {
            let result = endpoint_addr_from_json(&endpoint_addr_json).map(|addr| {
                ctx.address_hints.add_endpoint_info(addr);
            });
            let _ = reply.send(result);
        }
        #[cfg(feature = "test-introspection")]
        Command::DebugDialCount { reply } => {
            let _ = reply.send(*dials_started);
        }
        Command::SendRequest {
            node_id,
            request,
            reply,
        } => {
            let actual_node_id = resolve_node_id(&node_id);
            if let Some(conn) = current_connection(connected_peers, &actual_node_id) {
                let conn = conn.clone();
                runtime::spawn(async move {
                    let result = send_request_on(conn, request).await;
                    let _ = reply.send(result);
                });
            } else {
                // No route yet, so dial one. This is what remote control
                // needs: a controller probes a target by sending `Hello`
                // to a bare node ID out of the roster. A dial already in
                // flight to the peer, whether a `Dial` or an earlier
                // request's, is joined rather than duplicated.
                if let Some(in_flight) = dials.get_mut(&actual_node_id) {
                    in_flight.requests.push((request, reply));
                    return;
                }
                match actual_node_id.parse::<EndpointId>() {
                    Ok(id) => {
                        tracing::info!("Dialing {} on demand for a queued request", actual_node_id);
                        *dials_started += 1;
                        let attempt = *dials_started;
                        dials.insert(
                            actual_node_id,
                            InFlightDial {
                                requests: vec![(request, reply)],
                                with_addrs: false,
                                attempt,
                                ..Default::default()
                            },
                        );
                        spawn_dial(
                            ctx.endpoint,
                            EndpointAddr::new(id),
                            Some(ON_DEMAND_DIAL_TIMEOUT),
                            attempt,
                            ctx.internal_tx.clone(),
                        );
                    }
                    Err(e) => {
                        let _ = reply.send(Err(format!("dial_failed: invalid node ID: {e}")));
                    }
                }
            }
        }
        Command::SendResponse {
            request_id,
            response,
        } => {
            let mut state = ctx.shared_state.lock().await;
            if let Some(tx) = state.pending_responses.remove(&request_id) {
                let _ = tx.send(response);
            }
        }
        Command::GetNodeAddr { reply } => {
            let addr = ctx.endpoint.addr();
            let addr_json = endpoint_addr_to_json(&addr);
            let _ = reply.send(addr_json);
        }
        Command::GetNetworkStats { reply } => {
            // Get the actual relay URL from the endpoint address
            let addr = ctx.endpoint.addr();
            let relay_url = addr.relay_urls().next().map(ToString::to_string);

            // Get connection type for the first connected peer
            let first_peer = connected_peers
                .keys()
                .next()
                .and_then(|key| current_connection(connected_peers, key).map(|conn| (key, conn)));

            let peer_connection_type = if let Some((peer_key, conn)) = first_peer {
                let peer_id = conn.remote_id();
                tracing::info!(
                    "GetNetworkStats: checking paths for peer {} (key={})",
                    peer_id,
                    peer_key
                );
                let ct = PeerConnectionType::from_connection(conn);
                tracing::info!(
                    "GetNetworkStats: connection type for {} = {:?}",
                    peer_id,
                    ct
                );
                ct
            } else {
                tracing::info!(
                    "GetNetworkStats: no connected peers (map len={})",
                    connected_peers.len()
                );
                PeerConnectionType::None
            };

            tracing::info!(
                "GetNetworkStats: peers={}, relay_url={:?}, peer_conn_type={:?}",
                connected_peers.len(),
                relay_url,
                peer_connection_type
            );
            let stats = NetworkStats {
                connected_peers: connected_peers.len(),
                relay_connected,
                relay_url,
                peer_connection_type,
            };
            let _ = reply.send(stats);
        }
        // `run_event_loop` takes Shutdown before dispatch, so this arm exists
        // only for exhaustiveness. Answering keeps a caller from hanging if
        // that ever changes.
        Command::Shutdown { reply } => {
            let _ = reply.send(());
        }
        #[cfg(test)]
        Command::DebugPendingResponseCount { reply } => {
            let state = ctx.shared_state.lock().await;
            let _ = reply.send(state.pending_responses.len());
        }
        #[cfg(test)]
        Command::DebugCloseConnection { peer_id, reply } => {
            // Closes every connection the peer holds, not just its newest, so
            // "close this peer" means the peer really is gone afterwards.
            let closed = match connected_peers.get(&peer_id) {
                Some(conns) if !conns.is_empty() => {
                    for conn in conns.values() {
                        conn.close(0u32.into(), b"test");
                    }
                    true
                }
                _ => false,
            };
            let _ = reply.send(closed);
        }
        #[cfg(test)]
        Command::DebugConnectionCount { peer_id, reply } => {
            let count = connected_peers.get(&peer_id).map_or(0, HashMap::len);
            let _ = reply.send(count);
        }
        #[cfg(test)]
        Command::DebugStall { started } => {
            let _ = started.send(());
            std::future::pending::<()>().await;
        }
        #[cfg(feature = "host")]
        Command::SendHlsHeader {
            stream_id,
            header,
            reply,
        } => {
            dispatch_stream_cmd(
                ctx.hls_registry,
                &stream_id,
                StreamCmd::Header { header, reply },
            )
            .await;
        }
        #[cfg(feature = "host")]
        Command::SendHlsChunk {
            stream_id,
            data,
            reply,
        } => {
            dispatch_stream_cmd(
                ctx.hls_registry,
                &stream_id,
                StreamCmd::Chunk { data, reply },
            )
            .await;
        }
        #[cfg(feature = "host")]
        Command::FinishHlsStream { stream_id, reply } => {
            dispatch_stream_cmd(ctx.hls_registry, &stream_id, StreamCmd::Finish { reply }).await;
        }
        #[cfg(feature = "host")]
        Command::AbortHlsStream { stream_id, reply } => {
            dispatch_stream_abort(ctx.hls_registry, &stream_id, reply).await;
        }
        #[cfg(feature = "host")]
        Command::StreamFileRange {
            stream_id,
            file_path,
            offset,
            length,
            reply,
        } => {
            dispatch_stream_cmd(
                ctx.hls_registry,
                &stream_id,
                StreamCmd::StreamFileRange {
                    file_path,
                    offset,
                    length,
                    reply,
                },
            )
            .await;
        }
        Command::SendHlsRequest {
            node_id,
            request,
            reply,
        } => {
            let actual_node_id = resolve_node_id(&node_id);
            match current_connection(connected_peers, &actual_node_id) {
                Some(conn) => {
                    let conn = conn.clone();
                    runtime::spawn(async move {
                        let result = do_send_hls_request(conn, request).await;
                        let _ = reply.send(result);
                    });
                }
                None => {
                    let _ = reply.send(Err(format!("Not connected to peer: {actual_node_id}")));
                }
            }
        }
    }
}

/// Monitor a peer connection for type changes (e.g. relay -> direct after hole-punching).
/// Awaits `PathEvent` notifications from iroh and asks the event loop to
/// recheck the peer after each one; the loop decides what consumers are told
/// (`announce_current_type`). The watcher does not dedupe: a value it judged
/// unchanged may not be what the loop last announced.
/// Stops after 2 minutes (the hole-punching window) or when the connection's
/// path events end.
async fn monitor_connection_type(
    conn: Connection,
    peer_id: String,
    conn_id: ConnectionId,
    type_recheck_tx: mpsc::Sender<TypeRecheck>,
) {
    let mut current_type = PeerConnectionType::from_connection(&conn);
    let mut events = conn.path_events();

    let monitor = async {
        // Recheck once before waiting: a path that changed between
        // registration announcing the type and the subscription above
        // produces no event of its own.
        let mut should_recheck = true;
        loop {
            if should_recheck {
                let new_type = PeerConnectionType::from_connection(&conn);
                if new_type != current_type {
                    tracing::info!(
                        "Connection type changed for {} (connection {}): {:?} -> {:?}",
                        peer_id,
                        conn_id,
                        current_type,
                        new_type
                    );
                    current_type = new_type;
                }
                // Not stopped at Direct, as this used to be: a recheck
                // prompted by another of the peer's connections can sample
                // this one in a moment it is not Direct, and only this
                // watcher's next recheck would correct that announcement.
                let _ = type_recheck_tx
                    .send(TypeRecheck {
                        peer_id: peer_id.clone(),
                    })
                    .await;
            }

            let Some(event) = events.next().await else {
                break;
            };

            // Decide whether this event warrants a recompute. PathEvent is #[non_exhaustive],
            // so the wildcard arm safely ignores future variants.
            should_recheck = match event {
                PathEvent::Selected {
                    ref remote_addr, ..
                } => {
                    tracing::info!(
                        "Path selected for {}: {} (rtt {:?})",
                        peer_id,
                        remote_addr,
                        conn.paths()
                            .iter()
                            .find(iroh::endpoint::Path::is_selected)
                            .map(|p| p.rtt())
                    );
                    true
                }
                PathEvent::Closed {
                    ref remote_addr,
                    ref last_stats,
                    ..
                } => {
                    tracing::info!(
                        "Path closed for {}: {} (rtt {:?}, lost {} packets / {} bytes, mtu probes {} sent {} lost)",
                        peer_id,
                        remote_addr,
                        last_stats.rtt,
                        last_stats.lost_packets,
                        last_stats.lost_bytes,
                        last_stats.sent_plpmtud_probes,
                        last_stats.lost_plpmtud_probes
                    );
                    true
                }
                PathEvent::Opened { .. } => true,
                PathEvent::Lagged { missed, .. } => {
                    tracing::warn!(
                        "PathEvent stream lagged for {} (missed {}), resyncing from snapshot",
                        peer_id,
                        missed
                    );
                    true
                }
                _ => false,
            };
        }
    };

    // Cap the watcher at 2 minutes so it doesn't leak for long-lived connections.
    if runtime::time::timeout(std::time::Duration::from_mins(2), monitor)
        .await
        .is_err()
    {
        tracing::debug!(
            "monitor_connection_type for {} hit 2-minute cap; current type: {:?}",
            peer_id,
            current_type
        );
    }
}

/// Formats a failed write, marking a client that stopped reading with
/// `HLS_PEER_STOPPED` so the caller can tell it from a real failure.
#[cfg(feature = "host")]
fn stream_write_error(context: &str, e: iroh::endpoint::WriteError) -> String {
    match e {
        iroh::endpoint::WriteError::Stopped(_) => format!("{HLS_PEER_STOPPED}: {context}"),
        other => format!("{context}: {other}"),
    }
}

/// Application error code a host resets an HLS stream with when its reader
/// fails part way: the Rust file reader in `stream_file_to_quic`, or the host
/// app's own read (an object-storage file read in Elixir), which aborts the
/// stream. A stream that ends this way carries no zero-length terminator, so
/// a client's next read errors instead of seeing a short body that looks
/// complete.
#[cfg(feature = "host")]
const HLS_READER_FAILED: u32 = 1;

/// Blocking reader of `stream_file_to_quic`: sends the file range to
/// `chunk_tx` in 1 MB chunks. Returns the milliseconds spent reading, the
/// milliseconds spent waiting on a full channel, and the chunk count.
#[cfg(feature = "host")]
fn read_file_chunks(
    file_path: &str,
    offset: u64,
    length: u64,
    chunk_tx: &mpsc::Sender<Vec<u8>>,
) -> Result<(u64, u64, u32), String> {
    use std::io::{Read, Seek, SeekFrom};
    use std::time::Instant;

    const CHUNK_SIZE: usize = 1024 * 1024; // 1 MB

    let mut file = match std::fs::File::open(file_path) {
        Ok(f) => f,
        Err(e) => {
            tracing::error!("File open error: {}", e);
            return Err(format!("Failed to open {file_path}: {e}"));
        }
    };
    if let Err(e) = file.seek(SeekFrom::Start(offset)) {
        tracing::error!("Seek error: {}", e);
        return Err(format!("Failed to seek {file_path}: {e}"));
    }

    // Kept in u64: on a 32-bit target a range over 4 GiB would truncate
    // if narrowed to usize up front.
    let mut remaining = length;
    let mut io_nanos: u64 = 0;
    let mut backpressure_nanos: u64 = 0;
    let mut chunk_count: u32 = 0;

    while remaining > 0 {
        let to_read = usize::try_from(remaining).map_or(CHUNK_SIZE, |r| r.min(CHUNK_SIZE));
        let mut buf = vec![0u8; to_read];

        let io_start = Instant::now();
        match file.read_exact(&mut buf) {
            Ok(()) => {}
            Err(e) => {
                tracing::error!("Read error: {}", e);
                return Err(format!(
                    "Failed to read {file_path} after {chunk_count} chunks: {e}"
                ));
            }
        }
        io_nanos += duration_nanos(io_start.elapsed());

        remaining -= to_read as u64;
        chunk_count += 1;

        // Blocking send — back-pressures when channel is full
        let bp_start = Instant::now();
        if chunk_tx.blocking_send(buf).is_err() {
            // Receiver dropped (QUIC write failed or stream cancelled)
            tracing::debug!("stream_file_to_quic: receiver dropped, stopping read");
            return Ok((
                io_nanos / 1_000_000,
                backpressure_nanos / 1_000_000,
                chunk_count,
            ));
        }
        backpressure_nanos += duration_nanos(bp_start.elapsed());
    }
    Ok((
        io_nanos / 1_000_000,
        backpressure_nanos / 1_000_000,
        chunk_count,
    ))
}

/// Stream a file range to a QUIC `SendStream` with length-prefixed chunks.
/// Uses a bounded channel pipeline: blocking reader → async QUIC writer.
/// Memory usage is bounded at ~4MB regardless of file size.
///
/// Host role only: the blocking reader needs `spawn_blocking` and `std::fs`,
/// neither of which a browser has.
#[cfg(feature = "host")]
async fn stream_file_to_quic(
    send: &mut SendStream,
    file_path: &str,
    offset: u64,
    length: u64,
) -> Result<(), String> {
    use std::time::Instant;

    const CHANNEL_CAPACITY: usize = 4; // Bound memory at ~4MB

    let t0 = Instant::now();
    let (chunk_tx, mut chunk_rx) = mpsc::channel::<Vec<u8>>(CHANNEL_CAPACITY);

    // The closure owns `chunk_tx`, so its return drops it and signals end of data.
    let file_path_owned = file_path.to_string();
    let reader_handle = tokio::task::spawn_blocking(move || {
        read_file_chunks(&file_path_owned, offset, length, &chunk_tx)
    });

    // Async QUIC writer: receives chunks and writes length-prefixed data
    let mut quic_write_nanos: u64 = 0;
    let mut total_bytes: u64 = 0;
    let mut write_chunks: u32 = 0;

    while let Some(chunk) = chunk_rx.recv().await {
        let chunk_len = chunk.len() as u64;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "reader chunks are at most CHUNK_SIZE (1 MB), far below u32::MAX"
        )]
        let len = chunk.len() as u32;
        let len_bytes = len.to_be_bytes();

        let w_start = Instant::now();
        send.write_all(&len_bytes)
            .await
            .map_err(|e| stream_write_error("Failed to write chunk length", e))?;
        send.write_all(&chunk)
            .await
            .map_err(|e| stream_write_error("Failed to write chunk data", e))?;
        quic_write_nanos += duration_nanos(w_start.elapsed());

        total_bytes += chunk_len;
        write_chunks += 1;
    }

    // `chunk_rx` closes both when the reader is done and when it failed, so
    // the reader's result is what says whether the stream is complete. Never
    // write the terminator for a stream that is not.
    let reader_result = match reader_handle.await {
        Ok(result) => result,
        Err(e) => Err(format!("File reader task failed: {e}")),
    };
    let (io_ms, backpressure_ms, _reader_chunks) = match reader_result {
        Ok(metrics) => metrics,
        Err(reason) => {
            // Reset instead of finishing: the client's next read errors.
            let _ = send.reset(HLS_READER_FAILED.into());
            return Err(reason);
        }
    };

    // Write zero-length terminator and finish
    let zero_bytes = [0u8; 4];
    send.write_all(&zero_bytes)
        .await
        .map_err(|e| stream_write_error("Failed to write terminator", e))?;
    send.finish()
        .map_err(|e| format!("Failed to finish stream: {e}"))?;

    let total_ms = duration_ms(t0.elapsed());
    let quic_write_ms = quic_write_nanos / 1_000_000;

    let throughput_mbps = throughput_mbps(total_bytes, total_ms);

    tracing::info!(
        "p2p_metrics_server: stream_complete bytes={} chunks={} total_ms={} io_ms={} backpressure_ms={} quic_write_ms={} throughput_mbps={:.2} path={}",
        total_bytes,
        write_chunks,
        total_ms,
        io_ms,
        backpressure_ms,
        quic_write_ms,
        throughput_mbps,
        file_path
    );

    Ok(())
}

/// How long `handle_connection` waits for `Command::SendResponse` before
/// giving up on a request and writing back a timeout error (T-808).
/// Shrunk under `cfg(test)` so the regression test for that timeout path
/// doesn't have to burn 30 real seconds.
#[cfg(not(test))]
const RESPONSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
#[cfg(test)]
const RESPONSE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(300);

#[cfg(feature = "host")]
async fn run_hls_stream_worker(
    mut send: SendStream,
    stream_id: String,
    stream_rx: mpsc::Receiver<StreamCmd>,
    mut abort_rx: mpsc::Receiver<oneshot::Sender<Result<(), String>>>,
    hls_registry: HlsStreamRegistry,
) {
    let mut finished = false;
    tokio::select! {
        biased;
        Some(reply) = abort_rx.recv() => {
            hls_registry.lock().await.remove(&stream_id);
            // Reset instead of finishing: no terminator, so the client's
            // next read errors. A stream that was already finished keeps the
            // data its peer has still to read.
            if !finished {
                let _ = send.reset(HLS_READER_FAILED.into());
            }
            tracing::debug!("HLS stream {} aborted", stream_id);
            let _ = reply.send(Ok(()));
        }
        () = serve_stream_commands(&mut send, &mut finished, &stream_id, stream_rx, &hls_registry) => {}
    }
}

/// Writes one stream's commands in order until it ends. The stream stays
/// registered while it is written, so that an abort finds it; `finished` is
/// set once all of it is written.
#[cfg(feature = "host")]
async fn serve_stream_commands(
    send: &mut SendStream,
    finished: &mut bool,
    stream_id: &str,
    mut stream_rx: mpsc::Receiver<StreamCmd>,
    hls_registry: &HlsStreamRegistry,
) {
    while let Some(cmd) = stream_rx.recv().await {
        match cmd {
            StreamCmd::Header { header, reply } => {
                let header_response = MydiaResponse::HlsHeader(header);
                let write_res = match serde_cbor::to_vec(&header_response) {
                    Ok(header_data) => {
                        #[expect(
                            clippy::cast_possible_truncation,
                            reason = "a CBOR-encoded HLS header is a few hundred bytes, far below u32::MAX"
                        )]
                        let len = header_data.len() as u32;
                        let len_bytes = len.to_be_bytes();
                        if let Err(e) = send.write_all(&len_bytes).await {
                            Err(format!("Failed to write header length: {e}"))
                        } else if let Err(e) = send.write_all(&header_data).await {
                            Err(format!("Failed to write header: {e}"))
                        } else {
                            Ok(())
                        }
                    }
                    Err(e) => Err(format!("Failed to encode header: {e}")),
                };
                let is_err = write_res.is_err();
                let _ = reply.send(write_res);
                if is_err {
                    hls_registry.lock().await.remove(stream_id);
                    return;
                }
            }
            StreamCmd::Chunk { data, reply } => {
                // The frame length is a u32; a chunk that does not fit is
                // refused rather than written with a truncated length.
                let write_res = match u32::try_from(data.len()) {
                    Err(_) => Err(format!(
                        "Chunk of {} bytes does not fit a u32 frame length",
                        data.len()
                    )),
                    Ok(len) => {
                        if let Err(e) = send.write_all(&len.to_be_bytes()).await {
                            Err(format!("Failed to write chunk length: {e}"))
                        } else if let Err(e) = send.write_all(&data).await {
                            Err(format!("Failed to write chunk: {e}"))
                        } else {
                            Ok(())
                        }
                    }
                };
                let is_err = write_res.is_err();
                let _ = reply.send(write_res);
                if is_err {
                    hls_registry.lock().await.remove(stream_id);
                    return;
                }
            }
            StreamCmd::StreamFileRange {
                file_path,
                offset,
                length,
                reply,
            } => {
                let result = stream_file_to_quic(send, &file_path, offset, length).await;
                *finished = result.is_ok();
                hls_registry.lock().await.remove(stream_id);
                let _ = reply.send(result);
                return;
            }
            StreamCmd::Finish { reply } => {
                let zero_bytes = [0u8; 4];
                let write_res = if let Err(e) = send.write_all(&zero_bytes).await {
                    Err(format!("Failed to write terminator: {e}"))
                } else if let Err(e) = send.finish() {
                    Err(format!("Failed to finish stream: {e}"))
                } else {
                    tracing::debug!("HLS stream {} finished", stream_id);
                    Ok(())
                };
                *finished = write_res.is_ok();
                hls_registry.lock().await.remove(stream_id);
                let _ = reply.send(write_res);
                return;
            }
        }
    }

    hls_registry.lock().await.remove(stream_id);
}

/// How many of one connection's requests may wait for the host app to take
/// them off the shared event channel before more are refused.
///
/// The event channel holds 100 events for every connection the host has, so
/// this bounds what one peer can pile up behind a host that has stopped
/// draining. A peer that gets this far ahead is sent `server_busy` for each
/// further request until the host catches up.
const CONNECTION_EVENT_QUEUE: usize = 64;

/// Write `response` on `send` and finish the stream, ignoring write errors:
/// a peer that has gone away has nothing left to tell.
#[cfg_attr(
    feature = "host",
    expect(
        unused_qualifications,
        reason = "SendStream is imported only for the host role; the full path keeps the wasm build compiling"
    )
)]
async fn respond_now(mut send: iroh::endpoint::SendStream, response: MydiaResponse) {
    if let Ok(response_data) = serde_cbor::to_vec(&response) {
        let _ = send.write_all(&response_data).await;
        let _ = send.finish();
    }
}

/// Handle incoming streams from a peer connection
///
/// The accept loop never waits on the host app. Each request is handed to
/// this connection's own queue, and a forwarder task moves the queue onto the
/// shared event channel in order, so the host still sees one connection's
/// requests in the order they arrived. Waiting on the shared channel here
/// instead would stop this loop accepting streams whenever the host fell
/// behind, and with it the `Ping`s a client sends to tell a stalled path from
/// a slow server (see [`STALL_PROBE_AFTER`]): the client would then close a
/// connection that was perfectly alive.
#[expect(
    clippy::too_many_lines,
    reason = "one accept loop with per-request-kind handling; splitting it is a refactor, not a lint fix"
)]
async fn handle_connection(
    conn: Connection,
    peer_id: String,
    conn_id: ConnectionId,
    event_tx: mpsc::Sender<Event>,
    shared_state: Arc<Mutex<SharedState>>,
    disconnect_tx: mpsc::Sender<(String, ConnectionId)>,
    #[cfg(feature = "host")] hls_registry: HlsStreamRegistry,
) {
    // The forwarder ends once `queue_tx` is dropped, which happens when this
    // function returns, after it has passed on whatever was still queued.
    let (queue_tx, mut queue_rx) = mpsc::channel::<Event>(CONNECTION_EVENT_QUEUE);
    let forward_peer = peer_id.clone();
    runtime::spawn(async move {
        while let Some(event) = queue_rx.recv().await {
            let started = runtime::time::Instant::now();
            let _ = event_tx.send(event).await;
            let waited = started.elapsed();
            if waited >= std::time::Duration::from_secs(1) {
                tracing::warn!(
                    "Host app took {}ms to accept a request event from {}",
                    waited.as_millis(),
                    forward_peer
                );
            }
        }
    });

    loop {
        match conn.accept_bi().await {
            Ok((send, mut recv)) => {
                let request_id = uuid::Uuid::new_v4().to_string();
                // Request-intake timings feed the `p2p_metrics_server` line
                // below, which only a host emits.
                #[cfg(feature = "host")]
                let t0 = runtime::time::Instant::now();

                // Read the request
                let data = match recv.read_to_end(64 * 1024).await {
                    Ok(data) => data,
                    Err(e) => {
                        tracing::warn!("Failed to read request from {}: {}", peer_id, e);
                        continue;
                    }
                };
                #[cfg(feature = "host")]
                let request_read_ms = duration_ms(t0.elapsed());

                let request: MydiaRequest = match serde_cbor::from_slice(&data) {
                    Ok(req) => req,
                    Err(e) => {
                        tracing::warn!("Failed to decode request from {}: {}", peer_id, e);
                        continue;
                    }
                };
                #[cfg(feature = "host")]
                let decode_ms = duration_ms(t0.elapsed()) - request_read_ms;

                // The kind only: requests carry access tokens, claim codes and
                // passwords.
                tracing::debug!("Received {} request from {}", request.kind(), peer_id);

                // For Ping requests, respond immediately, whatever state the
                // host app is in. This is what the client's stall probe
                // relies on.
                if matches!(request, MydiaRequest::Ping) {
                    respond_now(send, MydiaResponse::Pong).await;
                    continue;
                }

                // `ReadMedia` is legacy dead surface. No client has ever
                // constructed one: mydia-rs answers it with an error of its
                // own, and the Flutter player has never referenced it. The
                // Phoenix handler behind it read whatever path the peer named,
                // with no auth token at all, so refuse it here before it can
                // reach a host. The variant deliberately stays in
                // `MydiaRequest` so this answers with an error rather than
                // failing to decode, which would drop the stream and leave the
                // caller waiting out a timeout. See getmydia/mydia#687.
                if matches!(request, MydiaRequest::ReadMedia(_)) {
                    respond_now(
                        send,
                        MydiaResponse::Error("unsupported_request_type".to_string()),
                    )
                    .await;
                    continue;
                }

                // Everything else goes to the host app. Claim a queue slot
                // before registering anything, so a refused request leaves no
                // registration behind, and a queued one is always registered
                // before the host can answer it.
                let Ok(permit) = queue_tx.try_reserve() else {
                    tracing::warn!(
                        "Refusing a request from {}: {} are already waiting for the host app",
                        peer_id,
                        CONNECTION_EVENT_QUEUE
                    );
                    respond_now(send, MydiaResponse::Error("server_busy".to_string())).await;
                    continue;
                };

                // For HLS streaming requests, create a dedicated per-stream worker task
                // and register it in the HLS registry.
                #[cfg(feature = "host")]
                if let MydiaRequest::HlsStream(hls_request) = request {
                    let stream_id = request_id.clone();

                    let (stream_tx, stream_rx) = mpsc::channel::<StreamCmd>(32);
                    let (abort_tx, abort_rx) = mpsc::channel(1);
                    {
                        let mut registry = hls_registry.lock().await;
                        registry.insert(
                            stream_id.clone(),
                            StreamHandle {
                                commands: stream_tx,
                                abort: abort_tx,
                            },
                        );
                    }

                    runtime::spawn(run_hls_stream_worker(
                        send,
                        stream_id.clone(),
                        stream_rx,
                        abort_rx,
                        hls_registry.clone(),
                    ));

                    // Queue the HLS stream event for the host app.
                    permit.send(Event::HlsStreamRequest {
                        peer: peer_id.clone(),
                        request: hls_request.clone(),
                        stream_id,
                    });
                    // Measured when the event joins this connection's queue,
                    // not when the host app takes it: that happens later, on
                    // the forwarder, which warns on its own when the host is
                    // slow to take one.
                    let event_queued_ms = duration_ms(t0.elapsed());

                    tracing::info!(
                        "p2p_metrics_server: request_intake request_read_ms={} decode_ms={} event_queued_ms={} session={} path={}",
                        request_read_ms,
                        decode_ms,
                        event_queued_ms,
                        hls_request.session_id,
                        hls_request.path
                    );

                    continue;
                }

                // For all other requests, use the standard request/response pattern
                let mut send = send;

                // Create a oneshot channel for the response
                let (resp_tx, resp_rx) = oneshot::channel::<MydiaResponse>();

                // Store the response sender
                {
                    let mut state = shared_state.lock().await;
                    state.pending_responses.insert(request_id.clone(), resp_tx);
                }

                // Queue the request event for the host app.
                permit.send(Event::RequestReceived {
                    peer: peer_id.clone(),
                    request,
                    request_id: request_id.clone(),
                });

                // Wait for the response and send it. The clock starts when
                // the request is queued, so time spent waiting for a slow
                // host app counts against `RESPONSE_TIMEOUT`.
                let request_id_clone = request_id.clone();
                let shared_state_clone = shared_state.clone();
                runtime::spawn(async move {
                    match runtime::time::timeout(RESPONSE_TIMEOUT, resp_rx).await {
                        Ok(Ok(response)) => {
                            if let Ok(response_data) = serde_cbor::to_vec(&response) {
                                let _ = send.write_all(&response_data).await;
                                let _ = send.finish();
                            }
                        }
                        Ok(Err(_)) => {
                            // The oneshot sender was dropped without a `send`. The only
                            // place that removes a `pending_responses` entry and consumes
                            // its sender is the `Command::SendResponse` handler, and it
                            // always calls `tx.send(..)` on the sender it just removed, so
                            // this branch cannot currently observe an entry still sitting
                            // in the map -- nothing left to clean up here.
                            tracing::warn!(
                                "Response channel closed for request {}",
                                request_id_clone
                            );
                        }
                        Err(_) => {
                            // Timed out waiting for `Command::SendResponse`. That command
                            // is the *only* other place `pending_responses` entries are
                            // removed, and it was never invoked for this `request_id` --
                            // so this entry would otherwise sit in the map for the life of
                            // the process (T-808). Remove it here.
                            tracing::warn!("Response timeout for request {}", request_id_clone);
                            {
                                let mut state = shared_state_clone.lock().await;
                                state.pending_responses.remove(&request_id_clone);
                            }
                            let error_response =
                                MydiaResponse::Error("Request timeout".to_string());
                            if let Ok(response_data) = serde_cbor::to_vec(&error_response) {
                                let _ = send.write_all(&response_data).await;
                                let _ = send.finish();
                            }
                        }
                    }
                });
            }
            Err(e) => {
                // Report the close and let the event loop decide whether it
                // means the peer is gone. This task cannot tell: the same
                // `peer_id` may already be served by a newer connection, in
                // which case announcing a disconnect here would be a lie. See
                // `prune_disconnected_peer`.
                tracing::info!("Connection closed for peer {}: {}", peer_id, e);
                let _ = disconnect_tx.send((peer_id, conn_id)).await;
                break;
            }
        }
    }
}

/// How long a remote-control request may go unanswered before the connection
/// it was sent on is given up for dead.
///
/// A phone that suspends the app leaves its connections open locally while
/// the other end has long since dropped them. Requests written to one of
/// those go nowhere, and they keep going nowhere until QUIC's own idle timer
/// fires, which a production log shows taking 52 seconds after resume. A
/// control request is answered by the target in milliseconds, so one that is
/// still unanswered after this long is far better evidence that the path is
/// gone than of a slow target.
///
/// Shrunk under `cfg(test)` to stay below the test `RESPONSE_TIMEOUT`, so the
/// regression test sees this fire rather than the responder's own timeout.
#[cfg(not(test))]
const CONTROL_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);
#[cfg(test)]
const CONTROL_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(100);

/// How long a GraphQL request may go unanswered before the connection it was
/// sent on is probed with a `Ping`.
///
/// A direct path can be selected and then go silent: production log
/// LOG-50PX02 shows every request on such a connection waiting about 35
/// seconds until iroh fell back to the relay, after which all of them
/// completed at once. A slow server is not that: its core answers `Ping`
/// itself, in the per-connection accept loop, which hands every other request
/// to a queue rather than waiting on the host app (see `handle_connection`).
/// A server whose GraphQL pipeline is slow or backed up still answers the
/// probe promptly, so a probe tells a dead path from a slow query, and only
/// the dead path is given up on.
///
/// The probe is cheap and a live connection always answers it, so it runs
/// early. A dead path shows up hardest at startup: a client on the same LAN
/// as its server moves from the relay to a direct path within milliseconds of
/// connecting, while its first batch of requests is in flight, and a Wi-Fi
/// mesh backhaul that drops most of that flow's packets leaves every one of
/// them unanswered. iroh keeps sending on the selected path rather than
/// falling back to the relay, so this probe is what ends the stall. At 6s
/// plus a 3s probe it cost every such launch 9 seconds; now it costs about
/// 4.5. A probe that answers is repeated every interval while the request is
/// still pending, so a path that dies later is caught too.
///
/// Shrunk under `cfg(test)` to stay below the test `RESPONSE_TIMEOUT`.
#[cfg(not(test))]
const STALL_PROBE_AFTER: std::time::Duration = std::time::Duration::from_millis(1500);
#[cfg(test)]
const STALL_PROBE_AFTER: std::time::Duration = std::time::Duration::from_millis(50);

/// How long the `Ping` sent after [`STALL_PROBE_AFTER`] may take.
///
/// Kept generous: a probe that fails closes the whole connection, which
/// interrupts any media stream sharing it and can report failure for a
/// mutation that already committed. Relayed and cellular round trips can spike
/// well past their usual 20 to 150ms, so a live path gets the full 3s.
#[cfg(not(test))]
const STALL_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
#[cfg(test)]
const STALL_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(100);

#[derive(Debug, PartialEq)]
enum StallOutcome<T> {
    /// The request finished, successfully or not, on its own.
    Finished(T),
    /// The request was still pending and the probe failed or timed out.
    Stalled,
}

/// Await `request`. Each time it has been pending for another `probe_after`,
/// run `probe`, bounded by `probe_timeout`, while the request keeps running.
///
/// A probe that answers means the path is alive for now, so the request gets
/// no deadline, but it is probed again after the next `probe_after`: a path
/// can die after answering once. A probe that errors or times out means it is
/// dead.
async fn await_with_stall_probe<T, R, P, PF>(
    request: R,
    mut probe: P,
    probe_after: std::time::Duration,
    probe_timeout: std::time::Duration,
) -> StallOutcome<T>
where
    R: std::future::Future<Output = T>,
    P: FnMut() -> PF,
    PF: std::future::Future<Output = Result<(), String>>,
{
    futures::pin_mut!(request);
    loop {
        if let Ok(result) = runtime::time::timeout(probe_after, &mut request).await {
            return StallOutcome::Finished(result);
        }

        let probe = runtime::time::timeout(probe_timeout, probe());
        futures::pin_mut!(probe);
        match futures::future::select(&mut request, probe).await {
            futures::future::Either::Left((result, _)) => return StallOutcome::Finished(result),
            futures::future::Either::Right((Ok(Ok(())), _)) => {}
            futures::future::Either::Right(_) => return StallOutcome::Stalled,
        }
    }
}

/// Send a request, giving up on the connection itself if a remote-control
/// request goes unanswered for [`CONTROL_REQUEST_TIMEOUT`].
///
/// Closing is the point: `current_connection` keeps handing out the newest
/// connection for as long as it is in the map, so a dead one that is merely
/// timed out here would swallow every later request too. Closed, it is pruned
/// like any other, and the caller's next request dials a fresh one on demand.
///
/// Remote control has the fixed timeout above. GraphQL can legitimately take
/// longer than any bound worth setting, so it is probed instead (see
/// [`STALL_PROBE_AFTER`]): only a connection that also fails a ping is given
/// up on. Media streams are unchanged and have their own recovery.
async fn send_request_on(conn: Connection, request: MydiaRequest) -> Result<MydiaResponse, String> {
    if matches!(request, MydiaRequest::GraphQL(_)) {
        let probe_conn = conn.clone();
        let outcome = await_with_stall_probe(
            do_send_request(conn.clone(), request),
            move || {
                let probe_conn = probe_conn.clone();
                async move {
                    match do_send_request(probe_conn, MydiaRequest::Ping).await? {
                        MydiaResponse::Pong => Ok(()),
                        other => Err(format!("unexpected probe response: {other:?}")),
                    }
                }
            },
            STALL_PROBE_AFTER,
            STALL_PROBE_TIMEOUT,
        )
        .await;
        return match outcome {
            StallOutcome::Finished(result) => result,
            StallOutcome::Stalled => {
                let waited = STALL_PROBE_AFTER + STALL_PROBE_TIMEOUT;
                tracing::warn!(
                    "GraphQL request to {} unanswered and a ping got no reply after {}ms; closing the connection",
                    conn.remote_id(),
                    waited.as_millis()
                );
                conn.close(0u32.into(), b"request stalled");
                Err(format!(
                    "connection_stalled: no answer to a ping after {}s",
                    waited.as_secs()
                ))
            }
        };
    }

    if !matches!(request, MydiaRequest::RemoteControl(_)) {
        return do_send_request(conn, request).await;
    }

    let attempt = do_send_request(conn.clone(), request);
    if let Ok(result) = runtime::time::timeout(CONTROL_REQUEST_TIMEOUT, attempt).await {
        result
    } else {
        tracing::warn!(
            "Control request to {} unanswered after {}ms; closing the connection",
            conn.remote_id(),
            CONTROL_REQUEST_TIMEOUT.as_millis()
        );
        conn.close(0u32.into(), b"control request timed out");
        Err("control request timed out".to_string())
    }
}

/// The most `do_send_request` reads back from a peer. Requests stay capped
/// at 64 KiB in `handle_connection`, but responses carry whole GraphQL
/// documents: a season with many subtitle tracks came to 254 KB on a real
/// library, and the old 64 KiB cap failed every such request with "stream too
/// long". The bound is only a guard against a misbehaving peer.
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Send a request to a connected peer
async fn do_send_request(conn: Connection, request: MydiaRequest) -> Result<MydiaResponse, String> {
    // Open a bidirectional stream
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| format!("Failed to open stream: {e}"))?;

    // Send the request
    let request_data =
        serde_cbor::to_vec(&request).map_err(|e| format!("Failed to encode request: {e}"))?;

    send.write_all(&request_data)
        .await
        .map_err(|e| format!("Failed to send request: {e}"))?;

    send.finish()
        .map_err(|e| format!("Failed to finish send: {e}"))?;

    // Read the response
    let response_data = recv
        .read_to_end(MAX_RESPONSE_BYTES)
        .await
        .map_err(|e| format!("Failed to read response: {e}"))?;

    let response: MydiaResponse = serde_cbor::from_slice(&response_data)
        .map_err(|e| format!("Failed to decode response: {e}"))?;

    Ok(response)
}

/// Reads the length-prefixed header that opens an HLS response.
async fn read_hls_header(recv: &mut RecvStream) -> Result<HlsResponseHeader, String> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| format!("Failed to read header length: {e}"))?;
    let header_len = u32::from_be_bytes(len_buf) as usize;

    if header_len == 0 {
        return Err("Empty header received".to_string());
    }

    let mut header_data = vec![0u8; header_len];
    recv.read_exact(&mut header_data)
        .await
        .map_err(|e| format!("Failed to read header: {e}"))?;

    let header_response: MydiaResponse = serde_cbor::from_slice(&header_data)
        .map_err(|e| format!("Failed to decode header: {e}"))?;

    match header_response {
        MydiaResponse::HlsHeader(h) => Ok(h),
        MydiaResponse::Error(e) => Err(format!("Server error: {e}")),
        _ => Err("Unexpected response type".to_string()),
    }
}

/// Send an HLS streaming request to a connected peer (client-side).
/// Returns a streaming response with header and channel for chunks.
async fn do_send_hls_request(
    conn: Connection,
    request: HlsRequest,
) -> Result<HlsStreamResponse, String> {
    use crate::runtime::time::Instant;
    let t0 = Instant::now();

    let session_id = request.session_id.clone();
    let path = request.path.clone();

    let connection_type = PeerConnectionType::from_connection(&conn);

    // Open a bidirectional stream
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| format!("Failed to open stream: {e}"))?;
    let open_bi_ms = duration_ms(t0.elapsed());

    // Send the request
    let request = MydiaRequest::HlsStream(request);
    let request_data =
        serde_cbor::to_vec(&request).map_err(|e| format!("Failed to encode request: {e}"))?;

    send.write_all(&request_data)
        .await
        .map_err(|e| format!("Failed to send request: {e}"))?;

    send.finish()
        .map_err(|e| format!("Failed to finish send: {e}"))?;
    let request_sent_ms = duration_ms(t0.elapsed());

    let header = read_hls_header(&mut recv).await?;
    let header_received_ms = duration_ms(t0.elapsed());

    tracing::info!(
        "p2p_metrics: hls_request open_bi_ms={} request_sent_ms={} header_received_ms={} status={} content_length={} connection_type={} session={} path={}",
        open_bi_ms,
        request_sent_ms,
        header_received_ms,
        header.status,
        header.content_length,
        connection_type.as_str(),
        session_id,
        path
    );

    // Create a channel for streaming chunks
    let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<u8>>(16);
    let (cancel, mut cancel_rx) = HlsCancel::new();
    let (outcome_tx, outcome) = oneshot::channel::<Result<(), String>>();
    let content_length = header.content_length;

    // Spawn a task to read chunks and send them through the channel
    runtime::spawn(async move {
        let mut total_bytes: u64 = 0;
        let mut chunk_count: u32 = 0;
        let transfer_start = Instant::now();

        // The reader waits in two places: on the server (a stall) and on
        // `chunk_tx` (nobody pulling). A cancel or a dropped receiver has to
        // end either wait. `Ok(_)` disables the cancel branch when every
        // `HlsCancel` is dropped, which is not a cancel.
        let (cancelled, result) = tokio::select! {
            result = forward_hls_chunks(&mut recv, &chunk_tx, &mut total_bytes, &mut chunk_count) => (false, result),
            Ok(_) = cancel_rx.wait_for(|cancelled| *cancelled) => (true, Err("cancelled".to_string())),
            // A dropped `chunk_rx` is the consumer's choice, as documented on
            // `HlsStreamResponse::outcome`, the same as `forward_hls_chunks`
            // returns when its send fails. Still stops the server.
            () = chunk_tx.closed() => (true, Ok(())),
        };

        if cancelled {
            // Dropping `recv` unread would also send STOP_SENDING; saying it
            // here keeps the server's stop from hinging on that.
            let _ = recv.stop(0u32.into());
        }

        let transfer_ms = duration_ms(transfer_start.elapsed());
        let total_ms = duration_ms(t0.elapsed());
        let throughput_mbps = throughput_mbps(total_bytes, transfer_ms);

        tracing::info!(
            "p2p_metrics: transfer_complete total_ms={} transfer_ms={} bytes={} content_length={} chunks={} throughput_mbps={:.2} cancelled={} connection_type={} session={} path={}",
            total_ms,
            transfer_ms,
            total_bytes,
            content_length,
            chunk_count,
            throughput_mbps,
            cancelled,
            connection_type.as_str(),
            session_id,
            path
        );

        if let Err(reason) = &result {
            tracing::warn!(
                "p2p_metrics: hls_stream_incomplete bytes={} content_length={} reason={} session={} path={}",
                total_bytes,
                content_length,
                reason,
                session_id,
                path
            );
        }

        // Closing `chunk_tx` is what ends the consumer's loop, so the outcome
        // is sent first and is readable by the time `chunk_rx` closes.
        let _ = outcome_tx.send(result);
        drop(chunk_tx);
    });

    Ok(HlsStreamResponse {
        header,
        chunk_rx,
        outcome,
        cancel,
    })
}

/// Reads length-prefixed chunks off `recv` and forwards them, until the zero
/// terminator, a read error, or a dropped receiver.
///
/// `Ok(())` for the terminator or a dropped receiver (the consumer's choice),
/// `Err` for a read failure before the terminator.
async fn forward_hls_chunks(
    recv: &mut RecvStream,
    chunk_tx: &mpsc::Sender<Vec<u8>>,
    total_bytes: &mut u64,
    chunk_count: &mut u32,
) -> Result<(), String> {
    loop {
        // Read chunk length
        let mut len_buf = [0u8; 4];
        if let Err(e) = recv.read_exact(&mut len_buf).await {
            tracing::debug!("HLS chunk length read failed: {}", e);
            return Err(format!("stream ended before the terminator: {e}"));
        }
        let chunk_len = u32::from_be_bytes(len_buf) as usize;

        // Zero length indicates end of stream
        if chunk_len == 0 {
            return Ok(());
        }

        // Read the chunk
        let mut chunk_data = vec![0u8; chunk_len];
        if let Err(e) = recv.read_exact(&mut chunk_data).await {
            tracing::error!("Failed to read chunk data: {}", e);
            return Err(format!("failed to read chunk data: {e}"));
        }

        *total_bytes += chunk_len as u64;
        *chunk_count += 1;

        // Send chunk through channel
        if chunk_tx.send(chunk_data).await.is_err() {
            tracing::debug!("HLS chunk receiver dropped");
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A peer's connections as `ConnectionId -> open?`.
    fn conns(entries: &[(ConnectionId, bool)]) -> HashMap<ConnectionId, bool> {
        entries.iter().copied().collect()
    }

    fn newest_open_id(entries: &[(ConnectionId, bool)]) -> Option<ConnectionId> {
        newest_open(&conns(entries), |open| *open).map(|(id, _)| id)
    }

    /// A peer's connections as `ConnectionId -> (open?, type)`.
    type ConnTypes = HashMap<ConnectionId, (bool, PeerConnectionType)>;

    fn conn_types(entries: &[(ConnectionId, bool, PeerConnectionType)]) -> ConnTypes {
        entries
            .iter()
            .map(|(id, open, connection_type)| (*id, (*open, *connection_type)))
            .collect()
    }

    /// The type `announce_current_type` would report for a peer, given its
    /// connections and what consumers were last told.
    fn announce_current(
        connections: &ConnTypes,
        announced: &mut HashMap<String, PeerConnectionType>,
        peer_id: &str,
    ) -> Option<PeerConnectionType> {
        let (_, (_, connection_type)) = newest_open(connections, |(open, _)| *open)?;
        note_announced(announced, peer_id, *connection_type).then_some(*connection_type)
    }

    /// The production sequence: a player relaunch opens connection 2 while
    /// connection 1 is still dying. The type announced after connection 1's
    /// path change must be connection 2's, not the one connection 1 saw.
    #[test]
    fn a_recheck_reads_the_newest_open_connection() {
        assert_eq!(newest_open_id(&[(1, true), (2, true)]), Some(2));
    }

    /// The newest connection closing, even before it is pruned, hands
    /// "current" back to the older one, which matches `current_connection`:
    /// requests go out on it too.
    #[test]
    fn a_closed_connection_is_never_current() {
        assert_eq!(newest_open_id(&[(1, true), (2, false)]), Some(1));
        assert_eq!(newest_open_id(&[(1, true), (2, true), (3, false)]), Some(2));
        assert_eq!(newest_open_id(&[(1, false)]), None);
    }

    #[test]
    fn an_unchanged_type_is_not_announced_again() {
        let mut announced = HashMap::new();

        assert!(note_announced(
            &mut announced,
            "peer",
            PeerConnectionType::Mixed
        ));
        assert!(!note_announced(
            &mut announced,
            "peer",
            PeerConnectionType::Mixed
        ));
        assert!(note_announced(
            &mut announced,
            "peer",
            PeerConnectionType::Relay
        ));
        assert!(note_announced(
            &mut announced,
            "other",
            PeerConnectionType::Relay
        ));
    }

    /// A path flipping Mixed -> Relay -> Mixed while the loop runs a recheck
    /// in the Relay window announces Relay. The watcher may have judged the
    /// final Mixed unchanged against its own baseline; its recheck must still
    /// produce the Mixed announcement, which is why the watcher never dedupes
    /// and only this map does.
    #[test]
    fn a_transient_type_is_corrected_by_the_next_recheck() {
        let mut announced = HashMap::new();
        note_announced(&mut announced, "peer", PeerConnectionType::Mixed);

        assert!(note_announced(
            &mut announced,
            "peer",
            PeerConnectionType::Relay
        ));
        assert!(note_announced(
            &mut announced,
            "peer",
            PeerConnectionType::Mixed
        ));
    }

    /// Two connections to one peer changing type: consumers were told the
    /// current (newest) connection's type, a type change on the superseded
    /// older connection does not overwrite it, and when the current
    /// connection degrades or closes the announcement follows the connection
    /// that is current afterwards.
    #[test]
    fn the_announced_type_follows_the_current_connection() {
        let mut announced = HashMap::from([("peer".to_string(), PeerConnectionType::Direct)]);
        let mut connections = conn_types(&[
            (1, true, PeerConnectionType::Relay),
            (2, true, PeerConnectionType::Direct),
        ]);

        // The older connection changes type; the newer one is still current.
        connections.insert(1, (true, PeerConnectionType::Mixed));
        assert_eq!(announce_current(&connections, &mut announced, "peer"), None);
        assert_eq!(announced["peer"], PeerConnectionType::Direct);

        // The current connection degrades.
        connections.insert(2, (true, PeerConnectionType::Relay));
        assert_eq!(
            announce_current(&connections, &mut announced, "peer"),
            Some(PeerConnectionType::Relay)
        );

        // The current connection closes, leaving only the older one.
        connections.insert(2, (false, PeerConnectionType::Relay));
        assert_eq!(
            announce_current(&connections, &mut announced, "peer"),
            Some(PeerConnectionType::Mixed)
        );
    }

    /// A direct connection losing its direct path announces the type it
    /// degraded to, and a recheck with nothing changed announces nothing.
    #[test]
    fn a_degrading_direct_connection_announces_its_new_type() {
        let mut announced = HashMap::from([("peer".to_string(), PeerConnectionType::Direct)]);
        let mut connections = conn_types(&[(1, true, PeerConnectionType::Direct)]);

        connections.insert(1, (true, PeerConnectionType::Mixed));
        assert_eq!(
            announce_current(&connections, &mut announced, "peer"),
            Some(PeerConnectionType::Mixed)
        );

        connections.insert(1, (true, PeerConnectionType::Relay));
        assert_eq!(
            announce_current(&connections, &mut announced, "peer"),
            Some(PeerConnectionType::Relay)
        );
        assert_eq!(announce_current(&connections, &mut announced, "peer"), None);
    }

    #[test]
    fn test_request_serialization() {
        let request = MydiaRequest::Ping;
        let data = serde_cbor::to_vec(&request).unwrap();
        let decoded: MydiaRequest = serde_cbor::from_slice(&data).unwrap();
        assert_eq!(request, decoded);
    }

    #[test]
    fn test_pairing_request_serialization() {
        let request = MydiaRequest::Pairing(PairingRequest {
            claim_code: "ABC123".to_string(),
            device_name: "Test Device".to_string(),
            device_type: "mobile".to_string(),
            device_os: Some("Android".to_string()),
        });
        let data = serde_cbor::to_vec(&request).unwrap();
        let decoded: MydiaRequest = serde_cbor::from_slice(&data).unwrap();
        assert_eq!(request, decoded);
    }

    #[test]
    fn test_response_serialization() {
        let response = MydiaResponse::Pairing(PairingResponse {
            success: true,
            media_token: Some("token123".to_string()),
            access_token: Some("access456".to_string()),
            device_token: Some("device789".to_string()),
            error: None,
            direct_urls: vec![],
        });
        let data = serde_cbor::to_vec(&response).unwrap();
        let decoded: MydiaResponse = serde_cbor::from_slice(&data).unwrap();
        assert_eq!(response, decoded);
    }

    #[test]
    fn test_graphql_request_serialization() {
        let request = MydiaRequest::GraphQL(GraphQLRequest {
            query: "query { movies { id title } }".to_string(),
            variables: Some(r#"{"limit": 10}"#.to_string()),
            operation_name: Some("GetMovies".to_string()),
            auth_token: Some("test_token_123".to_string()),
            device_profile: Some("eyJjb250YWluZXJzIjpbIm1rdiJdfQ".to_string()),
        });
        let data = serde_cbor::to_vec(&request).unwrap();
        let decoded: MydiaRequest = serde_cbor::from_slice(&data).unwrap();
        assert_eq!(request, decoded);
    }

    // Guards the no-coordinated-deploy property described in the p2p codec
    // docs: an old client's wire bytes never include `device_profile` at all,
    // since it does not know the field exists. serde_cbor is self-describing,
    // so a missing map key deserializes a missing `Option<T>` as `None`
    // instead of failing, and the server falls back to its documented
    // no-profile behavior. This must keep passing without
    // `#[serde(deny_unknown_fields)]` on `GraphQLRequest` and without
    // reordering its fields.
    #[test]
    fn test_graphql_request_deserializes_without_device_profile_field() {
        use serde_cbor::Value;
        use std::collections::BTreeMap;

        let mut map: BTreeMap<Value, Value> = BTreeMap::new();
        map.insert(
            Value::Text("query".to_string()),
            Value::Text("query { movies { id } }".to_string()),
        );
        map.insert(Value::Text("variables".to_string()), Value::Null);
        map.insert(Value::Text("operation_name".to_string()), Value::Null);
        map.insert(
            Value::Text("auth_token".to_string()),
            Value::Text("old_client_token".to_string()),
        );
        // Deliberately no "device_profile" key: this is what an old client's
        // CBOR payload looks like.

        let data = serde_cbor::to_vec(&Value::Map(map)).unwrap();
        let decoded: GraphQLRequest = serde_cbor::from_slice(&data).unwrap();

        assert_eq!(decoded.query, "query { movies { id } }");
        assert_eq!(decoded.auth_token, Some("old_client_token".to_string()));
        assert_eq!(decoded.device_profile, None);
    }

    #[test]
    fn test_graphql_response_serialization() {
        let response = MydiaResponse::GraphQL(GraphQLResponse {
            data: Some(r#"{"movies": [{"id": "1", "title": "Test"}]}"#.to_string()),
            errors: None,
        });
        let data = serde_cbor::to_vec(&response).unwrap();
        let decoded: MydiaResponse = serde_cbor::from_slice(&data).unwrap();
        assert_eq!(response, decoded);
    }

    #[test]
    fn test_graphql_response_with_errors() {
        let response = MydiaResponse::GraphQL(GraphQLResponse {
            data: None,
            errors: Some(r#"[{"message": "Not found"}]"#.to_string()),
        });
        let data = serde_cbor::to_vec(&response).unwrap();
        let decoded: MydiaResponse = serde_cbor::from_slice(&data).unwrap();
        assert_eq!(response, decoded);
    }

    #[test]
    fn test_hls_request_serialization() {
        let request = MydiaRequest::HlsStream(HlsRequest {
            session_id: "session_123".to_string(),
            path: "index.m3u8".to_string(),
            range_start: None,
            range_end: None,
            auth_token: Some("token_abc".to_string()),
        });
        let data = serde_cbor::to_vec(&request).unwrap();
        let decoded: MydiaRequest = serde_cbor::from_slice(&data).unwrap();
        assert_eq!(request, decoded);
    }

    #[test]
    fn test_hls_request_with_range() {
        let request = MydiaRequest::HlsStream(HlsRequest {
            session_id: "session_456".to_string(),
            path: "segment_001.ts".to_string(),
            range_start: Some(0),
            range_end: Some(1023),
            auth_token: None,
        });
        let data = serde_cbor::to_vec(&request).unwrap();
        let decoded: MydiaRequest = serde_cbor::from_slice(&data).unwrap();
        assert_eq!(request, decoded);
    }

    #[test]
    fn test_hls_response_header_serialization() {
        let response = MydiaResponse::HlsHeader(HlsResponseHeader {
            status: 200,
            content_type: "application/vnd.apple.mpegurl".to_string(),
            content_length: 1024,
            content_range: None,
            cache_control: Some("max-age=3600".to_string()),
        });
        let data = serde_cbor::to_vec(&response).unwrap();
        let decoded: MydiaResponse = serde_cbor::from_slice(&data).unwrap();
        assert_eq!(response, decoded);
    }

    #[test]
    fn test_hls_response_header_with_range() {
        let response = MydiaResponse::HlsHeader(HlsResponseHeader {
            status: 206,
            content_type: "video/mp2t".to_string(),
            content_length: 1024,
            content_range: Some("bytes 0-1023/4096".to_string()),
            cache_control: None,
        });
        let data = serde_cbor::to_vec(&response).unwrap();
        let decoded: MydiaResponse = serde_cbor::from_slice(&data).unwrap();
        assert_eq!(response, decoded);
    }

    // --- T-808 / T-809 regression tests -----------------------------------
    //
    // Both drive real `Host`s over a real connection rather than a hand-
    // rolled pair of bare iroh `Endpoint`s: an early version of these tests
    // did exactly that, and `connect()` reliably timed out after 30s in this
    // environment for reasons unrelated to either leak (a real dial through
    // `Host::dial` in the very same test binary, at the very same commit,
    // succeeds in under 50ms -- see `two_hosts_exchange_ping` in
    // `tests/host_loopback.rs` for the working shape this was modeled on).
    // `Host` exposes neither `connected_peers.len()`/`pending_responses.len()`
    // nor a way to force-close a specific connection though, so
    // `Command::DebugPendingResponseCount`/`Command::DebugCloseConnection`
    // (both `#[cfg(test)]`, defined next to `Command` above) exist purely to
    // give these tests that visibility without touching production surface.

    fn test_config() -> HostConfig {
        HostConfig {
            relay_urls: Vec::new(),
            bind_port: Some(0),
            keypair_path: None,
            keypair_bytes: None,
        }
    }

    async fn wait_for_addr(host: &Host) -> String {
        for _ in 0..100 {
            let addr = host.get_node_addr().await;
            if !addr.is_empty() && addr != "null" {
                return addr;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("host never published an endpoint address");
    }

    /// Drain `host.event_rx` for the rest of the test.
    ///
    /// Nothing below inspects `Event`s -- they poll `Host`'s debug/stats
    /// commands instead -- but every non-`Log` `Event` (`Ready`,
    /// `RelayConnected`, `Connected`, `Disconnected`, ...) is delivered with
    /// a blocking `event_tx.send(...).await`, and `Event::Log` shares that
    /// same 100-item channel via a non-blocking `try_send` from `tracing`.
    /// `LOG_TX` is a single process-wide slot that the most recently
    /// constructed `Host` across the whole test binary -- not necessarily
    /// this one -- takes over, so that host receives every test's log
    /// traffic on its channel. If nothing ever drains it, that log volume alone can fill
    /// the buffer; the next blocking `Event` send then blocks forever with
    /// no reader, freezing that `Host`'s `run_event_loop` task and, with
    /// it, every `Command` reply a test is waiting on (`wait_until` then
    /// fails messily on its own timeout instead of the intended assertion
    /// ever running). Draining unconditionally removes that risk regardless
    /// of which `Host` won the race.
    fn spawn_event_drain(host: &Host) {
        let event_rx = host.event_rx.clone();
        tokio::spawn(async move {
            let mut rx = event_rx.lock().await;
            while rx.recv().await.is_some() {}
        });
    }

    /// Bind an OS-assigned UDP port and immediately release it, so the
    /// caller gets a port number very likely free for its own bind.
    fn free_udp_port() -> u16 {
        std::net::UdpSocket::bind(("0.0.0.0", 0))
            .expect("bind ephemeral UDP port")
            .local_addr()
            .expect("read local_addr")
            .port()
    }

    /// T-809: before this fix, nothing ever removed a `connected_peers`
    /// entry -- `grep -n "connected_peers\.\(remove\|retain\)"` returned zero
    /// matches, so `NetworkStats.connected_peers` could only ever grow.
    /// This drives one real connect/close cycle and asserts it returns to
    /// zero afterward. Without the fix this test fails: the count stays at
    /// 1 until the 10s wait loop below gives up.
    #[tokio::test(flavor = "multi_thread")]
    async fn connected_peers_is_pruned_when_the_connection_closes() {
        let (server, _server_id) = Host::new_offline(test_config());
        let (client, client_id) = Host::new_offline(test_config());
        spawn_event_drain(&server);
        spawn_event_drain(&client);

        let server_addr = wait_for_addr(&server).await;
        client.dial(server_addr).await.expect("dial should succeed");

        wait_until(
            || async { server.get_network_stats().await.connected_peers == 1 },
            std::time::Duration::from_secs(10),
            "server to observe the inbound connection",
        )
        .await;

        assert!(
            server.debug_close_connection(&client_id).await,
            "server should have found a connection for the dialed client_id"
        );

        wait_until(
            || async { server.get_network_stats().await.connected_peers == 0 },
            std::time::Duration::from_secs(10),
            "connected_peers to be pruned after the connection closed -- before the T-809 \
             fix, nothing ever removed the entry",
        )
        .await;
    }

    /// T-808: before this fix, the timeout branch in `handle_connection`
    /// wrote back a timeout error but never called
    /// `pending_responses.remove(..)` -- the only other remover was
    /// `Command::SendResponse`, never reached for a request type nothing
    /// answers. This sends exactly such a request (no handler ever calls
    /// `send_response` for it, mirroring `RemoteControl`/`Custom` before the
    /// `crates/shared/mydia_p2p` fix) and confirms the entry is reclaimed once
    /// `RESPONSE_TIMEOUT` elapses. Without the fix, the final `wait_until`
    /// times out: the count never drops back to 0.
    #[tokio::test(flavor = "multi_thread")]
    async fn pending_responses_is_reclaimed_when_the_response_times_out() {
        let (responder, responder_id) = Host::new_offline(test_config());
        let (dialer, _dialer_id) = Host::new_offline(test_config());
        spawn_event_drain(&responder);
        spawn_event_drain(&dialer);

        let responder_addr = wait_for_addr(&responder).await;
        dialer
            .dial(responder_addr)
            .await
            .expect("dial should succeed");

        assert_eq!(
            responder.debug_pending_response_count().await,
            0,
            "nothing pending before any request is sent"
        );

        // Send a request and deliberately never answer it -- exactly what
        // happens today for `RemoteControl`/`Custom` before the
        // `crates/shared/mydia_p2p` fix (see `two_hosts_exchange_a_request` in
        // `tests/two_node_control.rs` for why `Custom` rather than `Ping`
        // exercises the real generic request/response path). Run it on its
        // own task since `send_request` blocks until a response arrives --
        // here, that means blocking until the responder's own timeout
        // writes one back.
        let send = tokio::spawn(async move {
            dialer
                .send_request(responder_id, MydiaRequest::Custom(vec![9]))
                .await
        });

        wait_until(
            || async { responder.debug_pending_response_count().await == 1 },
            std::time::Duration::from_secs(10),
            "the responder to register the pending request",
        )
        .await;

        wait_until(
            || async { responder.debug_pending_response_count().await == 0 },
            RESPONSE_TIMEOUT + std::time::Duration::from_secs(5),
            "pending_responses to be reclaimed once the response times out (T-808); before \
             the fix this entry stayed in the map for the life of the process",
        )
        .await;

        // The fix must not break the existing timeout-error response.
        let response = send
            .await
            .expect("send task panicked")
            .expect("send_request itself should not error");
        assert!(
            matches!(response, MydiaResponse::Error(_)),
            "expected a timeout Error response, got {response:?}"
        );
    }

    /// A host app that stops draining its events must not stop its core
    /// answering `Ping`. The client's stall probe reads an unanswered ping as
    /// a dead path and closes the connection, so a serve loop that waited on
    /// the shared event channel would turn a busy host into dropped clients.
    ///
    /// The responder is drained only until it reports the connection, then
    /// left alone. Requests nobody answers fill its 100-item event channel,
    /// then this connection's queue, until the core starts refusing them with
    /// `server_busy`. A `Ping` sent after that must still come straight back.
    /// Before the fix, the serve loop stopped accepting streams as soon as
    /// the event channel was full, so the requests below went unanswered.
    #[tokio::test(flavor = "multi_thread")]
    async fn ping_is_answered_while_the_host_app_is_not_draining_events() {
        let (responder, responder_id) = Host::new_offline(test_config());
        let (dialer, _dialer_id) = Host::new_offline(test_config());
        spawn_event_drain(&dialer);

        // `Connected` is sent before the connection's serve loop is spawned,
        // so the responder has to be drained at least that far.
        let event_rx = responder.event_rx.clone();
        let drained_until_connected = tokio::spawn(async move {
            let mut rx = event_rx.lock().await;
            while let Some(event) = rx.recv().await {
                if matches!(event, Event::Connected { .. }) {
                    return;
                }
            }
        });

        let responder_addr = wait_for_addr(&responder).await;
        dialer
            .dial(responder_addr)
            .await
            .expect("dial should succeed");
        tokio::time::timeout(std::time::Duration::from_secs(10), drained_until_connected)
            .await
            .expect("the responder to report the connection")
            .expect("drain task panicked");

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
                let response = tokio::time::timeout(std::time::Duration::from_secs(5), task)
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
            std::time::Duration::from_secs(1),
            dialer.send_request(responder_id, MydiaRequest::Ping),
        )
        .await
        .expect("the Ping went unanswered while the host app was not draining")
        .expect("send_request itself should not error");
        assert_eq!(pong, MydiaResponse::Pong);
    }

    #[tokio::test]
    async fn stall_probe_returns_a_fast_answer_without_probing() {
        let probed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let p = probed.clone();
        let result = await_with_stall_probe(
            async { Ok::<_, String>(7) },
            move || {
                p.store(true, Ordering::SeqCst);
                async { Ok(()) }
            },
            std::time::Duration::from_millis(50),
            std::time::Duration::from_millis(50),
        )
        .await;
        assert_eq!(result, StallOutcome::Finished(Ok(7)));
        assert!(!probed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn stall_probe_keeps_waiting_when_the_probe_answers() {
        let result = await_with_stall_probe(
            async {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                Ok::<_, String>(7)
            },
            || async { Ok(()) },
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(20),
        )
        .await;
        assert_eq!(result, StallOutcome::Finished(Ok(7)));
    }

    #[tokio::test]
    async fn stall_probe_reports_stalled_when_the_probe_times_out() {
        let result = await_with_stall_probe(
            std::future::pending::<Result<i32, String>>(),
            std::future::pending::<Result<(), String>>,
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(20),
        )
        .await;
        assert_eq!(result, StallOutcome::Stalled);
    }

    #[tokio::test]
    async fn stall_probe_reports_stalled_when_the_probe_errors() {
        let result = await_with_stall_probe(
            std::future::pending::<Result<i32, String>>(),
            || async { Err("connection lost".to_string()) },
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(20),
        )
        .await;
        assert_eq!(result, StallOutcome::Stalled);
    }

    #[tokio::test]
    async fn stall_probe_probes_again_and_catches_a_path_that_dies_later() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let result = await_with_stall_probe(
            std::future::pending::<Result<i32, String>>(),
            move || {
                let n = c.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n < 2 {
                        Ok(())
                    } else {
                        Err("connection lost".to_string())
                    }
                }
            },
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(20),
        )
        .await;
        assert_eq!(result, StallOutcome::Stalled);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn stall_probe_returns_the_request_if_it_lands_while_probing() {
        let result = await_with_stall_probe(
            async {
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                Ok::<_, String>(7)
            },
            std::future::pending::<Result<(), String>>,
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(200),
        )
        .await;
        assert_eq!(result, StallOutcome::Finished(Ok(7)));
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
        assert_eq!(dialer.debug_connection_count(&responder_id).await, 1);
    }

    /// A request issued right after a connection closed must not pick the dead
    /// connection while it is still in the map awaiting its prune: it dials a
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
        assert!(dialer.debug_close_connection(&responder_id).await);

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
        assert_eq!(dialer.debug_connection_count(&responder_id).await, 1);

        let request = MydiaRequest::RemoteControl(RemoteControlRequest::GetState);
        let result = dialer.send_request(responder_id.clone(), request).await;
        assert_eq!(result, Err("control request timed out".to_string()));

        wait_until(
            || async { dialer.debug_connection_count(&responder_id).await == 0 },
            std::time::Duration::from_secs(10),
            "the unanswered connection to be pruned, so the next request dials a fresh one",
        )
        .await;
    }

    /// Review fix for the T-809 PR: `run_event_loop`'s `else => false` arm
    /// could only fire if `endpoint.accept()` and `disconnect_rx.recv()`
    /// *also* resolved to a non-matching value on the very same poll as
    /// `cmd_rx.recv()` returning `None` -- and since `run_event_loop` holds
    /// `disconnect_tx` for its own entire lifetime, `disconnect_rx.recv()`
    /// never resolves to `None` while the loop is running, and
    /// `endpoint.accept()` just stays pending with no one dialing in. So
    /// dropping the last `Command` sender (what happens when `Host` is
    /// dropped) never reached `else`, and `run_event_loop` spun forever on
    /// the other two pending branches instead of calling
    /// `endpoint.close().await` and returning.
    ///
    /// This is exercised as a black box, without any test-only hook into
    /// `run_event_loop`: dropping `Host` can only free the UDP port its
    /// endpoint is bound to once the task that owns that endpoint actually
    /// returns. Before the fix, the task never returns, so the port stays
    /// bound forever and the `wait_until` below times out. After the fix,
    /// `cmd_rx.recv()` returning `None` ends the loop directly, the
    /// function returns, `endpoint` (and the OS socket under it) drops, and
    /// the port becomes bindable again.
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
            std::time::Duration::from_secs(10),
            "the endpoint's UDP port to be released after the Host was dropped -- before the \
             fix, run_event_loop never observed cmd_rx closing on its own and looped forever \
             without ever calling endpoint.close()",
        )
        .await;
    }

    /// A command can wait on a peer for as long as the peer likes; an HLS
    /// write to a client that stopped reading is the real case. Shutdown must
    /// not queue behind it, because the server's `terminate/2` waits on
    /// `Host::shutdown`. Before the shutdown signal the loop never read the
    /// `Shutdown` sitting behind the stalled command, and the timeout fired.
    #[tokio::test(flavor = "multi_thread")]
    async fn shutdown_does_not_wait_for_a_command_that_never_finishes() {
        let port = free_udp_port();

        let (host, _host_id) = Host::new_offline(HostConfig {
            bind_port: Some(port),
            ..test_config()
        });
        spawn_event_drain(&host);
        wait_for_addr(&host).await;

        host.debug_stall().await;

        tokio::time::timeout(std::time::Duration::from_secs(5), host.shutdown())
            .await
            .expect("shutdown waited for the stalled command");

        wait_until(
            || async { std::net::UdpSocket::bind(("0.0.0.0", port)).is_ok() },
            std::time::Duration::from_secs(10),
            "the endpoint's UDP port to be released after shutdown returned",
        )
        .await;
    }

    /// Poll `check` until it returns true or `timeout` elapses, panicking
    /// with `what` on timeout. `Host`'s state changes (a connection closing,
    /// a map being pruned) happen inside its own event loop task, so tests
    /// observe them asynchronously rather than immediately after issuing a
    /// command.
    /// Like `spawn_event_drain`, but keeps a count of the `Disconnected`
    /// events seen for `peer_id`. It must still drain everything else for the
    /// reason spelled out on `spawn_event_drain`.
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
    /// caught it opening eight inside 100ms), and `connected_peers` is keyed by
    /// `peer_id`, so a second connection replaces the first in the map while
    /// the first's `handle_connection` task keeps running. When that stale
    /// connection eventually died, it announced `Disconnected` for a peer that
    /// was still connected and still serving requests on the newer one. The
    /// `stable_id` guard added for T-809 kept the *map* honest but the event
    /// went out anyway, so every consumer downstream believed it.
    ///
    /// Two clients share one secret key here, which is what makes both
    /// connections land under a single `peer_id` on the server.
    ///
    /// The key is random per run. It used to be the fixed `[7u8; 32]`, and
    /// these hosts register with the public relay and publish to discovery,
    /// so every concurrent CI job and local run claimed the same node ID.
    /// `tests/on_demand_dial.rs` also used those bytes for a peer that must be
    /// unreachable, and twice connected to one of these clients instead. The
    /// second client also waits until the first is connected, so two hosts
    /// under one identity never race to register with the relay while the
    /// first dial is in flight (it timed out once, 2026-09-13).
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
            || async { server.get_network_stats().await.connected_peers == 1 },
            std::time::Duration::from_secs(10),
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

        // `dial` returns once the *client* has connected; the server inserts
        // the connection later, on its own event loop. Waiting for the server
        // to hold both is what makes the assertions below mean anything: drop
        // `client_one` too early and the server may still have only one
        // connection, so the silence proves nothing. `connected_peers` counts
        // peers, so it stays 1 throughout and cannot answer this.
        wait_until(
            || async { server.debug_connection_count(&client_id).await == 2 },
            std::time::Duration::from_secs(10),
            "the server to hold both connections for the peer",
        )
        .await;

        // Both connections are now live under one `peer_id`. Dropping the
        // first closes its connection; the server's task for it wakes up and
        // reports the close.
        drop(client_one);

        // The peer is still there on the surviving connection, so the count
        // must stay at 1 and nothing may be announced. Before the fix the
        // stale close emitted `Disconnected` here.
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        assert_eq!(
            disconnects.load(Ordering::SeqCst),
            0,
            "a stale connection closing must not report the peer gone while it \
             is still connected on another"
        );
        assert_eq!(
            server.get_network_stats().await.connected_peers,
            1,
            "the surviving connection should still be counted"
        );

        // And the announcement must still happen when the peer really does
        // leave, otherwise the assertion above would pass on a broken event
        // path just as happily.
        drop(client_two);
        wait_until(
            || async { disconnects.load(Ordering::SeqCst) == 1 },
            std::time::Duration::from_secs(30),
            "the peer's last connection closing to report it disconnected",
        )
        .await;
    }

    /// The same guarantee in the other ordering: the peer's *newest*
    /// connection closes first while an older one is still live.
    ///
    /// This is the case the original `stable_id` guard could not see. With one
    /// connection slot per peer, the newest connection was the one in the map,
    /// so its close matched, the entry was removed, and the peer was announced
    /// gone while it was still connected on the older one. Which of the two
    /// orderings happened decided whether the bug fired, which is why the map
    /// now holds every live connection per peer instead of only the newest.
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
            || async { server.get_network_stats().await.connected_peers == 1 },
            std::time::Duration::from_secs(10),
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
            || async { server.debug_connection_count(&client_id).await == 2 },
            std::time::Duration::from_secs(10),
            "the server to hold both connections for the peer",
        )
        .await;

        // Drop the *second* client, whose connection is the newest and was the
        // one the old single-slot map held.
        drop(client_two);

        wait_until(
            || async { server.debug_connection_count(&client_id).await == 1 },
            std::time::Duration::from_secs(30),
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
            server.get_network_stats().await.connected_peers,
            1,
            "the peer should still be counted on its remaining connection"
        );
    }

    async fn wait_until<F, Fut>(mut check: F, timeout: std::time::Duration, what: &str)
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
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}

#[cfg(test)]
mod relay_map_tests {
    use super::*;

    #[test]
    fn empty_relay_urls_leaves_the_default_mode() {
        let config = HostConfig::default();
        assert!(config.relay_urls.is_empty());
        assert!(build_relay_mode(&config).is_none());
    }

    #[test]
    fn configured_relays_come_first_then_n0_defaults() {
        let config = HostConfig {
            relay_urls: vec![
                "https://relay-one.example.test".to_string(),
                "https://relay-two.example.test".to_string(),
            ],
            ..Default::default()
        };

        let RelayMode::Custom(map) = build_relay_mode(&config).expect("custom mode") else {
            panic!("expected a custom relay mode");
        };

        // Two configured plus n0's four production relays.
        assert_eq!(map.len(), 6);
        assert!(map.contains(&"https://relay-one.example.test".parse().unwrap()));
        assert!(map.contains(&"https://relay-two.example.test".parse().unwrap()));
    }

    #[test]
    fn unparseable_entries_are_dropped_without_losing_the_rest() {
        let config = HostConfig {
            relay_urls: vec![
                "not a url at all".to_string(),
                "https://relay-one.example.test".to_string(),
            ],
            ..Default::default()
        };

        let RelayMode::Custom(map) = build_relay_mode(&config).expect("custom mode") else {
            panic!("expected a custom relay mode");
        };

        // One surviving configured relay plus n0's four production relays.
        assert_eq!(map.len(), 5);
        assert!(map.contains(&"https://relay-one.example.test".parse().unwrap()));
    }

    /// The fallbacks must stay in step with what a node gets when no custom
    /// relay is configured. Asserting the count alone would not catch a swap,
    /// and hardcoding hostnames would break on an n0 rollout, so compare
    /// against iroh's own preset: every relay it would have used must still be
    /// reachable through ours.
    #[test]
    fn the_fallbacks_are_every_relay_in_iroh_s_own_preset() {
        let config = HostConfig {
            relay_urls: vec!["https://relay-one.example.test".to_string()],
            ..Default::default()
        };

        let RelayMode::Custom(map) = build_relay_mode(&config).expect("custom mode") else {
            panic!("expected a custom relay mode");
        };

        let preset = default_relays::default_relay_map();
        let preset_urls: Vec<RelayUrl> = preset.urls();

        assert!(
            !preset_urls.is_empty(),
            "iroh's preset should not be empty; the rest of this test proves nothing if it is"
        );

        for url in preset_urls {
            assert!(
                map.contains(&url),
                "custom relay map is missing {url}, which iroh's own preset includes"
            );
        }
    }

    #[test]
    fn all_entries_unparseable_falls_back_to_the_default_mode() {
        let config = HostConfig {
            relay_urls: vec!["not a url at all".to_string()],
            ..Default::default()
        };

        // An empty custom map is invalid: Endpoint requires at least one relay.
        // Falling back to the preset is the only safe answer.
        assert!(build_relay_mode(&config).is_none());
    }
}

#[cfg(test)]
#[cfg(feature = "host")]
mod stray_packet_tests {
    use super::*;
    use iroh::endpoint::TransportError;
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

    /// Pins the reason text of the error against the iroh version in use.
    #[tokio::test]
    async fn a_packet_no_client_sent_is_a_stray() {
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
        let incoming = tokio::time::timeout(Duration::from_secs(10), endpoint.accept())
            .await
            .expect("a packet reaches accept")
            .expect("the endpoint is open");
        let error = incoming.accept().expect_err("it does not decrypt");
        assert!(is_stray_packet(&error), "{error:?}");
        endpoint.close().await;
    }

    #[test]
    fn failures_of_real_peers_are_not_strays() {
        for error in [
            ConnectionError::TimedOut,
            ConnectionError::Reset,
            ConnectionError::CidsExhausted,
            ConnectionError::VersionMismatch,
            TransportError::new(
                TransportErrorCode::PROTOCOL_VIOLATION,
                "invalid destination CID length".to_owned(),
            )
            .into(),
            TransportError::new(
                TransportErrorCode::CONNECTION_REFUSED,
                "authentication failed".to_owned(),
            )
            .into(),
        ] {
            assert!(!is_stray_packet(&error), "{error:?}");
        }
    }
}
