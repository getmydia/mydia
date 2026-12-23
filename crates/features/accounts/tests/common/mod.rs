//! Shared helpers for the accounts route tests: a real router over a
//! migrated database and a software `WebAuthn` authenticator (ES256, `none`
//! attestation), modelled on Elixir's `Mydia.SoftAuthenticator`.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use mydia_accounts::entities::users;
use mydia_accounts::{Accounts, AccountsFeature, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx, api_router};
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{SigningKey, VerifyingKey};
use p256::elliptic_curve::Generate as _;
use rand::RngCore as _;
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, SigningKey as _};
use sea_orm::EntityTrait as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tower::ServiceExt as _;
use uuid::Uuid;

pub fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/auth.json")).unwrap()
}

pub fn fx(key: &str) -> String {
    fixture()[key].as_str().unwrap().to_owned()
}

pub fn at(ts: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(ts, 0).unwrap()
}

/// One minute after the fixture token was issued, so it is valid.
pub fn default_now() -> DateTime<Utc> {
    let iat = fixture()["token_claims"]["iat"].as_i64().unwrap();
    at(iat + 60)
}

pub fn backends_or_sqlite() -> Vec<mydia_db::Backend> {
    backends()
}

pub struct App {
    pub router: Router,
    pub state: AppState,
    pub clock: Arc<FixedClock>,
    pub _db: TestDb,
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

impl App {
    pub async fn new(backend: mydia_db::Backend) -> App {
        App::with_env(backend, &[], |_| {}).await
    }

    pub async fn with_env(
        backend: mydia_db::Backend,
        extra: &[(&str, &str)],
        services: impl FnOnce(&mut ServicesBuilder),
    ) -> App {
        let test_db = TestDb::migrated(backend).await;
        let mut env = HashMap::from([
            ("GUARDIAN_SECRET_KEY".to_owned(), fx("jwt_secret")),
            ("SECRET_KEY_BASE".to_owned(), fx("secret_key_base")),
        ]);
        for (k, v) in extra {
            env.insert((*k).to_owned(), (*v).to_owned());
        }
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(default_now()));
        let feature = AccountsFeature;
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(16),
            clock: clock.clone(),
            config,
        };
        let mut builder = ServicesBuilder::default();
        services(&mut builder);
        feature.provide(&ctx, &mut builder).unwrap();
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: builder.build(),
            settings: Arc::new(SettingsRegistry::new(feature.settings()).unwrap()),
        };
        feature.start(&state);
        feature.after_start(&state).await;
        let features: Vec<Arc<dyn Feature>> = vec![Arc::new(AccountsFeature)];
        let router = api_router(state.clone(), &features)
            .merge(feature.browser_routes().with_state(state.clone()));
        App {
            router,
            state,
            clock,
            _db: test_db,
        }
    }

    pub fn accounts(&self) -> Accounts {
        Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        )
    }

    pub async fn send(&self, req: Request<Body>) -> Resp {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        Resp {
            status,
            headers,
            body,
        }
    }

    pub async fn json(&self, method: &str, uri: &str, body: Value, cookie: Option<&str>) -> Resp {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-mydia-csrf", "1");
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        self.send(req.body(Body::from(body.to_string())).unwrap())
            .await
    }

    pub async fn get(&self, uri: &str, cookie: Option<&str>) -> Resp {
        let mut req = Request::get(uri);
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        self.send(req.body(Body::empty()).unwrap()).await
    }

    pub async fn create_user(&self, username: &str, role: Role, password: &str) -> Uuid {
        self.accounts()
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: None,
                role,
                password: Some(password.to_owned()),
            })
            .await
            .unwrap()
            .id
    }

    pub async fn login(&self, username: &str, password: &str) -> Resp {
        self.json(
            "POST",
            "/api/v1/accounts/session",
            json!({"username": username, "password": password}),
            None,
        )
        .await
    }

    pub async fn session_for(&self, username: &str, password: &str) -> String {
        let res = self.login(username, password).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        res.cookie("mydia_session").unwrap()
    }

    pub async fn user_row(&self, id: Uuid) -> users::Model {
        users::Entity::find_by_id(mydia_db::types::DbUuid(id))
            .one(self.state.db.conn())
            .await
            .unwrap()
            .unwrap()
    }
}

