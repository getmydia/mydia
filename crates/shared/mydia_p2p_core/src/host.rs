//! The endpoint's life, and the one way to connect to a peer.

use iroh::{
    address_lookup::memory::MemoryLookup,
    defaults::prod::default_relay_map,
    endpoint::{presets, Connection},
    Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey,
    Watcher as _,
};
use iroh_relay::RelayQuicConfig;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};

use crate::{
    hls::do_send_hls_request,
    logging,
    pairing_lookup::{LookupError, PairingLookup},
    pairing_seal::ClaimPayload,
    peers::{ConnectionId, Peers},
    request::send_request_on,
    runtime, Event, HlsRequest, HlsStreamResponse, MydiaRequest, MydiaResponse, PeerConnectionType,
    ALPN,
};

/// How long the endpoint waits for a home relay before `Ready` goes out
/// without one.
const RELAY_WAIT: Duration = Duration::from_secs(30);

/// How long a connect made for a request may run before it is abandoned.
///
/// Bounds the core only. A controller's probe keeps its own, shorter budget
/// and lists a device as offline well before this expires. iroh's own connect
/// timeout is 30 seconds, which this deliberately shortens.
const ON_DEMAND_DIAL_TIMEOUT: Duration = Duration::from_secs(10);

/// What a call on a host that is not running answers.
const NOT_RUNNING: &str = "send_failed";

/// Network statistics
#[derive(Debug, Clone, Default)]
pub struct NetworkStats {
    pub connected_peers: usize,
    /// Whether the home relay is connected right now.
    pub relay_connected: bool,
    /// The home relay, connected or not. None before iroh has picked one.
    pub relay_url: Option<String>,
    /// How the most recent connection to any peer reaches it.
    pub peer_connection_type: PeerConnectionType,
}

