//! Minisign catalog signature verification (`Mydia.Plugins.Index.Signature`,
//! `Mydia.Plugins.Index.PublicKey`). Pure: no I/O.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use blake2::Blake2b512;
use blake2::Digest as _;

use crate::error::PluginError;

/// A parsed minisign Ed25519 public key. `encoded` is the base64 line as it
/// appears in a `.pub` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    pub key_id: [u8; 8],
    pub key: [u8; 32],
    pub encoded: String,
}

/// The official plugin index public key compiled in
/// (`priv/plugin_index/official.pub` at the tracked Elixir commit).
pub const OFFICIAL_PUBLIC_KEY: &str = "RWTQF4nkwuBj3jnh/Kt69Uf10v6bJC0eML+06L6fhCsXZpvhF3jYJtNg";

/// Parses the first non-comment line of a minisign `.pub` file.
pub fn parse_public_key(text: &str) -> Result<PublicKey, PluginError> {
    let line = text
        .split('\n')
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("untrusted comment:"))
        .unwrap_or("");
    match STANDARD.decode(line) {
        Ok(bytes) if bytes.len() == 42 && &bytes[..2] == b"Ed" => {
            let mut key_id = [0u8; 8];
            let mut key = [0u8; 32];
            key_id.copy_from_slice(&bytes[2..10]);
            key.copy_from_slice(&bytes[10..42]);
            Ok(PublicKey {
                key_id,
                key,
                encoded: line.to_owned(),
            })
        }
        _ => Err(PluginError::invalid_config("not a minisign public key")),
    }
}

/// The key id as minisign prints it: 16 uppercase hex digits, little-endian.
pub fn fingerprint(key: &PublicKey) -> String {
    let mut bytes = key.key_id;
    bytes.reverse();
    bytes.iter().map(|b| format!("{b:02X}")).collect::<String>()
}

/// Verifies a catalog body against a minisign signature file and a pinned
/// key.
pub fn verify(body: &[u8], minisig: &str, key: &PublicKey) -> Result<(), PluginError> {
    let (alg, key_id, sig, trusted, global) = parse_signature(minisig)?;
    if key_id != key.key_id {
        return Err(PluginError::new(
            crate::error::PluginErrorType::SignatureInvalid,
            "signed by a different key",
        ));
    }
    let signed = match alg {
        "ED" => {
            let mut hasher = Blake2b512::new();
            hasher.update(body);
            hasher.finalize().to_vec()
        }
        _ => body.to_vec(),
    };
    verify_ed25519(&signed, &sig, &key.key)
        .map_err(|()| signature_invalid("signature does not match"))?;
    let mut combined = Vec::with_capacity(64 + trusted.len());
    combined.extend_from_slice(&sig);
    combined.extend_from_slice(trusted.as_bytes());
    verify_ed25519(&combined, &global, &key.key)
        .map_err(|()| signature_invalid("trusted comment signature does not match"))
}

fn parse_signature(text: &str) -> Result<(&str, [u8; 8], [u8; 64], String, [u8; 64]), PluginError> {
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.trim_end_matches('\r').trim())
        .filter(|l| !l.is_empty())
        .collect();
    let malformed = || signature_invalid("signature file is malformed");
    if lines.len() < 4 || !lines[0].starts_with("untrusted comment:") {
        return Err(malformed());
    }
    let sig_bytes = STANDARD.decode(lines[1]).map_err(|_| malformed())?;
    if sig_bytes.len() != 74 {
        return Err(malformed());
    }
    let alg = std::str::from_utf8(&sig_bytes[..2]).map_err(|_| malformed())?;
    if alg != "Ed" && alg != "ED" {
        return Err(malformed());
    }
    let alg_static: &'static str = if alg == "ED" { "ED" } else { "Ed" };
    let mut key_id = [0u8; 8];
    key_id.copy_from_slice(&sig_bytes[2..10]);
    let mut sig = [0u8; 64];
    sig.copy_from_slice(&sig_bytes[10..74]);
    let trusted = lines[2]
        .strip_prefix("trusted comment: ")
        .ok_or_else(malformed)?
        .to_owned();
    let global_bytes = STANDARD.decode(lines[3]).map_err(|_| malformed())?;
    if global_bytes.len() != 64 {
        return Err(malformed());
    }
    let mut global = [0u8; 64];
    global.copy_from_slice(&global_bytes);
    Ok((alg_static, key_id, sig, trusted, global))
}

