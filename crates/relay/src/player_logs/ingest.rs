//! `MetadataRelay.PlayerLogs.Ingest`: decodes and validates one
//! `POST /player-logs` body.
//!
//! The body is gzipped NDJSON: a meta line describing the device and the
//! upload, then one log record per line. Everything here is pure, so the
//! handler can reject a bad body before it touches the database or the disk.
//!
//! Decompression stops at the caller's limit, so a small hostile body cannot
//! expand without bound: decoded bytes go through a fixed 16 KiB buffer and
//! never past the limit into the output. Each record is re-encoded from its
//! validated fields (keys in the order Jason writes a small map), so what is
//! stored is always well formed. A record's `t` must lie between 2000-01-01
//! and a day past decode time.

use std::io::Read as _;

use serde_json::{Map, Value};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::pairing::json_string;

/// The meta line's `kind`s.
pub const KINDS: [&str; 2] = ["stream", "report"];
const LEVELS: [&str; 4] = ["debug", "info", "warn", "error"];
const SOURCES: [&str; 2] = ["dart", "rust"];
const MAX_MSG_CHARS: usize = 8192;
const TRUNCATION_MARKER: &str = "...[truncated]";
/// `DateTime.to_unix(~U[2000-01-01 00:00:00Z], :millisecond)`.
pub const MIN_T_MS: i64 = 946_684_800_000;
const MAX_FUTURE_MS: i64 = 86_400_000;
/// The read buffer decompression goes through.
pub const INFLATE_CHUNK: usize = 16_384;

/// `MetadataRelay.PlayerLogs.Meta`: the first line, every string capped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    pub device_id: String,
    pub kind: String,
    pub report: Option<String>,
    pub device_name: Option<String>,
    pub platform: Option<String>,
    pub os_version: Option<String>,
    pub app_version: Option<String>,
    pub build: Option<String>,
    pub note: Option<String>,
}

/// `MetadataRelay.PlayerLogs.Record`: one validated line; `line` is the
/// re-encoded record without a trailing newline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub t: i64,
    pub sid: Option<String>,
    pub line: String,
}

/// `MetadataRelay.PlayerLogs.Batch`: `size` is the decompressed byte count the
/// daily quota charges; `dropped` counts records that did not validate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    pub meta: Meta,
    pub records: Vec<Record>,
    pub size: u64,
    pub dropped: u64,
}

/// Why a body was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("the body inflates past the limit")]
    TooLarge,
    #[error("the body is not gzip")]
    InvalidGzip,
    #[error("the first line is not a valid meta object")]
    InvalidMeta,
    #[error("no valid log records")]
    NoRecords,
}

impl mydia_core::error::Classify for DecodeError {
    fn kind(&self) -> mydia_core::error::ErrorKind {
        mydia_core::error::ErrorKind::Invalid
    }
}

/// `Ingest.decode/2`, with the decode time (`System.os_time(:millisecond)`)
/// passed in.
pub fn decode(body: &[u8], max_decompressed: usize, now_ms: i64) -> Result<Batch, DecodeError> {
    let text = gunzip(body, max_decompressed)?;
    let mut lines = non_empty_lines(&text);
    let Some(meta_line) = lines.next() else {
        return Err(DecodeError::InvalidMeta);
    };
    let meta = decode_meta(meta_line)?;
    let mut records = Vec::new();
    let mut dropped = 0u64;
    for line in lines {
        match decode_record(line, now_ms) {
            Some(record) => records.push(record),
            None => dropped += 1,
        }
    }
    if records.is_empty() {
        return Err(DecodeError::NoRecords);
    }
    Ok(Batch {
        meta,
        records,
        size: text.len() as u64,
        dropped,
    })
}

/// `Ingest.gunzip/2`: the first gzip member of `data` (trailing bytes are
/// ignored, as zlib's inflate stops at the member's end), refusing to produce
/// more than `limit` bytes.
pub fn gunzip(data: &[u8], limit: usize) -> Result<Vec<u8>, DecodeError> {
    let mut out = Vec::new();
    gunzip_into(data, limit, &mut out)?;
    Ok(out)
}

/// [`gunzip`] into `out`. On [`DecodeError::TooLarge`] `out` holds at most
/// `limit` bytes: a decoded slice that would cross the limit is never kept.
pub fn gunzip_into(data: &[u8], limit: usize, out: &mut Vec<u8>) -> Result<(), DecodeError> {
    let mut decoder = flate2::bufread::GzDecoder::new(data);
    let mut buf = vec![0u8; INFLATE_CHUNK];
    loop {
        match decoder.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() + n > limit {
                    return Err(DecodeError::TooLarge);
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err(DecodeError::InvalidGzip),
        }
    }
    // An empty input decodes as nothing; zlib calls it a data error.
    if decoder.header().is_none() {
        return Err(DecodeError::InvalidGzip);
    }
    Ok(())
}

