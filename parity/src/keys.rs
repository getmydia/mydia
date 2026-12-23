//! Ed25519 keys for signed relay requests (`parity/relay/keys/`).
//!
//! A key file is `<name>.key`: the 32-byte Ed25519 seed as 64 hex digits
//! (surrounding whitespace ignored), e.g. from `openssl rand -hex 32`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use ed25519_dalek::{Signer as _, SigningKey};
use sha2::{Digest as _, Sha256};

/// Every `<name>.key` in `dir`, by name. A missing directory holds none.
pub fn load_dir(dir: &Path) -> Result<BTreeMap<String, SigningKey>> {
    let mut keys = BTreeMap::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(keys),
        Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("key") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let key = parse_key(text.trim()).with_context(|| format!("key {}", path.display()))?;
        keys.insert(name.to_owned(), key);
    }
    Ok(keys)
}

/// A seed of 64 hex digits.
pub fn parse_key(hex: &str) -> Result<SigningKey> {
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("expected 64 hex digits (a 32-byte Ed25519 seed)");
    }
    let mut seed = [0u8; 32];
    for (i, byte) in seed.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)?;
    }
    Ok(SigningKey::from_bytes(&seed))
}

/// The public key in unpadded base64url, as the backup API carries signers.
pub fn public_b64url(key: &SigningKey) -> String {
    b64url(key.verifying_key().as_bytes())
}

/// `Authorization: MydiaSig signer=<b64url>, ts=<ms>, sig=<b64url>` over
/// `METHOD\nPATH\nhex(sha256(body))\nTS`, as `MetadataRelay.Backup.Auth`
/// verifies it.
pub fn mydia_sig(key: &SigningKey, method: &str, path: &str, body: &[u8], ts: i64) -> String {
    let message = format!("{method}\n{path}\n{}\n{ts}", sha256_hex(body));
    let sig = key.sign(message.as_bytes());
    format!(
        "MydiaSig signer={}, ts={ts}, sig={}",
        public_b64url(key),
        b64url(&sig.to_bytes())
    )
}

/// Lowercase hex of the SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(2 * bytes.len()), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn b64url(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}
