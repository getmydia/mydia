//! TOTP second factor, as Elixir's `Mydia.Accounts.Totp`.
//!
//! Secrets are stored in `users.totp_secret` as Plug.Crypto
//! `MessageEncryptor` tokens: `"XCP." <> base64url_nopad(iv[24] ‖ tag[16] ‖
//! ciphertext)`, XChaCha20-Poly1305 with AAD `"A128GCM"`. The key is
//! `Plug.Crypto.KeyGenerator.generate(secret_key_base, "user totp secret")`:
//! PBKDF2-HMAC-SHA256, 1000 iterations, 32 bytes.
//!
//! Codes are RFC 6238 (HMAC-SHA1, 6 digits, 30 s step), as `NimbleTOTP`. The
//! current and previous steps are accepted; a step at or before the last
//! accepted one is a replay.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chacha20poly1305::aead::array::Array;
use chacha20poly1305::{AeadInOut, KeyInit, XChaCha20Poly1305};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use rand::RngCore as _;
use sha1::Sha1;
use sha2::Sha256;
use subtle::ConstantTimeEq;

/// Plug.Crypto's token prefix for XChaCha20-Poly1305 messages. Only this
/// `plug_crypto` 2.x format is supported: mydia's TOTP was introduced on
/// `plug_crypto` 2.2.1, so no secret is stored in the 1.x `QTEyOEdDTQ.` format.
const TOKEN_PREFIX: &str = "XCP.";
/// `MessageEncryptor`'s default additional authenticated data.
const AAD: &[u8] = b"A128GCM";
/// `@encryption_salt` in `Mydia.Accounts.Totp`.
const ENCRYPTION_SALT: &[u8] = b"user totp secret";
/// `Plug.Crypto.KeyGenerator` defaults.
const KDF_ITERATIONS: u32 = 1000;
const IV_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// Step length in seconds.
const PERIOD: i64 = 30;
const DIGITS: usize = 6;

/// A second-factor code as typed, classified by [`normalize`]. `Debug` hides
/// the code, since a recovery code stays a valid credential until used.
#[derive(Clone, PartialEq, Eq)]
pub enum Code {
    /// Six digits.
    Totp(String),
    /// Ten lowercase base32 characters (`xxxxx-xxxxx` without the dash),
    /// checked with bcrypt against the unused `user_recovery_codes.code_hash`.
    Recovery(String),
    Invalid,
}

impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Totp(_) => f.write_str("Totp(<redacted>)"),
            Self::Recovery(_) => f.write_str("Recovery(<redacted>)"),
            Self::Invalid => f.write_str("Invalid"),
        }
    }
}

/// Decrypts a stored TOTP secret. Returns `None` for any token that does not
/// decrypt under `secret_key_base`: malformed, tampered, or encrypted under
/// another key (Elixir logs that case as a rotated `SECRET_KEY_BASE`).
pub fn decrypt_secret(token: &str, secret_key_base: &str) -> Option<Vec<u8>> {
    let body = URL_SAFE_NO_PAD
        .decode(token.strip_prefix(TOKEN_PREFIX)?)
        .ok()?;
    if body.len() < IV_LEN + TAG_LEN {
        return None;
    }
    let (iv, rest) = body.split_at(IV_LEN);
    let (tag, ciphertext) = rest.split_at(TAG_LEN);
    let key = encryption_key(secret_key_base);
    let cipher = XChaCha20Poly1305::new(&key.into());
    let nonce = Array::try_from(iv).ok()?;
    let tag = Array::try_from(tag).ok()?;
    let mut plain = ciphertext.to_vec();
    cipher
        .decrypt_inout_detached(&nonce, AAD, plain.as_mut_slice().into(), &tag)
        .ok()?;
    Some(plain)
}

fn encryption_key(secret_key_base: &str) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(
        secret_key_base.as_bytes(),
        ENCRYPTION_SALT,
        KDF_ITERATIONS,
        &mut key,
    );
    key
}

/// Encrypts a raw TOTP secret in the same Plug.Crypto `XCP.` format as Elixir's
/// `MessageEncryptor`, so existing installs can decrypt it and vice versa.
pub fn encrypt_secret(secret: &[u8], secret_key_base: &str) -> Option<String> {
    let mut iv = [0u8; IV_LEN];
    rand::rng().fill_bytes(&mut iv);
    let key = encryption_key(secret_key_base);
    let cipher = XChaCha20Poly1305::new(&key.into());
    let nonce = Array::from(iv);
    let mut plain = secret.to_vec();
    let tag = cipher
        .encrypt_inout_detached(&nonce, AAD, plain.as_mut_slice().into())
        .ok()?;
    let mut body = Vec::with_capacity(IV_LEN + TAG_LEN + plain.len());
    body.extend_from_slice(&iv);
    body.extend_from_slice(tag.as_slice());
    body.extend_from_slice(&plain);
    Some(format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(body)))
}

