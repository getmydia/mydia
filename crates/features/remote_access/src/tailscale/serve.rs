//! What the tailnet's ports answer.

use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::uri::Authority;
use axum::http::{HeaderMap, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::serve::{Listener, ListenerExt as _};
use mydia_http::ListenerOrigin;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tailscale::Device;
use tailscale::netstack::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;

use super::Https;
use crate::acme::Acme;
use crate::tls::{TlsListener, mark_secure};

/// The node's name and its certificate, once the tailnet allows one.
#[derive(Default)]
pub(super) struct Site(RwLock<Option<(String, Arc<Acme>)>>);

impl Site {
    /// Requests and renews the certificate of `name` from here on.
    pub(super) fn open(&self, name: &str, acme: impl FnOnce() -> Arc<Acme>) {
        let mut open = self.0.write().unwrap_or_else(PoisonError::into_inner);
        if let Some((current, old)) = &*open {
            if current == name {
                return;
            }
            old.stop();
        }
        let acme = acme();
        acme.start();
        *open = Some((name.to_owned(), acme));
    }

    pub(super) fn close(&self) {
        let open = self
            .0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((_, acme)) = open {
            acme.stop();
        }
    }

    /// The certificate's state, and what went wrong with it.
    pub(super) fn https(&self) -> (Https, Option<String>) {
        match &*self.0.read().unwrap_or_else(PoisonError::into_inner) {
            None => (Https::Disabled, None),
            Some((_, acme)) if acme.valid_certificate().is_some() => (Https::Ready, None),
            Some((_, acme)) => match acme.last_failure() {
                None => (Https::Pending, None),
                failure => (Https::Failed, failure),
            },
        }
    }

    fn certificate(&self) -> Option<(String, Arc<CertifiedKey>)> {
        let open = self.0.read().unwrap_or_else(PoisonError::into_inner);
        let (name, acme) = open.as_ref()?;
        Some((name.clone(), acme.valid_certificate()?))
    }
}

impl fmt::Debug for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Site").finish_non_exhaustive()
    }
}

/// The node has one certificate, whatever name the client asked for.
impl ResolvesServerCert for Site {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.certificate().map(|(_, key)| key)
    }
}

pub(super) fn install_crypto_provider() {
    #[expect(
        deprecated,
        reason = "the ring provider iroh's TLS uses, as for the server's own listener"
    )]
    let provider = rustls::crypto::ring::default_provider();
    // An error means that one is installed already.
    let _ = provider.install_default();
}

fn acceptor(site: Arc<Site>) -> Result<TlsAcceptor, String> {
    #[expect(
        deprecated,
        reason = "the ring provider iroh's TLS uses, as for the server's own listener"
    )]
    let provider = rustls::crypto::ring::default_provider();
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(site);
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Serves `router` on ports 80 and 443 of every address, until the set is
/// dropped.
pub(super) async fn listen(
    device: &Device,
    addresses: &[IpAddr],
    router: &Router,
    site: &Arc<Site>,
) -> Result<JoinSet<()>, String> {
    let acceptor = acceptor(site.clone())?;
    let plain = plain(router.clone(), site.clone());
    let secure = secure(router.clone(), site.clone());
    let mut tasks = JoinSet::new();
    for &ip in addresses {
        let http = bind(device, ip, 80).await?;
        let https = TlsListener::new(bind(device, ip, 443).await?, acceptor.clone());
        tasks.spawn(run(http, plain.clone()));
        tasks.spawn(run(https, secure.clone()));
    }
    Ok(tasks)
}

async fn bind(device: &Device, ip: IpAddr, port: u16) -> Result<TailnetListener, String> {
    device
        .tcp_listen(SocketAddr::new(ip, port))
        .await
        .map(TailnetListener)
        .map_err(|error| format!("cannot listen on port {port} of the tailnet: {error}"))
}

