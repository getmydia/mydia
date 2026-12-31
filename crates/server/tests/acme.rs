//! The ACME certificate, from a fake authority to a client that trusts it.
//! The authority is an axum server on localhost that checks the domain the way
//! a real one does: a TLS-ALPN-01 handshake with the server's HTTPS listener,
//! or for a name on a tailnet the TXT record of a DNS-01 challenge.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::unused_async,
    deprecated,
    reason = "test: a setup failure or an unexpected answer must fail the test; ring is the test TLS provider"
)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{TimeDelta, Utc};
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_remote_access::Acme;
use mydia_remote_access::acme::TxtPublisher;
use mydia_server::BoundServer;
use mydia_system::hooks::CertificateHealthSource;
use rcgen::{CertificateParams, CertificateSigningRequestParams, CertifiedIssuer, KeyPair};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::boot::start_with;

const DOMAIN: &str = "mydia.example.test";
const TOKEN: &str = "the-token";
/// The arc of `id-pe-acmeIdentifier` (RFC 8737).
const ACME_IDENTIFIER: &str = "1.3.6.1.5.5.7.1.31";

struct Authority {
    url: String,
    /// The challenge it offers.
    offered: &'static str,
    /// The TXT records it can see.
    records: Mutex<HashMap<String, String>>,
    issuer: CertifiedIssuer<'static, KeyPair>,
    /// Where the server under test accepts HTTPS, once it runs.
    target: watch::Sender<Option<SocketAddr>>,
    /// Whether it says every certificate is due.
    renew_now: Mutex<bool>,
    /// The payloads of the orders it got.
    orders: Mutex<Vec<Value>>,
    accounts: Mutex<u32>,
    thumbprint: Mutex<String>,
    /// `None` before the check, then its outcome.
    verified: Mutex<Option<Result<(), String>>>,
    chain: Mutex<String>,
}

type Shared = State<Arc<Authority>>;

impl Authority {
    async fn start() -> Arc<Self> {
        Self::offering("tls-alpn-01").await
    }

    async fn offering(offered: &'static str) -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let authority = Arc::new(Self {
            url,
            offered,
            records: Mutex::default(),
            issuer: CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap(),
            target: watch::Sender::new(None),
            renew_now: Mutex::default(),
            orders: Mutex::default(),
            accounts: Mutex::default(),
            thumbprint: Mutex::default(),
            verified: Mutex::default(),
            chain: Mutex::default(),
        });
        let router = Router::new()
            .route("/dir", get(directory))
            .route("/nonce", get(|| async {}))
            .route("/account", post(new_account))
            .route("/order", post(new_order))
            .route("/order/1", post(order))
            .route("/authorization", post(authorization))
            .route("/challenge", post(challenge))
            .route("/finalize", post(finalize))
            .route("/certificate", post(certificate))
            .route("/renewal/{id}", get(renewal))
            .layer(axum::middleware::map_response(
                |mut response: Response| async {
                    response
                        .headers_mut()
                        .insert("replay-nonce", HeaderValue::from_static("nonce"));
                    response
                },
            ))
            .with_state(authority.clone());
        tokio::spawn(async move { axum::serve(listener, router).await });
        authority
    }

    fn at(&self, path: &str) -> String {
        format!("{}{path}", self.url)
    }

    fn orders(&self) -> Vec<Value> {
        self.orders.lock().unwrap().clone()
    }

    fn order_body(&self) -> Value {
        let status = if self.chain.lock().unwrap().is_empty() {
            match *self.verified.lock().unwrap() {
                None => "pending",
                Some(Ok(())) => "ready",
                Some(Err(_)) => "invalid",
            }
        } else {
            "valid"
        };
        let mut body = json!({
            "status": status,
            "identifiers": [{"type": "dns", "value": DOMAIN}],
            "authorizations": [self.at("/authorization")],
            "finalize": self.at("/finalize"),
            "certificate": (status == "valid").then(|| self.at("/certificate")),
        });
        // Echoed, or the client takes it for ignored.
        if let Some(replaces) = self.orders().last().and_then(|order| order.get("replaces")) {
            body["replaces"] = replaces.clone();
        }
        body
    }

    fn challenge_body(&self) -> Value {
        let verified = self.verified.lock().unwrap().clone();
        let mut body = json!({
            "type": self.offered,
            "url": self.at("/challenge"),
            "token": TOKEN,
            "status": match &verified {
                None => "pending",
                Some(Ok(())) => "valid",
                Some(Err(_)) => "invalid",
            },
        });
        if let Some(Err(detail)) = verified {
            body["error"] =
                json!({"type": "urn:ietf:params:acme:error:connection", "detail": detail});
        }
        body
    }

    fn key_authorization(&self) -> [u8; 32] {
        Sha256::digest(format!("{TOKEN}.{}", self.thumbprint.lock().unwrap()).as_bytes()).into()
    }

    async fn verify(&self) -> Result<(), String> {
        if self.offered == "dns-01" {
            self.verify_dns()
        } else {
            self.verify_tls().await
        }
    }

    /// The validation of RFC 8555, section 8.4.
    fn verify_dns(&self) -> Result<(), String> {
        let records = self.records.lock().unwrap();
        let record = records.get(&format!("_acme-challenge.{DOMAIN}"));
        (record == Some(&URL_SAFE_NO_PAD.encode(self.key_authorization())))
            .then_some(())
            .ok_or_else(|| format!("the record is {record:?}"))
    }

    /// The validation of RFC 8737, on the server's own HTTPS port.
    async fn verify_tls(&self) -> Result<(), String> {
        let mut target = self.target.subscribe();
        let addr = target.wait_for(Option::is_some).await.unwrap().unwrap();
        let (certificate, protocol) =
            handshake(addr, DOMAIN, accept_any(vec![b"acme-tls/1".to_vec()]))
                .await
                .map_err(|e| e.to_string())?;
        if protocol.as_deref() != Some(b"acme-tls/1") {
            return Err("the server does not speak acme-tls/1".to_owned());
        }
        let expected = self.key_authorization();
        let (_, parsed) = x509_parser::parse_x509_certificate(&certificate).unwrap();
        let names = parsed.subject_alternative_name().unwrap().unwrap();
        if names.value.general_names != [x509_parser::extensions::GeneralName::DNSName(DOMAIN)] {
            return Err("the answer is for another domain".to_owned());
        }
        // The extension is an OCTET STRING, so its two header bytes come first.
        parsed
            .extensions()
            .iter()
            .any(|e| {
                e.oid.to_id_string() == ACME_IDENTIFIER
                    && e.critical
                    && e.value[2..] == expected[..]
            })
            .then_some(())
            .ok_or_else(|| "the answer is for another account".to_owned())
    }
}

