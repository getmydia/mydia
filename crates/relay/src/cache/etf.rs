//! Erlang external term format codec for the cached response map.
//!
//! The Elixir relay stores `:erlang.term_to_binary/1` of
//! `%{status, headers, body, ttl_ms, stored_at_ms}` in Redis. Only the tags that
//! term uses are supported; anything else decodes to `None`.

use super::CachedResponse;
use bytes::Bytes;

const VERSION: u8 = 131;
const SMALL_INTEGER_EXT: u8 = 97;
const INTEGER_EXT: u8 = 98;
const ATOM_EXT: u8 = 100;
const SMALL_TUPLE_EXT: u8 = 104;
const NIL_EXT: u8 = 106;
const LIST_EXT: u8 = 108;
const BINARY_EXT: u8 = 109;
const SMALL_BIG_EXT: u8 = 110;
const SMALL_ATOM_EXT: u8 = 115;
const ATOM_UTF8_EXT: u8 = 118;
const SMALL_ATOM_UTF8_EXT: u8 = 119;
const MAP_EXT: u8 = 116;
const STRING_EXT: u8 = 107;
const NEW_FLOAT_EXT: u8 = 70;

/// Keys in the order `term_to_binary` writes them for this map.
const KEYS: [&str; 5] = ["status", "body", "headers", "ttl_ms", "stored_at_ms"];

pub fn encode(v: &CachedResponse) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.body.len() + 128);
    out.push(VERSION);
    out.push(MAP_EXT);
    out.extend_from_slice(&5u32.to_be_bytes());
    atom(&mut out, KEYS[0]);
    int(&mut out, i128::from(v.status));
    atom(&mut out, KEYS[1]);
    binary(&mut out, &v.body);
    atom(&mut out, KEYS[2]);
    if v.headers.is_empty() {
        out.push(NIL_EXT);
    } else {
        out.push(LIST_EXT);
        out.extend_from_slice(
            &u32::try_from(v.headers.len())
                .unwrap_or(u32::MAX)
                .to_be_bytes(),
        );
        for (k, val) in &v.headers {
            out.push(SMALL_TUPLE_EXT);
            out.push(2);
            binary(&mut out, k);
            binary(&mut out, val);
        }
        out.push(NIL_EXT);
    }
    atom(&mut out, KEYS[3]);
    int(&mut out, i128::from(v.ttl_ms));
    atom(&mut out, KEYS[4]);
    int(&mut out, i128::from(v.stored_at_ms));
    out
}

fn atom(out: &mut Vec<u8>, name: &str) {
    out.push(SMALL_ATOM_UTF8_EXT);
    out.push(u8::try_from(name.len()).unwrap_or(u8::MAX));
    out.extend_from_slice(name.as_bytes());
}

fn binary(out: &mut Vec<u8>, b: &[u8]) {
    out.push(BINARY_EXT);
    out.extend_from_slice(&u32::try_from(b.len()).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(b);
}

fn int(out: &mut Vec<u8>, n: i128) {
    if let Ok(b) = u8::try_from(n) {
        out.extend_from_slice(&[SMALL_INTEGER_EXT, b]);
    } else if let Ok(i) = i32::try_from(n) {
        out.push(INTEGER_EXT);
        out.extend_from_slice(&i.to_be_bytes());
    } else {
        let mag = n.unsigned_abs().to_le_bytes();
        let len = mag.iter().rposition(|b| *b != 0).map_or(1, |p| p + 1);
        out.push(SMALL_BIG_EXT);
        out.push(u8::try_from(len).unwrap_or(u8::MAX));
        out.push(u8::from(n < 0));
        out.extend_from_slice(&mag[..len]);
    }
}

/// `:erlang.term_to_binary/1` of `Plug.Cache.canonicalize/1` applied to
/// decoded JSON params: an object becomes the list of its `{key, value}`
/// tuples sorted by key (keys are unique binaries, so Erlang term order is
/// byte order), an array a list (`STRING_EXT` when every element is an
/// integer in 0..=255, as `term_to_binary` writes it), a string a binary,
/// `null`/`true`/`false` the atoms `nil`/`true`/`false`, an integer the
/// smallest integer tag and a float `NEW_FLOAT_EXT`.
pub fn encode_canonical(v: &serde_json::Value) -> Vec<u8> {
    let mut out = vec![VERSION];
    canonical(&mut out, v);
    out
}

fn canonical(out: &mut Vec<u8>, v: &serde_json::Value) {
    use serde_json::Value;
    match v {
        Value::Null => atom(out, "nil"),
        Value::Bool(true) => atom(out, "true"),
        Value::Bool(false) => atom(out, "false"),
        Value::String(s) => binary(out, s.as_bytes()),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                int(out, i128::from(i));
            } else if let Some(u) = n.as_u64() {
                int(out, i128::from(u));
            } else {
                out.push(NEW_FLOAT_EXT);
                out.extend_from_slice(&n.as_f64().unwrap_or(0.0).to_be_bytes());
            }
        }
        Value::Array(items) => {
            let bytes: Option<Vec<u8>> = items
                .iter()
                .map(|i| i.as_u64().and_then(|n| u8::try_from(n).ok()))
                .collect();
            let short = bytes
                .filter(|b| !b.is_empty())
                .and_then(|b| u16::try_from(b.len()).ok().map(|len| (len, b)));
            match short {
                Some((len, b)) => {
                    out.push(STRING_EXT);
                    out.extend_from_slice(&len.to_be_bytes());
                    out.extend_from_slice(&b);
                }
                None => list(out, items.len(), items.iter(), canonical),
            }
        }
        Value::Object(map) => {
            let mut pairs: Vec<(&String, &Value)> = map.iter().collect();
            pairs.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            list(out, pairs.len(), pairs.into_iter(), |out, (k, v)| {
                out.push(SMALL_TUPLE_EXT);
                out.push(2);
                binary(out, k.as_bytes());
                canonical(out, v);
            });
        }
    }
}

