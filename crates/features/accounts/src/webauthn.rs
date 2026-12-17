//! Pure `WebAuthn` helpers: challenges, the JSON options the browser needs,
//! and verification of registration attestations and assertions. Ports
//! `Mydia.Accounts.WebAuthn`.
//!
//! Deliberate approximation: `wax_` accepts the packed/tpm/self-attestation
//! formats when `verify_trust_root: false`; Mydia asks for `attestation:
//! "none"`, so this port accepts only the `none` format browsers return.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p256::ecdsa::signature::Verifier as _;
use p256::ecdsa::{DerSignature, VerifyingKey};
use rand::RngCore as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

/// `WebAuthn.@timeout_seconds`.
pub const TIMEOUT_SECONDS: u32 = 300;
/// `WebAuthn.@algorithms` (ES256, RS256).
pub const ALGORITHMS: [i64; 2] = [-7, -257];
/// `WebAuthn.@transports`.
pub const TRANSPORTS: [&str; 6] = ["usb", "nfc", "ble", "internal", "hybrid", "smart-card"];
/// `WebAuthn.@max_credential_id_length`.
pub const MAX_CREDENTIAL_ID_LENGTH: usize = 1366;

const FLAG_UP: u8 = 0x01;
const FLAG_UV: u8 = 0x04;
const FLAG_AT: u8 = 0x40;

/// Why `WebAuthn` verification failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WebAuthnError {
    #[error("malformed payload")]
    Malformed,
    #[error("unsupported attestation")]
    UnsupportedAttestation,
    #[error("no credential data")]
    NoCredentialData,
    #[error("invalid registration")]
    InvalidRegistration,
    #[error("invalid assertion")]
    InvalidAssertion,
}

/// A `WebAuthn` challenge as stored in the signed session cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub bytes: Vec<u8>,
    pub rp_id: String,
    pub origin: String,
    /// `"required"` (passwordless) or `"preferred"` (second factor /
    /// registration).
    pub user_verification: String,
}

impl Challenge {
    pub fn new(rp_id: &str, origin: &str, user_verification: &str) -> Self {
        let mut bytes = vec![0u8; 32];
        rand::rng().fill_bytes(&mut bytes);
        Self {
            bytes,
            rp_id: rp_id.to_owned(),
            origin: origin.to_owned(),
            user_verification: user_verification.to_owned(),
        }
    }

    pub fn encoded(&self) -> String {
        encode64(&self.bytes)
    }
}

/// The credential verified by a registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRegistration {
    pub credential_id: String,
    /// The COSE key in Erlang's external term format (as Elixir stores it).
    pub public_key: Vec<u8>,
    pub sign_count: u32,
    pub aaguid: Option<String>,
    pub transports: Vec<String>,
}

/// The result of a verified assertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAssertion {
    pub sign_count: u32,
    pub user_handle: Option<Vec<u8>>,
}

pub fn encode64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn decode64(value: &str) -> Result<Vec<u8>, WebAuthnError> {
    URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| WebAuthnError::Malformed)
}

/// `WebAuthn.user_handle/1`: the user's UUID as 16 raw bytes.
pub fn user_handle(user_id: Uuid) -> Vec<u8> {
    user_id.as_bytes().to_vec()
}

/// The public key JSON request options for `navigator.credentials.create`.
/// `exclude` holds `(credential_id, transports)` pairs.
pub fn registration_options(
    challenge: &Challenge,
    user_id: Uuid,
    username: Option<&str>,
    display_name: Option<&str>,
    exclude: &[(String, Vec<String>)],
) -> Value {
    let display = display_name.or(username);
    let exclude: Vec<Value> = exclude
        .iter()
        .map(|(id, transports)| descriptor(id, transports))
        .collect();
    json!({
        "challenge": challenge.encoded(),
        "rp": {"id": challenge.rp_id, "name": "Mydia"},
        "user": {
            "id": encode64(&user_handle(user_id)),
            "name": username,
            "displayName": display,
        },
        "pubKeyCredParams": ALGORITHMS
            .iter()
            .map(|alg| json!({"type": "public-key", "alg": alg}))
            .collect::<Vec<_>>(),
        "timeout": TIMEOUT_SECONDS * 1000,
        "attestation": "none",
        "authenticatorSelection": {
            "residentKey": "required",
            "requireResidentKey": true,
            "userVerification": "preferred",
        },
        "excludeCredentials": exclude,
    })
}