impl Resp {
    pub fn set_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect()
    }

    pub fn set_cookie(&self, name: &str) -> Option<String> {
        self.set_cookies()
            .into_iter()
            .find(|c| c.starts_with(&format!("{name}=")))
    }

    pub fn cookie(&self, name: &str) -> Option<String> {
        let header = self.set_cookie(name)?;
        let pair = header.split(';').next().unwrap().trim().to_owned();
        (pair.len() > name.len() + 1).then_some(pair)
    }

    pub fn location(&self) -> &str {
        self.headers
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn cbor_header(out: &mut Vec<u8>, major: u8, len: usize) {
    let major = major << 5;
    if len < 24 {
        out.push(major | u8::try_from(len).unwrap());
    } else if let Ok(len) = u8::try_from(len) {
        out.push(major | 0x18);
        out.push(len);
    } else if let Ok(len) = u16::try_from(len) {
        out.push(major | 0x19);
        out.extend_from_slice(&len.to_be_bytes());
    } else {
        out.push(major | 0x1a);
        out.extend_from_slice(&(u32::try_from(len).unwrap()).to_be_bytes());
    }
}

fn cbor_int(out: &mut Vec<u8>, value: i64) {
    if value >= 0 {
        cbor_header(out, 0, usize::try_from(value).unwrap());
    } else {
        let encoded = usize::try_from(-1_i64 - value).unwrap();
        cbor_header(out, 1, encoded);
    }
}

fn cbor_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    cbor_header(out, 2, bytes.len());
    out.extend_from_slice(bytes);
}

fn cbor_text(out: &mut Vec<u8>, text: &str) {
    cbor_header(out, 3, text.len());
    out.extend_from_slice(text.as_bytes());
}

/// A registration attestation format the software authenticator can produce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttestationFormat {
    None,
    PackedCertificate,
    PackedSelf,
    Tpm,
}

/// A software `WebAuthn` authenticator over P-256.
pub struct SoftAuthenticator {
    pub credential_id: Vec<u8>,
    signing: SigningKey,
    pub user_handle: Option<Vec<u8>>,
    pub sign_count: u32,
    pub attestation: AttestationFormat,
    pub invalid_signature: bool,
}

impl SoftAuthenticator {
    pub fn new() -> Self {
        let mut credential_id = vec![0u8; 16];
        rand::rng().fill_bytes(&mut credential_id);
        Self {
            credential_id,
            signing: SigningKey::generate(),
            user_handle: None,
            sign_count: 0,
            attestation: AttestationFormat::None,
            invalid_signature: false,
        }
    }

    pub fn for_user(mut self, user_id: Uuid) -> Self {
        self.user_handle = Some(user_id.as_bytes().to_vec());
        self
    }

    pub fn with_attestation(mut self, attestation: AttestationFormat) -> Self {
        self.attestation = attestation;
        self
    }

    pub fn with_invalid_signature(mut self) -> Self {
        self.invalid_signature = true;
        self
    }

    pub fn credential_id(&self) -> String {
        b64(&self.credential_id)
    }

    fn verifying(&self) -> VerifyingKey {
        *self.signing.verifying_key()
    }

    fn cose_key(&self) -> Vec<u8> {
        let verifying = self.verifying();
        let point = verifying.to_sec1_point(false);
        let bytes = point.as_bytes();
        let mut out = Vec::new();
        cbor_header(&mut out, 5, 5);
        cbor_int(&mut out, 1);
        cbor_int(&mut out, 2);
        cbor_int(&mut out, 3);
        cbor_int(&mut out, -7);
        cbor_int(&mut out, -1);
        cbor_int(&mut out, 1);
        cbor_int(&mut out, -2);
        cbor_bytes(&mut out, &bytes[1..33]);
        cbor_int(&mut out, -3);
        cbor_bytes(&mut out, &bytes[33..65]);
        out
    }

    fn ceremony(options: &Value, origin: &str) -> (String, String, String) {
        let challenge = options["challenge"].as_str().unwrap().to_owned();
        let rp_id = options
            .get("rpId")
            .and_then(Value::as_str)
            .or_else(|| options["rp"]["id"].as_str())
            .unwrap()
            .to_owned();
        (challenge, rp_id, origin.to_owned())
    }

    pub fn attest(&self, options: &Value, origin: &str) -> Value {
        self.attest_with(options, origin, origin, None)
    }

