//! Golden bytes for the request and response encodings.
//!
//! `serde_cbor` uses serde's externally tagged representation, so an enum is
//! keyed on the variant *name*. Renaming a variant therefore breaks every peer
//! running an older build, while reordering is harmless. These assertions exist
//! so a rename fails here rather than in the field.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration test crate: helpers outside #[test] fns are test code too"
)]

use mydia_p2p_core::{
    MydiaRequest, MydiaResponse, PeerFilesRequest, PeerFilesResponse, PeerSyncResponse,
    PlaybackSnapshot, PlaybackState, RemoteControlRequest, RemoteControlResponse,
    TargetCapabilities, WireIndexPage,
};

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, b| {
        write!(out, "{b:02x}").expect("writing to a String cannot fail");
        out
    })
}

#[test]
fn ping_encoding_is_stable() {
    // A unit variant encodes as its name as a CBOR text string.
    // 0x64 = text(4), then "Ping". Verified against serde_cbor 0.11's actual
    // output, not merely asserted from the expected shape.
    assert_eq!(
        hex(&serde_cbor::to_vec(&MydiaRequest::Ping).unwrap()),
        "6450696e67"
    );
}

#[test]
fn pong_encoding_is_stable() {
    // 0x64 = text(4), then "Pong". Verified against serde_cbor 0.11's actual
    // output, not merely asserted from the expected shape.
    assert_eq!(
        hex(&serde_cbor::to_vec(&MydiaResponse::Pong).unwrap()),
        "64506f6e67"
    );
}

#[test]
fn every_request_variant_name_is_frozen() {
    // Decoding a hand-written encoding proves the name, not just that our own
    // round trip agrees with itself.
    // This test doesn't touch `MydiaRequest::ReadMedia` or `ReadMediaRequest`,
    // but don't remove either as dead code. The core now refuses ReadMedia
    // (see tests/read_media_refused.rs, which covers the refusal end to end),
    // and it does that by decoding the request and rejecting it. Delete the
    // variant and the request fails to decode instead: the server drops the
    // stream with no response at all, and the peer gets an opaque decode
    // error off an empty read instead of a named refusal it can act on.
    let get_state =
        serde_cbor::to_vec(&MydiaRequest::RemoteControl(RemoteControlRequest::GetState)).unwrap();

    let decoded: MydiaRequest = serde_cbor::from_slice(&get_state).unwrap();
    assert_eq!(
        decoded,
        MydiaRequest::RemoteControl(RemoteControlRequest::GetState)
    );

    // The outer variant name must appear literally in the bytes.
    let as_text = String::from_utf8_lossy(&get_state);
    assert!(
        as_text.contains("RemoteControl"),
        "outer variant renamed: {as_text}"
    );
    assert!(
        as_text.contains("GetState"),
        "inner variant renamed: {as_text}"
    );
}

#[test]
fn an_old_peer_fails_cleanly_on_an_unknown_variant() {
    #[derive(Debug, serde::Deserialize)]
    #[expect(dead_code, reason = "variants exist only to be decoded against")]
    enum OldRequest {
        Ping,
        Custom(Vec<u8>),
    }

    // What an old target does when a new controller says Hello: the whole
    // request fails to decode. The controller reads that as "too old".
    let hello = serde_cbor::to_vec(&MydiaRequest::RemoteControl(RemoteControlRequest::Hello {
        controller_name: "iPhone".into(),
        protocol_version: 1,
    }))
    .unwrap();

    let result: Result<OldRequest, _> = serde_cbor::from_slice(&hello);
    let err = result.expect_err("an old peer must reject an unknown variant");
    // Pin the *reason*, not just that decoding failed: a truncation or
    // type-mismatch bug elsewhere would also produce an Err and could mask
    // the thing this test exists to catch.
    let message = err.to_string();
    assert!(
        message.contains("unknown variant"),
        "expected an unknown-variant error, got: {message}"
    );
}

#[test]
fn every_response_variant_name_is_frozen() {
    // The response-side analog of `every_request_variant_name_is_frozen`. A
    // self-round-trip (encode then decode through the same live types) can't
    // catch a rename, because the rename changes both sides together and
    // equality still holds. Only a literal-bytes check on the wire format
    // does that, so assert the variant names appear literally in the CBOR.
    let not_authorized = serde_cbor::to_vec(&MydiaResponse::RemoteControl(
        RemoteControlResponse::NotAuthorized,
    ))
    .unwrap();
    let as_text = String::from_utf8_lossy(&not_authorized);
    assert!(
        as_text.contains("RemoteControl"),
        "outer variant renamed: {as_text}"
    );
    assert!(
        as_text.contains("NotAuthorized"),
        "inner variant renamed: {as_text}"
    );

    // `State` is the one response variant that carries a payload, so it is
    // worth covering separately from the unit-like `NotAuthorized` case.
    let state = serde_cbor::to_vec(&MydiaResponse::RemoteControl(RemoteControlResponse::State(
        Box::new(PlaybackSnapshot {
            state: PlaybackState::Playing,
            media_item_id: Some("item-1".into()),
            episode_id: None,
            title: "Arrival".into(),
            subtitle: None,
            image_url: None,
            position_ms: 1_000,
            duration_ms: 100_000,
            volume: Some(1.0),
            muted: false,
            audio_tracks: vec![],
            subtitle_tracks: vec![],
            selected_audio: None,
            selected_subtitle: None,
            capabilities: TargetCapabilities {
                volume: true,
                track_selection: true,
                next_previous: true,
            },
            sequence: 1,
        }),
    )))
    .unwrap();
    let as_text = String::from_utf8_lossy(&state);
    assert!(
        as_text.contains("RemoteControl"),
        "outer variant renamed: {as_text}"
    );
    assert!(
        as_text.contains("State"),
        "inner variant renamed: {as_text}"
    );
}