/// The payload of a signed request. The signature is instant-acme's business.
fn payload(body: &Value) -> Value {
    let decoded = URL_SAFE_NO_PAD
        .decode(body["payload"].as_str().unwrap())
        .unwrap();
    serde_json::from_slice(&decoded).unwrap_or(Value::Null)
}

fn created(location: String, body: Value) -> Response {
    (
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(body),
    )
        .into_response()
}

async fn directory(State(ca): Shared) -> Json<Value> {
    Json(json!({
        "newNonce": ca.at("/nonce"),
        "newAccount": ca.at("/account"),
        "newOrder": ca.at("/order"),
        "renewalInfo": ca.at("/renewal"),
    }))
}

async fn new_account(State(ca): Shared, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    assert!(
        headers[header::USER_AGENT]
            .to_str()
            .unwrap()
            .starts_with("mydia/")
    );
    assert_eq!(payload(&body)["termsOfServiceAgreed"], true);
    let protected = URL_SAFE_NO_PAD
        .decode(body["protected"].as_str().unwrap())
        .unwrap();
    let jwk = serde_json::from_slice::<Value>(&protected).unwrap()["jwk"].clone();
    // RFC 7638: these members, in this order, without spaces.
    let canonical = format!(
        r#"{{"crv":{},"kty":{},"x":{},"y":{}}}"#,
        jwk["crv"], jwk["kty"], jwk["x"], jwk["y"]
    );
    *ca.thumbprint.lock().unwrap() = URL_SAFE_NO_PAD.encode(Sha256::digest(canonical.as_bytes()));
    *ca.accounts.lock().unwrap() += 1;
    created(ca.at("/account/1"), json!({"status": "valid"}))
}

async fn new_order(State(ca): Shared, Json(body): Json<Value>) -> Response {
    let order = payload(&body);
    ca.orders.lock().unwrap().push(order);
    *ca.verified.lock().unwrap() = None;
    ca.chain.lock().unwrap().clear();
    created(ca.at("/order/1"), ca.order_body())
}

async fn order(State(ca): Shared) -> Json<Value> {
    Json(ca.order_body())
}

async fn authorization(State(ca): Shared) -> Json<Value> {
    let challenge = ca.challenge_body();
    Json(json!({
        "status": challenge["status"],
        "identifier": {"type": "dns", "value": DOMAIN},
        "challenges": [challenge],
    }))
}

async fn challenge(State(ca): Shared) -> Json<Value> {
    let body = ca.challenge_body();
    tokio::spawn(async move {
        let outcome = ca.verify().await;
        *ca.verified.lock().unwrap() = Some(outcome);
    });
    Json(body)
}

