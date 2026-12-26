//! Dispatches a peer's request to pairing, GraphQL or HLS, and writes the
//! answer through the host ([`P2pHandler`]).

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt as _;
use mydia_http::AppState;
use mydia_library::storage::Source;
use mydia_p2p_core::{
    HLS_PEER_STOPPED, HlsRequest, HlsResponder, HlsResponseHeader, MydiaRequest, MydiaResponse,
};

use crate::host::{OPAQUE_FAILURE, P2pHandler, Peer};
use crate::pairing::Pairing;

/// The core's answer to a request type the host does not serve.
pub const UNSUPPORTED_REQUEST: &str = "unsupported_request_type";

/// What one request is answered with.
#[derive(Debug, Clone, PartialEq)]
pub enum P2pReply {
    /// A single response (`Host::send_response`).
    Response(MydiaResponse),
    /// A header, then the body, on the request's stream.
    Stream(HlsReply),
}

/// An HLS stream's answer: its header (statuses as over HTTP), then its
/// body.
#[derive(Debug, Clone, PartialEq)]
pub struct HlsReply {
    pub header: HlsResponseHeader,
    pub body: HlsBody,
}

/// The bytes after an [`HlsReply`]'s header.
#[derive(Debug, Clone)]
pub enum HlsBody {
    /// Sent as one chunk (an error message).
    Bytes(Vec<u8>),
    /// `length` bytes of the file at `path` from `offset`, read by the core
    /// (`stream_file_range`).
    File {
        path: PathBuf,
        offset: u64,
        length: u64,
    },
    /// `length` bytes of a storage `source` from `offset`, read through the
    /// storage backend and pushed in chunks (`StorageStream.stream/4`).
    Storage {
        source: Source,
        offset: u64,
        length: u64,
    },
}

impl PartialEq for HlsBody {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bytes(a), Self::Bytes(b)) => a == b,
            (
                Self::File {
                    path: a_path,
                    offset: a_offset,
                    length: a_length,
                },
                Self::File {
                    path: b_path,
                    offset: b_offset,
                    length: b_length,
                },
            ) => a_path == b_path && a_offset == b_offset && a_length == b_length,
            (
                Self::Storage {
                    source: a_source,
                    offset: a_offset,
                    length: a_length,
                },
                Self::Storage {
                    source: b_source,
                    offset: b_offset,
                    length: b_length,
                },
            ) => a_source.path == b_source.path && a_offset == b_offset && a_length == b_length,
            _ => false,
        }
    }
}

/// Answers peer requests for the running server. Installed on the host by
/// the feature's `start`.
pub struct RequestHandler {
    state: AppState,
}

impl RequestHandler {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    /// The answer to `request` from `peer`. `Ping` is answered by the host
    /// itself; `ReadMedia` and every request type this server does not
    /// serve get [`UNSUPPORTED_REQUEST`].
    pub async fn handle(&self, request: MydiaRequest, peer: &Peer) -> P2pReply {
        let response = match request {
            MydiaRequest::Ping => MydiaResponse::Pong,
            MydiaRequest::Pairing(req) => {
                tracing::info!("P2P Request: Pairing from {}", req.device_name);
                if let Some(pairing) = Pairing::from_state(&self.state) {
                    MydiaResponse::Pairing(
                        pairing
                            .handle(
                                &req.claim_code,
                                &req.device_name,
                                Some(&req.device_type),
                                req.device_os.as_deref(),
                            )
                            .await,
                    )
                } else {
                    tracing::error!("P2P pairing: the pairing service is not registered");
                    MydiaResponse::Error(OPAQUE_FAILURE.to_owned())
                }
            }
            MydiaRequest::GraphQL(req) => {
                MydiaResponse::GraphQL(super::graphql::respond(&self.state, req, peer).await)
            }
            MydiaRequest::HlsStream(req) => {
                return P2pReply::Stream(super::hls::respond(&self.state, &req).await);
            }
            MydiaRequest::ReadMedia(_)
            | MydiaRequest::Custom(_)
            | MydiaRequest::RemoteControl(_)
            | MydiaRequest::PeerSync(_)
            | MydiaRequest::PeerFiles(_) => {
                tracing::debug!("P2P: Unknown request type received");
                MydiaResponse::Error(UNSUPPORTED_REQUEST.to_owned())
            }
        };
        P2pReply::Response(response)
    }
}

#[async_trait]
impl P2pHandler for RequestHandler {
    async fn request(&self, peer: &Peer, request: MydiaRequest) -> MydiaResponse {
        match self.handle(request, peer).await {
            P2pReply::Response(response) => response,
            // The core delivers HLS requests as streams, never here.
            P2pReply::Stream(_) => MydiaResponse::Error(UNSUPPORTED_REQUEST.to_owned()),
        }
    }

    async fn hls(
        &self,
        _peer: &Peer,
        request: HlsRequest,
        stream_id: String,
        responder: HlsResponder,
    ) {
        tracing::debug!(
            "P2P Request: HLS stream session={} path={}",
            request.session_id,
            request.path
        );
        let reply = super::hls::respond(&self.state, &request).await;
        write(&responder, stream_id, reply).await;
    }
}

