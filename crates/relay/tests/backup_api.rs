//! Ports of `backup/handler_test.exs`, `backup/backup_concurrency_test.exs`
//! and `backup/sweep_test.exs`, plus the body limit, content types and the
//! sweeper job.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "ported tests are named <elixir file stem>__<test name>"
)]

use crate::support;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::{Signer as _, SigningKey};
use mydia_db::types::UtcMicros;
use mydia_relay::backup::auth::{encode_b64url, signed_message};
use mydia_relay::backup::{AddedMember, Backup, BackupError, MemberChange, NewVault};
use mydia_relay::db::entities::{backup_members, backup_vaults};
use mydia_relay::jobs::Jobs;
use sea_orm::ActiveValue::Set;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use support::{TestRelay, TestResponse};

const JSON: &str = "application/vnd.mydia.backup";
const OCTET: &str = "application/octet-stream";
const SLOT_LIMIT: usize = 4_194_304;

// ---- helpers -----------------------------------------------------------------

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn b64(bytes: &[u8]) -> String {
    encode_b64url(bytes)
}

fn unb64(text: &str) -> Vec<u8> {
    mydia_relay::backup::auth::decode_b64url(text).unwrap()
}

fn slot_id(public: &[u8]) -> String {
    hex(&Sha256::digest(public))[..16].to_owned()
}

fn box_of(public: &[u8]) -> Vec<u8> {
    let mut input = b"box".to_vec();
    input.extend_from_slice(public);
    Sha256::digest(&input).to_vec()
}

fn rand32() -> Vec<u8> {
    rand::random::<[u8; 32]>().to_vec()
}

fn new_vault_id() -> String {
    hex(&rand::random::<[u8; 16]>())
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

struct Key(SigningKey);

impl Key {
    fn new() -> Key {
        Key(SigningKey::from_bytes(&rand::random::<[u8; 32]>()))
    }

    fn public(&self) -> Vec<u8> {
        self.0.verifying_key().to_bytes().to_vec()
    }

    fn auth(&self, method: &str, path: &str, body: &[u8], ts: i64) -> String {
        let sig = self
            .0
            .sign(signed_message(method, path, body, ts).as_bytes())
            .to_bytes();
        format!(
            "MydiaSig signer={}, ts={ts}, sig={}",
            b64(&self.public()),
            b64(&sig)
        )
    }
}

#[derive(Default)]
struct Opts<'a> {
    ts: Option<i64>,
    content_type: Option<&'a str>,
    headers: Vec<(&'a str, String)>,
}

async fn signed_with(
    relay: &TestRelay,
    key: &Key,
    method: &str,
    path: &str,
    body: impl Into<Vec<u8>>,
    opts: Opts<'_>,
) -> TestResponse {
    let body = body.into();
    let ts = opts.ts.unwrap_or_else(now_ms);
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", key.auth(method, path, &body, ts))
        .header("content-type", opts.content_type.unwrap_or(JSON));
    for (k, v) in opts.headers {
        req = req.header(k, v);
    }
    relay.request(req.body(Body::from(body)).unwrap()).await
}

async fn signed(
    relay: &TestRelay,
    key: &Key,
    method: &str,
    path: &str,
    body: impl Into<Vec<u8>>,
) -> TestResponse {
    signed_with(relay, key, method, path, body, Opts::default()).await
}

fn slot_opts<'a>(headers: &[(&'a str, &str)]) -> Opts<'a> {
    Opts {
        content_type: Some(OCTET),
        headers: headers.iter().map(|(k, v)| (*k, (*v).to_owned())).collect(),
        ..Opts::default()
    }
}

fn create_body(first: &Key, recovery: &Key, handle: &[u8], vault_id: &Value) -> String {
    json!({
        "vault_id": vault_id,
        "signer": b64(&first.public()),
        "slot_id": slot_id(&first.public()),
        "envelope": b64(b"env-1"),
        "box_pub": b64(&box_of(&first.public())),
        "recovery_signer": b64(&recovery.public()),
        "recovery_slot_id": slot_id(&recovery.public()),
        "recovery_envelope": b64(b"renv-1"),
        "recovery_box_pub": b64(&box_of(&recovery.public())),
        "lookup_hash": hex(&Sha256::digest(handle)),
    })
    .to_string()
}

async fn post(
    relay: &TestRelay,
    path: &str,
    body: impl Into<Body>,
    ct: Option<&str>,
) -> TestResponse {
    let mut req = Request::post(path);
    if let Some(ct) = ct {
        req = req.header("content-type", ct);
    }
    relay.request(req.body(body.into()).unwrap()).await
}

async fn post_vaults(relay: &TestRelay, body: impl Into<Body>) -> TestResponse {
    post(relay, "/backup/v1/vaults", body, Some(JSON)).await
}

async fn post_lookup(relay: &TestRelay, body: impl Into<Body>) -> TestResponse {
    post(relay, "/backup/v1/lookup", body, Some(JSON)).await
}

fn lookup_body(handle: &[u8]) -> String {
    json!({ "handle": b64(handle) }).to_string()
}

struct V {
    id: String,
    first: Key,
    recovery: Key,
    handle: Vec<u8>,
}