    /// Attests with explicit `client_origin` and `rp_id` overrides (for
    /// origin/relying-party rejection tests).
    pub fn attest_with(
        &self,
        options: &Value,
        ceremony_origin: &str,
        client_origin: &str,
        rp_id_override: Option<&str>,
    ) -> Value {
        let (challenge, rp_id, _) = Self::ceremony(options, ceremony_origin);
        let rp_id = rp_id_override.unwrap_or(&rp_id);
        let client_data = json!({
            "type": "webauthn.create",
            "challenge": challenge,
            "origin": client_origin,
            "crossOrigin": false,
        });
        let client_data = serde_json::to_vec(&client_data).unwrap();
        let cose = self.cose_key();
        let mut auth_data = Vec::new();
        auth_data.extend_from_slice(&Sha256::digest(rp_id.as_bytes()));
        auth_data.push(0x40 | 0x04 | 0x01);
        auth_data.extend_from_slice(&self.sign_count.to_be_bytes());
        auth_data.extend_from_slice(&[0u8; 16]);
        auth_data
            .extend_from_slice(&(u16::try_from(self.credential_id.len()).unwrap()).to_be_bytes());
        auth_data.extend_from_slice(&self.credential_id);
        auth_data.extend_from_slice(&cose);
        let client_data_hash = Sha256::digest(&client_data);
        let mut signed_attestation = auth_data.clone();
        signed_attestation.extend_from_slice(&client_data_hash);
        let (fmt, stmt) = match self.attestation {
            AttestationFormat::None => ("none", empty_map()),
            AttestationFormat::PackedSelf => {
                let signature = self.sign_credential(&signed_attestation);
                ("packed", packed_statement(&signature, None))
            }
            AttestationFormat::PackedCertificate => {
                let (cert, key) = self_signed_attestation_cert();
                let signature =
                    sign_with_cert_key(&key, &signed_attestation, self.invalid_signature);
                ("packed", packed_statement(&signature, Some(&cert)))
            }
            AttestationFormat::Tpm => {
                let pub_area = self.tpm_pub_area();
                let cert_info = tpm_cert_info(&signed_attestation, &pub_area);
                let (cert, key) = self_signed_attestation_cert();
                let signature = sign_with_cert_key(&key, &cert_info, self.invalid_signature);
                (
                    "tpm",
                    tpm_statement(&signature, &cert, &cert_info, &pub_area),
                )
            }
        };
        let mut att = Vec::new();
        cbor_header(&mut att, 5, 3);
        cbor_text(&mut att, "fmt");
        cbor_text(&mut att, fmt);
        cbor_text(&mut att, "attStmt");
        att.extend_from_slice(&stmt);
        cbor_text(&mut att, "authData");
        cbor_bytes(&mut att, &auth_data);
        let id = self.credential_id();
        json!({
            "id": id,
            "rawId": id,
            "type": "public-key",
            "response": {
                "attestationObject": b64(&att),
                "clientDataJSON": b64(&client_data),
                "transports": ["internal"],
            }
        })
    }

    fn sign_credential(&self, message: &[u8]) -> Vec<u8> {
        if self.invalid_signature {
            return vec![0u8; 8];
        }
        let signature: p256::ecdsa::Signature = self.signing.sign(message);
        signature.to_der().as_bytes().to_vec()
    }

    fn tpm_pub_area(&self) -> Vec<u8> {
        let verifying = self.verifying();
        let point = verifying.to_sec1_point(false);
        let bytes = point.as_bytes();
        let mut out = Vec::new();
        out.extend_from_slice(&0x0023u16.to_be_bytes());
        out.extend_from_slice(&0x000Bu16.to_be_bytes());
        out.extend_from_slice(&[0u8; 4]);
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0x0010u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&0x0003u16.to_be_bytes());
        out.extend_from_slice(&0x0010u16.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&32u16.to_be_bytes());
        out.extend_from_slice(&bytes[1..33]);
        out.extend_from_slice(&32u16.to_be_bytes());
        out.extend_from_slice(&bytes[33..65]);
        out
    }

    pub fn assert(&mut self, options: &Value, origin: &str) -> Value {
        let count = self.sign_count + 1;
        let payload = self.assert_with(
            options,
            origin,
            count,
            true,
            None,
            client_origin_override(origin),
            None,
        );
        self.sign_count = count;
        payload
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "test helper exposing every ceremony override explicitly"
    )]
    pub fn assert_with(
        &mut self,
        options: &Value,
        ceremony_origin: &str,
        sign_count: u32,
        user_verified: bool,
        rp_id_override: Option<&str>,
        client_origin: &str,
        user_handle_override: Option<&[u8]>,
    ) -> Value {
        let (challenge, rp_id, _) = Self::ceremony(options, ceremony_origin);
        let rp_id = rp_id_override.unwrap_or(&rp_id);
        let client_data = json!({
            "type": "webauthn.get",
            "challenge": challenge,
            "origin": client_origin,
            "crossOrigin": false,
        });
        let client_data = serde_json::to_vec(&client_data).unwrap();
        let mut auth_data = Vec::new();
        auth_data.extend_from_slice(&Sha256::digest(rp_id.as_bytes()));
        let mut flags = 0x01;
        if user_verified {
            flags |= 0x04;
        }
        auth_data.push(flags);
        auth_data.extend_from_slice(&sign_count.to_be_bytes());
        let mut signed = auth_data.clone();
        signed.extend_from_slice(&Sha256::digest(&client_data));
        let signature: p256::ecdsa::Signature = self.signing.sign(&signed);
        let der = signature.to_der();
        let handle = user_handle_override.or(self.user_handle.as_deref());
        let id = self.credential_id();
        let mut response = serde_json::Map::new();
        response.insert("authenticatorData".into(), Value::from(b64(&auth_data)));
        response.insert("clientDataJSON".into(), Value::from(b64(&client_data)));
        response.insert("signature".into(), Value::from(b64(der.as_bytes())));
        if let Some(handle) = handle {
            response.insert("userHandle".into(), Value::from(b64(handle)));
        }
        json!({
            "id": id,
            "rawId": id,
            "type": "public-key",
            "response": Value::Object(response),
        })
    }
}

