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
    /// A single response (`Reply::send`).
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

    async fn hls(&self, _peer: &Peer, request: HlsRequest, responder: HlsResponder) {
        tracing::debug!(
            "P2P Request: HLS stream session={} path={}",
            request.session_id,
            request.path
        );
        let reply = super::hls::respond(&self.state, &request).await;
        write(responder, reply).await;
    }
}

/// Writes an HLS reply onto a stream: the core's [`HlsResponder`] in
/// production, a recorder in tests. Dropped before it finished, the peer sees
/// a failed stream.
#[async_trait]
pub(crate) trait HlsSink: Send + Sized {
    async fn send_header(&mut self, header: HlsResponseHeader) -> Result<(), String>;
    async fn send_chunk(&mut self, data: &[u8]) -> Result<(), String>;
    async fn stream_file_range(
        self,
        file_path: String,
        offset: u64,
        length: u64,
    ) -> Result<(), String>;
    async fn finish(self) -> Result<(), String>;
}

#[async_trait]
impl HlsSink for HlsResponder {
    async fn send_header(&mut self, header: HlsResponseHeader) -> Result<(), String> {
        HlsResponder::send_header(self, header).await
    }

    async fn send_chunk(&mut self, data: &[u8]) -> Result<(), String> {
        HlsResponder::send_chunk(self, data).await
    }

    async fn stream_file_range(
        self,
        file_path: String,
        offset: u64,
        length: u64,
    ) -> Result<(), String> {
        HlsResponder::stream_file_range(self, file_path, offset, length).await
    }

    async fn finish(self) -> Result<(), String> {
        HlsResponder::finish(self).await
    }
}

/// Writes `reply` on the stream: the header, then the body, then the end. A
/// peer that went away is logged, never an error. One that does not read is
/// given up on, which resets the stream: a short answer, which is all a peer
/// without a valid token gets, within [`SHORT_REPLY_TIMEOUT`], and a stream's
/// header within [`HEADER_TIMEOUT`].
pub(crate) async fn write(sink: impl HlsSink, reply: HlsReply) {
    if matches!(reply.body, HlsBody::Bytes(_)) {
        let sent = tokio::time::timeout(SHORT_REPLY_TIMEOUT, write_reply(sink, reply));
        if sent.await.is_err() {
            tracing::debug!("The peer does not read its HLS stream, giving up on it");
        }
    } else {
        write_reply(sink, reply).await;
    }
}

/// How long a whole short reply (an error) may take to be read.
const SHORT_REPLY_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a stream's header may take to be read. Longer: another stream the
/// player has paused can hold up the connection.
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);

async fn write_reply(mut sink: impl HlsSink, reply: HlsReply) {
    match tokio::time::timeout(HEADER_TIMEOUT, sink.send_header(reply.header)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::debug!("Failed to send HLS header: {error}");
            return;
        }
        Err(_) => {
            tracing::debug!("The peer does not read its HLS stream, giving up on it");
            return;
        }
    }
    let result = match reply.body {
        // An empty chunk is skipped by the core.
        HlsBody::Bytes(bytes) => match sink.send_chunk(&bytes).await {
            Ok(()) => sink.finish().await,
            Err(error) => Err(error),
        },
        HlsBody::File {
            path,
            offset,
            length,
        } => {
            sink.stream_file_range(path.to_string_lossy().into_owned(), offset, length)
                .await
        }
        HlsBody::Storage {
            source,
            offset,
            length,
        } => stream_storage(sink, &source, offset, length).await,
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
/// stream. An empty range finishes without reading; a failed read drops the
/// sink, which fails the stream.
async fn stream_storage(
    mut sink: impl HlsSink,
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
            sink.send_chunk(&chunk).await?;
        }
    }
    sink.finish().await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A peer that never reads: every write waits for good.
    struct Unread;

    #[async_trait]
    impl HlsSink for Unread {
        async fn send_header(&mut self, _header: HlsResponseHeader) -> Result<(), String> {
            std::future::pending().await
        }
        async fn send_chunk(&mut self, _data: &[u8]) -> Result<(), String> {
            std::future::pending().await
        }
        async fn stream_file_range(self, _: String, _: u64, _: u64) -> Result<(), String> {
            std::future::pending().await
        }
        async fn finish(self) -> Result<(), String> {
            std::future::pending().await
        }
    }

    /// Else each such stream would hold one of the host's slots for good.
    #[tokio::test(start_paused = true)]
    async fn a_peer_that_never_reads_is_given_up_on() {
        let refusal = super::super::hls::error(401, "Unauthorized");
        let file = HlsReply {
            header: refusal.header.clone(),
            body: HlsBody::File {
                path: PathBuf::from("movie.mkv"),
                offset: 0,
                length: 1,
            },
        };
        for (reply, limit) in [(refusal, SHORT_REPLY_TIMEOUT), (file, HEADER_TIMEOUT)] {
            let limit = limit + Duration::from_secs(1);
            tokio::time::timeout(limit, write(Unread, reply))
                .await
                .expect("still waiting on the peer");
        }
    }
}