fn verify_ed25519(message: &[u8], signature: &[u8; 64], key: &[u8; 32]) -> Result<(), ()> {
    let public = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key);
    public.verify(message, signature).map_err(|_| ())
}

fn signature_invalid(reason: &str) -> PluginError {
    PluginError::new(crate::error::PluginErrorType::SignatureInvalid, reason)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;

    const OFFICIAL_PUB: &str = "untrusted comment: minisign public key DE63E0C2E48917D0\nRWTQF4nkwuBj3jnh/Kt69Uf10v6bJC0eML+06L6fhCsXZpvhF3jYJtNg\n";

    #[test]
    fn parses_official_key_and_fingerprint() {
        let key = parse_public_key(OFFICIAL_PUB).unwrap();
        assert_eq!(key.encoded, OFFICIAL_PUBLIC_KEY);
        assert_eq!(fingerprint(&key), "DE63E0C2E48917D0");
    }

    #[test]
    fn verifies_real_minisign_legacy_and_prehashed_fixtures() {
        let key = parse_public_key(
            "untrusted comment: minisign public key 6880DD5308CBEC43\n\
             RWRD7MsIU92AaCPJPKONRryN3kDOt48iiyU9vHJblaxnE5ZnpCS2qNl+\n",
        )
        .unwrap();
        assert_eq!(fingerprint(&key), "6880DD5308CBEC43");
        let body = br#"{"version":2,"name":"Fixture Plugins","plugins":[]}"#;
        let legacy = "\
untrusted comment: signature from minisign secret key
RWRD7MsIU92AaPkZoRLqTvEKpS/d7ZQ+RU6lKy+0nJHYT6nhv8UzrpPx7GkmpeGFUgxdPZ3HcRpDv5gXE/IDEWHEf8LlxdDepgg=
trusted comment: fixture legacy
p009pc/ySLRMZlbU+Jt/A0b90j7iAqyc7Cjgvz0YvfbIldZVMYt1CanLct+OhLM8AXukeqpx9XznVFSHizeJBQ==
";
        let prehashed = "\
untrusted comment: signature from minisign secret key
RURD7MsIU92AaB/UrkIgQT2ceUdwRhL5mFIAqAy2NutNZy4tcM8wbK/NXdJOXFsHxX7n32dpnNyLp1jX57P9V8aFKy05m8fFNQM=
trusted comment: fixture prehashed
wHp9OVNhUrQKM/Wr1VmGrIYOVy0isYbI3sDKq6KGS2klvmiQfr4wvOILb5f/2Er7u5WqsW4GohsZjc4zhE5uAw==
";
        verify(body, legacy, &key).unwrap();
        verify(body, prehashed, &key).unwrap();
        assert_eq!(
            verify(b"{}", legacy, &key).unwrap_err().message,
            "signature does not match"
        );
    }

    #[test]
    fn rejects_garbage_key() {
        assert_eq!(
            parse_public_key("not a key").unwrap_err().message,
            "not a minisign public key"
        );
    }

    #[test]
    fn rejects_malformed_and_wrong_key_signatures() {
        let key = parse_public_key(OFFICIAL_PUB).unwrap();
        for bad in [
            "",
            "untrusted comment: x\n@@@",
            "untrusted comment: x\nRWTQF4nkwuBj3jnh/Kt69Uf10v6bJC0eML+06L6fhCsXZpvhF3jYJtNg\n",
        ] {
            assert!(verify(b"{}", bad, &key).is_err());
        }
        // A malformed signature with wrong key id is rejected before verification.
        let sig_line = STANDARD.encode(
            [b'E', b'd', 0, 0, 0, 0, 0, 0, 0, 0]
                .iter()
                .copied()
                .chain([0u8; 64])
                .collect::<Vec<_>>(),
        );
        let global = STANDARD.encode([0u8; 64]);
        let minisig = format!("untrusted comment: x\n{sig_line}\ntrusted comment: t\n{global}");
        assert_eq!(
            verify(b"{}", &minisig, &key).unwrap_err().message,
            "signed by a different key"
        );
    }
}
