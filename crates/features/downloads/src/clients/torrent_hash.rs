//! Info-hash extraction from magnet links and `.torrent` files
//! (`Mydia.Downloads.TorrentHash`).

use std::time::Duration;

use mydia_net::{Client, RawRequest};
use sha1::{Digest, Sha1};

use crate::clients::{ClientError, http};
use crate::model::TorrentInput;

/// Extract the v1 info hash from a torrent input. Hex is uppercase by default
/// (Elixir's `case: :upper`), lowercase when `lowercase` is set.
pub async fn extract(input: TorrentInput, lowercase: bool) -> Result<String, ClientError> {
    match input {
        TorrentInput::Magnet(magnet) => extract_magnet(&magnet, lowercase),
        TorrentInput::File(bytes) => extract_file(&bytes, lowercase),
        TorrentInput::Url(url) => {
            let bytes = fetch_torrent(&url).await?;
            extract_file(&bytes, lowercase)
        }
    }
}

pub fn extract_magnet(magnet: &str, lowercase: bool) -> Result<String, ClientError> {
    Ok(format_hash(&hash_from_magnet(magnet)?, lowercase))
}

pub fn extract_file(bytes: &[u8], lowercase: bool) -> Result<String, ClientError> {
    Ok(format_hash(&hash_from_file(bytes)?, lowercase))
}

/// Lowercase v1 infohash in a magnet link, or `None` for anything else.
pub fn info_hash_from_url(url: &str) -> Option<String> {
    if !url.starts_with("magnet:") {
        return None;
    }
    hash_from_magnet(url)
        .ok()
        .map(|hash| format_hash(&hash, true))
}

fn hash_from_magnet(magnet: &str) -> Result<[u8; 20], ClientError> {
    let parsed =
        url::Url::parse(magnet).map_err(|_| ClientError::invalid_torrent("Invalid magnet link"))?;
    for (key, value) in parsed.query_pairs() {
        if !key.starts_with("xt") {
            continue;
        }
        let Some(raw) = value.strip_prefix("urn:btih:") else {
            continue;
        };
        let raw = raw.trim();
        if raw.len() == 40 {
            return decode_hex(raw)
                .ok_or_else(|| ClientError::invalid_torrent("Invalid magnet info hash"));
        }
        if raw.len() == 32 {
            return decode_base32(raw)
                .ok_or_else(|| ClientError::invalid_torrent("Invalid magnet info hash"));
        }
        return Err(ClientError::invalid_torrent(
            "Invalid magnet info hash length",
        ));
    }
    Err(ClientError::invalid_torrent(
        "Magnet link has no btih info hash",
    ))
}

fn decode_hex(value: &str) -> Option<[u8; 20]> {
    if !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 20];
    for (index, chunk) in value.as_bytes().chunks_exact(2).enumerate() {
        let hi = (chunk[0] as char).to_digit(16)?;
        let lo = (chunk[1] as char).to_digit(16)?;
        out[index] = ((hi << 4) | lo) as u8;
    }
    Some(out)
}

fn decode_base32(value: &str) -> Option<[u8; 20]> {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let trimmed = value.trim_end_matches('=');
    let mut bits: u64 = 0;
    let mut bit_count = 0u32;
    let mut out = Vec::with_capacity(20);
    for byte in trimmed.bytes() {
        let upper = byte.to_ascii_uppercase();
        let index = ALPHABET.iter().position(|c| *c == upper)? as u64;
        bits = (bits << 5) | index;
        bit_count += 5;
        if bit_count >= 8 {
            bit_count -= 8;
            out.push(((bits >> bit_count) & 0xFF) as u8);
        }
    }
    out.try_into().ok()
}

fn hash_from_file(bytes: &[u8]) -> Result<[u8; 20], ClientError> {
    if bytes.first() != Some(&b'd') {
        return Err(ClientError::invalid_torrent(
            "Torrent file is not a bencoded dictionary",
        ));
    }
    let mut pos = 1usize;
    let mut info: Option<(usize, usize)> = None;
    while pos < bytes.len() && bytes[pos] != b'e' {
        let Some((key, next)) = parse_bencode_string(bytes, pos) else {
            return Err(ClientError::invalid_torrent("Malformed torrent dictionary"));
        };
        let start = next;
        let end = skip_bencode_value(bytes, start)
            .ok_or_else(|| ClientError::invalid_torrent("Malformed torrent value"))?;
        if key == b"info" {
            info = Some((start, end));
        }
        pos = end;
    }
    let (start, end) =
        info.ok_or_else(|| ClientError::invalid_torrent("Torrent file has no info dictionary"))?;
    let mut hasher = Sha1::new();
    hasher.update(&bytes[start..end]);
    let digest = hasher.finalize();
    let mut out = [0u8; 20];
    out.copy_from_slice(&digest);
    Ok(out)
}

