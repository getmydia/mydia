//! Info-hash extraction from magnet links and `.torrent` files
//! (`Mydia.Downloads.TorrentHash`).

use std::time::Duration;

use mydia_net::{Client, RawRequest};
use sha1::{Digest, Sha1};

use crate::clients::ClientError;
use crate::model::TorrentInput;

/// Extract the v1 info hash from a torrent input (hex uppercase by default,
/// Elixir's `case: :upper`, lowercase when `lowercase` is set), fetching a URL
/// input through `net` (Elixir's
/// `Egress.get(:indexers, ...)`).
pub async fn extract_with_net(
    input: TorrentInput,
    lowercase: bool,
    net: &Client,
) -> Result<String, ClientError> {
    match input {
        TorrentInput::Magnet(magnet) => extract_magnet(&magnet, lowercase),
        TorrentInput::File(bytes) => extract_file(&bytes, lowercase),
        TorrentInput::Url(url) => {
            let bytes = fetch_torrent(&url, net).await?;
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

/// Public DHT bootstrapping trackers (`TorrentHash.@public_trackers`).
pub const PUBLIC_TRACKERS: &[&str] = &[
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://tracker.dler.org:6969/announce",
    "udp://tracker.qu.ax:6969/announce",
    "udp://open.demonoid.ch:6969/announce",
];

/// Lowercase v1 infohash in a magnet link, or `None` for anything else.
pub fn info_hash_from_url(url: &str) -> Option<String> {
    if !url.starts_with("magnet:") {
        return None;
    }
    hash_from_magnet(url)
        .ok()
        .map(|hash| format_hash(&hash, true))
}

/// `TorrentFetch.prepared_info_hash/1`: a prepared torrent input's lowercase
/// v1 info hash, or `None` when it has none (an NZB, an unknown URL) or it
/// cannot be read.
pub fn prepared_info_hash(input: &TorrentInput) -> Option<String> {
    match input {
        TorrentInput::Magnet(magnet) => info_hash_from_url(magnet),
        TorrentInput::File(bytes) => extract_file(bytes, true).ok(),
        TorrentInput::Url(_) => None,
    }
}

/// `TorrentHash.valid_metainfo?/1`: a top-level bencoded dictionary with an
/// `info` dictionary.
pub fn valid_metainfo(body: &[u8]) -> bool {
    body.first() == Some(&b'd') && hash_from_file(body).is_ok()
}

fn percent_encode_unreserved(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_' | '~') {
            out.push(ch);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// `TorrentHash.build_magnet/2`: a magnet for a 40/64-char hex hash and title,
/// with the public DHT trackers appended; `None` for an invalid hash.
pub fn build_magnet(info_hash: Option<&str>, title: Option<&str>) -> Option<String> {
    let hash = info_hash?.trim().to_ascii_lowercase();
    if (hash.len() != 40 && hash.len() != 64) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let encoded_title = percent_encode_unreserved(title.unwrap_or("Unknown"));
    let mut magnet = format!("magnet:?xt=urn:btih:{hash}&dn={encoded_title}");
    for tracker in PUBLIC_TRACKERS {
        magnet.push_str("&tr=");
        magnet.push_str(&percent_encode_unreserved(tracker));
    }
    Some(magnet)
}

fn tracker_param(magnet: &str) -> bool {
    magnet
        .split_once('?')
        .is_some_and(|(_, query)| query.split('&').any(|part| part.starts_with("tr=")))
}

/// `TorrentHash.ensure_trackers/1`: append the public tracker list to a magnet
/// that carries no `tr=`.
pub fn ensure_trackers(magnet: &str) -> String {
    if !magnet.starts_with("magnet:") || tracker_param(magnet) {
        return magnet.to_owned();
    }
    let mut out = magnet.to_owned();
    for tracker in PUBLIC_TRACKERS {
        out.push_str("&tr=");
        out.push_str(&percent_encode_unreserved(tracker));
    }
    out
}

fn bencode_string(value: &str) -> String {
    format!("{}:{value}", value.len())
}

fn announce_entries() -> String {
    use std::fmt::Write as _;
    let mut tiers = String::new();
    for tracker in PUBLIC_TRACKERS {
        let _ = write!(tiers, "l{}e", bencode_string(tracker));
    }
    format!(
        "8:announce{first}13:announce-listl{tiers}e",
        first = bencode_string(PUBLIC_TRACKERS[0])
    )
}

fn top_level_keys(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    if bytes.first() != Some(&b'd') {
        return None;
    }
    let mut pos = 1usize;
    let mut keys = Vec::new();
    while pos < bytes.len() {
        match bytes[pos] {
            b'e' => return Some(keys),
            b'0'..=b'9' => {
                let (key, next) = parse_bencode_string(bytes, pos)?;
                let value_end = skip_bencode_value(bytes, next, 0)?;
                keys.push(key);
                pos = value_end;
            }
            _ => return None,
        }
    }
    None
}

/// `TorrentHash.ensure_torrent_trackers/1`: splice `announce` and
/// `announce-list` into a `.torrent` body that lacks both. The `info`
/// dictionary (and so the info hash) is untouched.
pub fn ensure_torrent_trackers(body: &[u8]) -> Vec<u8> {
    if body.first() != Some(&b'd') {
        return body.to_vec();
    }
    let Some(keys) = top_level_keys(body) else {
        return body.to_vec();
    };
    if keys
        .iter()
        .any(|key| key.as_slice() == b"announce" || key.as_slice() == b"announce-list")
    {
        return body.to_vec();
    }
    let mut out = Vec::with_capacity(body.len() + 256);
    out.push(b'd');
    out.extend_from_slice(announce_entries().as_bytes());
    out.extend_from_slice(&body[1..]);
    out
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

/// Whether a `.torrent` file is marked private (BEP 27); `None` when it cannot
/// be read.
pub(crate) fn private_flag(bytes: &[u8]) -> Option<bool> {
    let info = dictionary_value(bytes, b"info")??;
    Some(dictionary_value(info, b"private")? == Some(b"i1e".as_slice()))
}

/// The raw value of `key` in the bencoded dictionary `bytes`: `Some(None)`
/// when it has no such key, `None` when it is malformed.
#[expect(
    clippy::option_option,
    reason = "a missing key and a malformed file are different answers"
)]
fn dictionary_value<'a>(bytes: &'a [u8], key: &[u8]) -> Option<Option<&'a [u8]>> {
    if bytes.first() != Some(&b'd') {
        return None;
    }
    let mut pos = 1;
    while *bytes.get(pos)? != b'e' {
        let (name, start) = parse_bencode_string(bytes, pos)?;
        let end = skip_bencode_value(bytes, start, 0)?;
        if name == key {
            return Some(bytes.get(start..end));
        }
        pos = end;
    }
    Some(None)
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
        let end = skip_bencode_value(bytes, start, 0)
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

/// How deep lists and dictionaries may nest in a torrent file. Real files
/// need under ten levels (v2 file trees one per folder); without a limit a
/// body of `l`s overflows the stack, which aborts the whole server.
const MAX_BENCODE_DEPTH: usize = 128;

/// The position after the value at `pos`; `None` when it is malformed, not
/// terminated or nested too deeply.
fn skip_bencode_value(bytes: &[u8], pos: usize, depth: usize) -> Option<usize> {
    if depth > MAX_BENCODE_DEPTH {
        return None;
    }
    match *bytes.get(pos)? {
        b'i' => {
            let end = bytes[pos + 1..].iter().position(|b| *b == b'e')? + pos + 1;
            Some(end + 1)
        }
        b'l' => {
            let mut cursor = pos + 1;
            while *bytes.get(cursor)? != b'e' {
                cursor = skip_bencode_value(bytes, cursor, depth + 1)?;
            }
            Some(cursor + 1)
        }
        b'd' => {
            let mut cursor = pos + 1;
            while *bytes.get(cursor)? != b'e' {
                let (_, next) = parse_bencode_string(bytes, cursor)?;
                cursor = skip_bencode_value(bytes, next, depth + 1)?;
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

async fn fetch_torrent(url: &str, net: &Client) -> Result<Vec<u8>, ClientError> {
    let request = RawRequest::get(url, Duration::from_secs(30));
    let reply = net
        .raw(request)
        .await
        .map_err(|err| ClientError::api_error(format!("Failed to download torrent: {err}")))?;
    if reply.status != 200 {
        return Err(ClientError::api_error(format!(
            "Failed to download torrent: HTTP {}",
            reply.status
        )));
    }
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
    fn hostile_bencode_is_refused() {
        // Deep nesting would overflow the stack and abort the process.
        for open in ["l", "d1:a"] {
            let body = format!("d4:info{}", open.repeat(2_000_000));
            assert!(hash_from_file(body.as_bytes()).is_err());
        }
        // A container that never ends.
        for body in ["d4:infol", "d4:infod", "d4:infod4:name1:a"] {
            assert!(hash_from_file(body.as_bytes()).is_err(), "{body}");
        }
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
