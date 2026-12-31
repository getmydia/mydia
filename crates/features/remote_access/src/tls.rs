//! HTTPS listeners: TLS handshakes, and what a request that came through one
//! looks like to the router. The server's own listener and the tailnet's
//! (`crate::tailscale`) use it.

use std::io;
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::http::HeaderValue;
use axum::serve::Listener;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use crate::acme::CHALLENGE_PROTOCOL;

/// How long a client may take over its TLS handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How many clients may be in their handshake at once, well under the 1024 open
/// files a process often gets. One more is dropped: that turns some clients
/// away during a flood, and keeps the database and media files usable.
const MAX_HANDSHAKES: usize = 256;

/// A client past its handshake, and its address.
type Accepted<Io, Addr> = (TlsStream<Io>, Addr);

const FORWARDED_PROTO: &str = "x-forwarded-proto";

/// Tells the router that its requests came over HTTPS, the way a reverse proxy
/// does: links and the passkey relying party take the scheme from this header
/// (`mydia_http::request_origin`). One a proxy already sent is kept.
pub fn mark_secure(router: Router) -> Router {
    router.layer(axum::middleware::map_request(
        |mut request: Request| async move {
            request
                .headers_mut()
                .entry(FORWARDED_PROTO)
                .or_insert(HeaderValue::from_static("https"));
            request
        },
    ))
}

/// A listener that completes the TLS handshake before handing a
/// connection to axum. Handshakes run side by side, so a client that is slow
/// or says nothing holds up nobody else.
pub struct TlsListener<L: Listener> {
    inner: L,
    acceptor: TlsAcceptor,
    handshakes: JoinSet<Option<Accepted<L::Io, L::Addr>>>,
}

impl<L: Listener> TlsListener<L> {
    pub fn new(inner: L, acceptor: TlsAcceptor) -> Self {
        Self {
            inner,
            acceptor,
            handshakes: JoinSet::new(),
        }
    }
}

async fn handshake<Io, Addr>(
    acceptor: TlsAcceptor,
    stream: Io,
    addr: Addr,
) -> Option<Accepted<Io, Addr>>
where
    Io: AsyncRead + AsyncWrite + Unpin,
{
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
        // The handshake is the whole validation: no request follows.
        Ok(Ok(tls)) if tls.get_ref().1.alpn_protocol() == Some(CHALLENGE_PROTOCOL) => None,
        Ok(Ok(tls)) => Some((tls, addr)),
        Ok(Err(error)) => {
            tracing::debug!(%error, "HTTPS handshake failed");
            None
        }
        Err(_) => {
            tracing::debug!("HTTPS handshake timed out");
            None
        }
    }
}

impl<L> Listener for TlsListener<L>
where
    L: Listener,
    L::Addr: 'static,
{
    type Io = TlsStream<L::Io>;
    type Addr = L::Addr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            tokio::select! {
                Some(done) = self.handshakes.join_next() => {
                    if let Ok(Some(connection)) = done {
                        return connection;
                    }
                }
                (stream, addr) = self.inner.accept() => {
                    if self.handshakes.len() >= MAX_HANDSHAKES {
                        tracing::debug!("too many HTTPS handshakes; dropped a connection");
                    } else {
                        self.handshakes
                            .spawn(handshake(self.acceptor.clone(), stream, addr));
                    }
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}
