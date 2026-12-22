//! `MetadataRelay.Backup.Auth`: verifies
//! `Authorization: MydiaSig signer=<b64url>, ts=<unix ms>, sig=<b64url>` on
//! backup requests.
//!
//! The signed message is `"METHOD\nPATH\nhex(sha256(body))\nTS"` with
//! lowercase hex, signed with the signer's Ed25519 key. Requests more than
//! five minutes away from the server clock are rejected before the signature
//! is checked.
//!
//! The handler parses the header first ([`parse`]), reads the body under its
//! cap, then calls [`Parsed::verify`]; [`verify`] does both for a body
//! already in hand.

use std::collections::HashMap;

use ed25519_dalek::{Signature, Verifier as _, VerifyingKey};
use mydia_core::error::{Classify, ErrorKind};
use sha2::{Digest as _, Sha256};

use crate::player_logs::store::lower_hex;

/// `@max_skew_ms`.
pub const MAX_SKEW_MS: i64 = 300_000;
const SIGNER_BYTES: usize = 32;
const SIG_BYTES: usize = 64;

/// A signer's raw Ed25519 public key.
pub type Signer = [u8; SIGNER_BYTES];

/// Why a request's signature was refused; [`AuthError::code`] is the
/// `error` of the 401 body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("missing")]
    Missing,
    #[error("malformed")]
    Malformed,
    #[error("skew")]
    Skew,
    #[error("bad_signature")]
    BadSignature,
}

impl AuthError {
    /// The Elixir reason atom, as the handler sends it.
    pub fn code(self) -> &'static str {
        match self {
            AuthError::Missing => "missing",
            AuthError::Malformed => "malformed",
            AuthError::Skew => "skew",
            AuthError::BadSignature => "bad_signature",
        }
    }

    /// Every auth failure is a 401.
    pub fn status(self) -> u16 {
        401
    }
}

impl Classify for AuthError {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Unauthorized
    }
}

/// A parsed header: `%{signer, ts, sig}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub signer: Signer,
    pub ts: i64,
    pub sig: [u8; SIG_BYTES],
}

/// `Auth.parse/1`. `None` (no header) is `Missing`; anything that is not
/// `MydiaSig ` followed by a 32-byte `signer`, a 64-byte `sig` and an integer
/// `ts` is `Malformed`.
pub fn parse(header: Option<&str>) -> Result<Parsed, AuthError> {
    let header = header.ok_or(AuthError::Missing)?;
    let rest = header
        .strip_prefix("MydiaSig ")
        .ok_or(AuthError::Malformed)?;
    // `Map.new/1`: a repeated key keeps its last value.
    let fields: HashMap<&str, &str> = rest
        .split(',')
        .map(str::trim)
        .filter_map(|part| part.split_once('='))
        .collect();
    let signer = decode::<SIGNER_BYTES>(fields.get("signer").copied())?;
    let sig = decode::<SIG_BYTES>(fields.get("sig").copied())?;
    let ts = parse_ts(fields.get("ts").copied())?;
    Ok(Parsed { signer, ts, sig })
}

impl Parsed {
    /// `Auth.verify/5`: `Skew` when `ts` is more than five minutes from
    /// `now_ms`, else the signature over `METHOD\nPATH\nhex\nTS`.
    pub fn verify(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        now_ms: i64,
    ) -> Result<(), AuthError> {
        if (i128::from(now_ms) - i128::from(self.ts)).abs() > i128::from(MAX_SKEW_MS) {
            return Err(AuthError::Skew);
        }
        let message = signed_message(method, path, body, self.ts);
        // A key that is not a curve point verifies nothing, as in
        // `:crypto.verify/5` (false, not an error).
        let key = VerifyingKey::from_bytes(&self.signer).map_err(|_| AuthError::BadSignature)?;
        key.verify(message.as_bytes(), &Signature::from_bytes(&self.sig))
            .map_err(|_| AuthError::BadSignature)
    }
}

/// [`parse`] then [`Parsed::verify`]; returns the signer.
pub fn verify(
    header: Option<&str>,
    method: &str,
    path: &str,
    body: &[u8],
    now_ms: i64,
) -> Result<Signer, AuthError> {
    let parsed = parse(header)?;
    parsed.verify(method, path, body, now_ms)?;
    Ok(parsed.signer)
}

/// The string a client signs: `METHOD\nPATH\nhex(sha256(body))\nTS`, `TS`
/// being the integer as Elixir prints it (no sign or leading zeros).
pub fn signed_message(method: &str, path: &str, body: &[u8], ts: i64) -> String {
    let hash = lower_hex(&Sha256::digest(body));
    format!("{method}\n{path}\n{hash}\n{ts}")
}

/// `Base.url_decode64(String.trim_trailing(value, "="), padding: false)` of
/// exactly `N` bytes.
fn decode<const N: usize>(value: Option<&str>) -> Result<[u8; N], AuthError> {
    let value = value.ok_or(AuthError::Malformed)?;
    decode_b64url(value)
        .and_then(|bytes| <[u8; N]>::try_from(bytes).ok())
        .ok_or(AuthError::Malformed)
}

/// base64url as Elixir's `Base.url_decode64(trim_trailing(text, "="),
/// padding: false)` reads it: padding tolerated, unused trailing bits
/// ignored.
pub fn decode_b64url(text: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    use base64::alphabet::URL_SAFE;
    use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
    const ENGINE: GeneralPurpose = GeneralPurpose::new(
        &URL_SAFE,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::RequireNone),
    );
    ENGINE.decode(text.trim_end_matches('=')).ok()
}

/// base64url without padding (`Base.url_encode64(bin, padding: false)`).
pub fn encode_b64url(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// `Integer.parse/1` with nothing left over: an optional sign and decimal
/// digits. A value past `i64` is kept saturated, which is always skew.
fn parse_ts(value: Option<&str>) -> Result<i64, AuthError> {
    let value = value.ok_or(AuthError::Malformed)?;
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AuthError::Malformed);
    }
    Ok(value.parse::<i64>().unwrap_or(if value.starts_with('-') {
        i64::MIN
    } else {
        i64::MAX
    }))
}