/// `String.split(text, "\n")` without the lines `String.trim/1` empties.
fn non_empty_lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split(|b| *b == b'\n').filter(|line| {
        !String::from_utf8_lossy(line)
            .trim_matches(char::is_whitespace)
            .is_empty()
    })
}

fn decode_object(line: &[u8]) -> Option<Map<String, Value>> {
    match serde_json::from_slice::<Value>(line).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn decode_meta(line: &[u8]) -> Result<Meta, DecodeError> {
    let map = decode_object(line).ok_or(DecodeError::InvalidMeta)?;
    if map.get("type").and_then(Value::as_str) != Some("meta") {
        return Err(DecodeError::InvalidMeta);
    }
    let device_id = map
        .get("device_id")
        .and_then(cast_uuid)
        .ok_or(DecodeError::InvalidMeta)?;
    let kind = map
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| KINDS.contains(kind))
        .ok_or(DecodeError::InvalidMeta)?
        .to_owned();
    let report = match map.get("report") {
        None | Some(Value::Null) => None,
        Some(Value::String(code)) if valid_report_code(code) => Some(code.clone()),
        Some(_) => return Err(DecodeError::InvalidMeta),
    };
    Ok(Meta {
        device_id,
        kind,
        report,
        device_name: capped(map.get("device_name"), 200),
        platform: capped(map.get("platform"), 32),
        os_version: capped(map.get("os_version"), 100),
        app_version: capped(map.get("app_version"), 64),
        build: capped(map.get("build"), 32),
        note: capped(map.get("note"), 2000),
    })
}

/// `~r/\ALOG-[0-9A-HJKMNP-TV-Z]{6}\z/`.
pub fn valid_report_code(code: &str) -> bool {
    code.strip_prefix("LOG-").is_some_and(|suffix| {
        suffix.len() == 6
            && suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || (b.is_ascii_uppercase() && !b"ILOU".contains(&b)))
    })
}

/// `Ecto.UUID.cast/1` of a JSON value: a hyphenated hex UUID (lowercased), or
/// any 16-byte string taken as the raw UUID.
pub fn cast_uuid(value: &Value) -> Option<String> {
    let s = value.as_str()?;
    let bytes = s.as_bytes();
    if bytes.len() == 36 {
        let mut out = String::with_capacity(36);
        for (i, b) in bytes.iter().enumerate() {
            if matches!(i, 8 | 13 | 18 | 23) {
                if *b != b'-' {
                    return None;
                }
                out.push('-');
            } else if b.is_ascii_hexdigit() {
                out.push(char::from(b.to_ascii_lowercase()));
            } else {
                return None;
            }
        }
        return Some(out);
    }
    if bytes.len() == 16 {
        let hex = super::store::lower_hex(bytes);
        return Some(format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        ));
    }
    None
}

fn decode_record(line: &[u8], now_ms: i64) -> Option<Record> {
    let map = decode_object(line)?;
    let t = match map.get("t")? {
        Value::Number(n) => n.as_i64()?,
        _ => return None,
    };
    let level = map
        .get("l")?
        .as_str()
        .filter(|level| LEVELS.contains(level))?;
    let msg = map.get("msg")?.as_str()?;
    if !(MIN_T_MS..=now_ms.saturating_add(MAX_FUTURE_MS)).contains(&t) {
        return None;
    }
    let sid = capped(map.get("sid"), 32);
    let tag = capped(map.get("tag"), 64).unwrap_or_else(|| "app".to_owned());
    let src = map
        .get("src")
        .and_then(Value::as_str)
        .filter(|src| SOURCES.contains(src))
        .unwrap_or("dart");
    let line = encode_record(t, level, &tag, &truncate(msg), sid.as_deref(), src);
    Some(Record { t, sid, line })
}

/// `Jason.encode!/1` of the record map: a small map, so keys in sorted order.
pub fn encode_record(
    t: i64,
    level: &str,
    tag: &str,
    msg: &str,
    sid: Option<&str>,
    src: &str,
) -> String {
    let sid = sid.map_or_else(|| "null".to_owned(), json_string);
    format!(
        "{{\"l\":{},\"msg\":{},\"sid\":{sid},\"src\":{},\"t\":{t},\"tag\":{}}}",
        json_string(level),
        json_string(msg),
        json_string(src),
        json_string(tag),
    )
}

fn truncate(msg: &str) -> String {
    let mut graphemes = msg.graphemes(true);
    let head: String = graphemes.by_ref().take(MAX_MSG_CHARS).collect();
    if graphemes.next().is_some() {
        head + TRUNCATION_MARKER
    } else {
        head
    }
}

/// `String.slice(value, 0, max)` of a string; `nil` for anything else.
fn capped(value: Option<&Value>, max: usize) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(|s| s.graphemes(true).take(max).collect())
}