/// The public key JSON request options for `navigator.credentials.get`.
pub fn authentication_options(challenge: &Challenge, allow: &[(String, Vec<String>)]) -> Value {
    let allow: Vec<Value> = allow
        .iter()
        .map(|(id, transports)| descriptor(id, transports))
        .collect();
    json!({
        "challenge": challenge.encoded(),
        "rpId": challenge.rp_id,
        "timeout": TIMEOUT_SECONDS * 1000,
        "userVerification": challenge.user_verification,
        "allowCredentials": allow,
    })
}

fn descriptor(id: &str, transports: &[String]) -> Value {
    json!({"type": "public-key", "id": id, "transports": transports})
}

/// `WebAuthn.credential_id/1`.
pub fn credential_id(payload: &Value) -> Result<String, WebAuthnError> {
    payload
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= MAX_CREDENTIAL_ID_LENGTH)
        .map(str::to_owned)
        .ok_or(WebAuthnError::Malformed)
}

/// `WebAuthn.verify_registration/2`.
pub fn verify_registration(
    challenge: &Challenge,
    payload: &Value,
) -> Result<VerifiedRegistration, WebAuthnError> {
    let response = payload
        .get("response")
        .and_then(Value::as_object)
        .ok_or(WebAuthnError::Malformed)?;
    let att = response
        .get("attestationObject")
        .and_then(Value::as_str)
        .ok_or(WebAuthnError::Malformed)?;
    let cdj = response
        .get("clientDataJSON")
        .and_then(Value::as_str)
        .ok_or(WebAuthnError::Malformed)?;
    let att_bin = decode64(att)?;
    let client_data = decode64(cdj)?;
    verify_client_data(&client_data, "webauthn.create", challenge)?;

    let decoded = decode_cbor(&att_bin)?;
    let map = decoded.as_map().ok_or(WebAuthnError::Malformed)?;
    let mut fmt = None;
    let mut auth_data = None;
    for (key, value) in map {
        match key.as_text() {
            Some("fmt") => fmt = value.as_text().map(str::to_owned),
            Some("authData") => {
                auth_data = Some(match value {
                    Cbor::Bytes(bytes) => bytes.clone(),
                    Cbor::Tag(_, inner) => {
                        inner.as_bytes().ok_or(WebAuthnError::Malformed)?.to_vec()
                    }
                    _ => return Err(WebAuthnError::Malformed),
                });
            }
            Some("attStmt") if value.as_map().is_none() => {
                return Err(WebAuthnError::Malformed);
            }
            _ => {}
        }
    }
    // SIMPLIFIED(table:user_passkeys): only the `none` attestation format is
    // accepted; Elixir's wax_ also accepts packed/tpm/self-attestation with no
    // trust-root verification. A full port accepts those formats.
    if fmt.as_deref() != Some("none") {
        return Err(WebAuthnError::UnsupportedAttestation);
    }
    let auth_data = auth_data.ok_or(WebAuthnError::Malformed)?;
    let parsed = parse_auth_data(&auth_data, challenge.rp_id.as_str())?;
    if !parsed.up {
        return Err(WebAuthnError::InvalidRegistration);
    }
    let attested = parsed.attested.ok_or(WebAuthnError::NoCredentialData)?;
    let cose = CoseKey::from_cbor(&attested.public_key)?;
    let public_key = cose.to_erlang_term();
    let aaguid = if attested.aaguid.iter().all(|b| *b == 0) {
        None
    } else {
        Some(hex(&attested.aaguid))
    };
    let transports = response
        .get("transports")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .filter(|t| TRANSPORTS.contains(t))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok(VerifiedRegistration {
        credential_id: encode64(&attested.credential_id),
        public_key,
        sign_count: parsed.sign_count,
        aaguid,
        transports,
    })
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// `WebAuthn.verify_authentication/4`.
pub fn verify_authentication(
    challenge: &Challenge,
    payload: &Value,
    expected_credential_id: &str,
    public_key_erlang: &[u8],
) -> Result<VerifiedAssertion, WebAuthnError> {
    let id = payload
        .get("id")
        .and_then(Value::as_str)
        .ok_or(WebAuthnError::Malformed)?;
    if id != expected_credential_id {
        return Err(WebAuthnError::InvalidAssertion);
    }
    let response = payload
        .get("response")
        .and_then(Value::as_object)
        .ok_or(WebAuthnError::Malformed)?;
    let ad = response
        .get("authenticatorData")
        .and_then(Value::as_str)
        .ok_or(WebAuthnError::Malformed)?;
    let cdj = response
        .get("clientDataJSON")
        .and_then(Value::as_str)
        .ok_or(WebAuthnError::Malformed)?;
    let sig = response
        .get("signature")
        .and_then(Value::as_str)
        .ok_or(WebAuthnError::Malformed)?;
    let auth_data = decode64(ad)?;
    let client_data = decode64(cdj)?;
    let signature = decode64(sig)?;
    let user_handle = match response.get("userHandle") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(decode64(s)?),
        Some(_) => return Err(WebAuthnError::Malformed),
    };
    verify_client_data(&client_data, "webauthn.get", challenge)?;
    let parsed = parse_auth_data(&auth_data, challenge.rp_id.as_str())?;
    if !parsed.up {
        return Err(WebAuthnError::InvalidAssertion);
    }
    if challenge.user_verification == "required" && !parsed.uv {
        return Err(WebAuthnError::InvalidAssertion);
    }
    let cose = CoseKey::from_erlang_term(public_key_erlang)?;
    let mut signed = Vec::with_capacity(auth_data.len() + 32);
    signed.extend_from_slice(&auth_data);
    signed.extend_from_slice(&Sha256::digest(&client_data));
    cose.verify(&signed, &signature)?;
    Ok(VerifiedAssertion {
        sign_count: parsed.sign_count,
        user_handle,
    })
}