async fn new_vault(relay: &TestRelay) -> V {
    let (first, recovery, handle) = (Key::new(), Key::new(), rand32());
    let resp = post_vaults(
        relay,
        create_body(&first, &recovery, &handle, &json!(new_vault_id())),
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED, "{}", resp.text());
    let id = resp.json()["vault_id"].as_str().unwrap().to_owned();
    V {
        id,
        first,
        recovery,
        handle,
    }
}

fn error(resp: &TestResponse) -> String {
    resp.json()["error"].as_str().unwrap_or_default().to_owned()
}

fn header(resp: &TestResponse, name: &str) -> Option<String> {
    resp.headers
        .get(name)
        .map(|v| v.to_str().unwrap().to_owned())
}

// ---- handler_test.exs --------------------------------------------------------

#[tokio::test]
async fn handler_test__create_lookup_put_slot_manifest_etag_get_slot_delete() {
    let relay = TestRelay::new().await;
    let V {
        id, first, handle, ..
    } = new_vault(&relay).await;
    assert!(
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );

    let lookup = post_lookup(&relay, lookup_body(&handle)).await;
    assert_eq!(lookup.status, StatusCode::OK);
    assert_eq!(lookup.json()["vault_id"], json!(id));

    let sid = slot_id(&first.public());
    let slot_path = format!("/backup/v1/vaults/{id}/slots/{sid}");

    let put = signed_with(
        &relay,
        &first,
        "PUT",
        &slot_path,
        "ciphertext-1",
        slot_opts(&[("x-backup-epoch", "1")]),
    )
    .await;
    assert_eq!(put.status, StatusCode::OK, "{}", put.text());
    assert_eq!(put.json()["seq"], json!(1));
    assert_eq!(header(&put, "etag").as_deref(), Some("\"1\""));
    assert_eq!(
        header(&put, "cache-control").as_deref(),
        Some("private, no-store")
    );

    let manifest_path = format!("/backup/v1/vaults/{id}");
    let manifest = signed(&relay, &first, "GET", &manifest_path, "").await;
    assert_eq!(manifest.status, StatusCode::OK);
    let etag = header(&manifest, "etag").unwrap();
    let body = manifest.json();
    assert_eq!(body["epoch"], json!(1));
    assert_eq!(unb64(body["envelope"].as_str().unwrap()), b"env-1");
    assert!(!body["recovery_signer"].is_null());
    let slots = body["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 1);
    let s = &slots[0];
    assert_eq!(s["slot_id"], json!(sid));
    assert_eq!(s["seq"], json!(1));
    assert_eq!(s["epoch"], json!(1));
    assert_eq!(s["size"], json!(12));
    assert!(s["updated_at"].is_i64());
    let members = body["members"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    assert!(members.iter().any(|m| m["recovery"] == json!(true)));
    let mine = members.iter().find(|m| m["slot_id"] == json!(sid)).unwrap();
    assert_eq!(unb64(mine["signer"].as_str().unwrap()), first.public());
    assert_eq!(
        unb64(mine["box_pub"].as_str().unwrap()),
        box_of(&first.public())
    );

    let cached = signed_with(
        &relay,
        &first,
        "GET",
        &manifest_path,
        "",
        Opts {
            headers: vec![("if-none-match", etag.clone())],
            ..Opts::default()
        },
    )
    .await;
    assert_eq!(cached.status, StatusCode::NOT_MODIFIED);
    assert_eq!(header(&cached, "etag"), Some(etag));

    let slot = signed(&relay, &first, "GET", &slot_path, "").await;
    assert_eq!(slot.status, StatusCode::OK);
    assert_eq!(&slot.body[..], b"ciphertext-1");
    assert_eq!(header(&slot, "etag").as_deref(), Some("\"1\""));
    assert!(
        header(&slot, "content-type")
            .unwrap()
            .starts_with("application/octet-stream")
    );

    let same = signed_with(
        &relay,
        &first,
        "GET",
        &slot_path,
        "",
        Opts {
            headers: vec![("if-none-match", "\"1\"".into())],
            ..Opts::default()
        },
    )
    .await;
    assert_eq!(same.status, StatusCode::NOT_MODIFIED);

    let update = signed_with(
        &relay,
        &first,
        "PUT",
        &slot_path,
        "ciphertext-2",
        slot_opts(&[("x-backup-epoch", "1"), ("if-match", "1")]),
    )
    .await;
    assert_eq!(update.json()["seq"], json!(2));

    let stale = signed_with(
        &relay,
        &first,
        "PUT",
        &slot_path,
        "ciphertext-3",
        slot_opts(&[("x-backup-epoch", "1"), ("if-match", "1")]),
    )
    .await;
    assert_eq!(stale.status, StatusCode::PRECONDITION_FAILED);

    let wrong_epoch = signed_with(
        &relay,
        &first,
        "PUT",
        &slot_path,
        "x",
        slot_opts(&[("x-backup-epoch", "7"), ("if-match", "2")]),
    )
    .await;
    assert_eq!(wrong_epoch.status, StatusCode::CONFLICT);
    assert_eq!(error(&wrong_epoch), "stale_epoch");

    let deleted = signed(&relay, &first, "DELETE", &manifest_path, "").await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert!(deleted.body.is_empty());
    assert_eq!(
        Backup::from_state(&relay.state).lookup(&handle).await,
        Err(BackupError::NotFound)
    );
}

#[tokio::test]
async fn handler_test__an_unknown_vault_is_404_vault_not_found_other_404s_are_not_found() {
    let relay = TestRelay::new().await;
    let first = Key::new();
    let conn = signed(
        &relay,
        &first,
        "GET",
        &format!("/backup/v1/vaults/{}", "a".repeat(32)),
        "",
    )
    .await;
    assert_eq!(conn.status, StatusCode::NOT_FOUND);
    assert_eq!(conn.text(), r#"{"error":"vault_not_found"}"#);

    let V {
        id, first: member, ..
    } = new_vault(&relay).await;
    let missing = signed(
        &relay,
        &member,
        "GET",
        &format!("/backup/v1/vaults/{id}/slots/{}", slot_id(b"none")),
        "",
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(error(&missing), "not_found");

    let miss = post_lookup(&relay, lookup_body(&rand32())).await;
    assert_eq!(miss.status, StatusCode::NOT_FOUND);
    assert_eq!(error(&miss), "not_found");
}

#[tokio::test]
async fn handler_test__lookup_takes_the_handle_in_the_body_never_in_the_url() {
    let relay = TestRelay::new().await;
    let V { id, handle, .. } = new_vault(&relay).await;

    let old = relay
        .get(&format!("/backup/v1/lookup/{}", b64(&handle)))
        .await;
    assert_eq!(old.status, StatusCode::NOT_FOUND);
    assert_eq!(error(&old), "not_found");

    let found = post_lookup(
        &relay,
        json!({ "handle": format!("{}=", b64(&handle)) }).to_string(),
    )
    .await;
    assert_eq!(found.status, StatusCode::OK);
    assert_eq!(found.json()["vault_id"], json!(id));

    assert_eq!(
        post_lookup(&relay, json!({"handle": "not base64!"}).to_string())
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(error(&post_lookup(&relay, "not json").await), "invalid");
    assert_eq!(
        error(&post_lookup(&relay, json!({"handle": 7}).to_string()).await),
        "invalid"
    );
    assert_eq!(
        error(&post_lookup(&relay, json!({}).to_string()).await),
        "invalid"
    );
    assert_eq!(
        post_lookup(&relay, "a".repeat(2048)).await.status,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[tokio::test]
async fn handler_test__unsigned_and_badly_signed_requests_are_401() {
    let relay = TestRelay::new().await;
    let V { id, first, .. } = new_vault(&relay).await;
    let path = format!("/backup/v1/vaults/{id}");

    let unsigned = relay.get(&path).await;
    assert_eq!(unsigned.status, StatusCode::UNAUTHORIZED);
    assert_eq!(error(&unsigned), "missing");

    let forged = relay
        .request(
            Request::get(&path)
                .header(
                    "authorization",
                    first.auth("GET", &format!("{path}x"), b"", now_ms()),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(forged.status, StatusCode::UNAUTHORIZED);
    assert_eq!(error(&forged), "bad_signature");

    let junk = relay
        .request(
            Request::get(&path)
                .header("authorization", "Bearer abc")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(junk.status, StatusCode::UNAUTHORIZED);
    assert_eq!(error(&junk), "malformed");
}

#[tokio::test]
async fn handler_test__a_skewed_timestamp_is_401_with_the_server_time() {
    let relay = TestRelay::new().await;
    let V { id, first, .. } = new_vault(&relay).await;
    let before = now_ms();
    let conn = signed_with(
        &relay,
        &first,
        "GET",
        &format!("/backup/v1/vaults/{id}"),
        "",
        Opts {
            ts: Some(before - 600_000),
            ..Opts::default()
        },
    )
    .await;
    assert_eq!(conn.status, StatusCode::UNAUTHORIZED);
    assert_eq!(error(&conn), "skew");
    let server_time: i64 = header(&conn, "x-backup-server-time")
        .unwrap()
        .parse()
        .unwrap();
    assert!((server_time - before).abs() < 5_000);
}

#[tokio::test]
async fn handler_test__a_valid_signature_by_a_non_member_is_403() {
    let relay = TestRelay::new().await;
    let V { id, .. } = new_vault(&relay).await;
    let conn = signed(
        &relay,
        &Key::new(),
        "GET",
        &format!("/backup/v1/vaults/{id}"),
        "",
    )
    .await;
    assert_eq!(conn.status, StatusCode::FORBIDDEN);
    assert_eq!(error(&conn), "not_member");
}

#[tokio::test]
async fn handler_test__a_member_cannot_write_another_members_slot() {
    let relay = TestRelay::new().await;
    let V { id, first, .. } = new_vault(&relay).await;
    let conn = signed_with(
        &relay,
        &first,
        "PUT",
        &format!("/backup/v1/vaults/{id}/slots/{}", slot_id(b"other")),
        "x",
        slot_opts(&[("x-backup-epoch", "1")]),
    )
    .await;
    assert_eq!(conn.status, StatusCode::FORBIDDEN);
    assert_eq!(error(&conn), "not_owner");
}

#[tokio::test]
async fn handler_test__an_oversize_slot_is_413_exactly_the_limit_is_accepted() {
    let relay = TestRelay::new().await;
    let V { id, first, .. } = new_vault(&relay).await;
    let path = format!("/backup/v1/vaults/{id}/slots/{}", slot_id(&first.public()));

    let over = signed_with(
        &relay,
        &first,
        "PUT",
        &path,
        vec![b'a'; SLOT_LIMIT + 1],
        slot_opts(&[("x-backup-epoch", "1")]),
    )
    .await;
    assert_eq!(over.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(error(&over), "too_large");

    let ok = signed_with(
        &relay,
        &first,
        "PUT",
        &path,
        vec![b'a'; SLOT_LIMIT],
        slot_opts(&[("x-backup-epoch", "1")]),
    )
    .await;
    assert_eq!(ok.status, StatusCode::OK);
}

#[tokio::test]
async fn handler_test__an_oversize_content_length_is_rejected_before_the_body_is_read() {
    let relay = TestRelay::new().await;
    let V { id, first, .. } = new_vault(&relay).await;
    let path = format!("/backup/v1/vaults/{id}/slots/{}", slot_id(&first.public()));
    let conn = signed_with(
        &relay,
        &first,
        "PUT",
        &path,
        "x",
        slot_opts(&[("x-backup-epoch", "1"), ("content-length", "5000000")]),
    )
    .await;
    assert_eq!(conn.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn handler_test__post_vaults_rejects_invalid_bodies_and_a_taken_lookup() {
    let relay = TestRelay::new().await;
    let bad = post_vaults(&relay, "not json").await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(error(&bad), "invalid");

    let missing = post_vaults(&relay, json!({"signer": "x"}).to_string()).await;
    assert_eq!(missing.status, StatusCode::UNPROCESSABLE_ENTITY);

    let handle = rand32();
    let first = post_vaults(
        &relay,
        create_body(&Key::new(), &Key::new(), &handle, &json!(new_vault_id())),
    )
    .await;
    assert_eq!(first.status, StatusCode::CREATED);
    let taken = post_vaults(
        &relay,
        create_body(&Key::new(), &Key::new(), &handle, &json!(new_vault_id())),
    )
    .await;
    assert_eq!(taken.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(taken.text(), r#"{"error":"lookup_taken"}"#);
}

#[tokio::test]
async fn handler_test__post_vaults_keeps_the_clients_vault_id_422_on_a_malformed_one_409_on_a_taken_one()
 {
    let relay = TestRelay::new().await;
    let id = new_vault_id();
    let body = |vault_id: Value| create_body(&Key::new(), &Key::new(), &rand32(), &vault_id);

    let conn = post_vaults(&relay, body(json!(id))).await;
    assert_eq!(conn.status, StatusCode::CREATED);
    assert_eq!(conn.json(), json!({ "vault_id": id }));

    let malformed = post_vaults(&relay, body(json!("XYZ"))).await;
    assert_eq!(malformed.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(error(&malformed), "invalid");

    let missing = post_vaults(&relay, body(Value::Null)).await;
    assert_eq!(missing.status, StatusCode::UNPROCESSABLE_ENTITY);

    let taken = post_vaults(&relay, body(json!(id))).await;
    assert_eq!(taken.status, StatusCode::CONFLICT);
    assert_eq!(error(&taken), "vault_taken");
}

#[tokio::test]
async fn handler_test__address_limits_are_off_by_default_behind_cloudflare_every_install_shares_one()
 {
    let relay = TestRelay::new().await;
    for _ in 0..11 {
        post_vaults(&relay, "not json").await;
    }
    assert_eq!(
        post_vaults(&relay, "not json").await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let body = lookup_body(&rand32());
    for _ in 0..31 {
        post_lookup(&relay, body.clone()).await;
    }
    assert_eq!(
        post_lookup(&relay, body).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn handler_test__post_vaults_is_limited_to_10_per_address_per_hour_lookup_to_30() {
    let relay = TestRelay::with_env(&[("RELAY_BACKUP_ADDRESS_LIMITS", "true")]).await;
    for _ in 0..10 {
        post_vaults(&relay, "not json").await;
    }
    let limited = post_vaults(&relay, "not json").await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error(&limited), "rate_limited");
    assert_eq!(header(&limited, "retry-after").as_deref(), Some("3600"));

    let body = lookup_body(&rand32());
    for _ in 0..30 {
        post_lookup(&relay, body.clone()).await;
    }
    assert_eq!(
        post_lookup(&relay, body).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn handler_test__members_add_a_device_rotate_to_remove_one() {
    let relay = TestRelay::new().await;
    let V {
        id,
        first,
        recovery,
        ..
    } = new_vault(&relay).await;
    let second = Key::new();
    let path = format!("/backup/v1/vaults/{id}/members");

    let mut envelopes = serde_json::Map::new();
    envelopes.insert(b64(&second.public()), json!(b64(b"env-second")));
    let add = json!({
        "expected_epoch": 1,
        "new_epoch": 1,
        "add": [{
            "signer": b64(&second.public()),
            "slot_id": slot_id(&second.public()),
            "box_pub": b64(&box_of(&second.public())),
        }],
        "envelopes": envelopes,
    })
    .to_string();

    // The recovery signer adds a restoring device.
    let conn = signed(&relay, &recovery, "POST", &path, add).await;
    assert_eq!(conn.status, StatusCode::OK, "{}", conn.text());
    assert_eq!(conn.json()["epoch"], json!(1));

    let conflict = signed(
        &relay,
        &recovery,
        "POST",
        &path,
        json!({"expected_epoch": 5, "new_epoch": 5}).to_string(),
    )
    .await;
    assert_eq!(conflict.status, StatusCode::CONFLICT);
    assert_eq!(error(&conflict), "conflict");

    let mut envelopes = serde_json::Map::new();
    envelopes.insert(b64(&second.public()), json!(b64(b"env-second-2")));
    envelopes.insert(b64(&recovery.public()), json!(b64(b"renv-2")));
    let rotate = json!({
        "expected_epoch": 1,
        "new_epoch": 2,
        "remove": [b64(&first.public())],
        "envelopes": envelopes,
    })
    .to_string();
    let conn = signed(&relay, &second, "POST", &path, rotate).await;
    assert_eq!(conn.status, StatusCode::OK, "{}", conn.text());
    assert_eq!(conn.json()["epoch"], json!(2));

    let gone = signed(
        &relay,
        &first,
        "GET",
        &format!("/backup/v1/vaults/{id}"),
        "",
    )
    .await;
    assert_eq!(gone.status, StatusCode::FORBIDDEN);

    let invalid = signed(
        &relay,
        &second,
        "POST",
        &path,
        json!({"expected_epoch": "x"}).to_string(),
    )
    .await;
    assert_eq!(invalid.status, StatusCode::UNPROCESSABLE_ENTITY);

    let garbled = signed(&relay, &second, "POST", &path, "nope").await;
    assert_eq!(garbled.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn handler_test__members_replacing_the_recovery_key() {
    let relay = TestRelay::new().await;
    let V { id, first, .. } = new_vault(&relay).await;
    let new_recovery = Key::new();
    let handle = rand32();

    let mut envelopes = serde_json::Map::new();
    envelopes.insert(b64(&first.public()), json!(b64(b"env-2")));
    let body = json!({
        "expected_epoch": 1,
        "new_epoch": 2,
        "envelopes": envelopes,
        "recovery": {
            "signer": b64(&new_recovery.public()),
            "slot_id": slot_id(&new_recovery.public()),
            "envelope": b64(b"renv-2"),
            "box_pub": b64(&box_of(&new_recovery.public())),
            "lookup_hash": hex(&Sha256::digest(&handle)),
        },
    })
    .to_string();

    let conn = signed(
        &relay,
        &first,
        "POST",
        &format!("/backup/v1/vaults/{id}/members"),
        body,
    )
    .await;
    assert_eq!(conn.status, StatusCode::OK, "{}", conn.text());
    assert_eq!(
        Backup::from_state(&relay.state).lookup(&handle).await,
        Ok(id)
    );
}

#[tokio::test]
async fn handler_test__member_changes_share_the_600_writes_per_hour_budget() {
    let relay = TestRelay::new().await;
    let V { id, first, .. } = new_vault(&relay).await;
    let backup = Backup::from_state(&relay.state);
    for _ in 0..600 {
        let _ = backup.charge_write(&id);
    }
    let conn = signed(
        &relay,
        &first,
        "POST",
        &format!("/backup/v1/vaults/{id}/members"),
        json!({"expected_epoch": 1}).to_string(),
    )
    .await;
    assert_eq!(conn.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error(&conn), "rate_limited");
}

#[tokio::test]
async fn handler_test__backup_responses_are_never_cached_by_the_relay() {
    let relay = TestRelay::new().await;
    let V { id, first, .. } = new_vault(&relay).await;
    let path = format!("/backup/v1/vaults/{id}");
    assert_eq!(
        signed(&relay, &first, "GET", &path, "").await.status,
        StatusCode::OK
    );
    // A second request with a different signature must reach the handler.
    assert_eq!(
        signed(&relay, &Key::new(), "GET", &path, "").await.status,
        StatusCode::FORBIDDEN
    );
}

// ---- body limit and content types -------------------------------------------

/// A request body of `total` bytes in `chunk`-sized frames that counts the
/// bytes the server pulled.
struct CountingBody {
    remaining: usize,
    chunk: usize,
    pulled: Arc<AtomicUsize>,
}

impl http_body::Body for CountingBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        let n = self.chunk.min(self.remaining);
        self.remaining -= n;
        self.pulled.fetch_add(n, Ordering::SeqCst);
        Poll::Ready(Some(Ok(http_body::Frame::data(Bytes::from(vec![b'a'; n])))))
    }
}

#[tokio::test]
async fn slot_over_limit_is_413_without_reading_all() {
    let relay = TestRelay::new().await;
    let V { id, first, .. } = new_vault(&relay).await;
    let path = format!("/backup/v1/vaults/{id}/slots/{}", slot_id(&first.public()));
    let total = 5 * 1024 * 1024;
    let chunk = 64 * 1024;
    let pulled = Arc::new(AtomicUsize::new(0));
    // Signed over a body the server never sees whole: the size check comes
    // before the signature check, as in Elixir.
    let req = Request::put(&path)
        .header("authorization", first.auth("PUT", &path, b"", now_ms()))
        .header("content-type", OCTET)
        .header("x-backup-epoch", "1")
        .body(Body::new(CountingBody {
            remaining: total,
            chunk,
            pulled: Arc::clone(&pulled),
        }))
        .unwrap();
    let resp = relay.request(req).await;
    assert_eq!(resp.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(error(&resp), "too_large");
    let read = pulled.load(Ordering::SeqCst);
    assert!(
        read <= SLOT_LIMIT + chunk,
        "read {read} bytes of a {total}-byte body"
    );
}

/// Elixir's endpoint `Plug.Parsers` reads a JSON (or urlencoded) body before
/// the handler, which then reads nothing: an unsigned create gets 422
/// `invalid`, and a signed request a `bad_signature` (the signature covers
/// bytes the handler never saw); a non-JSON body is the parser's 400. A
/// type neither parser takes nor the router passes is the router's 415; no
/// `content-type` at all leaves the body to the handler.
#[tokio::test]
async fn json_content_type_is_refused() {
    let relay = TestRelay::new().await;
    let create = || create_body(&Key::new(), &Key::new(), &rand32(), &json!(new_vault_id()));

    let json_create = post(
        &relay,
        "/backup/v1/vaults",
        create(),
        Some("application/json"),
    )
    .await;
    assert_eq!(json_create.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(error(&json_create), "invalid");

    let plain = post(&relay, "/backup/v1/vaults", create(), Some("text/plain")).await;
    assert_eq!(plain.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    let untyped = post(&relay, "/backup/v1/vaults", create(), None).await;
    assert_eq!(untyped.status, StatusCode::CREATED, "{}", untyped.text());

    let V { id, first, .. } = new_vault(&relay).await;
    let members = signed_with(
        &relay,
        &first,
        "POST",
        &format!("/backup/v1/vaults/{id}/members"),
        json!({"expected_epoch": 1}).to_string(),
        Opts {
            content_type: Some("application/json"),
            ..Opts::default()
        },
    )
    .await;
    assert_eq!(members.status, StatusCode::UNAUTHORIZED);
    assert_eq!(error(&members), "bad_signature");

    let slot = signed_with(
        &relay,
        &first,
        "PUT",
        &format!("/backup/v1/vaults/{id}/slots/{}", slot_id(&first.public())),
        "ciphertext",
        Opts {
            content_type: Some("application/json"),
            headers: vec![("x-backup-epoch", "1".into())],
            ..Opts::default()
        },
    )
    .await;
    assert_eq!(slot.status, StatusCode::BAD_REQUEST);
}

/// `match _`: any other method or path under `/backup/v1` is the handler's
/// JSON 404, not the relay's plain-text one.
#[tokio::test]
async fn unmatched_backup_requests_are_a_json_404() {
    let relay = TestRelay::new().await;
    for (method, path) in [
        ("GET", "/backup/v1"),
        ("GET", "/backup/v1/vaults"),
        ("PATCH", "/backup/v1/vaults/abc"),
        ("POST", "/backup/v1/vaults/abc/slots/def"),
        ("GET", "/backup/v1/nothing/here/at/all"),
    ] {
        let resp = relay
            .request(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(resp.status, StatusCode::NOT_FOUND, "{method} {path}");
        assert_eq!(resp.text(), r#"{"error":"not_found"}"#, "{method} {path}");
    }
}

/// The signed path is the request path as sent, `/backup/v1` and any
/// repeated slashes included (`conn.request_path`).
#[tokio::test]
async fn the_signed_path_is_the_raw_request_path() {
    let relay = TestRelay::new().await;
    let V { id, first, .. } = new_vault(&relay).await;
    let raw = format!("/backup/v1//vaults/{id}");
    assert_eq!(
        signed(&relay, &first, "GET", &raw, "").await.status,
        StatusCode::OK
    );
    let resp = relay
        .request(
            Request::get(&raw)
                .header(
                    "authorization",
                    first.auth("GET", &format!("/vaults/{id}"), b"", now_ms()),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(error(&resp), "bad_signature");
}

// ---- backup_concurrency_test.exs ---------------------------------------------

async fn conc_vault(b: &Backup, first: &[u8]) -> String {
    let r = rand32();
    b.create_vault(&NewVault {
        vault_id: new_vault_id(),
        signer: first.to_vec(),
        slot_id: slot_id(first),
        envelope: b"e".to_vec(),
        box_pub: box_of(first),
        recovery_box_pub: box_of(&r),
        recovery_slot_id: slot_id(&r),
        recovery_signer: r,
        recovery_envelope: b"re".to_vec(),
        lookup_hash: hex(&Sha256::digest(rand32())),
    })
    .await
    .unwrap()
}

async fn add_member(b: &Backup, vault: &str, s: &[u8]) {
    backup_members::Entity::insert(backup_members::ActiveModel {
        vault_id: Set(vault.to_owned()),
        signer: Set(b64(s)),
        slot_id: Set(slot_id(s)),
        envelope: Set(b64(b"e")),
        box_pub: Set(b64(&box_of(s))),
        inserted_at: Set(UtcMicros::new(Utc::now())),
    })
    .exec(b.db().conn())
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_concurrency_test__writers_to_different_slots_of_one_vault_all_succeed() {
    let relay = TestRelay::new().await;
    let b = Backup::from_state(&relay.state);
    let signers: Vec<Vec<u8>> = (0..4).map(|_| rand32()).collect();
    let vault = conc_vault(&b, &signers[0]).await;
    for s in &signers[1..] {
        add_member(&b, &vault, s).await;
    }
    let tasks: Vec<_> = signers
        .iter()
        .map(|s| {
            let (b, vault, s) = (b.clone(), vault.clone(), s.clone());
            tokio::spawn(async move {
                b.put_slot(
                    &vault,
                    &s,
                    &slot_id(&s),
                    Bytes::from_static(b"body"),
                    None,
                    1,
                )
                .await
            })
        })
        .collect();
    let mut results = Vec::new();
    for t in tasks {
        results.push(t.await.unwrap());
    }
    assert_eq!(results, vec![Ok(1); 4]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_concurrency_test__two_writers_with_the_same_if_match_exactly_one_wins() {
    let relay = TestRelay::new().await;
    let b = Backup::from_state(&relay.state);
    let s = rand32();
    let vault = conc_vault(&b, &s).await;
    let sid = slot_id(&s);
    assert_eq!(
        b.put_slot(&vault, &s, &sid, Bytes::from_static(b"one"), None, 1)
            .await,
        Ok(1)
    );
    let tasks: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .map(|body| {
            let (b, vault, s, sid) = (b.clone(), vault.clone(), s.clone(), sid.clone());
            tokio::spawn(async move {
                b.put_slot(
                    &vault,
                    &s,
                    &sid,
                    Bytes::from_static(body.as_bytes()),
                    Some(1),
                    1,
                )
                .await
            })
        })
        .collect();
    let mut results = Vec::new();
    for t in tasks {
        results.push(t.await.unwrap());
    }
    assert_eq!(results.iter().filter(|r| **r == Ok(2)).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == Err(BackupError::PreconditionFailed))
            .count(),
        2
    );
    let (body, seq) = b.get_slot(&vault, &sid).await.unwrap();
    assert_eq!(seq, 2);
    assert!([&b"a"[..], b"b", b"c"].contains(&body.as_slice()));
}

async fn recovery_of(b: &Backup, vault: &str, s: &[u8]) -> Vec<u8> {
    let (manifest, _) = b.manifest(vault, s).await.unwrap();
    manifest
        .members
        .into_iter()
        .find(|m| m.signer != s)
        .unwrap()
        .signer
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_concurrency_test__two_update_members_with_the_same_expected_epoch_one_wins_one_conflicts()
 {
    let relay = TestRelay::new().await;
    let b = Backup::from_state(&relay.state);
    let s = rand32();
    let vault = conc_vault(&b, &s).await;
    let recovery = recovery_of(&b, &vault, &s).await;
    let tasks: Vec<_> = (0..2)
        .map(|_| {
            let new = rand32();
            let change = MemberChange {
                expected_epoch: 1,
                new_epoch: 2,
                add: vec![AddedMember {
                    signer: new.clone(),
                    slot_id: slot_id(&new),
                    box_pub: box_of(&new),
                }],
                remove: Vec::new(),
                recovery: None,
                envelopes: BTreeMap::from([
                    (s.clone(), b"e".to_vec()),
                    (recovery.clone(), b"r".to_vec()),
                    (new, b"n".to_vec()),
                ]),
            };
            let (b, vault, s) = (b.clone(), vault.clone(), s.clone());
            tokio::spawn(async move { b.update_members(&vault, &s, &change).await })
        })
        .collect();
    let mut results = Vec::new();
    for t in tasks {
        results.push(t.await.unwrap());
    }
    assert_eq!(results.iter().filter(|r| **r == Ok(2)).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|r| **r == Err(BackupError::Conflict))
            .count(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_concurrency_test__a_rotation_committing_while_the_manifest_is_read_does_not_mix_epochs()
 {
    let relay = TestRelay::new().await;
    let b = Backup::from_state(&relay.state);
    let s = rand32();
    let vault = conc_vault(&b, &s).await;
    let recovery = recovery_of(&b, &vault, &s).await;

    let change = MemberChange {
        expected_epoch: 1,
        new_epoch: 2,
        envelopes: BTreeMap::from([(s.clone(), b"e2".to_vec()), (recovery, b"r2".to_vec())]),
        ..MemberChange::default()
    };
    let rotate = {
        let (b, vault, s) = (b.clone(), vault.clone(), s.clone());
        Box::pin(async move {
            let result = tokio::spawn(async move { b.update_members(&vault, &s, &change).await })
                .await
                .unwrap();
            assert_eq!(result, Ok(2));
        })
    };
    let (during, _) = b.manifest_with(&vault, &s, Some(rotate)).await.unwrap();
    assert_eq!(during.epoch, 1);
    assert_eq!(during.envelope, b"e");

    let (after, _) = b.manifest(&vault, &s).await.unwrap();
    assert_eq!(after.epoch, 2);
    assert_eq!(after.envelope, b"e2");
}

// ---- sweep_test.exs ----------------------------------------------------------

async fn sweep_create(b: &Backup) -> String {
    let s = rand32();
    let id = conc_vault(b, &s).await;
    assert_eq!(
        b.put_slot(
            &id,
            &s,
            &slot_id(&s),
            Bytes::from_static(b"cipher"),
            None,
            1
        )
        .await,
        Ok(1)
    );
    id
}

fn days_ago(days: i64) -> DateTime<Utc> {
    Utc::now() - Duration::days(days)
}

async fn set_times(
    b: &Backup,
    id: &str,
    last_write_at: Option<DateTime<Utc>>,
    inserted_at: Option<DateTime<Utc>>,
) {
    let mut update = backup_vaults::Entity::update_many().col_expr(
        backup_vaults::Column::LastWriteAt,
        Expr::value(last_write_at.map(UtcMicros::new)),
    );
    if let Some(at) = inserted_at {
        update = update.col_expr(
            backup_vaults::Column::InsertedAt,
            Expr::value(UtcMicros::new(at)),
        );
    }
    update
        .filter(backup_vaults::Column::Id.eq(id))
        .exec(b.db().conn())
        .await
        .unwrap();
}

async fn vault_row(b: &Backup, id: &str) -> Option<backup_vaults::Model> {
    backup_vaults::Entity::find_by_id(id.to_owned())
        .one(b.db().conn())
        .await
        .unwrap()
}

#[tokio::test]
async fn sweep_test__a_vault_idle_for_181_days_goes_with_its_files_179_days_stays() {
    let relay = TestRelay::new().await;
    let b = Backup::from_state(&relay.state);
    let old = sweep_create(&b).await;
    let fresh = sweep_create(&b).await;
    set_times(&b, &old, Some(days_ago(181)), None).await;
    set_times(&b, &fresh, Some(days_ago(179)), None).await;
    let dir = |id: &str| b.store().root().join(id);
    assert!(dir(&old).is_dir());

    assert_eq!(b.sweep(Utc::now()).await, Ok(1));

    assert!(vault_row(&b, &old).await.is_none());
    assert!(!dir(&old).exists());
    assert!(vault_row(&b, &fresh).await.is_some());
    assert!(dir(&fresh).is_dir());
}

#[tokio::test]
async fn sweep_test__a_write_landing_after_the_sweep_picked_the_vault_keeps_it_and_its_files() {
    let relay = TestRelay::new().await;
    let b = Backup::from_state(&relay.state);
    let id = sweep_create(&b).await;
    set_times(&b, &id, Some(days_ago(181)), None).await;

    let (hook_b, hook_id) = (b.clone(), id.clone());
    let refresh = move |ids: Vec<String>| -> mydia_relay::backup::rules::Hook<'static> {
        let (b, id) = (hook_b.clone(), hook_id.clone());
        Box::pin(async move {
            assert!(ids.contains(&id));
            set_times(&b, &id, Some(Utc::now()), None).await;
        })
    };
    assert_eq!(b.sweep_with(Utc::now(), Some(&refresh)).await, Ok(0));
    assert!(vault_row(&b, &id).await.is_some());
    assert!(b.store().root().join(&id).is_dir());
}

#[tokio::test]
async fn sweep_test__a_vault_never_written_falls_back_to_inserted_at() {
    let relay = TestRelay::new().await;
    let b = Backup::from_state(&relay.state);
    let old = sweep_create(&b).await;
    set_times(&b, &old, None, Some(days_ago(200))).await;
    assert_eq!(b.sweep(Utc::now()).await, Ok(1));
    assert!(vault_row(&b, &old).await.is_none());

    let young = sweep_create(&b).await;
    set_times(&b, &young, None, Some(days_ago(10))).await;
    assert_eq!(b.sweep(Utc::now()).await, Ok(0));
    assert!(vault_row(&b, &young).await.is_some());
}

#[tokio::test]
async fn sweep_test__sweep_1_takes_a_clock() {
    let relay = TestRelay::new().await;
    let b = Backup::from_state(&relay.state);
    let id = sweep_create(&b).await;
    assert_eq!(b.sweep(Utc::now() + Duration::days(181)).await, Ok(1));
    assert!(vault_row(&b, &id).await.is_none());
}

#[tokio::test]
async fn register_jobs_schedules_the_backup_sweeper() {
    let relay = TestRelay::new().await;
    let mut jobs = Jobs::new();
    mydia_relay::register_jobs(&relay.state, &mut jobs);
    assert!(
        jobs.names().contains(&"backup_sweeper"),
        "{:?}",
        jobs.names()
    );
    assert_eq!(
        mydia_relay::backup::sweeper::SWEEP_INTERVAL,
        std::time::Duration::from_hours(1)
    );
    jobs.shutdown().await;
}
