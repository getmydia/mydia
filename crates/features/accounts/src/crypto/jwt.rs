//! Guardian-compatible JWTs (`Mydia.Auth.Guardian`).
//!
//! Tokens are HS512 over the raw bytes of the secret, with Guardian's claims:
//! `iss` = `aud` = `"mydia"`, `typ`, `sub` (the user UUID), `jti` (a `UUIDv4`),
//! `iat`, `nbf = iat - 1` and `exp`. Verification mirrors
//! `Guardian.Token.Jwt.Verify` with `allowed_drift: 2000`: `exp` and `nbf` are
//! each accepted within 2 s of the current time.

use chrono::{DateTime, TimeDelta, Utc};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::Deserialize;
use serde_json::{Map, Value};
use uuid::Uuid;

/// Guardian's `issuer` (also written as `aud`).
pub const ISSUER: &str = "mydia";
/// The `typ` of a session/access token.
pub const ACCESS: &str = "access";
/// Guardian's `ttl: {30, :days}`.
pub const ACCESS_TTL: TimeDelta = TimeDelta::days(30);
/// Guardian's `allowed_drift: 2000` (ms), in seconds.
const DRIFT_SECS: i64 = 2;

/// Why a token was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum JwtError {
    /// Malformed, badly signed, wrong algorithm, issuer or type, or not yet valid.
    #[error("invalid token")]
    Invalid,
    /// Well formed and signed, but past `exp` (beyond the allowed drift).
    #[error("token expired")]
    Expired,
}

/// The verified claims callers use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claims {
    pub sub: String,
    pub jti: String,
    pub exp: i64,
    /// Set on device tokens minted by remote-access pairing.
    pub device_id: Option<String>,
    /// A media token's owner (its `sub` is the device).
    pub user_id: Option<String>,
    /// A media token's `permissions`.
    pub permissions: Option<Vec<String>>,
    /// Every other claim (a sign-in challenge's device fields, say).
    pub extra: Map<String, Value>,
}

#[derive(Deserialize)]
struct RawClaims {
    sub: String,
    jti: String,
    exp: i64,
    iss: String,
    typ: String,
    nbf: Option<i64>,
    device_id: Option<String>,
    user_id: Option<String>,
    permissions: Option<Vec<String>>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

/// Issues and verifies tokens with one HS512 secret.
#[derive(Clone)]
pub struct Issuer {
    encoding: EncodingKey,
    decoding: DecodingKey,
}

impl std::fmt::Debug for Issuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Issuer { .. }")
    }
}

impl Issuer {
    /// `secret` is used as raw bytes, as Guardian uses its `secret_key` string.
    ///
    /// # Panics
    ///
    /// If `secret` is empty. The boot sequence refuses a `guardian_secret_key`
    /// shorter than 32 characters, so this is a programming error.
    #[expect(
        clippy::expect_used,
        reason = "an empty secret is a programming error; boot rejects short keys"
    )]
    pub fn new(secret: &[u8]) -> Self {
        Self {
            encoding: EncodingKey::from_secret(secret).expect("non-empty JWT secret"),
            decoding: DecodingKey::from_secret(secret).expect("non-empty JWT secret"),
        }
    }

    /// Issues a 30-day access token. Returns the token and its expiry.
    pub fn issue(
        &self,
        user_id: Uuid,
        extra: Map<String, Value>,
        now: DateTime<Utc>,
    ) -> (String, DateTime<Utc>) {
        self.issue_typed(ACCESS, user_id, extra, ACCESS_TTL, now)
    }

    /// Issues a token of type `typ` living `ttl`. Keys in `extra` that clash
    /// with the standard claims are overwritten by them.
    pub fn issue_typed(
        &self,
        typ: &str,
        user_id: Uuid,
        extra: Map<String, Value>,
        ttl: TimeDelta,
        now: DateTime<Utc>,
    ) -> (String, DateTime<Utc>) {
        let iat = now.timestamp();
        let exp = iat + ttl.num_seconds();
        let mut claims = extra;
        for (key, value) in [
            ("aud", Value::from(ISSUER)),
            ("iss", Value::from(ISSUER)),
            ("typ", Value::from(typ)),
            ("sub", Value::from(user_id.hyphenated().to_string())),
            ("jti", Value::from(Uuid::new_v4().hyphenated().to_string())),
            ("iat", Value::from(iat)),
            ("nbf", Value::from(iat - 1)),
            ("exp", Value::from(exp)),
        ] {
            claims.insert(key.to_owned(), value);
        }
        #[expect(
            clippy::expect_used,
            reason = "HMAC signing of a JSON object has no failure path"
        )]
        let token = jsonwebtoken::encode(&Header::new(Algorithm::HS512), &claims, &self.encoding)
            .expect("HS512 signing cannot fail");
        let exp_at = DateTime::from_timestamp(exp, 0).unwrap_or(now + ttl);
        (token, exp_at)
    }

    /// Verifies an access token.
    pub fn verify(&self, token: &str, now: DateTime<Utc>) -> Result<Claims, JwtError> {
        self.verify_typed(token, ACCESS, now)
    }

    /// Verifies a token of type `typ`: HS512 signature, `iss == "mydia"`,
    /// `typ`, and `exp`/`nbf` against `now` with 2 s drift.
    pub fn verify_typed(
        &self,
        token: &str,
        typ: &str,
        now: DateTime<Utc>,
    ) -> Result<Claims, JwtError> {
        // Time is checked by hand against the injected `now`; jsonwebtoken
        // would read the system clock. `aud` is not checked, as in Guardian.
        let mut validation = Validation::new(Algorithm::HS512);
        validation.validate_exp = false;
        validation.validate_nbf = false;
        validation.validate_aud = false;
        validation.required_spec_claims.clear();
        let raw = jsonwebtoken::decode::<RawClaims>(token, &self.decoding, &validation)
            .map_err(|_| JwtError::Invalid)?
            .claims;

        if raw.iss != ISSUER || raw.typ != typ {
            return Err(JwtError::Invalid);
        }
        let now = now.timestamp();
        if let Some(nbf) = raw.nbf
            && nbf > now + DRIFT_SECS
        {
            return Err(JwtError::Invalid);
        }
        if raw.exp < now - DRIFT_SECS {
            return Err(JwtError::Expired);
        }
        Ok(Claims {
            sub: raw.sub,
            jti: raw.jti,
            exp: raw.exp,
            device_id: raw.device_id,
            user_id: raw.user_id,
            permissions: raw.permissions,
            extra: raw.extra,
        })
    }
}
