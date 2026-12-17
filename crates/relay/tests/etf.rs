#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "test code"
)]

use base64::Engine;
use mydia_relay::cache::{CachedResponse, etf};
use rand::Rng;

fn cases() -> Vec<(String, Vec<u8>, serde_json::Value)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let raw = std::fs::read(format!("{dir}/etf/cases.json")).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    v.as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let bin = std::fs::read(format!("{dir}/{}", c["file"].as_str().unwrap())).unwrap();
            (
                c["name"].as_str().unwrap().to_owned(),
                bin,
                c["term"].clone(),
            )
        })
        .collect()
}

fn from_term(t: &serde_json::Value) -> CachedResponse {
    CachedResponse {
        status: t["status"].as_u64().unwrap() as u32,
        headers: t["headers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| {
                (
                    h[0].as_str().unwrap().as_bytes().to_vec(),
                    h[1].as_str().unwrap().as_bytes().to_vec(),
                )
            })
            .collect(),
        body: base64::engine::general_purpose::STANDARD
            .decode(t["body_b64"].as_str().unwrap())
            .unwrap()
            .into(),
        ttl_ms: t["ttl_ms"].as_u64().unwrap(),
        stored_at_ms: t["stored_at_ms"].as_i64().unwrap(),
    }
}

#[test]
fn decode_matches_elixir_cases() {
    for (name, bin, term) in cases() {
        assert_eq!(etf::decode(&bin), Some(from_term(&term)), "{name}");
    }
}

#[test]
fn encode_matches_elixir_bytes() {
    for (name, bin, term) in cases() {
        assert_eq!(etf::encode(&from_term(&term)), bin, "{name}");
    }
}

fn sample() -> (Vec<u8>, CachedResponse) {
    let (_, bin, term) = cases().remove(1);
    (bin, from_term(&term))
}

#[test]
fn rejects_other_terms() {
    let (bin, _) = sample();
    let mut v = bin.clone();
    v[0] = 130;
    assert_eq!(etf::decode(&v), None);
    // compressed term
    assert_eq!(etf::decode(&[131, 80, 0, 0, 0, 1, 120, 1]), None);
    // extra key: arity 6
    let mut v = bin.clone();
    v[5] = 6;
    assert_eq!(etf::decode(&v), None);
    // arity 4
    let mut v = bin.clone();
    v[5] = 4;
    assert_eq!(etf::decode(&v), None);
    // a pid
    assert_eq!(
        etf::decode(&[131, 88, 100, 0, 1, b'a', 0, 0, 0, 1, 0, 0, 0, 0, 0]),
        None
    );
    // trailing bytes
    let mut v = bin.clone();
    v.push(0);
    assert_eq!(etf::decode(&v), None);
    assert_eq!(etf::decode(&[]), None);
}

#[test]
fn rejects_out_of_range_numbers() {
    // negative status: INTEGER_EXT -1 in place of the status value
    let (bin, _) = sample();
    let pos = bin.windows(2).position(|w| w == [b'a', 0xcc]).unwrap();
    let mut v = bin[..pos].to_vec();
    v.extend_from_slice(&[98, 0xff, 0xff, 0xff, 0xff]);
    v.extend_from_slice(&bin[pos + 2..]);
    assert_eq!(etf::decode(&v), None);
    // negative ttl_ms
    let (_, r) = sample();
    let ttl = etf::encode(&CachedResponse {
        ttl_ms: 3_600_000,
        ..r
    });
    let pos = ttl
        .windows(5)
        .position(|w| w == [98, 0, 0x36, 0xee, 0x80])
        .unwrap();
    let mut v = ttl[..pos].to_vec();
    v.extend_from_slice(&[98, 0xff, 0xff, 0xff, 0xff]);
    v.extend_from_slice(&ttl[pos + 5..]);
    assert_eq!(etf::decode(&v), None);
}

#[test]
fn roundtrips_integer_widths() {
    let (_, mut r) = sample();
    for (status, ttl, at) in [
        (0u32, 0u64, 0i64),
        (255, 255, 255),
        (256, 256, -1),
        (65535, 2_147_483_647, 2_147_483_648),
        (200, 2_147_483_648, -2_147_483_648),
        (200, u64::MAX, i64::MIN),
        (200, 1, i64::MAX),
        (u32::MAX, 1, 1),
    ] {
        r.status = status;
        r.ttl_ms = ttl;
        r.stored_at_ms = at;
        assert_eq!(
            etf::decode(&etf::encode(&r)),
            Some(r.clone()),
            "{status} {ttl} {at}"
        );
    }
}

#[test]
fn rejects_truncated_input() {
    for (name, bin, _) in cases() {
        for n in 0..bin.len() {
            assert_eq!(etf::decode(&bin[..n]), None, "{name} prefix {n}");
        }
    }
}

#[test]
fn mutated_input_never_panics() {
    let mut rng = rand::rng();
    for (_, bin, _) in cases() {
        for _ in 0..2000 {
            let mut v = bin.clone();
            for _ in 0..rng.random_range(1..4) {
                let i = rng.random_range(0..v.len());
                v[i] = rng.random();
            }
            let _ = etf::decode(&v);
        }
    }
}
