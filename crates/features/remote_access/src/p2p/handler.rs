//! Dispatches a peer's request to pairing, GraphQL or HLS, and writes the
//! answer through the host ([`P2pHandler`]).

use std::path::PathBuf;

use async_trait::async_trait;
use mydia_http::AppState;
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
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// Writes `reply` on the stream: the header, then the body, then the end
/// (the core ends a file range itself). A peer that went away is logged,
/// never an error.
async fn write(responder: &HlsResponder, stream_id: String, reply: HlsReply) {
    if let Err(error) = responder.send_header(stream_id.clone(), reply.header).await {
        tracing::debug!("Failed to send HLS header: {error}");
        return;
    }
    let result = match reply.body {
        HlsBody::Bytes(bytes) => {
            let sent = if bytes.is_empty() {
                Ok(())
            } else {
                responder.send_chunk(stream_id.clone(), bytes).await
            };
            match sent {
                Ok(()) => responder.finish(stream_id).await,
                Err(error) => Err(error),
            }
        }
        HlsBody::File {
            path,
            offset,
            length,
        } => {
            responder
                .stream_file_range(
                    stream_id,
                    path.to_string_lossy().into_owned(),
                    offset,
                    length,
                )
                .await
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
