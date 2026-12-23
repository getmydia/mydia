//! `Phoenix.Token` signing and verification (`Plug.Crypto.sign/4` and
//! `verify/4`), so tokens Elixir issued (stream links) keep working and
//! tokens issued here verify in Elixir.
//!
//! - The key is `Plug.Crypto.KeyGenerator.generate(secret_key_base, salt)`:
//!   PBKDF2-HMAC-SHA256, 1000 iterations, 32 bytes.
//! - The payload is `:erlang.term_to_binary({data, signed_at_ms, max_age_s})`.
//! - The token is `"SFMyNTY." <> b64url(payload) <> "." <> b64url(mac)`, the
//!   MAC being HMAC-SHA256 over everything before the last dot
//!   (`Plug.Crypto.MessageVerifier`). Verification also takes the SHA-384 and
//!   SHA-512 prefixes (`SFMzODQ`, `SFM1MTI`), as `MessageVerifier` does.
//!
//! [`Etf`] covers the external term format subset these tokens use:
//! binaries, integers that fit an `i64`, atoms and tuples.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Sha256, Sha384, Sha512};

/// `Plug.Crypto.KeyGenerator` defaults.
const KEY_ITERATIONS: u32 = 1000;
const KEY_LENGTH: usize = 32;
/// `term_to_binary/1`'s version byte.
const VERSION: u8 = 131;
/// Nesting limit when decoding; real payloads nest two deep.
const MAX_DEPTH: usize = 32;

/// A term in Erlang's external term format (the subset tokens use).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Etf {
    /// A binary (an Elixir string).
    Binary(Vec<u8>),
    /// An integer: encoded as the smallest of `SMALL_INTEGER_EXT`,
    /// `INTEGER_EXT` and `SMALL_BIG_EXT` that holds it, as `term_to_binary`.
    Int(i64),
    /// An atom (`infinity`), encoded as `SMALL_ATOM_UTF8_EXT` (OTP 26+).
    Atom(String),
    Tuple(Vec<Etf>),
}

impl Etf {
    /// A binary from text.
    pub fn text(s: &str) -> Etf {
        Etf::Binary(s.as_bytes().to_vec())
    }