fn parse_bencode_string(bytes: &[u8], pos: usize) -> Option<(Vec<u8>, usize)> {
    let mut cursor = pos;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    if cursor == pos || cursor >= bytes.len() || bytes[cursor] != b':' {
        return None;
    }
    let len: usize = std::str::from_utf8(&bytes[pos..cursor])
        .ok()?
        .parse()
        .ok()?;
    let start = cursor + 1;
    let end = start.checked_add(len)?;
    if end > bytes.len() {
        return None;
    }
    Some((bytes[start..end].to_vec(), end))
}

fn skip_bencode_value(bytes: &[u8], pos: usize) -> Option<usize> {
    match *bytes.get(pos)? {
        b'i' => {
            let end = bytes[pos + 1..].iter().position(|b| *b == b'e')? + pos + 1;
            Some(end + 1)
        }
        b'l' => {
            let mut cursor = pos + 1;
            while cursor < bytes.len() && bytes[cursor] != b'e' {
                cursor = skip_bencode_value(bytes, cursor)?;
            }
            Some(cursor + 1)
        }
        b'd' => {
            let mut cursor = pos + 1;
            while cursor < bytes.len() && bytes[cursor] != b'e' {
                let (_, next) = parse_bencode_string(bytes, cursor)?;
                cursor = skip_bencode_value(bytes, next)?;
            }
            Some(cursor + 1)
        }
        b'0'..=b'9' => parse_bencode_string(bytes, pos).map(|(_, end)| end),
        _ => None,
    }
}

fn format_hash(bytes: &[u8; 20], lowercase: bool) -> String {
    let mut out = String::with_capacity(40);
    for byte in bytes {
        if lowercase {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02X}");
        }
    }
    out
}

async fn fetch_torrent(url: &str) -> Result<Vec<u8>, ClientError> {
    let request = RawRequest::get(url, Duration::from_secs(30));
    // SIMPLIFIED(config:proxy.indexers): adapters do not carry the config
    // handle, so this fetch uses the direct client instead of the indexers
    // egress category that Elixir routes it through.
    let reply = Client::direct()
        .raw(request)
        .await
        .map_err(|err| ClientError::api_error(format!("Failed to download torrent: {err}")))?;
    if reply.status != 200 {
        return Err(ClientError::api_error(format!(
            "Failed to download torrent: HTTP {}",
            reply.status
        )));
    }
    let _ = http::TIMEOUT;
    Ok(reply.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnet_hex_and_base32() {
        let hex = "0123456789abcdef0123456789abcdef01234567";
        let magnet = format!("magnet:?xt=urn:btih:{hex}&dn=Movie");
        assert_eq!(
            extract_magnet(&magnet, false).unwrap(),
            hex.to_ascii_uppercase()
        );
        assert_eq!(extract_magnet(&magnet, true).unwrap(), hex);
        assert_eq!(info_hash_from_url(&magnet).unwrap(), hex);

        // Base32 of the same bytes.
        let base32 = "AERUKZ4JVPG66AJDIVTYTK6N54ASGRLH";
        let magnet = format!("magnet:?xt=urn:btih:{base32}");
        assert_eq!(extract_magnet(&magnet, true).unwrap(), hex);
    }

    #[test]
    fn bencoded_file_hash() {
        // d4:infod4:name1:aee — canonical dictionary order.
        let bytes = b"d4:infod4:name1:aee";
        let hash = hash_from_file(bytes).unwrap();
        let expected = {
            let mut hasher = Sha1::new();
            hasher.update(b"d4:name1:ae");
            let d: [u8; 20] = hasher.finalize().into();
            format_hash(&d, true)
        };
        assert_eq!(format_hash(&hash, true), expected);
        assert!(hash_from_file(b"not a torrent").is_err());
    }
}
