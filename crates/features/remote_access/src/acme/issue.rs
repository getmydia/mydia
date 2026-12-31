//! One order at the certificate authority, over Mydia's own HTTP client so the
//! proxy settings apply.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Request, Response, header};
use chrono::{DateTime, Utc};
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, BodyWrapper, BytesResponse,
    CertificateIdentifier, ChallengeType, Error, HttpClient, Identifier, KeyAuthorization,
    NewAccount, NewOrder, Order, OrderStatus, RetryPolicy,
};
use mydia_net::{Client, Method, RawRequest};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;

use super::store::StoredCertificate;
use super::{Acme, AcmeSettings, Validation};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_ANSWER: usize = 1024 * 1024;
/// How long the authority may take to check the domain, and again to sign.
const POLL: RetryPolicy = RetryPolicy::new().timeout(Duration::from_secs(90));
const ORDER_TIMEOUT: Duration = Duration::from_mins(5);

const ACCOUNT_GONE: &str = "urn:ietf:params:acme:error:accountDoesNotExist";

/// instant-acme's requests, sent by `mydia-net`.
struct Http(Client);

impl HttpClient for Http {
    fn request(
        &self,
        request: Request<BodyWrapper<Bytes>>,
    ) -> Pin<Box<dyn Future<Output = Result<BytesResponse, Error>> + Send>> {
        let client = self.0.clone();
        Box::pin(async move { send(&client, request).await })
    }
}

async fn send(
    client: &Client,
    request: Request<BodyWrapper<Bytes>>,
) -> Result<BytesResponse, Error> {
    let other = |error: String| Error::Other(error.into());
    let (parts, body) = request.into_parts();
    let method = match parts.method.as_str() {
        "GET" => Method::Get,
        "HEAD" => Method::Head,
        "POST" => Method::Post,
        method => return Err(other(format!("unexpected method {method}"))),
    };
    let mut raw =
        RawRequest::method(method, parts.uri.to_string(), REQUEST_TIMEOUT).max_bytes(MAX_ANSWER);
    let body = axum::body::to_bytes(Body::new(body), MAX_ANSWER)
        .await
        .map_err(|e| other(e.to_string()))?;
    if !body.is_empty() {
        raw = raw.raw_body(body, None);
    }
    for (name, value) in &parts.headers {
        // Mydia's client sends its own.
        if name != header::USER_AGENT
            && let Ok(value) = value.to_str()
        {
            raw = raw.header(name.as_str(), value);
        }
    }
    let reply = client.raw(raw).await.map_err(|e| other(e.to_string()))?;
    let mut response = Response::builder().status(reply.status);
    for (name, value) in reply.headers {
        response = response.header(name, value);
    }
    Ok(response.body(Body::from(reply.body))?.into())
}

/// Takes the challenge answer away again, however the order ends.
struct Answering<'a>(&'a Acme);

impl Answering<'_> {
    fn with(&self, key: CertifiedKey) {
        *self
            .0
            .challenge
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(key));
    }
}