/// Writes an HLS reply onto a stream: the core's [`HlsResponder`] in
/// production, a recorder in tests.
#[async_trait]
pub(crate) trait HlsSink: Send + Sync {
    async fn send_header(&self, stream_id: String, header: HlsResponseHeader)
    -> Result<(), String>;
    async fn send_chunk(&self, stream_id: String, data: Vec<u8>) -> Result<(), String>;
    async fn stream_file_range(
        &self,
        stream_id: String,
        file_path: String,
        offset: u64,
        length: u64,
    ) -> Result<(), String>;
    async fn finish(&self, stream_id: String) -> Result<(), String>;
    async fn abort(&self, stream_id: String) -> Result<(), String>;
}

#[async_trait]
impl HlsSink for HlsResponder {
    async fn send_header(
        &self,
        stream_id: String,
        header: HlsResponseHeader,
    ) -> Result<(), String> {
        HlsResponder::send_header(self, stream_id, header).await
    }

    async fn send_chunk(&self, stream_id: String, data: Vec<u8>) -> Result<(), String> {
        HlsResponder::send_chunk(self, stream_id, data).await
    }

    async fn stream_file_range(
        &self,
        stream_id: String,
        file_path: String,
        offset: u64,
        length: u64,
    ) -> Result<(), String> {
        HlsResponder::stream_file_range(self, stream_id, file_path, offset, length).await
    }

    async fn finish(&self, stream_id: String) -> Result<(), String> {
        HlsResponder::finish(self, stream_id).await
    }

    async fn abort(&self, stream_id: String) -> Result<(), String> {
        HlsResponder::abort(self, stream_id).await
    }
}

/// Writes `reply` on the stream: the header, then the body, then the end
/// (the core ends a file range itself). A peer that went away is logged,
/// never an error. One that does not read is given up on: a short answer,
/// which is all a peer without a valid token gets, within
/// [`SHORT_REPLY_TIMEOUT`], and a stream's header within [`HEADER_TIMEOUT`].
pub(crate) async fn write(sink: &dyn HlsSink, stream_id: String, reply: HlsReply) {
    if matches!(reply.body, HlsBody::Bytes(_)) {
        let sent = tokio::time::timeout(
            SHORT_REPLY_TIMEOUT,
            write_reply(sink, stream_id.clone(), reply),
        );
        if sent.await.is_err() {
            give_up(sink, stream_id).await;
        }
    } else {
        write_reply(sink, stream_id, reply).await;
    }
}

/// How long a whole short reply (an error) may take to be read.
const SHORT_REPLY_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a stream's header may take to be read. Longer: another stream the
/// player has paused can hold up the connection.
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);

/// Resets a stream its peer does not read, without waiting on the peer again.
async fn give_up(sink: &dyn HlsSink, stream_id: String) {
    tracing::debug!("The peer does not read its HLS stream, giving up on it");
    let _ = tokio::time::timeout(Duration::from_secs(1), sink.abort(stream_id)).await;
}

async fn write_reply(sink: &dyn HlsSink, stream_id: String, reply: HlsReply) {
    let header = sink.send_header(stream_id.clone(), reply.header);
    match tokio::time::timeout(HEADER_TIMEOUT, header).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::debug!("Failed to send HLS header: {error}");
            return;
        }
        Err(_) => return give_up(sink, stream_id).await,
    }
    let result = match reply.body {
        HlsBody::Bytes(bytes) => {
            let sent = if bytes.is_empty() {
                Ok(())
            } else {
                sink.send_chunk(stream_id.clone(), bytes).await
            };
            match sent {
                Ok(()) => sink.finish(stream_id).await,
                Err(error) => Err(error),
            }
        }
        HlsBody::File {
            path,
            offset,
            length,
        } => {
            sink.stream_file_range(
                stream_id,
                path.to_string_lossy().into_owned(),
                offset,
                length,
            )
            .await
        }
        HlsBody::Storage {
            source,
            offset,
            length,
        } => {
            if let Err(reason) =
                stream_storage(sink, stream_id.clone(), &source, offset, length).await
            {
                if let Err(error) = sink.abort(stream_id).await {
                    tracing::debug!("Failed to abort HLS stream: {error}");
                }
                if reason.starts_with(HLS_PEER_STOPPED) {
                    tracing::debug!("Player stopped reading the storage: {reason}");
                } else {
                    tracing::error!("Failed to stream storage: {reason}");
                }
            }
            return;
        }
    };
    match result {
        Ok(()) => {}
        Err(reason) if reason.starts_with(HLS_PEER_STOPPED) => {
            tracing::debug!("Player stopped reading the stream: {reason}");
        }
        Err(reason) => tracing::error!("Failed to stream: {reason}"),
    }
}

/// Pushes a storage object's byte range in chunks, then finishes the
/// stream. An empty range sends the body and finishes without reading.
async fn stream_storage(
    sink: &dyn HlsSink,
    stream_id: String,
    source: &Source,
    offset: u64,
    length: u64,
) -> Result<(), String> {
    if length > 0 {
        let mut stream = source
            .stream_range(offset, length)
            .await
            .map_err(|error| error.message)?;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| error.message)?;
            sink.send_chunk(stream_id.clone(), chunk.to_vec()).await?;
        }
    }
    sink.finish(stream_id).await
}