fn empty_map() -> Vec<u8> {
    let mut out = Vec::new();
    cbor_header(&mut out, 5, 0);
    out
}

fn packed_statement(signature: &[u8], cert: Option<&[u8]>) -> Vec<u8> {
    let mut stmt = Vec::new();
    cbor_header(&mut stmt, 5, if cert.is_some() { 3 } else { 2 });
    cbor_text(&mut stmt, "alg");
    cbor_int(&mut stmt, -7);
    cbor_text(&mut stmt, "sig");
    cbor_bytes(&mut stmt, signature);
    if let Some(cert) = cert {
        cbor_text(&mut stmt, "x5c");
        cbor_header(&mut stmt, 4, 1);
        cbor_bytes(&mut stmt, cert);
    }
    stmt
}

fn tpm_statement(signature: &[u8], cert: &[u8], cert_info: &[u8], pub_area: &[u8]) -> Vec<u8> {
    let mut stmt = Vec::new();
    cbor_header(&mut stmt, 5, 6);
    cbor_text(&mut stmt, "ver");
    cbor_text(&mut stmt, "2.0");
    cbor_text(&mut stmt, "alg");
    cbor_int(&mut stmt, -7);
    cbor_text(&mut stmt, "sig");
    cbor_bytes(&mut stmt, signature);
    cbor_text(&mut stmt, "x5c");
    cbor_header(&mut stmt, 4, 1);
    cbor_bytes(&mut stmt, cert);
    cbor_text(&mut stmt, "certInfo");
    cbor_bytes(&mut stmt, cert_info);
    cbor_text(&mut stmt, "pubArea");
    cbor_bytes(&mut stmt, pub_area);
    stmt
}

fn self_signed_attestation_cert() -> (Vec<u8>, KeyPair) {
    let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let mut params = CertificateParams::default();
    let mut name = DistinguishedName::new();
    name.push(DnType::CountryName, "US");
    name.push(DnType::OrganizationName, "Mydia");
    name.push(DnType::OrganizationalUnitName, "Authenticator Attestation");
    name.push(DnType::CommonName, "Mydia Soft Authenticator");
    params.distinguished_name = name;
    params.is_ca = rcgen::IsCa::NoCa;
    let cert = params.self_signed(&key).unwrap();
    (cert.der().to_vec(), key)
}

fn sign_with_cert_key(key: &KeyPair, message: &[u8], invalid: bool) -> Vec<u8> {
    if invalid {
        vec![0u8; 8]
    } else {
        key.sign(message).unwrap()
    }
}

fn tpm_cert_info(signed_attestation: &[u8], pub_area: &[u8]) -> Vec<u8> {
    let extra_data = Sha256::digest(signed_attestation);
    let name_hash = Sha256::digest(pub_area);
    let mut out = Vec::new();
    out.extend_from_slice(&0xFF54_4347u32.to_be_bytes());
    out.extend_from_slice(&0x8017u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&32u16.to_be_bytes());
    out.extend_from_slice(&extra_data);
    out.extend_from_slice(&[0u8; 17]);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&34u16.to_be_bytes());
    out.extend_from_slice(&0x000Bu16.to_be_bytes());
    out.extend_from_slice(&name_hash);
    out.extend_from_slice(&0u16.to_be_bytes());
    out
}

impl Default for SoftAuthenticator {
    fn default() -> Self {
        Self::new()
    }
}

fn client_origin_override(origin: &str) -> &str {
    origin
}