impl Drop for Answering<'_> {
    fn drop(&mut self) {
        *self
            .0
            .challenge
            .write()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl Acme {
    pub(super) async fn issue(
        &self,
        settings: &AcmeSettings,
        replaces: Option<CertificateIdentifier<'static>>,
    ) -> Result<StoredCertificate, String> {
        match tokio::time::timeout(ORDER_TIMEOUT, self.order(settings, replaces)).await {
            Ok(Ok(certificate)) => Ok(certificate),
            Ok(Err(error)) => {
                if matches!(&error, Error::Api(p) if p.r#type.as_deref() == Some(ACCOUNT_GONE)) {
                    self.store.forget_account();
                }
                Err(error.to_string())
            }
            Err(_) => Err("the certificate authority took too long".to_owned()),
        }
    }

    pub(super) async fn renewal_window(
        &self,
        settings: &AcmeSettings,
        certificate: &CertificateIdentifier<'_>,
    ) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
        let account = self.account(settings).await.map_err(|e| e.to_string())?;
        let (info, _) = account
            .renewal_info(certificate)
            .await
            .map_err(|e| e.to_string())?;
        let window = info.suggested_window;
        let at = |seconds| DateTime::from_timestamp(seconds, 0).ok_or("an invalid window");
        Ok((
            at(window.start.unix_timestamp())?,
            at(window.end.unix_timestamp())?,
        ))
    }

    /// The stored account, or a new one. It is saved before anything is
    /// ordered, so an unwritable data root fails here instead of using up
    /// certificates.
    async fn account(&self, settings: &AcmeSettings) -> Result<Account, Error> {
        let builder = || Account::builder_with_http(Box::new(Http(self.client.clone())));
        let other = |error: String| Error::Other(error.into());
        match self
            .store
            .account::<AccountCredentials>(&settings.directory)
        {
            Ok(Some(credentials)) => return builder().from_credentials(credentials).await,
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "cannot use the stored ACME account"),
        }
        let (account, credentials) = builder()
            .create(
                &NewAccount {
                    contact: &[],
                    terms_of_service_agreed: true,
                    only_return_existing: false,
                },
                settings.directory.clone(),
                None,
            )
            .await?;
        self.store
            .save_account(&settings.directory, credentials)
            .map_err(other)?;
        Ok(account)
    }

    async fn order(
        &self,
        settings: &AcmeSettings,
        replaces: Option<CertificateIdentifier<'static>>,
    ) -> Result<StoredCertificate, Error> {
        let account = self.account(settings).await?;
        let identifiers = [Identifier::Dns(settings.domain.clone())];
        let mut request = NewOrder::new(&identifiers);
        if let Some(replaces) = replaces {
            request = request.replaces(replaces);
        }
        let mut order = account.new_order(&request).await?;
        let answering = Answering(self);
        let mut authorizations = order.authorizations();
        while let Some(authorization) = authorizations.next().await {
            let mut authorization = authorization?;
            if authorization.status == AuthorizationStatus::Valid {
                continue;
            }
            let mut challenge = match &self.validation {
                Validation::TlsAlpn => {
                    let challenge = authorization
                        .challenge(ChallengeType::TlsAlpn01)
                        .ok_or(Error::Unsupported("the TLS-ALPN-01 challenge"))?;
                    answering.with(
                        challenge_certificate(&settings.domain, &challenge.key_authorization())
                            .map_err(|e| Error::Other(e.into()))?,
                    );
                    challenge
                }
                Validation::Dns(publisher) => {
                    let challenge = authorization
                        .challenge(ChallengeType::Dns01)
                        .ok_or(Error::Unsupported("the DNS-01 challenge"))?;
                    publisher
                        .publish(
                            &format!("_acme-challenge.{}", settings.domain),
                            &challenge.key_authorization().dns_value(),
                        )
                        .await
                        .map_err(|e| Error::Other(e.into()))?;
                    challenge
                }
            };
            challenge.set_ready().await?;
        }
        if order.poll_ready(&POLL).await? != OrderStatus::Ready {
            let reason = refusal(&mut order).await;
            return Err(Error::Other(
                format!(
                    "the certificate authority could not verify {}: {reason}",
                    settings.domain
                )
                .into(),
            ));
        }
        let private_key = order.finalize().await?;
        let chain = order.poll_certificate(&POLL).await?;
        Ok(StoredCertificate {
            domain: settings.domain.clone(),
            directory: settings.directory.clone(),
            chain,
            private_key,
        })
    }
}

/// Why the authority refused, such as a connection that timed out.
async fn refusal(order: &mut Order) -> String {
    let mut authorizations = order.authorizations();
    while let Some(Ok(mut authorization)) = authorizations.next().await {
        if let Ok(state) = authorization.refresh().await
            && let Some(detail) = state
                .challenges
                .iter()
                .find_map(|challenge| challenge.error.as_ref()?.detail.clone())
        {
            return detail;
        }
    }
    "it gave no reason".to_owned()
}

/// The certificate RFC 8737 asks for: self-signed, for the domain, with the
/// digest of the key authorization in an extension.
fn challenge_certificate(domain: &str, answer: &KeyAuthorization) -> Result<CertifiedKey, String> {
    let key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
    let mut params =
        rcgen::CertificateParams::new(vec![domain.to_owned()]).map_err(|e| e.to_string())?;
    params.custom_extensions = vec![rcgen::CustomExtension::new_acme_identifier(
        answer.digest().as_ref(),
    )];
    let certificate = params.self_signed(&key).map_err(|e| e.to_string())?;
    let der = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
    // Not `from_der`, which refuses the critical extension it does not know.
    let signer = rustls::crypto::ring::sign::any_supported_type(&der).map_err(|e| e.to_string())?;
    Ok(CertifiedKey::new(vec![certificate.der().clone()], signer))
}