fn verify_client_data(
    client_data: &[u8],
    expected_type: &str,
    challenge: &Challenge,
) -> Result<(), WebAuthnError> {
    let value: Value = serde_json::from_slice(client_data).map_err(|_| WebAuthnError::Malformed)?;
    let object = value.as_object().ok_or(WebAuthnError::Malformed)?;
    if object.get("type").and_then(Value::as_str) != Some(expected_type) {
        return Err(WebAuthnError::Malformed);
    }
    if object.get("challenge").and_then(Value::as_str) != Some(challenge.encoded().as_str()) {
        return Err(WebAuthnError::Malformed);
    }
    if object.get("origin").and_then(Value::as_str) != Some(challenge.origin.as_str()) {
        return Err(WebAuthnError::Malformed);
    }
    if object.get("crossOrigin").and_then(Value::as_bool) == Some(true) {
        return Err(WebAuthnError::Malformed);
    }
    Ok(())
}

struct Attested {
    aaguid: Vec<u8>,
    credential_id: Vec<u8>,
    public_key: Cbor,
}

struct ParsedAuthData {
    up: bool,
    uv: bool,
    sign_count: u32,
    attested: Option<Attested>,
}

fn parse_auth_data(data: &[u8], rp_id: &str) -> Result<ParsedAuthData, WebAuthnError> {
    if data.len() < 37 {
        return Err(WebAuthnError::Malformed);
    }
    let expected = Sha256::digest(rp_id.as_bytes());
    if data[..32] != expected[..] {
        return Err(WebAuthnError::Malformed);
    }
    let flags = data[32];
    let sign_count = u32::from_be_bytes([data[33], data[34], data[35], data[36]]);
    let mut attested = None;
    if flags & FLAG_AT != 0 {
        if data.len() < 55 {
            return Err(WebAuthnError::Malformed);
        }
        let aaguid = data[37..53].to_vec();
        let len = usize::from(u16::from_be_bytes([data[53], data[54]]));
        let key_start = 55usize.checked_add(len).ok_or(WebAuthnError::Malformed)?;
        if data.len() <= key_start {
            return Err(WebAuthnError::Malformed);
        }
        let credential_id = data[55..key_start].to_vec();
        let (public_key, _) = decode_cbor_prefix(&data[key_start..])?;
        attested = Some(Attested {
            aaguid,
            credential_id,
            public_key,
        });
    }
    Ok(ParsedAuthData {
        up: flags & FLAG_UP != 0,
        uv: flags & FLAG_UV != 0,
        sign_count,
        attested,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ErlangValue {
    Int(i64),
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CoseKey {
    Ec2 { alg: i64, x: Vec<u8>, y: Vec<u8> },
    Rsa { alg: i64, n: Vec<u8>, e: Vec<u8> },
}

impl CoseKey {
    fn from_cbor(map: &Cbor) -> Result<Self, WebAuthnError> {
        let entries = map.as_map().ok_or(WebAuthnError::Malformed)?;
        let mut ints = BTreeMap::new();
        let mut bytes = BTreeMap::new();
        for (k, v) in entries {
            let Some(key) = k.as_int() else {
                continue;
            };
            if let Some(i) = v.as_int() {
                ints.insert(key, i);
            } else if let Some(b) = v.as_bytes() {
                bytes.insert(key, b.to_vec());
            }
        }
        Self::from_parts(&ints, &bytes)
    }

    fn from_erlang_term(data: &[u8]) -> Result<Self, WebAuthnError> {
        let map = decode_erlang_map(data)?;
        let mut ints = BTreeMap::new();
        let mut bytes = BTreeMap::new();
        for (k, v) in map {
            match v {
                ErlangValue::Int(i) => {
                    ints.insert(k, i);
                }
                ErlangValue::Bytes(b) => {
                    bytes.insert(k, b);
                }
            }
        }
        Self::from_parts(&ints, &bytes)
    }

    fn from_parts(
        ints: &BTreeMap<i64, i64>,
        bytes: &BTreeMap<i64, Vec<u8>>,
    ) -> Result<Self, WebAuthnError> {
        let kty = *ints.get(&1).ok_or(WebAuthnError::Malformed)?;
        let alg = *ints.get(&3).ok_or(WebAuthnError::Malformed)?;
        match kty {
            2 => {
                if alg != -7 || *ints.get(&-1).unwrap_or(&1) != 1 {
                    return Err(WebAuthnError::Malformed);
                }
                let x = bytes.get(&-2).cloned().ok_or(WebAuthnError::Malformed)?;
                let y = bytes.get(&-3).cloned().ok_or(WebAuthnError::Malformed)?;
                Ok(Self::Ec2 { alg, x, y })
            }
            3 => {
                if alg != -257 {
                    return Err(WebAuthnError::Malformed);
                }
                let n = bytes.get(&-1).cloned().ok_or(WebAuthnError::Malformed)?;
                let e = bytes.get(&-2).cloned().ok_or(WebAuthnError::Malformed)?;
                Ok(Self::Rsa { alg, n, e })
            }
            _ => Err(WebAuthnError::Malformed),
        }
    }

    fn to_erlang_term(&self) -> Vec<u8> {
        let mut entries = BTreeMap::new();
        match self {
            Self::Ec2 { alg, x, y } => {
                entries.insert(1, ErlangValue::Int(2));
                entries.insert(3, ErlangValue::Int(*alg));
                entries.insert(-1, ErlangValue::Int(1));
                entries.insert(-2, ErlangValue::Bytes(x.clone()));
                entries.insert(-3, ErlangValue::Bytes(y.clone()));
            }
            Self::Rsa { alg, n, e } => {
                entries.insert(1, ErlangValue::Int(3));
                entries.insert(3, ErlangValue::Int(*alg));
                entries.insert(-1, ErlangValue::Bytes(n.clone()));
                entries.insert(-2, ErlangValue::Bytes(e.clone()));
            }
        }
        encode_erlang_map(&entries)
    }

    fn verify(&self, message: &[u8], signature: &[u8]) -> Result<(), WebAuthnError> {
        match self {
            Self::Ec2 { alg: -7, x, y } => {
                if x.len() != 32 || y.len() != 32 {
                    return Err(WebAuthnError::Malformed);
                }
                let mut sec1 = Vec::with_capacity(65);
                sec1.push(0x04);
                sec1.extend_from_slice(x);
                sec1.extend_from_slice(y);
                let key = VerifyingKey::from_sec1_bytes(&sec1)
                    .map_err(|_| WebAuthnError::InvalidAssertion)?;
                let sig = DerSignature::from_bytes(signature)
                    .map_err(|_| WebAuthnError::InvalidAssertion)?;
                key.verify(message, &sig)
                    .map_err(|_| WebAuthnError::InvalidAssertion)
            }
            Self::Rsa { n, e, .. } => {
                let n_bits = u32::try_from(n.len())
                    .ok()
                    .and_then(|len| len.checked_mul(8))
                    .ok_or(WebAuthnError::Malformed)?;
                let e_bits = u32::try_from(e.len())
                    .ok()
                    .and_then(|len| len.checked_mul(8))
                    .ok_or(WebAuthnError::Malformed)?;
                let modulus = rsa::BoxedUint::from_be_slice(n, n_bits)
                    .map_err(|_| WebAuthnError::Malformed)?;
                let exponent = rsa::BoxedUint::from_be_slice(e, e_bits)
                    .map_err(|_| WebAuthnError::Malformed)?;
                let key =
                    rsa::PublicKey::new(modulus, exponent).map_err(|_| WebAuthnError::Malformed)?;
                key.pkcs1v15_verify::<Sha256>(message, signature)
                    .map_err(|_| WebAuthnError::InvalidAssertion)
            }
            Self::Ec2 { .. } => Err(WebAuthnError::Malformed),
        }
    }
}

fn encode_erlang_map(entries: &BTreeMap<i64, ErlangValue>) -> Vec<u8> {
    let mut out = vec![131, 116];
    let count = u32::try_from(entries.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&count.to_be_bytes());
    for (key, value) in entries {
        encode_erlang_value(&mut out, *key);
        match value {
            ErlangValue::Int(i) => encode_erlang_value(&mut out, *i),
            ErlangValue::Bytes(bytes) => {
                out.push(109);
                let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(bytes);
            }
        }
    }
    out
}

fn encode_erlang_value(out: &mut Vec<u8>, value: i64) {
    if let Ok(small) = u8::try_from(value) {
        out.push(97);
        out.push(small);
    } else if let Ok(i) = i32::try_from(value) {
        out.push(98);
        out.extend_from_slice(&i.to_be_bytes());
    } else {
        // SMALL_BIG_EXT for values outside i32.
        out.push(110);
        out.push(8);
        out.push(0);
        out.extend_from_slice(&value.to_be_bytes());
    }
}

fn decode_erlang_map(data: &[u8]) -> Result<BTreeMap<i64, ErlangValue>, WebAuthnError> {
    if data.first() != Some(&131) {
        return Err(WebAuthnError::Malformed);
    }
    let mut pos = 1;
    if data.get(pos) != Some(&116) {
        return Err(WebAuthnError::Malformed);
    }
    pos += 1;
    let count = read_u32(data, &mut pos)?;
    if count > 64 {
        return Err(WebAuthnError::Malformed);
    }
    let mut out = BTreeMap::new();
    for _ in 0..count {
        let key = decode_erlang_int(data, &mut pos)?;
        let value = match data.get(pos) {
            Some(97 | 98 | 110) => ErlangValue::Int(decode_erlang_int(data, &mut pos)?),
            Some(109) => {
                pos += 1;
                let len = usize::try_from(read_u32(data, &mut pos)?)
                    .map_err(|_| WebAuthnError::Malformed)?;
                let end = pos.checked_add(len).ok_or(WebAuthnError::Malformed)?;
                let bytes = data.get(pos..end).ok_or(WebAuthnError::Malformed)?.to_vec();
                pos = end;
                ErlangValue::Bytes(bytes)
            }
            _ => return Err(WebAuthnError::Malformed),
        };
        out.insert(key, value);
    }
    Ok(out)
}

fn decode_erlang_int(data: &[u8], pos: &mut usize) -> Result<i64, WebAuthnError> {
    let tag = *data.get(*pos).ok_or(WebAuthnError::Malformed)?;
    *pos += 1;
    match tag {
        97 => {
            let v = *data.get(*pos).ok_or(WebAuthnError::Malformed)?;
            *pos += 1;
            Ok(i64::from(v))
        }
        98 => {
            let bytes = data.get(*pos..*pos + 4).ok_or(WebAuthnError::Malformed)?;
            *pos += 4;
            let mut arr = [0u8; 4];
            arr.copy_from_slice(bytes);
            Ok(i64::from(i32::from_be_bytes(arr)))
        }
        110 => {
            let len = usize::from(*data.get(*pos).ok_or(WebAuthnError::Malformed)?);
            *pos += 1;
            let bytes = data
                .get(*pos..*pos + len + 1)
                .ok_or(WebAuthnError::Malformed)?;
            *pos += len + 1;
            let mut value: i64 = 0;
            for (idx, b) in bytes[1..].iter().enumerate() {
                value |= i64::from(*b) << (8 * idx);
            }
            Ok(value)
        }
        _ => Err(WebAuthnError::Malformed),
    }
}

fn read_u32(data: &[u8], pos: &mut usize) -> Result<u32, WebAuthnError> {
    let bytes = data.get(*pos..*pos + 4).ok_or(WebAuthnError::Malformed)?;
    *pos += 4;
    let mut arr = [0u8; 4];
    arr.copy_from_slice(bytes);
    Ok(u32::from_be_bytes(arr))
}

#[derive(Debug, Clone, PartialEq)]
enum Cbor {
    Int(i128),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    Tag(u64, Box<Cbor>),
    Bool(bool),
    Null,
}

impl Cbor {
    fn as_map(&self) -> Option<&[(Cbor, Cbor)]> {
        match self {
            Self::Map(map) => Some(map),
            _ => None,
        }
    }

    fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s),
            _ => None,
        }
    }

    fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(b) => Some(b),
            _ => None,
        }
    }

    fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(i) => i64::try_from(*i).ok(),
            _ => None,
        }
    }
}