/// Configuration for the Host
#[derive(Clone, Default)]
pub struct HostConfig {
    /// Custom relay URLs for NAT traversal, added to iroh's default ones. iroh
    /// uses whichever answers fastest; the order means nothing. Empty means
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

/// The peer named by either a bare node ID or an `EndpointAddr` JSON. The JSON
/// also says where to reach it.
fn parse_peer(peer: &str) -> Result<EndpointAddr, String> {
    if peer.starts_with('{') {
        endpoint_addr_from_json(peer)
    } else {
        peer.parse::<EndpointId>()
            .map(EndpointAddr::new)
            .map_err(|e| format!("invalid node ID: {e}"))
    }
}

/// Build the relay mode for a config, or None to leave iroh's preset alone.
///
/// iroh's own relays stay in the map as fallbacks, so losing a Mydia relay
/// degrades to a slower path rather than taking remote access down.
fn build_relay_mode(config: &HostConfig) -> Option<RelayMode> {
    let configured: RelayMap = config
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
    configured.extend(&default_relay_map());
    Some(RelayMode::Custom(configured))
}

/// How a host's endpoint treats relays. Every real host uses `PRODUCTION`;
/// the other shapes exist only for tests.
#[derive(Clone, Copy)]
struct RelaySetup {
    disabled: bool,
    online_wait: Duration,
}

impl RelaySetup {
    const PRODUCTION: Self = Self {
        disabled: false,
        online_wait: RELAY_WAIT,
    };
}

/// Where a host is in its life. The endpoint lives in here, so a host that
/// stopped cannot be used by mistake.
enum Phase {
    /// The endpoint is not bound yet.
    Starting,
    /// Dials and requests work. `ready` once the relay wait is over, which is
    /// when the address is worth publishing.
    Running { node: Arc<Node>, ready: bool },
    /// Shut down, or the endpoint could not be bound.
    Stopped,
}

/// An event on its way to the app, and who to tell once it is there.
struct Announcement {
    event: Event,
    delivered: Option<oneshot::Sender<()>>,
}

/// A connect under way. Everyone who wants the peer waits on the same one.
struct Dial {
    /// Whether it was given addresses, rather than left to look them up.
    with_addrs: bool,
    outcome: watch::Receiver<Option<Result<Connection, String>>>,
}

/// A running endpoint and what this crate keeps beside it.
pub(crate) struct Node {
    endpoint: Endpoint,
    /// Addresses learned out of band, answered to iroh's own lookups.
    address_hints: MemoryLookup,
    /// Where pairing codes are published and looked up. `None` on a host that
    /// stays off public servers.
    pairing_lookup: Option<PairingLookup>,
    peers: Mutex<Peers<Connection>>,
    dials: Mutex<HashMap<EndpointId, Dial>>,
    /// The app's event channel, for requests: bounded, so a slow app is felt.
    pub(crate) events: mpsc::Sender<Event>,
    /// Everything else for the app. Unbounded so that saying what happened
    /// never waits, and sent under the lock of the state it describes so that
    /// the app hears it in order.
    announcements: mpsc::UnboundedSender<Announcement>,
    /// How many connects were started, for the tests that count them.
    dials_started: std::sync::atomic::AtomicU64,
    /// How many incoming handshakes were begun, for the test that stalls one.
    #[cfg(feature = "host")]
    pub(crate) handshakes_started: std::sync::atomic::AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Node {
    fn announce(&self, event: Event) {
        let _ = self.announcements.send(Announcement {
            event,
            delivered: None,
        });
    }

    /// Change the peer table, and announce what the change amounts to.
    pub(crate) fn update_peers(
        &self,
        change: impl FnOnce(&mut Peers<Connection>) -> Option<Event>,
    ) {
        let mut peers = lock(&self.peers);
        if let Some(event) = change(&mut peers) {
            if let Event::ConnectionTypeChanged {
                peer_id,
                connection_type,
            } = &event
            {
                tracing::info!("Connection type of {peer_id} is now {connection_type:?}");
            }
            self.announce(event);
        }
    }

    /// Add a new connection to the peer table. `told` fires once the app has
    /// been handed its `Connected`.
    pub(crate) fn insert_peer(&self, conn: &Connection, told: oneshot::Sender<()>) -> ConnectionId {
        let mut peers = lock(&self.peers);
        let (id, event) = peers.insert(conn.remote_id(), conn.clone());
        let _ = self.announcements.send(Announcement {
            event,
            delivered: Some(told),
        });
        id
    }

    /// A connection to `addr`'s peer: the open one, the one being made, or a
    /// new one.
    ///
    /// `limit` bounds a new connect; `None` leaves iroh's own 30 s.
    async fn connect(
        self: &Arc<Self>,
        addr: EndpointAddr,
        limit: Option<Duration>,
    ) -> Result<Connection, String> {
        let peer = addr.id;
        let mut outcome = {
            // Held across both lookups: a finished connect leaves `dials` only
            // after its connection is in `peers`.
            let mut dials = lock(&self.dials);
            if let Some(conn) = lock(&self.peers).current(peer) {
                return Ok(conn);
            }
            match dials.get(&peer) {
                Some(dial) if dial.with_addrs || addr.is_empty() => dial.outcome.clone(),
                // None under way, or only one that has to look the peer up:
                // that can take long or fail, where this address would not.
                // iroh shares what it knows of a peer between connects, so the
                // one already waiting gets there with this one.
                _ => {
                    let dial = self.start_dial(addr, limit);
                    let outcome = dial.outcome.clone();
                    dials.insert(peer, dial);
                    outcome
                }
            }
        };
        let result = match outcome.wait_for(Option::is_some).await {
            Ok(result) => result.clone(),
            Err(_) => None,
        };
        match result.unwrap_or_else(|| Err("the connect was abandoned".to_string())) {
            Ok(conn) => Ok(conn),
            // The peer may have got through to us meanwhile.
            Err(e) => lock(&self.peers).current(peer).ok_or(e),
        }
    }

    fn start_dial(self: &Arc<Self>, addr: EndpointAddr, limit: Option<Duration>) -> Dial {
        self.dials_started
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let with_addrs = !addr.is_empty();
        if with_addrs {
            self.address_hints.add_endpoint_info(addr.clone());
        }
        let (tx, outcome) = watch::channel(None);
        let node = self.clone();
        let own = outcome.clone();
        runtime::spawn(async move {
            let peer = addr.id;
            let result = node.dial(addr, limit).await;
            if let Ok(conn) = &result {
                runtime::spawn(node.clone().register(conn.clone()).serve());
            }
            {
                let mut dials = lock(&node.dials);
                if dials
                    .get(&peer)
                    .is_some_and(|d| d.outcome.same_channel(&own))
                {
                    dials.remove(&peer);
                }
            }
            tx.send_replace(Some(result));
        });
        Dial {
            with_addrs,
            outcome,
        }
    }

    async fn dial(
        &self,
        addr: EndpointAddr,
        limit: Option<Duration>,
    ) -> Result<Connection, String> {
        let peer = addr.id;
        tracing::info!("Dial to {peer} started");
        let started = runtime::time::Instant::now();
        let connect = self.endpoint.connect(addr, ALPN);
        let result = match limit {
            Some(limit) => match runtime::time::timeout(limit, connect).await {
                Ok(connected) => connected.map_err(|e| e.to_string()),
                Err(_) => Err(format!("dial timed out after {}s", limit.as_secs())),
            },
            None => connect.await.map_err(|e| e.to_string()),
        };
        let elapsed_ms = started.elapsed().as_millis();
        match &result {
            Ok(conn) => tracing::info!(
                "Dial to {peer} connected in {elapsed_ms}ms ({:?})",
                PeerConnectionType::from_connection(conn)
            ),
            Err(e) => tracing::warn!("Dial to {peer} failed after {elapsed_ms}ms: {e}"),
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn connections(&self, peer: EndpointId) -> Vec<Connection> {
        lock(&self.peers).connections(peer)
    }

    fn stats(&self) -> NetworkStats {
        let relays = self.endpoint.home_relay_status().get();
        let connected = relays.iter().find(|relay| relay.is_connected());
        let peers = lock(&self.peers);
        NetworkStats {
            connected_peers: peers.len(),
            relay_connected: connected.is_some(),
            relay_url: connected
                .or(relays.first())
                .map(|relay| relay.url().to_string()),
            peer_connection_type: peers.newest_type(),
        }
    }

    fn addr_json(&self) -> String {
        endpoint_addr_to_json(&self.endpoint.addr())
    }

    /// Waits out the relay wait, then reports every change of the endpoint's
    /// address and relay connection. Never returns.
    async fn watch_endpoint(&self, phase: &watch::Sender<Phase>, online_wait: Duration) {
        tracing::info!("Waiting for relay connection...");
        if runtime::time::timeout(online_wait, self.endpoint.online())
            .await
            .is_err()
        {
            tracing::warn!("No relay connection after {online_wait:?} - continuing without relay");
        }
        phase.send_modify(|phase| {
            if let Phase::Running { ready, .. } = phase {
                *ready = true;
            }
        });

        let mut addr = self.endpoint.watch_addr();
        let mut relays = self.endpoint.home_relay_status();
        let mut last_connected = false;
        let mut last_addr = None;
        loop {
            let connected = relays
                .get()
                .iter()
                .any(iroh::endpoint::RelayStatus::is_connected);
            if connected != last_connected {
                last_connected = connected;
                if connected {
                    tracing::info!("Relay connection established");
                    self.announce(Event::RelayConnected);
                } else {
                    tracing::warn!("Relay connection lost");
                    self.announce(Event::RelayDisconnected);
                }
            }
            let current = addr.get();
            if last_addr.as_ref() != Some(&current) {
                let node_addr = endpoint_addr_to_json(&current);
                self.announce(if last_addr.is_none() {
                    Event::Ready { node_addr }
                } else {
                    Event::AddressChanged { node_addr }
                });
                last_addr = Some(current);
            }
            let watched = tokio::select! {
                changed = addr.updated() => changed.is_ok(),
                changed = relays.updated() => changed.is_ok(),
            };
            if !watched {
                // The endpoint is gone, and this task goes with it.
                std::future::pending::<()>().await;
            }
        }
    }
}

/// Moves announcements onto the app's event channel, in order.
async fn forward_announcements(
    mut announcements: mpsc::UnboundedReceiver<Announcement>,
    events: mpsc::Sender<Event>,
) {
    while let Some(Announcement { event, delivered }) = announcements.recv().await {
        if events.send(event).await.is_err() {
            return;
        }
        if let Some(delivered) = delivered {
            let _ = delivered.send(());
        }
    }
}

/// Stands in for iroh's address lookup on a host without relays: it finds
/// nobody, and takes a moment over it as a real lookup does. Without one, a dial
/// to a peer with no known address fails before a second one can join it.
#[cfg(any(test, feature = "test-introspection"))]
#[derive(Debug)]
struct NobodyFound;

#[cfg(any(test, feature = "test-introspection"))]
impl iroh::address_lookup::AddressLookup for NobodyFound {
    fn resolve(
        &self,
        _peer: EndpointId,
    ) -> Option<
        n0_future::boxed::BoxStream<
            Result<iroh::address_lookup::Item, iroh::address_lookup::Error>,
        >,
    > {
        let nothing = n0_future::time::sleep(Duration::from_millis(500));
        Some(Box::pin(futures::StreamExt::filter_map(
            futures::stream::once(nothing),
            |()| std::future::ready(None),
        )))
    }
}

async fn bind(
    secret_key: SecretKey,
    config: &HostConfig,
    relays: RelaySetup,
    events: mpsc::Sender<Event>,
) -> Result<Node, String> {
    // The N0 preset resolves peers over pkarr and DNS, and publishes this host
    // there. Without relays (tests only) it is left out: those are iroh's public
    // servers too. The hints answer first for a peer we were handed directly.
    let address_hints = MemoryLookup::new();
    let mut builder = if relays.disabled {
        Endpoint::builder(presets::Minimal)
    } else {
        Endpoint::builder(presets::N0)
    }
    .secret_key(secret_key)
    .address_lookup(address_hints.clone());

    if relays.disabled {
        builder = builder.relay_mode(RelayMode::Disabled);
        #[cfg(any(test, feature = "test-introspection"))]
        {
            builder = builder.address_lookup(NobodyFound);
        }
    } else if let Some(mode) = build_relay_mode(config) {
        builder = builder.relay_mode(mode);
    }

    // A browser owns no UDP socket, so iroh compiles the knob out there.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(port) = config.bind_port.filter(|port| *port > 0) {
        builder = builder
            .bind_addr((std::net::Ipv4Addr::UNSPECIFIED, port))
            .map_err(|e| e.to_string())?;
    }

    let endpoint = builder.bind().await.map_err(|e| e.to_string())?;
    let (announcements, queued) = mpsc::unbounded_channel();
    runtime::spawn(forward_announcements(queued, events.clone()));
    let pairing_lookup = if relays.disabled {
        None
    } else {
        Some(PairingLookup::public(&endpoint)?)
    };
    Ok(Node {
        endpoint,
        address_hints,
        pairing_lookup,
        peers: Mutex::default(),
        dials: Mutex::default(),
        events,
        announcements,
        dials_started: std::sync::atomic::AtomicU64::new(0),
        #[cfg(feature = "host")]
        handshakes_started: std::sync::atomic::AtomicU64::new(0),
    })
}

/// Runs a host from bind to close.
async fn run(
    secret_key: SecretKey,
    config: HostConfig,
    relays: RelaySetup,
    events: mpsc::Sender<Event>,
    phase: watch::Sender<Phase>,
    mut stop: watch::Receiver<bool>,
) {
    logging::init_tracing(events.clone());

    match bind(secret_key, &config, relays, events.clone()).await {
        Ok(node) => {
            tracing::info!("Iroh endpoint bound, endpoint_id: {}", node.endpoint.id());
            let node = Arc::new(node);
            #[cfg(feature = "host")]
            let router = iroh::protocol::Router::builder(node.endpoint.clone())
                .incoming_filter(crate::serve::ignore_stray_packets())
                .accept(ALPN, crate::serve::Handler::new(node.clone()))
                .spawn();
            phase.send_replace(Phase::Running {
                node: node.clone(),
                ready: false,
            });

            tokio::select! {
                // An error means the `Host` was dropped, which stops it too.
                _ = stop.wait_for(|stop| *stop) => {}
                () = node.watch_endpoint(&phase, relays.online_wait) => {}
            }

            tracing::info!("Closing the endpoint");
            #[cfg(feature = "host")]
            if let Err(e) = router.shutdown().await {
                tracing::error!("The accept loop failed: {e}");
            }
            // A no-op after the router, which has closed it.
            node.endpoint.close().await;
            lock(&node.peers).clear();
            tracing::info!("Endpoint closed");
        }
        Err(e) => tracing::error!("Failed to bind iroh endpoint: {e}"),
    }

    logging::stop_forwarding(&events);
    phase.send_replace(Phase::Stopped);
}

/// An iroh endpoint speaking the Mydia protocol. Dropping it closes the
/// endpoint in the background; [`Host::shutdown`] waits for that.
pub struct Host {
    phase: watch::Receiver<Phase>,
    stop: watch::Sender<bool>,
    /// What happens on the host. Closes once it has stopped.
    pub event_rx: Arc<tokio::sync::Mutex<mpsc::Receiver<Event>>>,
    node_id: String,
}

impl Host {
    pub fn new(config: HostConfig) -> (Self, String) {
        Self::spawn(config, RelaySetup::PRODUCTION)
    }

    /// A host whose endpoint has relays disabled, so it sits in its relay wait
    /// for the full 30s cap. Test-only: it is how a test observes what a host
    /// serves before a home relay is chosen.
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

    /// A host that never touches a relay or iroh's address lookup: both are
    /// off and the relay wait is skipped, so `Ready` follows the bind at once.
    /// Peers reach it over the direct addresses in its `EndpointAddr`.
    /// Test-only: it keeps the tests off iroh's public servers, which a
    /// sandboxed build cannot reach and where every host would otherwise sit
    /// out the full 30s wait.
    #[cfg(any(test, feature = "test-introspection"))]
    pub fn new_offline(config: HostConfig) -> (Self, String) {
        Self::spawn(
            config,
            RelaySetup {
                disabled: true,
                online_wait: Duration::ZERO,
            },
        )
    }

    fn spawn(config: HostConfig, relays: RelaySetup) -> (Self, String) {
        let secret_key = load_or_generate_keypair(&config);
        let node_id = secret_key.public().to_string();
        let (events, event_rx) = mpsc::channel(100);
        let (phase_tx, phase) = watch::channel(Phase::Starting);
        let (stop, stop_rx) = watch::channel(false);
        runtime::spawn(run(secret_key, config, relays, events, phase_tx, stop_rx));
        let host = Host {
            phase,
            stop,
            event_rx: Arc::new(tokio::sync::Mutex::new(event_rx)),
            node_id: node_id.clone(),
        };
        (host, node_id)
    }

    /// The running node, once the endpoint is bound. Does not wait for a relay:
    /// a dial names the peer's relay and iroh opens that on demand, so nothing
    /// but publishing our own address needs our home relay first. Waiting cost
    /// a player ~3s of launch time before its first request.
    pub(crate) async fn node(&self) -> Result<Arc<Node>, String> {
        let mut phase = self.phase.clone();
        let phase = phase
            .wait_for(|phase| !matches!(phase, Phase::Starting))
            .await;
        match phase.as_deref() {
            Ok(Phase::Running { node, .. }) => Ok(node.clone()),
            _ => Err(NOT_RUNNING.to_string()),
        }
    }

    /// Connect to a peer by its `EndpointAddr` JSON. Returns at once when it is
    /// connected already.
    pub async fn dial(&self, endpoint_addr_json: String) -> Result<(), String> {
        let addr = endpoint_addr_from_json(&endpoint_addr_json)?;
        let node = self.node().await?;
        match node.connect(addr, None).await {
            Ok(_) => Ok(()),
            Err(e) => Err(format!("Failed to connect: {e}")),
        }
    }

    /// Seed a peer's address so a later dial by bare node ID resolves locally.
    ///
    /// Additive: the hint sits alongside pkarr resolution rather than
    /// replacing it, and a peer with no hint still resolves through discovery.
    pub async fn add_address_hint(&self, endpoint_addr_json: String) -> Result<(), String> {
        let addr = endpoint_addr_from_json(&endpoint_addr_json)?;
        self.node().await?.address_hints.add_endpoint_info(addr);
        Ok(())
    }

    /// Publish the address `code` stands for, so that a player finds it by the
    /// code alone (see [`crate::pairing_lookup`]).
    pub async fn publish_pairing_code(
        &self,
        code: &str,
        payload: &ClaimPayload,
    ) -> Result<(), String> {
        match &self.node().await?.pairing_lookup {
            Some(lookup) => lookup.publish(code, payload).await,
            None => Err("public lookups are off".to_owned()),
        }
    }

    /// The address a server published for `code`.
    pub async fn find_pairing_code(&self, code: &str) -> Result<ClaimPayload, LookupError> {
        let node = self.node().await.map_err(LookupError::Unavailable)?;
        match &node.pairing_lookup {
            Some(lookup) => lookup.find(code).await,
            None => Err(LookupError::Unavailable(
                "public lookups are off".to_owned(),
            )),
        }
    }

    /// Publish another address peers can reach this endpoint at: `ip`, on the
    /// UDP port it is bound to. For what iroh cannot find out by itself, such
    /// as a public IP whose router forwards that port.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn add_external_ip(&self, ip: std::net::Ipv4Addr) {
        if let Ok(node) = self.node().await {
            let sockets = node.endpoint.bound_sockets();
            if let Some(socket) = sockets.iter().find(|socket| socket.is_ipv4()) {
                node.endpoint
                    .add_external_addr((ip, socket.port()).into())
                    .await;
            }
        }
    }

    /// Tell iroh the network may have changed. It notices by itself on most
    /// systems, but not on Android, and calling this for nothing does no harm.
    pub async fn network_change(&self) {
        if let Ok(node) = self.node().await {
            node.endpoint.network_change().await;
        }
    }

    /// This node's address as JSON for sharing, once the relay wait is over: it
    /// is what a server publishes, so it has to carry our relay. Empty when the
    /// host has stopped.
    pub async fn get_node_addr(&self) -> String {
        let mut phase = self.phase.clone();
        let _ = phase
            .wait_for(|phase| matches!(phase, Phase::Running { ready: true, .. } | Phase::Stopped))
            .await;
        self.current_node_addr().unwrap_or_default()
    }

    /// This node's address right now, or None before it is worth sharing (see
    /// [`Host::get_node_addr`]) and after the host stopped.
    pub fn current_node_addr(&self) -> Option<String> {
        match &*self.phase.borrow() {
            Phase::Running { node, ready: true } => Some(node.addr_json()),
            _ => None,
        }
    }

    /// Send a request to a peer and wait for a response, connecting first when
    /// needed. `peer` is a node ID or an `EndpointAddr` JSON.
    ///
    /// An error starting with `dial_failed:` means the peer was never reached,
    /// so the request cannot have had an effect.
    pub async fn send_request(
        &self,
        peer: String,
        request: MydiaRequest,
    ) -> Result<MydiaResponse, String> {
        send_request_on(self.connect_for_request(&peer).await?, request).await
    }

    /// Send an HLS streaming request to a peer, connecting first when needed,
    /// as [`Host::send_request`] does. Returns once the response header is in.
    pub async fn send_hls_request(
        &self,
        peer: String,
        request: HlsRequest,
    ) -> Result<HlsStreamResponse, String> {
        do_send_hls_request(self.connect_for_request(&peer).await?, request).await
    }

    async fn connect_for_request(&self, peer: &str) -> Result<Connection, String> {
        let node = self.node().await?;
        let connected = match parse_peer(peer) {
            Ok(addr) => node.connect(addr, Some(ON_DEMAND_DIAL_TIMEOUT)).await,
            Err(e) => Err(e),
        };
        connected.map_err(|e| format!("dial_failed: {e}"))
    }

    /// Network statistics, as they are right now.
    pub fn get_network_stats(&self) -> NetworkStats {
        match &*self.phase.borrow() {
            Phase::Running { node, .. } => node.stats(),
            _ => NetworkStats::default(),
        }
    }

    /// Close the endpoint, returning once it is closed. Whatever is still in
    /// progress fails, and afterwards every call answers `send_failed`, an
    /// empty address or default stats. Calling it again returns at once.
    pub async fn shutdown(&self) {
        self.stop.send_replace(true);
        let mut phase = self.phase.clone();
        let _ = phase
            .wait_for(|phase| matches!(phase, Phase::Stopped))
            .await;
    }

    /// Get this node's ID
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    /// How many incoming handshakes this host has begun, finished or not.
    /// Test-only.
    #[cfg(all(feature = "test-introspection", feature = "host"))]
    pub fn debug_handshake_count(&self) -> u64 {
        match &*self.phase.borrow() {
            Phase::Running { node, .. } => node
                .handshakes_started
                .load(std::sync::atomic::Ordering::Relaxed),
            _ => 0,
        }
    }

    /// How many connects this host has started. Test-only.
    #[cfg(feature = "test-introspection")]
    pub fn debug_dial_count(&self) -> u64 {
        match &*self.phase.borrow() {
            Phase::Running { node, .. } => node
                .dials_started
                .load(std::sync::atomic::Ordering::Relaxed),
            _ => 0,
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
    fn configured_relays_are_added_to_the_n0_defaults() {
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

        let preset = default_relay_map();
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
