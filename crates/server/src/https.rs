//! The HTTPS listener: TLS handshakes, and what a request that came through one
//! looks like to the router.

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::http::HeaderValue;
use axum::serve::Listener;
use mydia_remote_access::acme::CHALLENGE_PROTOCOL;
use mydia_remote_access::{Acme, CertificateInfo};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use crate::BootError;

/// How long a client may take over its TLS handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How many clients may be in their handshake at once, well under the 1024 open
/// files a process often gets. One more is dropped: that turns some clients
/// away during a flood, and keeps the database and media files usable.
const MAX_HANDSHAKES: usize = 256;

const FORWARDED_PROTO: &str = "x-forwarded-proto";

#[expect(deprecated, reason = "ring is the TLS provider this build ships")]
pub(crate) fn tls_acceptor(
    info: &CertificateInfo,
    acme: Option<Arc<Acme>>,
) -> Result<TlsAcceptor, BootError> {
    // The ring provider is already installed by mydia-net in normal runs;
    // installing it again is a no-op.
    #[expect(
        deprecated,
        reason = "the ring provider iroh's TLS uses; the post-quantum one needs aws-lc-rs"
    )]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let fail = |message: String| BootError::Tls(message);
    let cert_bytes = std::fs::read(&info.cert_path)
        .map_err(|e| fail(format!("cannot read {}: {e}", info.cert_path.display())))?;
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&cert_bytes)
        .collect::<Result<_, _>>()
        .map_err(|e| fail(format!("invalid certificate: {e}")))?;
    let key_bytes = std::fs::read(&info.key_path)
        .map_err(|e| fail(format!("cannot read {}: {e}", info.key_path.display())))?;
    let key = PrivateKeyDer::from_pem_slice(&key_bytes)
        .map_err(|e| fail(format!("invalid private key: {e}")))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let self_signed = CertifiedKey::from_der(certs, key, &provider)
        .map_err(|e| fail(format!("invalid certificate and key: {e}")))?;
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| fail(format!("TLS protocol versions: {e}")))?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Certificates {
            self_signed: Arc::new(self_signed),
            acme,
        }));
    config.alpn_protocols = vec![b"http/1.1".to_vec(), CHALLENGE_PROTOCOL.to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// The trusted certificate for its own domain, the self-signed one for every
/// other name.
struct Certificates {
    self_signed: Arc<CertifiedKey>,
    acme: Option<Arc<Acme>>,
}

impl fmt::Debug for Certificates {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Certificates").finish_non_exhaustive()
    }
}

impl ResolvesServerCert for Certificates {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let acme = self.acme.as_ref();
        if hello
            .alpn()
            .is_some_and(|mut offered| offered.any(|p| p == CHALLENGE_PROTOCOL))
        {
            return acme?.challenge();
        }
        acme.and_then(|acme| acme.certificate(hello.server_name()))
            .or_else(|| Some(self.self_signed.clone()))
    }
}

/// Tells the router that its requests came over HTTPS, the way a reverse proxy
/// does: links and the passkey relying party take the scheme from this header
/// (`mydia_http::request_origin`). One a proxy already sent is kept.
pub(crate) fn mark_secure(router: Router) -> Router {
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

/// A TCP listener that completes the TLS handshake before handing a
/// connection to axum. Handshakes run side by side, so a client that is slow
/// or says nothing holds up nobody else.
pub(crate) struct TlsListener {
    inner: TcpListener,
    acceptor: TlsAcceptor,
    handshakes: JoinSet<Option<(TlsStream<TcpStream>, SocketAddr)>>,
}

impl TlsListener {
    pub(crate) fn new(inner: TcpListener, acceptor: TlsAcceptor) -> Self {
        Self {
            inner,
            acceptor,
            handshakes: JoinSet::new(),
        }
    }
}

async fn handshake(
    acceptor: TlsAcceptor,
    stream: TcpStream,
    addr: SocketAddr,
) -> Option<(TlsStream<TcpStream>, SocketAddr)> {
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

impl Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            tokio::select! {
                Some(done) = self.handshakes.join_next() => {
                    if let Ok(Some(connection)) = done {
                        return connection;
                    }
                }
                accepted = self.inner.accept() => match accepted {
                    Ok(_) if self.handshakes.len() >= MAX_HANDSHAKES => {
                        tracing::debug!("too many HTTPS handshakes; dropped a connection");
                    }
                    Ok((stream, addr)) => {
                        self.handshakes
                            .spawn(handshake(self.acceptor.clone(), stream, addr));
                    }
                    Err(error) => {
                        tracing::error!(%error, "HTTPS accept error");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                },
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}
