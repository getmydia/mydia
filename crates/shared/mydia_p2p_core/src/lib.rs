//! `mydia_p2p_core` - Iroh-based P2P networking for Mydia
//!
//! A [`Host`] is one iroh endpoint and the Mydia protocol on it. iroh does the
//! networking: its `Router` accepts connections, it picks relays and paths,
//! and it knows the endpoint's address and relay status, which are read from
//! it when asked for and never copied. What this crate adds is the protocol
//! (the types below, one request per stream) and, per peer, which
//! connection to use.
//!
//! - `host`: the endpoint's life, and the one way to connect to a peer
//! - `peers`: live connections, and the events their changes cause
//! - `serve`: answering a peer's streams
//! - `request`, `hls`: sending requests, and media streams on both ends

mod hls;
mod host;
mod logging;
#[cfg(all(test, feature = "host"))]
mod loopback_tests;
pub mod pairing_lookup;
pub mod pairing_seal;
pub mod peer_files;
pub mod peer_sync;
mod peers;
pub mod remote_control;
mod request;
pub mod runtime;
mod serve;
#[cfg(not(target_arch = "wasm32"))]
mod trace_file;

use iroh::endpoint::Connection;

pub use hls::{HlsCancel, HlsResponder, HlsStreamResponse, HLS_PEER_STOPPED};
pub use host::{Host, HostConfig, NetworkStats};
pub use logging::event_log_layer;
pub use peer_files::*;
pub use peer_sync::*;
pub use remote_control::{
    LoadContentRequest, PlaybackSnapshot, PlaybackState, RemoteControlRequest,
    RemoteControlResponse, TargetCapabilities, TrackInfo, PROTOCOL_VERSION,
};
pub use serve::Reply;

// Protocol identifier for mydia connections
pub(crate) const ALPN: &[u8] = b"/mydia/1.0.0";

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
    pub(crate) fn kind(&self) -> &'static str {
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
    /// Always empty: no player uses it. Kept for the players already installed.
    #[serde(default)]
    pub direct_urls: Vec<String>,
}

/// Events emitted by the Host
#[derive(Debug)]
pub enum Event {
    Connected {
        peer_id: String,
        connection_type: PeerConnectionType,
    },
    /// The peer's last connection closed.
    Disconnected(String),
    /// A request to answer through `reply`.
    RequestReceived {
        peer: String,
        /// How the connection it came on reaches the peer right now.
        connection_type: PeerConnectionType,
        request: MydiaRequest,
        reply: Reply,
    },
    /// An HLS request, answered as a stream through `responder`.
    HlsStreamRequest {
        peer: String,
        /// How the connection it came on reaches the peer right now.
        connection_type: PeerConnectionType,
        request: HlsRequest,
        responder: HlsResponder,
    },
    /// Connection type changed (e.g. relay -> direct after hole-punching)
    ConnectionTypeChanged {
        peer_id: String,
        connection_type: PeerConnectionType,
    },
    /// The endpoint has a home relay. Sent each time the connection to it comes
    /// back, too.
    RelayConnected,
    /// The connection to the home relay was lost. iroh keeps reconnecting.
    RelayDisconnected,
    /// The endpoint is up: it has a home relay, or none answered in time.
    Ready { node_addr: String },
    /// The address peers reach this endpoint at changed after `Ready`: another
    /// network, another home relay, or a newly learned direct address.
    AddressChanged { node_addr: String },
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

/// How a connection reaches its peer: over the path iroh has selected.
///
/// iroh keeps the relay path open as a backup beside a direct one, so which
/// paths are open says nothing about which one carries the traffic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PeerConnectionType {
    /// Direct peer-to-peer connection
    Direct,
    /// Connection via relay server
    Relay,
    /// No active connection, or none that has selected a path
    #[default]
    None,
}

impl PeerConnectionType {
    /// The type of `conn`'s selected path. A connection so new that none is
    /// selected yet has the type of the path it was made over.
    pub fn from_connection(conn: &Connection) -> Self {
        let paths = conn.paths();
        let path = paths
            .iter()
            .find(iroh::endpoint::Path::is_selected)
            .or_else(|| paths.iter().next());
        match path {
            Some(path) if path.is_relay() => PeerConnectionType::Relay,
            Some(path) if path.is_ip() => PeerConnectionType::Direct,
            _ => PeerConnectionType::None,
        }
    }

    /// Return a string representation of the connection type
    pub fn as_str(&self) -> &'static str {
        match self {
            PeerConnectionType::Direct => "direct",
            PeerConnectionType::Relay => "relay",
            PeerConnectionType::None => "none",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