/// A proper list: `NIL_EXT` when empty, else `LIST_EXT` then the elements.
fn list<T>(
    out: &mut Vec<u8>,
    len: usize,
    items: impl Iterator<Item = T>,
    mut each: impl FnMut(&mut Vec<u8>, T),
) {
    if len > 0 {
        out.push(LIST_EXT);
        out.extend_from_slice(&u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes());
        for item in items {
            each(out, item);
        }
    }
    out.push(NIL_EXT);
}

pub fn decode(bytes: &[u8]) -> Option<CachedResponse> {
    let mut r = Reader { b: bytes };
    if r.u8()? != VERSION || r.u8()? != MAP_EXT || r.u32()? != 5 {
        return None;
    }
    let (mut status, mut body, mut headers, mut ttl, mut at) = (None, None, None, None, None);
    for _ in 0..5 {
        match r.atom()? {
            "status" if status.is_none() => status = Some(r.integer()?),
            "body" if body.is_none() => body = Some(r.binary()?),
            "headers" if headers.is_none() => headers = Some(r.headers()?),
            "ttl_ms" if ttl.is_none() => ttl = Some(r.integer()?),
            "stored_at_ms" if at.is_none() => at = Some(r.integer()?),
            _ => return None,
        }
    }
    if !r.b.is_empty() {
        return None;
    }
    Some(CachedResponse {
        status: u32::try_from(status?).ok()?,
        headers: headers?,
        body: Bytes::copy_from_slice(body?),
        ttl_ms: u64::try_from(ttl?).ok()?,
        stored_at_ms: i64::try_from(at?).ok()?,
    })
}

struct Reader<'a> {
    b: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.b.len() < n {
            return None;
        }
        let (head, rest) = self.b.split_at(n);
        self.b = rest;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|s| s[0])
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    fn atom(&mut self) -> Option<&'a str> {
        let len = match self.u8()? {
            SMALL_ATOM_UTF8_EXT | SMALL_ATOM_EXT => usize::from(self.u8()?),
            ATOM_UTF8_EXT | ATOM_EXT => {
                let b = self.take(2)?;
                usize::from(u16::from_be_bytes([b[0], b[1]]))
            }
            _ => return None,
        };
        std::str::from_utf8(self.take(len)?).ok()
    }

    fn binary(&mut self) -> Option<&'a [u8]> {
        if self.u8()? != BINARY_EXT {
            return None;
        }
        let len = usize::try_from(self.u32()?).ok()?;
        self.take(len)
    }

    fn integer(&mut self) -> Option<i128> {
        match self.u8()? {
            SMALL_INTEGER_EXT => Some(i128::from(self.u8()?)),
            INTEGER_EXT => Some(i128::from(i32::from_be_bytes(
                self.take(4)?.try_into().ok()?,
            ))),
            SMALL_BIG_EXT => {
                let n = usize::from(self.u8()?);
                let sign = self.u8()?;
                let digits = self.take(n)?;
                if sign > 1 || n > 16 {
                    return None;
                }
                let mut buf = [0u8; 16];
                buf[..n].copy_from_slice(digits);
                let mag = u128::from_le_bytes(buf);
                let mag = i128::try_from(mag).ok()?;
                Some(if sign == 1 { -mag } else { mag })
            }
            _ => None,
        }
    }

    fn headers(&mut self) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
        match self.u8()? {
            NIL_EXT => Some(Vec::new()),
            LIST_EXT => {
                let n = usize::try_from(self.u32()?).ok()?;
                // Each element is at least 4 bytes; never trust the count for allocation.
                let mut out = Vec::with_capacity(n.min(self.b.len() / 4));
                for _ in 0..n {
                    if self.u8()? != SMALL_TUPLE_EXT || self.u8()? != 2 {
                        return None;
                    }
                    let k = self.binary()?.to_vec();
                    let v = self.binary()?.to_vec();
                    out.push((k, v));
                }
                (self.u8()? == NIL_EXT).then_some(out)
            }
            _ => None,
        }
    }
}