    /// The binary as UTF-8 text, when this is one.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Etf::Binary(b) => std::str::from_utf8(b).ok(),
            _ => None,
        }
    }

    /// `:erlang.term_to_binary/1`.
    pub fn to_binary(&self) -> Vec<u8> {
        let mut out = vec![VERSION];
        self.encode(&mut out);
        out
    }

    /// `:erlang.binary_to_term/1` over the supported subset. `None` for
    /// any other tag, a truncated term or trailing bytes.
    pub fn from_binary(bytes: &[u8]) -> Option<Etf> {
        let (&version, rest) = bytes.split_first()?;
        if version != VERSION {
            return None;
        }
        let mut reader = Reader(rest);
        let term = reader.term(0)?;
        reader.0.is_empty().then_some(term)
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "each length is checked against its field's range first"
    )]
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Etf::Binary(bytes) => {
                out.push(109);
                out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
                out.extend_from_slice(bytes);
            }
            Etf::Int(n) => {
                if let Ok(small) = u8::try_from(*n) {
                    out.extend_from_slice(&[97, small]);
                } else if let Ok(int) = i32::try_from(*n) {
                    out.push(98);
                    out.extend_from_slice(&int.to_be_bytes());
                } else {
                    let magnitude = n.unsigned_abs().to_le_bytes();
                    let len = magnitude.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
                    out.extend_from_slice(&[110, len as u8, u8::from(*n < 0)]);
                    out.extend_from_slice(&magnitude[..len]);
                }
            }
            Etf::Atom(name) => {
                if u8::try_from(name.len()).is_ok() {
                    out.extend_from_slice(&[119, name.len() as u8]);
                } else {
                    out.push(118);
                    out.extend_from_slice(&(name.len() as u16).to_be_bytes());
                }
                out.extend_from_slice(name.as_bytes());
            }
            Etf::Tuple(items) => {
                if u8::try_from(items.len()).is_ok() {
                    out.extend_from_slice(&[104, items.len() as u8]);
                } else {
                    out.push(105);
                    out.extend_from_slice(&(items.len() as u32).to_be_bytes());
                }
                for item in items {
                    item.encode(out);
                }
            }
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<usize> {
        let b = self.take(2)?;
        Some(usize::from(u16::from_be_bytes([b[0], b[1]])))
    }

    fn u32(&mut self) -> Option<usize> {
        let b = self.take(4)?;
        usize::try_from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok()
    }

    fn big(&mut self, n: usize) -> Option<Etf> {
        let sign = self.u8()?;
        let digits = self.take(n)?;
        let mut magnitude: u64 = 0;
        for (i, digit) in digits.iter().enumerate() {
            if *digit == 0 {
                continue;
            }
            if i >= 8 {
                return None;
            }
            magnitude |= u64::from(*digit) << (8 * i);
        }
        let value = match sign {
            0 => i64::try_from(magnitude).ok()?,
            1 => 0i64.checked_sub_unsigned(magnitude)?,
            _ => return None,
        };
        Some(Etf::Int(value))
    }

    fn term(&mut self, depth: usize) -> Option<Etf> {
        if depth > MAX_DEPTH {
            return None;
        }
        match self.u8()? {
            97 => Some(Etf::Int(i64::from(self.u8()?))),
            98 => {
                let b = self.take(4)?;
                Some(Etf::Int(i64::from(i32::from_be_bytes([
                    b[0], b[1], b[2], b[3],
                ]))))
            }
            110 => {
                let n = usize::from(self.u8()?);
                self.big(n)
            }
            111 => {
                let n = self.u32()?;
                self.big(n)
            }
            109 => {
                let n = self.u32()?;
                Some(Etf::Binary(self.take(n)?.to_vec()))
            }
            // ATOM_EXT and SMALL_ATOM_EXT are Latin-1.
            100 => {
                let n = self.u16()?;
                Some(Etf::Atom(
                    self.take(n)?.iter().map(|b| char::from(*b)).collect(),
                ))
            }
            115 => {
                let n = usize::from(self.u8()?);
                Some(Etf::Atom(
                    self.take(n)?.iter().map(|b| char::from(*b)).collect(),
                ))
            }
            118 => {
                let n = self.u16()?;
                Some(Etf::Atom(
                    std::str::from_utf8(self.take(n)?).ok()?.to_owned(),
                ))
            }
            119 => {
                let n = usize::from(self.u8()?);
                Some(Etf::Atom(
                    std::str::from_utf8(self.take(n)?).ok()?.to_owned(),
                ))
            }
            104 => {
                let n = usize::from(self.u8()?);
                self.tuple(n, depth)
            }
            105 => {
                let n = self.u32()?;
                self.tuple(n, depth)
            }
            _ => None,
        }
    }

    fn tuple(&mut self, n: usize, depth: usize) -> Option<Etf> {
        // Every element takes at least two bytes.
        if n > self.0.len() {
            return None;
        }
        let items = (0..n)
            .map(|_| self.term(depth + 1))
            .collect::<Option<Vec<_>>>()?;
        Some(Etf::Tuple(items))
    }
}

fn key(secret_key_base: &str, salt: &str) -> [u8; KEY_LENGTH] {
    let mut key = [0u8; KEY_LENGTH];
    pbkdf2::pbkdf2_hmac::<Sha256>(
        secret_key_base.as_bytes(),
        salt.as_bytes(),
        KEY_ITERATIONS,
        &mut key,
    );
    key
}

/// `Plug.Crypto.MessageVerifier`'s MAC of `plain` under the digest the
/// `protected` header names.
fn mac(protected: &str, key: &[u8], plain: &[u8]) -> Option<Vec<u8>> {
    fn run<M: Mac + KeyInit>(key: &[u8], plain: &[u8]) -> Option<Vec<u8>> {
        let mut m = <M as KeyInit>::new_from_slice(key).ok()?;
        m.update(plain);
        Some(m.finalize().into_bytes().to_vec())
    }
    match protected {
        "SFMyNTY" => run::<Hmac<Sha256>>(key, plain),
        "SFMzODQ" => run::<Hmac<Sha384>>(key, plain),
        "SFM1MTI" => run::<Hmac<Sha512>>(key, plain),
        _ => None,
    }
}

