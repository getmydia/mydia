//! Which certificate the HTTPS listener serves. The listener itself is
//! `mydia_remote_access::tls`.

use std::fmt;
use std::sync::Arc;

use mydia_remote_access::acme::CHALLENGE_PROTOCOL;
use mydia_remote_access::{Acme, CertificateInfo};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tokio_rustls::TlsAcceptor;

use crate::BootError;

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