/// A fresh 20-byte TOTP secret (`NimbleTOTP`'s default secret length).
pub fn generate_secret() -> [u8; 20] {
    let mut secret = [0u8; 20];
    rand::rng().fill_bytes(&mut secret);
    secret
}

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// RFC 4648 base32 without padding, as authenticator apps expect it.
pub fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32_ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
        buffer &= (1u32 << bits) - 1;
    }
    if bits > 0 {
        out.push(BASE32_ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Decodes RFC 4648 base32 without padding, as shown to the user during
/// enrolment. Whitespace and dashes are ignored; case is insensitive.
pub fn base32_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    let mut seen = false;
    for ch in input.chars() {
        if ch.is_whitespace() || ch == '-' {
            continue;
        }
        let upper = u8::try_from(u32::from(ch.to_ascii_uppercase())).ok()?;
        let index = BASE32_ALPHABET.iter().position(|&a| a == upper)?;
        seen = true;
        buffer = (buffer << 5) | u32::try_from(index).ok()?;
        bits += 5;
        while bits >= 8 {
            bits -= 8;
            out.push(u8::try_from(buffer >> bits).ok()?);
            buffer &= (1u32 << bits) - 1;
        }
    }
    (seen && buffer == 0).then_some(out)
}

/// Checks `code` against the current step of `now` and the one before it.
/// Steps at or before `last_used` are skipped. Returns the matched step's
/// start time, to be stored as the new `totp_last_used_at`.
pub fn check(
    secret: &[u8],
    code: &str,
    last_used: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let current = now.timestamp().div_euclid(PERIOD) * PERIOD;
    [current, current - PERIOD]
        .into_iter()
        .filter(|&step| last_used.is_none_or(|used| step > used.timestamp()))
        .find(|&step| {
            generate(secret, step)
                .is_some_and(|expected| bool::from(expected.as_bytes().ct_eq(code.as_bytes())))
        })
        .and_then(|step| DateTime::from_timestamp(step, 0))
}

/// The RFC 6238 code for the step containing unix time `time`, as
/// `NimbleTOTP.verification_code(secret, time: time)`. `None` before 1970.
pub fn verification_code(secret: &[u8], time: DateTime<Utc>) -> Option<String> {
    generate(secret, time.timestamp())
}

fn generate(secret: &[u8], time: i64) -> Option<String> {
    let counter = u64::try_from(time.div_euclid(PERIOD)).ok()?;
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).ok()?;
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[digest.len() - 1] & 0x0f);
    let word = u32::from_be_bytes([
        digest[offset],
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]) & 0x7fff_ffff;
    Some(format!("{:0DIGITS$}", word % 1_000_000))
}

/// Strips whitespace and `-`, lowercases, and classifies the result, as
/// Elixir's `normalize_code/1` and `code_kind/1`.
pub fn normalize(code: &str) -> Code {
    let normalized: String = code
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect::<String>()
        .to_lowercase();
    if normalized.len() == DIGITS && normalized.bytes().all(|b| b.is_ascii_digit()) {
        Code::Totp(normalized)
    } else if normalized.len() == 10
        && normalized
            .bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
    {
        Code::Recovery(normalized)
    } else {
        Code::Invalid
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, reason = "tests may unwrap")]
    use super::{Code, base32_decode, base32_encode, decrypt_secret, encrypt_secret};

    #[test]
    fn secret_round_trips_and_base32_matches_rfc4648() {
        let secret = [7u8; 20];
        let token = encrypt_secret(&secret, "base-key").unwrap();
        assert!(token.starts_with("XCP."));
        assert_eq!(decrypt_secret(&token, "base-key"), Some(secret.to_vec()));
        assert_eq!(decrypt_secret(&token, "other-key"), None);
        assert_eq!(base32_encode(b"foo"), "MZXW6");
        assert_eq!(base32_encode(&secret).len(), 32);
        assert_eq!(base32_decode("MZXW6"), Some(b"foo".to_vec()));
        assert_eq!(
            base32_decode(&base32_encode(&secret)),
            Some(secret.to_vec())
        );
        assert_eq!(base32_decode(""), None);
        assert_eq!(base32_decode("MZXW1"), None);
    }

    #[test]
    fn debug_redacts_codes() {
        let recovery = format!("{:?}", Code::Recovery("abcde23456".into()));
        assert_eq!(recovery, "Recovery(<redacted>)");
        assert!(!recovery.contains("abcde23456"));
        let totp = format!("{:?}", Code::Totp("123456".into()));
        assert_eq!(totp, "Totp(<redacted>)");
        assert_eq!(format!("{:?}", Code::Invalid), "Invalid");
    }
}