/// `Phoenix.Token.sign/4` with `signed_at` and `max_age` given: signs
/// `{data, signed_at_ms, max_age_s}` (Phoenix's default `max_age` is
/// 86400) with HMAC-SHA256.
pub fn sign(
    secret_key_base: &str,
    salt: &str,
    data: &Etf,
    signed_at_ms: i64,
    max_age_s: i64,
) -> String {
    let payload = Etf::Tuple(vec![
        data.clone(),
        Etf::Int(signed_at_ms),
        Etf::Int(max_age_s),
    ]);
    let plain = format!("SFMyNTY.{}", URL_SAFE_NO_PAD.encode(payload.to_binary()));
    let key = key(secret_key_base, salt);
    let signature = mac("SFMyNTY", &key, plain.as_bytes()).unwrap_or_default();
    format!("{plain}.{}", URL_SAFE_NO_PAD.encode(signature))
}

/// `Phoenix.Token.verify/4`: the signed data, or `None` for a token that is
/// malformed, signed with another key or salt, or (with `max_age`) signed in
/// the future or more than `max_age` before `now`. `max_age: None` is
/// `max_age: :infinity` (no age check); the token's own embedded `max_age` is
/// never consulted.
pub fn verify(
    secret_key_base: &str,
    salt: &str,
    token: &str,
    max_age: Option<Duration>,
    now: DateTime<Utc>,
) -> Option<Etf> {
    let mut parts = token.split('.');
    let (Some(protected), Some(encoded), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let payload = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    let plain = format!("{protected}.{encoded}");
    let expected = mac(protected, &key(secret_key_base, salt), plain.as_bytes())?;
    if !bool::from(subtle::ConstantTimeEq::ct_eq(
        expected.as_slice(),
        signature.as_slice(),
    )) {
        return None;
    }
    let (data, signed_at) = match Etf::from_binary(&payload)? {
        Etf::Tuple(mut items) if items.len() == 3 => {
            match items[2] {
                Etf::Int(_) => {}
                Etf::Atom(ref a) if a == "infinity" => {}
                _ => return None,
            }
            items.truncate(2);
            split_signed(items)?
        }
        // Plug.Crypto 1.1's `{data, signed}`.
        Etf::Tuple(items) if items.len() == 2 => split_signed(items)?,
        _ => return None,
    };
    if let Some(max_age) = max_age {
        let now_ms = now.timestamp_millis();
        let max_ms = i64::try_from(max_age.as_millis()).unwrap_or(i64::MAX);
        if max_ms == 0 || signed_at > now_ms || signed_at.saturating_add(max_ms) < now_ms {
            return None;
        }
    }
    Some(data)
}

fn split_signed(mut items: Vec<Etf>) -> Option<(Etf, i64)> {
    let Some(Etf::Int(signed_at)) = items.pop() else {
        return None;
    };
    Some((items.pop()?, signed_at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_round_trip_in_their_smallest_encoding() {
        for (n, tag) in [
            (0, 97),
            (255, 97),
            (256, 98),
            (-1, 98),
            (i64::from(i32::MAX), 98),
            (1_700_000_000_000, 110),
            (-1_700_000_000_000, 110),
            (i64::MAX, 110),
            (i64::MIN, 110),
        ] {
            let bytes = Etf::Int(n).to_binary();
            assert_eq!(bytes[1], tag, "{n}");
            assert_eq!(Etf::from_binary(&bytes), Some(Etf::Int(n)), "{n}");
        }
    }

    #[test]
    fn rejects_trailing_bytes_and_unknown_tags() {
        let mut bytes = Etf::text("a").to_binary();
        bytes.push(0);
        assert_eq!(Etf::from_binary(&bytes), None);
        assert_eq!(Etf::from_binary(&[131, 116, 0, 0, 0, 0]), None);
        assert_eq!(Etf::from_binary(&[131, 104, 2, 97]), None);
    }

    #[test]
    fn decodes_latin1_atoms() {
        assert_eq!(
            Etf::from_binary(&[131, 100, 0, 2, b'o', b'k']),
            Some(Etf::Atom("ok".into()))
        );
        assert_eq!(
            Etf::from_binary(&[131, 115, 1, 0xe9]),
            Some(Etf::Atom("é".into()))
        );
    }
}