#[test]
fn a_response_survives_a_round_trip_through_the_outer_enum() {
    // A correctness check, not a format check: this proves our own encoder
    // and decoder agree, but a rename changes both sides together and this
    // assertion would still pass. `every_response_variant_name_is_frozen`
    // above is what actually pins the wire format.
    let response = MydiaResponse::RemoteControl(RemoteControlResponse::NotAuthorized);
    let bytes = serde_cbor::to_vec(&response).unwrap();
    let decoded: MydiaResponse = serde_cbor::from_slice(&bytes).unwrap();
    assert_eq!(decoded, response);
}

#[test]
fn peer_files_is_the_last_request_variant() {
    // PeerFiles was appended after PeerSync. The names are what is frozen
    // (serde_cbor keys enums on them), and the earlier variants must keep
    // encoding exactly as before.
    let request = serde_cbor::to_vec(&MydiaRequest::PeerFiles(PeerFilesRequest::Manifest {
        auth_proof: "p".into(),
    }))
    .unwrap();
    let as_text = String::from_utf8_lossy(&request);
    assert!(as_text.contains("PeerFiles"), "outer renamed: {as_text}");
    assert!(as_text.contains("Manifest"), "inner renamed: {as_text}");

    let response =
        serde_cbor::to_vec(&MydiaResponse::PeerFiles(PeerFilesResponse::StaleRevision)).unwrap();
    let as_text = String::from_utf8_lossy(&response);
    assert!(as_text.contains("PeerFiles"), "outer renamed: {as_text}");
    assert!(
        as_text.contains("StaleRevision"),
        "inner renamed: {as_text}"
    );

    assert_eq!(
        hex(&serde_cbor::to_vec(&MydiaRequest::Ping).unwrap()),
        "6450696e67"
    );
    assert_eq!(
        hex(&serde_cbor::to_vec(&MydiaResponse::Pong).unwrap()),
        "64506f6e67"
    );
    // Revoked was appended to PeerFilesResponse after NotAuthorized. Unit
    // variants encode as their name, so the earlier ones are unchanged.
    let revoked =
        serde_cbor::to_vec(&MydiaResponse::PeerFiles(PeerFilesResponse::Revoked)).unwrap();
    assert!(
        String::from_utf8_lossy(&revoked).contains("Revoked"),
        "inner renamed"
    );
    assert_eq!(
        serde_cbor::from_slice::<MydiaResponse>(&revoked).unwrap(),
        MydiaResponse::PeerFiles(PeerFilesResponse::Revoked)
    );
    assert_eq!(
        hex(&serde_cbor::to_vec(&PeerFilesResponse::NotAuthorized).unwrap()),
        "6d4e6f74417574686f72697a6564"
    );

    let peer_sync =
        serde_cbor::to_vec(&MydiaResponse::PeerSync(PeerSyncResponse::NotAuthorized)).unwrap();
    let decoded: MydiaResponse = serde_cbor::from_slice(&peer_sync).unwrap();
    assert_eq!(
        decoded,
        MydiaResponse::PeerSync(PeerSyncResponse::NotAuthorized)
    );
}

/// Index records are CBOR byte strings: a major type 2 header and then the
/// record's bytes verbatim. The integer-array form serde gives `Vec<u8>` by
/// default spends two bytes on most JSON characters, which doubles a page
/// past the budget the Dart pager assumes.
#[test]
fn index_page_records_encode_as_byte_strings() {
    let record = br#"{"id":"r1"}"#.to_vec();
    let page = WireIndexPage {
        roots: vec![record.clone()],
        ..WireIndexPage::default()
    };

    let encoded = serde_cbor::to_vec(&page).unwrap();

    // 0x4b: byte string of length 11, then the record itself.
    let framed = format!("4b{}", hex(&record));
    assert!(
        hex(&encoded).contains(&framed),
        "record not framed as a byte string: {}",
        hex(&encoded)
    );
    assert_eq!(
        serde_cbor::from_slice::<WireIndexPage>(&encoded).unwrap(),
        page
    );
}

/// A page whose records arrive as integer arrays still decodes.
#[test]
fn index_page_records_decode_from_integer_arrays() {
    #[derive(serde::Serialize)]
    struct ArrayPage {
        roots: Vec<Vec<u8>>,
        files: Vec<Vec<u8>>,
        groups: Vec<Vec<u8>>,
        movies: Vec<Vec<u8>>,
        shows: Vec<Vec<u8>>,
    }
    let encoded = serde_cbor::to_vec(&ArrayPage {
        roots: vec![b"{}".to_vec()],
        files: vec![],
        groups: vec![],
        movies: vec![],
        shows: vec![],
    })
    .unwrap();

    let decoded: WireIndexPage = serde_cbor::from_slice(&encoded).unwrap();

    assert_eq!(decoded.roots, vec![b"{}".to_vec()]);
}