async fn finalize(State(ca): Shared, Json(body): Json<Value>) -> Json<Value> {
    let request = payload(&body);
    let csr = URL_SAFE_NO_PAD
        .decode(request["csr"].as_str().unwrap())
        .unwrap();
    let mut csr = CertificateSigningRequestParams::from_der(&csr.into()).unwrap();
    let at = |time: chrono::DateTime<Utc>| std::time::SystemTime::from(time).into();
    csr.params.not_before = at(Utc::now() - TimeDelta::hours(1));
    csr.params.not_after = at(Utc::now() + TimeDelta::days(45));
    csr.params.use_authority_key_identifier_extension = true;
    csr.params.serial_number = Some(vec![1, u8::try_from(ca.orders().len()).unwrap()].into());
    let signed = csr.signed_by(&ca.issuer).unwrap();
    *ca.chain.lock().unwrap() = format!("{}{}", signed.pem(), ca.issuer.pem());
    Json(ca.order_body())
}

async fn certificate(State(ca): Shared) -> String {
    ca.chain.lock().unwrap().clone()
}

async fn renewal(State(ca): Shared, UrlPath(_): UrlPath<String>) -> Response {
    let start = if *ca.renew_now.lock().unwrap() {
        Utc::now() - TimeDelta::days(2)
    } else {
        Utc::now() + TimeDelta::days(30)
    };
    let end = start + TimeDelta::days(1);
    (
        [(header::RETRY_AFTER, "21600")],
        Json(json!({"suggestedWindow": {"start": start.to_rfc3339(), "end": end.to_rfc3339()}})),
    )
        .into_response()
}

/// A handshake for `name`: the server's certificate and the protocol agreed on.
async fn handshake(
    addr: SocketAddr,
    name: &str,
    config: ClientConfig,
) -> std::io::Result<(CertificateDer<'static>, Option<Vec<u8>>)> {
    let stream = TcpStream::connect(addr).await?;
    let name = ServerName::try_from(name.to_owned()).unwrap();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await?;
    let session = tls.get_ref().1;
    Ok((
        session.peer_certificates().unwrap()[0].clone(),
        session.alpn_protocol().map(<[u8]>::to_vec),
    ))
}

fn accept_any(protocols: Vec<Vec<u8>>) -> ClientConfig {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut config = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(crate::boot::NoVerifier))
        .with_no_client_auth();
    config.alpn_protocols = protocols;
    config
}

/// What a browser does: refuses anything `ca` did not issue for `name`.
async fn trusted(
    addr: SocketAddr,
    name: &str,
    ca: &Authority,
) -> std::io::Result<CertificateDer<'static>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = RootCertStore::empty();
    roots.add(ca.issuer.der().clone()).unwrap();
    let config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(handshake(addr, name, config).await?.0)
}

async fn wait_for_certificate(
    addr: SocketAddr,
    ca: &Authority,
    old: Option<&CertificateDer<'static>>,
) -> CertificateDer<'static> {
    for _ in 0..200 {
        if let Ok(certificate) = trusted(addr, DOMAIN, ca).await
            && Some(&certificate) != old
        {
            return certificate;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "no new trusted certificate within 10 seconds; orders: {:?}",
        ca.orders()
    )
}

async fn boot(
    db: &TestDb,
    ca: &Authority,
    data_dir: &Path,
    extra: &[(&str, &str)],
) -> (BoundServer, SocketAddr, tokio::sync::oneshot::Sender<()>) {
    let directory = ca.at("/dir");
    let mut env = vec![
        ("ACME_DOMAIN", DOMAIN),
        ("ACME_DIRECTORY_URL", directory.as_str()),
        ("MYDIA_DATA_DIR", data_dir.to_str().unwrap()),
    ];
    env.extend(extra);
    let (server, stop) = start_with(db, &env).await;
    let addr = server.https_addr.unwrap();
    (server, addr, stop)
}

#[tokio::test]
async fn a_domain_gets_a_trusted_certificate_that_is_kept_and_renewed() {
    let ca = Authority::start().await;
    let db = TestDb::empty(Backend::Sqlite).await;
    let dir = tempfile::tempdir().unwrap();

    // The HTTPS listener runs for the domain even with the player off.
    let (server, addr, stop) = boot(&db, &ca, dir.path(), &[("ENABLE_PLAYER", "false")]).await;
    ca.target.send_replace(Some(addr));
    let first = wait_for_certificate(addr, &ca, None).await;
    // Any other name still gets the self-signed one, which players have pinned.
    assert!(trusted(addr, "localhost", &ca).await.is_err());
    let (other, _) = handshake(addr, "localhost", accept_any(Vec::new()))
        .await
        .unwrap();
    assert_ne!(other, first);
    // Nobody is checking the domain now, so that protocol has no answer.
    assert!(
        handshake(addr, DOMAIN, accept_any(vec![b"acme-tls/1".to_vec()]))
            .await
            .is_err()
    );
    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();

    // A restart uses the stored certificate without another order.
    let (server, addr, stop) = boot(&db, &ca, dir.path(), &[]).await;
    assert_eq!(trusted(addr, DOMAIN, &ca).await.unwrap(), first);
    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();
    assert_eq!(ca.orders().len(), 1);

    // The authority says when to renew, and learns which one is replaced.
    *ca.renew_now.lock().unwrap() = true;
    ca.target.send_replace(None);
    let (server, addr, stop) = boot(&db, &ca, dir.path(), &[]).await;
    ca.target.send_replace(Some(addr));
    wait_for_certificate(addr, &ca, Some(&first)).await;
    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();
    let orders = ca.orders();
    assert_eq!(orders.len(), 2);
    assert!(orders[0].get("replaces").is_none_or(Value::is_null));
    assert!(orders[1]["replaces"].is_string(), "{orders:?}");
    assert_eq!(*ca.accounts.lock().unwrap(), 1);
}

