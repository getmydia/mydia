//! `Phoenix.Token` compatibility against tokens Elixir signed
//! (`parity/elixir/gen-auth-fixtures.exs --stream-link`, written to
//! `fixtures/plug_crypto.json`).
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::fmt::Write as _;
use std::time::Duration;

use chrono::{DateTime, TimeZone as _, Utc};
use mydia_core::plug_crypto::{self, Etf};
use serde_json::Value;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/plug_crypto.json")).unwrap()
}

fn s<'a>(f: &'a Value, key: &str) -> &'a str {
    f[key].as_str().unwrap()
}

fn data(f: &Value) -> Etf {
    Etf::Tuple(vec![Etf::text(s(f, "user_id")), Etf::text(s(f, "file_id"))])
}

fn at_ms(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).unwrap()
}

#[test]
fn verifies_elixir_stream_link_token() {
    let f = fixture();
    let (key, salt) = (s(&f, "secret_key_base"), s(&f, "salt"));
    let signed_at = f["signed_at_ms"].as_i64().unwrap();
    let years_later = at_ms(signed_at + 10 * 365 * 86_400_000);

    for token in ["token_fixed", "token_infinity", "token_now"] {
        assert_eq!(
            plug_crypto::verify(key, salt, s(&f, token), None, years_later),
            Some(data(&f)),
            "{token}"
        );
    }
    // The stream link path Elixir built carries a verifiable token.
    let path = s(&f, "stream_link_path");
    let token = path.split('/').nth(2).unwrap();
    assert_eq!(
        plug_crypto::verify(key, salt, token, None, Utc::now()),
        Some(data(&f))
    );

    // The payload is Elixir's term_to_binary, and the deterministic token is
    // reproduced byte for byte.
    let payload = Etf::Tuple(vec![data(&f), Etf::Int(signed_at), Etf::Int(86_400)]);
    let hex = payload
        .to_binary()
        .iter()
        .fold(String::new(), |mut out, b| {
            write!(out, "{b:02x}").unwrap();
            out
        });
    assert_eq!(hex, s(&f, "payload_hex"));
    assert_eq!(
        plug_crypto::sign(key, salt, &data(&f), signed_at, 86_400),
        s(&f, "token_fixed")
    );

    // An embedded `:infinity` decodes as the atom.
    let middle = s(&f, "token_infinity").split('.').nth(1).unwrap();
    let bytes = base64_url(middle);
    let Some(Etf::Tuple(items)) = Etf::from_binary(&bytes) else {
        panic!("not a tuple");
    };
    assert_eq!(items[2], Etf::Atom("infinity".to_owned()));

    // A max age applies from the signing time.
    let token = s(&f, "token_fixed");
    let day = Duration::from_hours(24);
    assert!(plug_crypto::verify(key, salt, token, Some(day), at_ms(signed_at + 1000)).is_some());
    assert!(
        plug_crypto::verify(key, salt, token, Some(day), at_ms(signed_at + 86_401_000)).is_none()
    );
    assert!(plug_crypto::verify(key, salt, token, Some(day), at_ms(signed_at - 1)).is_none());
}

#[test]
fn rust_token_verifies_round_trip_and_rejects_tamper() {
    let f = fixture();
    let (key, salt) = (s(&f, "secret_key_base"), s(&f, "salt"));
    let now = Utc::now();
    let token = plug_crypto::sign(key, salt, &data(&f), now.timestamp_millis(), 86_400);
    assert!(token.starts_with("SFMyNTY."));
    assert_eq!(
        plug_crypto::verify(key, salt, &token, None, now),
        Some(data(&f))
    );

    // Another salt or key.
    assert_eq!(plug_crypto::verify(key, "other", &token, None, now), None);
    assert_eq!(
        plug_crypto::verify("another secret key base", salt, &token, None, now),
        None
    );

    // A flipped payload or signature character.
    let parts: Vec<&str> = token.split('.').collect();
    let flip = |text: &str| {
        let mut chars: Vec<char> = text.chars().collect();
        chars[5] = if chars[5] == 'A' { 'B' } else { 'A' };
        chars.into_iter().collect::<String>()
    };
    let tampered_payload = format!("{}.{}.{}", parts[0], flip(parts[1]), parts[2]);
    let tampered_mac = format!("{}.{}.{}", parts[0], parts[1], flip(parts[2]));
    assert_eq!(
        plug_crypto::verify(key, salt, &tampered_payload, None, now),
        None
    );
    assert_eq!(
        plug_crypto::verify(key, salt, &tampered_mac, None, now),
        None
    );

    // Another digest header over the same MAC, a missing or extra part, junk.
    let relabelled = format!("SFM1MTI.{}.{}", parts[1], parts[2]);
    assert_eq!(plug_crypto::verify(key, salt, &relabelled, None, now), None);
    let short = format!("{}.{}", parts[0], parts[1]);
    assert_eq!(plug_crypto::verify(key, salt, &short, None, now), None);
    let long = format!("{token}.x");
    assert_eq!(plug_crypto::verify(key, salt, &long, None, now), None);
    assert_eq!(plug_crypto::verify(key, salt, "", None, now), None);
    assert_eq!(plug_crypto::verify(key, salt, "a.b.c", None, now), None);
}

fn base64_url(text: &str) -> Vec<u8> {
    // RFC 4648 §5 without padding, decoded by hand to keep the test free of
    // the implementation's engine.
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bits: u32 = 0;
    let mut count = 0;
    let mut out = Vec::new();
    for c in text.bytes() {
        let v = u32::try_from(alphabet.iter().position(|a| *a == c).unwrap()).unwrap();
        bits = (bits << 6) | v;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push(u8::try_from((bits >> count) & 0xff).unwrap());
        }
    }
    out
}