async fn run<L>(listener: L, router: Router)
where
    L: Listener<Addr = SocketAddr>,
{
    // `tap_io` is what lets a listener of another type give its peers'
    // addresses to the handlers.
    let served = axum::serve(
        listener.tap_io(|_| {}),
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await;
    if let Err(error) = served {
        tracing::warn!(%error, "serving the tailnet failed");
    }
}

/// `tailscale::axum::Listener` without its busy loop when accepting fails.
struct TailnetListener(TcpListener);

impl Listener for TailnetListener {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.0.accept().await {
                Ok(stream) => {
                    let peer = stream.remote_addr();
                    return (stream, peer);
                }
                Err(error) => {
                    tracing::debug!(%error, "accepting a tailnet connection failed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.0.local_addr())
    }
}

/// Port 443: the interface, whose requests know the address they came in on.
fn secure(router: Router, site: Arc<Site>) -> Router {
    mark_secure(router.layer(middleware::from_fn_with_state(site, with_origin)))
}

async fn with_origin(State(site): State<Arc<Site>>, mut request: Request, next: Next) -> Response {
    let origin = site
        .certificate()
        .and_then(|(name, _)| own_origin(&name, request.headers()));
    if let Some(origin) = origin {
        request.extensions_mut().insert(origin);
    }
    next.run(request).await
}

/// `None` for a request by another name or by IP address: the browser would
/// not send its cookies for that one to `name`.
fn own_origin(name: &str, headers: &HeaderMap) -> Option<ListenerOrigin> {
    let host: Authority = headers.get(header::HOST)?.to_str().ok()?.parse().ok()?;
    host.host()
        .eq_ignore_ascii_case(name)
        .then(|| ListenerOrigin(format!("https://{name}")))
}

/// Port 80: the interface until there is a certificate, then a redirect to it.
fn plain(router: Router, site: Arc<Site>) -> Router {
    router.layer(middleware::from_fn_with_state(site, to_https))
}

async fn to_https(State(site): State<Arc<Site>>, request: Request, next: Next) -> Response {
    let target = site
        .certificate()
        .and_then(|(name, _)| secure_url(&name, request.headers(), request.uri()));
    match target {
        Some(url) => Redirect::temporary(&url).into_response(),
        None => next.run(request).await,
    }
}

/// The same page on `name`. `None` for a request by IP address: a device that
/// does not use the tailnet's DNS could not follow it.
fn secure_url(name: &str, headers: &HeaderMap, uri: &Uri) -> Option<String> {
    let host: Authority = headers.get(header::HOST)?.to_str().ok()?.parse().ok()?;
    let host = host.host().trim_matches(['[', ']']);
    if host.parse::<IpAddr>().is_ok() {
        return None;
    }
    let path = uri.path_and_query().map_or("/", |path| path.as_str());
    Some(format!("https://{name}{path}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_by_name_moves_to_https() {
        let to = |host: &str, uri: &str| {
            let headers = HeaderMap::from_iter([(header::HOST, host.parse().unwrap())]);
            secure_url("mydia.tail1.ts.net", &headers, &uri.parse().unwrap())
        };
        for host in ["mydia.tail1.ts.net", "mydia", "mydia:80"] {
            assert_eq!(
                to(host, "/movies?page=2").as_deref(),
                Some("https://mydia.tail1.ts.net/movies?page=2")
            );
        }
        for ip in ["100.64.0.7", "100.64.0.7:80", "[fd7a::7]", "[fd7a::7]:80"] {
            assert_eq!(to(ip, "/"), None, "{ip}");
        }
        let nameless = secure_url("mydia.tail1.ts.net", &HeaderMap::new(), &Uri::default());
        assert_eq!(nameless, None);
    }

    #[test]
    fn a_request_on_the_nodes_name_has_its_origin() {
        let of = |host: &str| {
            let headers = HeaderMap::from_iter([(header::HOST, host.parse().unwrap())]);
            own_origin("mydia.tail1.ts.net", &headers)
        };
        let own = Some(ListenerOrigin("https://mydia.tail1.ts.net".to_owned()));
        assert_eq!(of("mydia.tail1.ts.net"), own);
        assert_eq!(of("Mydia.tail1.ts.net:443"), own);
        for other in ["100.64.0.7", "[fd7a::7]", "evil.example", "mydia"] {
            assert_eq!(of(other), None, "{other}");
        }
        assert_eq!(own_origin("mydia.tail1.ts.net", &HeaderMap::new()), None);
    }

    #[test]
    fn a_tailnet_without_https_has_no_certificate() {
        let site = Site::default();
        assert_eq!(site.https(), (Https::Disabled, None));
        assert!(site.certificate().is_none());
    }
}