#[tokio::test]
async fn a_domain_that_cannot_be_verified_leaves_https_self_signed_and_alerts() {
    let ca = Authority::start().await;
    let db = TestDb::empty(Backend::Sqlite).await;
    let dir = tempfile::tempdir().unwrap();
    let (server, addr, stop) = boot(&db, &ca, dir.path(), &[]).await;
    // As with a port that is not forwarded to this server.
    ca.target
        .send_replace(Some(mydia_core::test_support::refused_addr()));

    let health = server
        .services
        .get::<dyn CertificateHealthSource>()
        .unwrap();
    let mut alert = None;
    for _ in 0..200 {
        alert = health.observation().await.unwrap();
        if alert.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let detail = alert.unwrap().detail.unwrap();
    assert!(
        detail.contains(&format!("could not verify {DOMAIN}: ")),
        "{detail}"
    );
    assert!(
        handshake(addr, DOMAIN, accept_any(Vec::new()))
            .await
            .is_ok()
    );

    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn an_unusable_domain_does_not_stop_the_server() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let (server, stop) = start_with(&db, &[("ACME_DOMAIN", "https://mydia.example.test")]).await;
    let health = server
        .services
        .get::<dyn CertificateHealthSource>()
        .unwrap();
    let detail = health.observation().await.unwrap().unwrap().detail.unwrap();
    assert!(detail.contains("ACME_DOMAIN"), "{detail}");
    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();
}

/// Tailscale, for the authority's eyes.
struct Zone(Arc<Authority>);

#[async_trait::async_trait]
impl TxtPublisher for Zone {
    async fn publish(&self, name: &str, value: &str) -> Result<(), String> {
        let mut records = self.0.records.lock().unwrap();
        records.insert(name.to_owned(), value.to_owned());
        Ok(())
    }
}

/// A zone that takes no records.
struct Refusing;

#[async_trait::async_trait]
impl TxtPublisher for Refusing {
    async fn publish(&self, _name: &str, _value: &str) -> Result<(), String> {
        Err("the zone is closed".to_owned())
    }
}

/// The authority never connects to the server, so it needs no public address.
#[tokio::test]
async fn a_name_in_somebody_elses_zone_is_checked_through_its_record() {
    let ca = Authority::offering("dns-01").await;
    let db = TestDb::migrated(Backend::Sqlite).await;
    let config = mydia_config::load(
        &mydia_config::LoadOptions {
            env: HashMap::from([("ACME_DIRECTORY_URL".to_owned(), ca.at("/dir"))]),
            ..mydia_config::LoadOptions::default()
        },
        db.db(),
    )
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let acme = |publisher: Arc<dyn TxtPublisher>| {
        let clock = Arc::new(mydia_core::clock::SystemClock);
        Arc::new(Acme::with_dns(
            &config,
            clock,
            DOMAIN,
            publisher,
            dir.path(),
        ))
    };
    let settled = async |acme: &Arc<Acme>| {
        for _ in 0..200 {
            if acme.valid_certificate().is_some() || acme.last_failure().is_some() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no certificate and no failure within 10 seconds")
    };

    let refused = acme(Arc::new(Refusing));
    refused.start();
    settled(&refused).await;
    refused.stop();
    assert!(refused.valid_certificate().is_none());
    let failure = refused.last_failure().unwrap();
    assert!(failure.contains("the zone is closed"), "{failure}");

    let issued = acme(Arc::new(Zone(ca.clone())));
    issued.start();
    settled(&issued).await;
    issued.stop();
    assert_eq!(issued.last_failure(), None);
    let first = issued.valid_certificate().unwrap();
    assert!(dir.path().join("acme/certificate.json").exists());

    // Another start uses the stored certificate.
    let again = acme(Arc::new(Refusing));
    again.start();
    assert_eq!(again.valid_certificate().unwrap().cert, first.cert);
    again.stop();
    assert_eq!(ca.orders().len(), 2);
}