fn decode_cbor(data: &[u8]) -> Result<Cbor, WebAuthnError> {
    decode_cbor_prefix(data).map(|(value, _)| value)
}

fn decode_cbor_prefix(data: &[u8]) -> Result<(Cbor, usize), WebAuthnError> {
    let mut decoder = CborDecoder { data, pos: 0 };
    let value = decoder.item(0)?;
    Ok((value, decoder.pos))
}

struct CborDecoder<'a> {
    data: &'a [u8],
    pos: usize,
}

impl CborDecoder<'_> {
    fn take(&mut self, len: usize) -> Result<&[u8], WebAuthnError> {
        let end = self.pos.checked_add(len).ok_or(WebAuthnError::Malformed)?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or(WebAuthnError::Malformed)?;
        self.pos = end;
        Ok(slice)
    }

    fn byte(&mut self) -> Result<u8, WebAuthnError> {
        let b = *self.data.get(self.pos).ok_or(WebAuthnError::Malformed)?;
        self.pos += 1;
        Ok(b)
    }

    fn length(&mut self, additional: u8) -> Result<u64, WebAuthnError> {
        match additional {
            0..=23 => Ok(u64::from(additional)),
            24 => Ok(u64::from(self.byte()?)),
            25 => {
                let bytes = self.take(2)?;
                Ok(u64::from(u16::from_be_bytes([bytes[0], bytes[1]])))
            }
            26 => {
                let bytes = self.take(4)?;
                Ok(u64::from(u32::from_be_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3],
                ])))
            }
            27 => {
                let bytes = self.take(8)?;
                let mut arr = [0u8; 8];
                arr.copy_from_slice(bytes);
                Ok(u64::from_be_bytes(arr))
            }
            _ => Err(WebAuthnError::Malformed),
        }
    }

    fn item(&mut self, depth: u8) -> Result<Cbor, WebAuthnError> {
        if depth > 16 {
            return Err(WebAuthnError::Malformed);
        }
        let initial = self.byte()?;
        let major = initial >> 5;
        let additional = initial & 0x1f;
        match major {
            0 => {
                let n = self.length(additional)?;
                Ok(Cbor::Int(i128::from(n)))
            }
            1 => {
                let n = self.length(additional)?;
                Ok(Cbor::Int(-1 - i128::from(n)))
            }
            2 => {
                let len = usize::try_from(self.length(additional)?)
                    .map_err(|_| WebAuthnError::Malformed)?;
                Ok(Cbor::Bytes(self.take(len)?.to_vec()))
            }
            3 => {
                let len = usize::try_from(self.length(additional)?)
                    .map_err(|_| WebAuthnError::Malformed)?;
                let text = String::from_utf8(self.take(len)?.to_vec())
                    .map_err(|_| WebAuthnError::Malformed)?;
                Ok(Cbor::Text(text))
            }
            4 => {
                let len = self.length(additional)?;
                if len > 4096 {
                    return Err(WebAuthnError::Malformed);
                }
                let mut items = Vec::new();
                for _ in 0..len {
                    items.push(self.item(depth + 1)?);
                }
                Ok(Cbor::Array(items))
            }
            5 => {
                let len = self.length(additional)?;
                if len > 1024 {
                    return Err(WebAuthnError::Malformed);
                }
                let mut map = Vec::new();
                for _ in 0..len {
                    let k = self.item(depth + 1)?;
                    let v = self.item(depth + 1)?;
                    map.push((k, v));
                }
                Ok(Cbor::Map(map))
            }
            6 => {
                let tag = self.length(additional)?;
                let inner = self.item(depth + 1)?;
                Ok(Cbor::Tag(tag, Box::new(inner)))
            }
            7 => match additional {
                20 => Ok(Cbor::Bool(false)),
                21 => Ok(Cbor::Bool(true)),
                22 => Ok(Cbor::Null),
                _ => Err(WebAuthnError::Malformed),
            },
            _ => Err(WebAuthnError::Malformed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erlang_term_round_trips_a_cose_map() {
        let key = CoseKey::Ec2 {
            alg: -7,
            x: vec![1; 32],
            y: vec![2; 32],
        };
        let encoded = key.to_erlang_term();
        assert_eq!(encoded[0], 131);
        assert_eq!(CoseKey::from_erlang_term(&encoded), Ok(key));
    }

    #[test]
    fn ecdsa_verifies_a_der_signature() {
        use p256::ecdsa::SigningKey;
        use p256::ecdsa::signature::Signer as _;
        use p256::elliptic_curve::Generate as _;

        let signing = SigningKey::generate();
        let verifying = signing.verifying_key();
        let point = verifying.to_sec1_point(false);
        let bytes = point.as_bytes();
        let x = bytes[1..33].to_vec();
        let y = bytes[33..65].to_vec();
        let key = CoseKey::Ec2 { alg: -7, x, y };
        let message = b"webauthn message";
        let signature: p256::ecdsa::Signature = signing.sign(message);
        let der: DerSignature = signature.to_der();
        assert_eq!(key.verify(message, der.as_bytes()), Ok(()));
        assert_eq!(
            key.verify(b"tampered", der.as_bytes()),
            Err(WebAuthnError::InvalidAssertion)
        );
    }
}
