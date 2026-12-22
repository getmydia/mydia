//! Ports of `backup/auth_test.exs`, `backup/store_test.exs`,
//! `backup/backup_test.exs` and `backup/members_test.exs`, plus the store's
//! tmp-then-rename write and the Elixir-written fixture rows.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "ported tests are named <elixir file stem>__<test name>"
)]

use crate::support;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use bytes::Bytes;
use chrono::{Duration, Utc};
use ed25519_dalek::{Signer as _, SigningKey};
use mydia_db::types::UtcMicros;
use mydia_relay::backup::auth::{self, AuthError, encode_b64url, signed_message};
use mydia_relay::backup::store::{self, Store};
use mydia_relay::backup::{
    AddedMember, Backup, BackupError, ManifestMember, MemberChange, NewRecovery, NewVault,
};
use mydia_relay::db::entities::{backup_members, backup_slots, backup_vaults};
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, EntityTrait as _, PaginatorTrait as _, QueryFilter as _};
use sha2::{Digest as _, Sha256};
use support::TestRelay;

// ---- auth_test.exs ----------------------------------------------------------

const NOW: i64 = 1_800_000_000_000;

fn keypair() -> SigningKey {
    SigningKey::from_bytes(&rand::random::<[u8; 32]>())
}

fn sign(key: &SigningKey, method: &str, path: &str, body: &[u8], ts: i64) -> Vec<u8> {
    key.sign(signed_message(method, path, body, ts).as_bytes())
        .to_bytes()
        .to_vec()
}

fn header(public: &[u8], sig: &[u8], ts: impl std::fmt::Display) -> String {
    format!(
        "MydiaSig signer={}, ts={ts}, sig={}",
        encode_b64url(public),
        encode_b64url(sig)
    )
}

fn parsed(method: &str, path: &str, body: &[u8], ts: i64) -> auth::Parsed {
    let key = keypair();
    let sig = sign(&key, method, path, body, ts);
    let h = header(key.verifying_key().as_bytes(), &sig, ts);
    auth::parse(Some(&h)).unwrap()
}

#[test]
fn auth_test__valid_signature_verifies() {
    let p = parsed("PUT", "/api/v1/backup/x", b"body", NOW);
    assert_eq!(p.signer.len(), 32);
    assert_eq!(p.sig.len(), 64);
    assert_eq!(p.ts, NOW);
    assert_eq!(p.verify("PUT", "/api/v1/backup/x", b"body", NOW), Ok(()));
}

#[test]
fn auth_test__changed_body_path_method_or_ts_fails() {
    let p = parsed("PUT", "/p", b"body", NOW);
    let bad = Err(AuthError::BadSignature);
    assert_eq!(p.verify("PUT", "/p", b"other", NOW), bad);
    assert_eq!(p.verify("PUT", "/q", b"body", NOW), bad);
    assert_eq!(p.verify("GET", "/p", b"body", NOW), bad);
    let moved = auth::Parsed { ts: NOW + 1, ..p };
    assert_eq!(moved.verify("PUT", "/p", b"body", NOW), bad);
}

#[test]
fn auth_test__skew_beyond_5_minutes_is_rejected_exactly_5_minutes_is_fine() {
    let p = parsed("GET", "/p", b"", NOW);
    assert_eq!(p.verify("GET", "/p", b"", NOW + 300_000), Ok(()));
    assert_eq!(
        p.verify("GET", "/p", b"", NOW + 300_001),
        Err(AuthError::Skew)
    );
    assert_eq!(
        p.verify("GET", "/p", b"", NOW - 300_001),
        Err(AuthError::Skew)
    );
}

#[test]
fn auth_test__malformed_headers() {
    let key = keypair();
    let public = key.verifying_key().to_bytes();
    let sig = sign(&key, "GET", "/p", b"", NOW);
    let malformed = Err(AuthError::Malformed);
    assert_eq!(
        auth::parse(Some(&header(&public[..31], &sig, NOW))),
        malformed
    );
    assert_eq!(
        auth::parse(Some(&header(&public, &sig[..63], NOW))),
        malformed
    );
    assert_eq!(auth::parse(Some("Bearer abc")), malformed);
    let no_ts = format!(
        "MydiaSig signer={}, sig={}",
        encode_b64url(&public),
        encode_b64url(&sig)
    );
    assert_eq!(auth::parse(Some(&no_ts)), malformed);
    assert_eq!(auth::parse(Some(&header(&public, &sig, "abc"))), malformed);
}

#[test]
fn auth_test__nil_header_is_missing() {
    assert_eq!(auth::parse(None), Err(AuthError::Missing));
}

#[test]
fn auth_test__padded_base64url_is_tolerated() {
    use base64::Engine as _;
    let key = keypair();
    let sig = sign(&key, "GET", "/p", b"", NOW);
    let padded = base64::engine::general_purpose::URL_SAFE;
    let h = format!(
        "MydiaSig signer={}, ts={NOW}, sig={}",
        padded.encode(key.verifying_key().as_bytes()),
        padded.encode(&sig)
    );
    assert!(h.contains('='));
    let p = auth::parse(Some(&h)).unwrap();
    assert_eq!(p.verify("GET", "/p", b"", NOW), Ok(()));
}

/// The combined form returns the signer; the message renders `ts` as the
/// integer Elixir parsed (`+N` signs as `N`).
#[test]
fn verify_returns_the_signer_and_signs_the_parsed_ts() {
    let key = keypair();
    let sig = sign(&key, "DELETE", "/backup/v1/vaults/x", b"", NOW);
    let h = header(key.verifying_key().as_bytes(), &sig, format!("+{NOW}"));
    assert_eq!(
        auth::verify(Some(&h), "DELETE", "/backup/v1/vaults/x", b"", NOW),
        Ok(key.verifying_key().to_bytes())
    );
    // A signer that is not a curve point verifies nothing (no error).
    let h = header(&[0xff; 32], &sig, NOW);
    assert_eq!(
        auth::verify(Some(&h), "DELETE", "/backup/v1/vaults/x", b"", NOW),
        Err(AuthError::BadSignature)
    );
}

// ---- store_test.exs ---------------------------------------------------------

const VAULT: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
const OTHER_VAULT: &str = "b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2";
const SLOT: &str = "0123456789abcdef";
const GEN: &str = "00ff00ff00ff00ff";

fn tmp_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "tmp") {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn store_test__write_then_read_round_trips_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let data: Vec<u8> = (0..1024).map(|_| rand::random::<u8>()).collect();
    let path = store::slot_path(VAULT, SLOT, 3, GEN).unwrap();
    assert_eq!(path, format!("{VAULT}/{SLOT}-3-{GEN}.bin"));
    store.write(&path, &data).unwrap();
    assert_eq!(store.read(&path).unwrap(), data);
    let missing = store::slot_path(VAULT, SLOT, 4, GEN).unwrap();
    assert!(store.read(&missing).is_err());
}

#[test]
fn store_test__write_leaves_no_tmp_file_behind() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    store
        .write(&store::slot_path(VAULT, SLOT, 1, GEN).unwrap(), b"x")
        .unwrap();
    assert!(tmp_files(dir.path()).is_empty());
}

#[test]
fn store_test__delete_removes_one_file_and_tolerates_a_missing_one() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let path = store::slot_path(VAULT, SLOT, 1, GEN).unwrap();
    store.write(&path, b"x").unwrap();
    store.delete(&path);
    assert!(store.read(&path).is_err());
    store.delete(&path);
}

#[test]
fn store_test__delete_vault_dir_removes_every_file_of_that_vault_only() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let mine = [
        store::slot_path(VAULT, SLOT, 1, GEN).unwrap(),
        store::slot_path(VAULT, "fedcba9876543210", 2, GEN).unwrap(),
    ];
    let theirs = store::slot_path(OTHER_VAULT, SLOT, 1, GEN).unwrap();
    for path in &mine {
        store.write(path, b"a").unwrap();
    }
    store.write(&theirs, b"b").unwrap();

    store.delete_vault_dir(VAULT).unwrap();
    for path in &mine {
        assert!(store.read(path).is_err());
    }
    assert_eq!(store.read(&theirs).unwrap(), b"b");
    store.delete_vault_dir(VAULT).unwrap();
}

#[test]
fn store_test__slot_path_and_delete_vault_dir_reject_ids_that_are_not_lowercase_hex() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    for bad in ["../etc", "ABCDEF", "", "a/b", "zz"] {
        assert!(store::slot_path(bad, SLOT, 1, GEN).is_err());
        assert!(store::slot_path(VAULT, bad, 1, GEN).is_err());
        assert!(store::slot_path(VAULT, SLOT, 1, bad).is_err());
        assert!(store.delete_vault_dir(bad).is_err());
    }
    // `slot_path(@vault, @slot, "1", @gen)`: seq is an i64 here, so a
    // non-integer seq does not compile.
}

#[test]
fn write_is_tmp_then_rename() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let path = store::slot_path(VAULT, SLOT, 1, GEN).unwrap();
    let staged = store.stage(&path, b"cipher").unwrap();
    // Mid-write: only the .tmp exists, the final name does not.
    assert!(staged.tmp_path().is_file());
    assert!(!store.absolute(&path).exists());
    assert!(store.read(&path).is_err());
    assert_eq!(staged.final_path(), store.absolute(&path));
    staged.commit().unwrap();
    assert_eq!(store.read(&path).unwrap(), b"cipher");
    assert!(tmp_files(dir.path()).is_empty());

    // A write abandoned before its rename leaves nothing behind.
    let other = store::slot_path(VAULT, SLOT, 2, GEN).unwrap();
    drop(store.stage(&other, b"half").unwrap());
    assert!(!store.absolute(&other).exists());
    assert!(tmp_files(dir.path()).is_empty());
}

#[test]
fn new_gen_is_16_lowercase_hex_and_fresh() {
    let a = store::new_gen();
    assert_eq!(a.len(), 16);
    assert!(a.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert_ne!(a, store::new_gen());
}

// ---- backup_test.exs --------------------------------------------------------

fn rand32() -> Vec<u8> {
    rand::random::<[u8; 32]>().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn slot_id(signer: &[u8]) -> String {
    hex(&Sha256::digest(signer))[..16].to_owned()
}

fn box_of(signer: &[u8]) -> Vec<u8> {
    let mut input = b"box".to_vec();
    input.extend_from_slice(signer);
    Sha256::digest(&input).to_vec()
}

fn hash(handle: &[u8]) -> String {
    hex(&Sha256::digest(handle))
}

fn new_vault_id() -> String {
    hex(&rand::random::<[u8; 16]>())
}

fn upper_hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02X}");
        out
    })
}

struct V {
    vault: String,
    signer: Vec<u8>,
    slot: String,
    recovery: Vec<u8>,
    handle: Vec<u8>,
    attrs: NewVault,
}

async fn setup() -> (TestRelay, Backup) {
    let relay = TestRelay::new().await;
    let backup = Backup::from_state(&relay.state);
    (relay, backup)
}

fn attrs_for(signer: &[u8], recovery: &[u8], handle: &[u8]) -> NewVault {
    NewVault {
        vault_id: new_vault_id(),
        signer: signer.to_vec(),
        slot_id: slot_id(signer),
        envelope: format!("env-{}", upper_hex(signer)).into_bytes(),
        box_pub: box_of(signer),
        recovery_box_pub: box_of(recovery),
        recovery_signer: recovery.to_vec(),
        recovery_slot_id: slot_id(recovery),
        recovery_envelope: format!("renv-{}", upper_hex(recovery)).into_bytes(),
        lookup_hash: hash(handle),
    }
}

async fn create(b: &Backup) -> V {
    create_with(b, |_| {}).await
}

async fn create_with(b: &Backup, edit: impl FnOnce(&mut NewVault)) -> V {
    let (s, r, h) = (rand32(), rand32(), rand32());
    let mut attrs = attrs_for(&s, &r, &h);
    edit(&mut attrs);
    let vault = b.create_vault(&attrs).await.unwrap();
    V {
        vault,
        slot: slot_id(&s),
        signer: s,
        recovery: r,
        handle: h,
        attrs,
    }
}

async fn put(
    b: &Backup,
    vault: &str,
    signer: &[u8],
    slot: &str,
    body: &'static [u8],
    if_match: Option<i64>,
    epoch: i64,
) -> Result<i64, BackupError> {
    b.put_slot(
        vault,
        signer,
        slot,
        Bytes::from_static(body),
        if_match,
        epoch,
    )
    .await
}

async fn file_of(b: &Backup, vault: &str, slot: &str) -> String {
    backup_slots::Entity::find_by_id((vault.to_owned(), slot.to_owned()))
        .one(b.db().conn())
        .await
        .unwrap()
        .unwrap()
        .path
}

async fn vault_row(b: &Backup, vault: &str) -> Option<backup_vaults::Model> {
    backup_vaults::Entity::find_by_id(vault.to_owned())
        .one(b.db().conn())
        .await
        .unwrap()
}

fn bin_files(dir: &Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "bin"))
        .collect()
}

#[tokio::test]
async fn backup_test__create_keeps_the_clients_vault_id_then_lookup_by_handle_finds_it() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    assert_eq!(v.vault, v.attrs.vault_id);
    assert_eq!(b.lookup(&v.handle).await, Ok(v.vault.clone()));
    assert_eq!(b.lookup(&rand32()).await, Err(BackupError::NotFound));
}

#[tokio::test]
async fn backup_test__second_create_with_the_same_lookup_hash_is_lookup_taken() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    let (s, r) = (rand32(), rand32());
    let attrs = NewVault {
        vault_id: new_vault_id(),
        slot_id: slot_id(&s),
        signer: s,
        recovery_slot_id: slot_id(&r),
        recovery_signer: r,
        ..v.attrs.clone()
    };
    assert_eq!(b.create_vault(&attrs).await, Err(BackupError::LookupTaken));
}

#[tokio::test]
async fn backup_test__a_vault_id_already_in_use_is_vault_taken() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    let (s, r) = (rand32(), rand32());
    let attrs = NewVault {
        slot_id: slot_id(&s),
        signer: s.clone(),
        recovery_slot_id: slot_id(&r),
        recovery_signer: r,
        lookup_hash: hash(&rand32()),
        ..v.attrs.clone()
    };
    assert_eq!(b.create_vault(&attrs).await, Err(BackupError::VaultTaken));
    assert!(b.is_member(&v.vault, &v.signer).await.unwrap());
    assert!(!b.is_member(&v.vault, &s).await.unwrap());
}

#[tokio::test]
async fn backup_test__create_validates_its_inputs() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    let (first, recovery) = (rand32(), rand32());
    let ok = NewVault {
        vault_id: new_vault_id(),
        slot_id: slot_id(&first),
        signer: first.clone(),
        recovery_slot_id: slot_id(&recovery),
        recovery_signer: recovery,
        lookup_hash: format!("{}1", "0".repeat(63)),
        ..v.attrs.clone()
    };
    let invalid = Err(BackupError::Invalid);
    let with = |f: &dyn Fn(&mut NewVault)| {
        let mut attrs = ok.clone();
        f(&mut attrs);
        attrs
    };
    assert_eq!(
        b.create_vault(&with(&|a| a.signer = b"short".to_vec()))
            .await,
        invalid
    );
    assert_eq!(
        b.create_vault(&with(&|a| a.vault_id = "ABC".into())).await,
        invalid
    );
    assert_eq!(
        b.create_vault(&with(&|a| a.vault_id = "A".repeat(32)))
            .await,
        invalid
    );
    // `Map.delete(ok, :vault_id)` and `Map.delete(ok, :envelope)`: a
    // `NewVault` always has every field; a missing JSON key is the handler's
    // 422 (Task 18). An empty vault id or envelope stands in.
    assert_eq!(
        b.create_vault(&with(&|a| a.vault_id = String::new())).await,
        invalid
    );
    assert_eq!(
        b.create_vault(&with(&|a| a.slot_id = "ZZ".into())).await,
        invalid
    );
    assert_eq!(
        b.create_vault(&with(&|a| a.lookup_hash = "abc".into()))
            .await,
        invalid
    );
    assert_eq!(
        b.create_vault(&with(&|a| a.recovery_signer = first.clone()))
            .await,
        invalid
    );
    assert_eq!(
        b.create_vault(&with(&|a| a.recovery_slot_id = a.slot_id.clone()))
            .await,
        invalid
    );
    assert_eq!(
        b.create_vault(&with(&|a| a.envelope = Vec::new())).await,
        invalid
    );
    assert_eq!(
        b.create_vault(&with(&|a| a.box_pub = b"short".to_vec()))
            .await,
        invalid
    );
    assert_eq!(
        b.create_vault(&with(&|a| a.recovery_box_pub = vec![0; 31]))
            .await,
        invalid
    );
    assert!(b.create_vault(&ok).await.is_ok());
}

#[tokio::test]
async fn backup_test__members_include_the_recovery_signer_others_are_not_members() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    assert!(b.is_member(&v.vault, &v.signer).await.unwrap());
    assert!(b.is_member(&v.vault, &v.recovery).await.unwrap());
    assert!(!b.is_member(&v.vault, &rand32()).await.unwrap());
    assert!(!b.is_member("nothex", &v.signer).await.unwrap());
    assert!(!b.is_member(&v.vault, b"short").await.unwrap());
}

#[tokio::test]
async fn backup_test__manifest_returns_only_the_callers_envelope() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    let (m, etag) = b.manifest(&v.vault, &v.signer).await.unwrap();
    assert!(!etag.is_empty());
    assert_eq!(m.epoch, 1);
    assert_eq!(m.envelope, v.attrs.envelope);
    assert_eq!(m.recovery_signer, v.recovery);
    assert!(m.slots.is_empty());

    let mut expected = vec![
        ManifestMember {
            signer: v.signer.clone(),
            box_pub: box_of(&v.signer),
            slot_id: v.slot.clone(),
            recovery: false,
        },
        ManifestMember {
            signer: v.recovery.clone(),
            box_pub: box_of(&v.recovery),
            slot_id: v.attrs.recovery_slot_id.clone(),
            recovery: true,
        },
    ];
    expected.sort_by(|a, b| a.slot_id.cmp(&b.slot_id));
    assert_eq!(m.members, expected);

    let (rm, _) = b.manifest(&v.vault, &v.recovery).await.unwrap();
    assert_eq!(rm.envelope, v.attrs.recovery_envelope);

    assert_eq!(
        b.manifest(&v.vault, &rand32()).await,
        Err(BackupError::NotFound)
    );
    assert_eq!(
        b.manifest(&"0".repeat(32), &v.signer).await,
        Err(BackupError::NotFound)
    );
}

#[tokio::test]
async fn backup_test__put_slot_sequence_first_write_is_1_if_match_advances_stale_is_rejected() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    assert_eq!(
        put(&b, &v.vault, &v.signer, &v.slot, b"one", None, 1).await,
        Ok(1)
    );
    assert_eq!(
        put(&b, &v.vault, &v.signer, &v.slot, b"two", Some(1), 1).await,
        Ok(2)
    );
    assert_eq!(
        put(&b, &v.vault, &v.signer, &v.slot, b"x", Some(1), 1).await,
        Err(BackupError::PreconditionFailed)
    );
    assert_eq!(
        put(&b, &v.vault, &v.signer, &v.slot, b"x", None, 1).await,
        Err(BackupError::PreconditionFailed)
    );
    assert_eq!(
        b.get_slot(&v.vault, &v.slot).await,
        Ok((b"two".to_vec(), 2))
    );
}

#[tokio::test]
async fn backup_test__put_slot_with_if_match_and_no_row_is_precondition_failed() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    assert_eq!(
        put(&b, &v.vault, &v.signer, &v.slot, b"x", Some(1), 1).await,
        Err(BackupError::PreconditionFailed)
    );
    assert_eq!(
        b.get_slot(&v.vault, &v.slot).await,
        Err(BackupError::NotFound)
    );
}

async fn total_slot_bytes(b: &Backup) -> u64 {
    backup_slots::Entity::find()
        .all(b.db().conn())
        .await
        .unwrap()
        .iter()
        .map(|s| u64::try_from(s.size).unwrap())
        .sum()
}

#[tokio::test]
async fn backup_test__slot_bytes_across_every_vault_are_capped_counting_a_rewrite_only_by_its_growth()
 {
    let (relay, b) = setup().await;
    let v = create(&b).await;
    let w = create(&b).await;
    let total = total_slot_bytes(&b).await;
    let b = b.with_limits(total + 10, relay.state.config.backup_max_vaults);

    put(&b, &v.vault, &v.signer, &v.slot, b"123456", None, 1)
        .await
        .unwrap();
    // Replacing 6 bytes with 10 fits; another vault's 5 more does not.
    assert_eq!(
        put(&b, &v.vault, &v.signer, &v.slot, b"1234567890", Some(1), 1).await,
        Ok(2)
    );
    assert_eq!(
        put(&b, &w.vault, &w.signer, &w.slot, b"12345", None, 1).await,
        Err(BackupError::RelayFull)
    );
    assert_eq!(
        b.get_slot(&w.vault, &w.slot).await,
        Err(BackupError::NotFound)
    );
}

#[tokio::test]
async fn backup_test__the_number_of_vaults_is_capped() {
    let (relay, b) = setup().await;
    create(&b).await;
    let count = backup_vaults::Entity::find()
        .count(b.db().conn())
        .await
        .unwrap();
    let b = b.with_limits(relay.state.config.backup_max_bytes, count);
    let (s, r) = (rand32(), rand32());
    let attrs = NewVault {
        vault_id: new_vault_id(),
        slot_id: slot_id(&s),
        signer: s.clone(),
        envelope: b"e".to_vec(),
        box_pub: box_of(&s),
        recovery_slot_id: slot_id(&r),
        recovery_signer: r.clone(),
        recovery_envelope: b"r".to_vec(),
        recovery_box_pub: box_of(&r),
        lookup_hash: hash(&rand32()),
    };
    assert_eq!(b.create_vault(&attrs).await, Err(BackupError::RelayFull));
}

#[tokio::test]
async fn backup_test__the_previous_seqs_file_is_deleted_and_failed_writes_leave_no_file() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    put(&b, &v.vault, &v.signer, &v.slot, b"one", None, 1)
        .await
        .unwrap();
    let one = file_of(&b, &v.vault, &v.slot).await;
    assert_eq!(b.store().read(&one).unwrap(), b"one");
    put(&b, &v.vault, &v.signer, &v.slot, b"two", Some(1), 1)
        .await
        .unwrap();
    assert!(b.store().read(&one).is_err());
    assert_eq!(
        b.store()
            .read(&file_of(&b, &v.vault, &v.slot).await)
            .unwrap(),
        b"two"
    );
    assert_eq!(
        put(&b, &v.vault, &v.signer, &v.slot, b"bad", Some(1), 1).await,
        Err(BackupError::PreconditionFailed)
    );
    assert_eq!(
        b.store()
            .read(&file_of(&b, &v.vault, &v.slot).await)
            .unwrap(),
        b"two"
    );
    assert_eq!(bin_files(&b.store().root().join(&v.vault)).len(), 1);
}

#[tokio::test]
async fn backup_test__another_member_cannot_write_this_slot_nor_can_the_recovery_signer_or_a_stranger()
 {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    let other = rand32();
    let not_owner = Err(BackupError::NotOwner);
    assert_eq!(
        put(&b, &v.vault, &v.recovery, &v.slot, b"x", None, 1).await,
        not_owner
    );
    assert_eq!(
        put(&b, &v.vault, &other, &v.slot, b"x", None, 1).await,
        not_owner
    );
    assert_eq!(
        put(&b, &v.vault, &v.signer, &slot_id(&other), b"x", None, 1).await,
        not_owner
    );
    assert_eq!(
        put(&b, "nothex", &v.signer, &v.slot, b"x", None, 1).await,
        not_owner
    );
    assert_eq!(
        put(&b, &v.vault, &v.signer, "../../etc/passwd", b"x", None, 1).await,
        not_owner
    );
}

#[tokio::test]
async fn backup_test__the_recovery_signer_cannot_write_even_its_own_slot() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    assert_eq!(
        put(
            &b,
            &v.vault,
            &v.recovery,
            &v.attrs.recovery_slot_id,
            b"x",
            None,
            1
        )
        .await,
        Err(BackupError::NotOwner)
    );
}

#[tokio::test]
async fn backup_test__get_slot_retries_when_a_write_lands_between_the_row_read_and_the_file_read() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    put(&b, &v.vault, &v.signer, &v.slot, b"one", None, 1)
        .await
        .unwrap();
    let hook = Box::pin(async {
        assert_eq!(
            put(&b, &v.vault, &v.signer, &v.slot, b"two", Some(1), 1).await,
            Ok(2)
        );
    });
    assert_eq!(
        b.get_slot_with(&v.vault, &v.slot, Some(hook)).await,
        Ok((b"two".to_vec(), 2))
    );
}

#[tokio::test]
async fn backup_test__get_slot_is_not_found_when_the_file_is_gone_and_the_seq_is_unchanged() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    put(&b, &v.vault, &v.signer, &v.slot, b"one", None, 1)
        .await
        .unwrap();
    b.store().delete(&file_of(&b, &v.vault, &v.slot).await);
    assert_eq!(
        b.get_slot(&v.vault, &v.slot).await,
        Err(BackupError::NotFound)
    );
}

#[tokio::test]
async fn backup_test__size_limit_is_4_mib() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    let big = Bytes::from(vec![0u8; 4_194_305]);
    assert_eq!(
        b.put_slot(&v.vault, &v.signer, &v.slot, big, None, 1).await,
        Err(BackupError::TooLarge)
    );
    let ok = Bytes::from(vec![0u8; 4_194_304]);
    assert_eq!(
        b.put_slot(&v.vault, &v.signer, &v.slot, ok, None, 1).await,
        Ok(1)
    );
    let slots = backup_slots::Entity::find()
        .filter(backup_slots::Column::VaultId.eq(v.vault.as_str()))
        .all(b.db().conn())
        .await
        .unwrap();
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].size, 4_194_304);
}

#[tokio::test]
async fn backup_test__epoch_mismatch_is_stale_epoch() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    assert_eq!(
        put(&b, &v.vault, &v.signer, &v.slot, b"x", None, 2).await,
        Err(BackupError::StaleEpoch)
    );
    assert_eq!(
        b.get_slot(&v.vault, &v.slot).await,
        Err(BackupError::NotFound)
    );
}

#[tokio::test]
async fn backup_test__the_601st_write_in_an_hour_is_rate_limited() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    let mut prev = None;
    for i in 1..=600 {
        let body = Bytes::from(format!("b{i}"));
        assert_eq!(
            b.put_slot(&v.vault, &v.signer, &v.slot, body, prev, 1)
                .await,
            Ok(i)
        );
        prev = Some(i);
    }
    assert_eq!(
        put(&b, &v.vault, &v.signer, &v.slot, b"late", Some(600), 1).await,
        Err(BackupError::RateLimited)
    );
    assert_eq!(
        b.get_slot(&v.vault, &v.slot).await,
        Ok((b"b600".to_vec(), 600))
    );
}

#[tokio::test]
async fn backup_test__put_slot_records_last_write_at_and_the_manifest_lists_the_slot() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    let before = vault_row(&b, &v.vault)
        .await
        .unwrap()
        .last_write_at
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    put(&b, &v.vault, &v.signer, &v.slot, b"hello", None, 1)
        .await
        .unwrap();
    let after = vault_row(&b, &v.vault)
        .await
        .unwrap()
        .last_write_at
        .unwrap();
    assert!(after > before);

    let (m, _) = b.manifest(&v.vault, &v.recovery).await.unwrap();
    assert_eq!(m.slots.len(), 1);
    let s = &m.slots[0];
    assert_eq!(
        (s.slot_id.as_str(), s.seq, s.epoch, s.size),
        (v.slot.as_str(), 1, 1, 5)
    );
}

#[tokio::test]
async fn backup_test__manifest_etag_changes_after_a_write() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    let (_, e0) = b.manifest(&v.vault, &v.signer).await.unwrap();
    put(&b, &v.vault, &v.signer, &v.slot, b"a", None, 1)
        .await
        .unwrap();
    let (_, e1) = b.manifest(&v.vault, &v.signer).await.unwrap();
    put(&b, &v.vault, &v.signer, &v.slot, b"b", Some(1), 1)
        .await
        .unwrap();
    let (_, e2) = b.manifest(&v.vault, &v.signer).await.unwrap();
    assert!(e0 != e1 && e1 != e2 && e0 != e2);
}

#[tokio::test]
async fn backup_test__get_slot_for_an_unknown_slot_is_not_found() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    assert_eq!(
        b.get_slot(&v.vault, "0123456789abcdef").await,
        Err(BackupError::NotFound)
    );
    assert_eq!(
        b.get_slot("nothex", "0123456789abcdef").await,
        Err(BackupError::NotFound)
    );
}

#[tokio::test]
async fn backup_test__delete_vault_removes_rows_cascade_and_files() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    put(&b, &v.vault, &v.signer, &v.slot, b"a", None, 1)
        .await
        .unwrap();
    let dir = b.store().root().join(&v.vault);
    assert!(dir.exists());

    b.delete_vault(&v.vault).await.unwrap();
    let c = b.db().conn();
    assert!(vault_row(&b, &v.vault).await.is_none());
    let members = backup_members::Entity::find()
        .filter(backup_members::Column::VaultId.eq(v.vault.as_str()))
        .count(c)
        .await
        .unwrap();
    assert_eq!(members, 0);
    let slots = backup_slots::Entity::find()
        .filter(backup_slots::Column::VaultId.eq(v.vault.as_str()))
        .count(c)
        .await
        .unwrap();
    assert_eq!(slots, 0);
    assert!(!dir.exists());
    assert_eq!(b.lookup(&v.handle).await, Err(BackupError::NotFound));
    b.delete_vault(&v.vault).await.unwrap();
    b.delete_vault("nothex").await.unwrap();
}

// ---- members_test.exs -------------------------------------------------------

/// `members_test`'s vault: fixed envelopes.
async fn create_m(b: &Backup) -> V {
    create_with(b, |a| {
        a.envelope = b"env-1".to_vec();
        a.recovery_envelope = b"renv-1".to_vec();
    })
    .await
}

fn change() -> MemberChange {
    MemberChange {
        expected_epoch: 1,
        new_epoch: 1,
        ..MemberChange::default()
    }
}

fn added(s: &[u8]) -> AddedMember {
    AddedMember {
        signer: s.to_vec(),
        slot_id: slot_id(s),
        box_pub: box_of(s),
    }
}

fn envelopes(pairs: &[(&[u8], &str)]) -> BTreeMap<Vec<u8>, Vec<u8>> {
    pairs
        .iter()
        .map(|(s, e)| (s.to_vec(), e.as_bytes().to_vec()))
        .collect()
}

async fn add_device(b: &Backup, vault: &str, by: &[u8], new: &[u8]) -> Result<i64, BackupError> {
    let c = MemberChange {
        add: vec![added(new)],
        envelopes: envelopes(&[(new, "env-new")]),
        ..change()
    };
    b.update_members(vault, by, &c).await
}

async fn envelope_of(b: &Backup, vault: &str, s: &[u8]) -> Vec<u8> {
    b.manifest(vault, s).await.unwrap().0.envelope
}

async fn remove_device(b: &Backup, v: &V, gone: &[u8], epoch: i64) -> Result<i64, BackupError> {
    let c = MemberChange {
        expected_epoch: epoch,
        new_epoch: epoch + 1,
        remove: vec![gone.to_vec()],
        envelopes: envelopes(&[(&v.signer, "a"), (&v.recovery, "r")]),
        ..change()
    };
    b.update_members(&v.vault, &v.signer, &c).await
}

async fn member_count(b: &Backup, vault: &str) -> u64 {
    backup_members::Entity::find()
        .filter(backup_members::Column::VaultId.eq(vault))
        .count(b.db().conn())
        .await
        .unwrap()
}

fn recovery_change(r: &[u8], envelope: &str, lookup_hash: String) -> NewRecovery {
    NewRecovery {
        signer: r.to_vec(),
        slot_id: slot_id(r),
        box_pub: box_of(r),
        envelope: envelope.as_bytes().to_vec(),
        lookup_hash,
    }
}

#[tokio::test]
async fn members_test__adds_a_member_at_the_same_epoch() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let new = rand32();
    assert_eq!(add_device(&b, &v.vault, &v.signer, &new).await, Ok(1));
    assert!(b.is_member(&v.vault, &new).await.unwrap());
    assert_eq!(envelope_of(&b, &v.vault, &new).await, b"env-new");
    assert_eq!(envelope_of(&b, &v.vault, &v.signer).await, b"env-1");
}

#[tokio::test]
async fn members_test__the_recovery_signer_may_add_a_member() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let new = rand32();
    let c = MemberChange {
        add: vec![added(&new)],
        envelopes: envelopes(&[(&new, "e")]),
        ..change()
    };
    assert_eq!(b.update_members(&v.vault, &v.recovery, &c).await, Ok(1));
}

#[tokio::test]
async fn members_test__a_non_member_is_not_member() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    assert_eq!(
        add_device(&b, &v.vault, &rand32(), &rand32()).await,
        Err(BackupError::NotMember)
    );
}

#[tokio::test]
async fn members_test__an_add_without_exactly_its_envelope_is_invalid() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let new = rand32();
    let c = MemberChange {
        add: vec![added(&new)],
        ..change()
    };
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &c).await,
        Err(BackupError::Invalid)
    );
    assert!(!b.is_member(&v.vault, &new).await.unwrap());
}

#[tokio::test]
async fn members_test__rotation_with_the_full_envelope_set_bumps_the_epoch_and_replaces_every_envelope()
 {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let new = rand32();
    add_device(&b, &v.vault, &v.signer, &new).await.unwrap();
    let c = MemberChange {
        new_epoch: 2,
        envelopes: envelopes(&[(&v.signer, "e2-a"), (&new, "e2-b"), (&v.recovery, "e2-r")]),
        ..change()
    };
    assert_eq!(b.update_members(&v.vault, &v.signer, &c).await, Ok(2));
    assert_eq!(envelope_of(&b, &v.vault, &v.signer).await, b"e2-a");
    assert_eq!(envelope_of(&b, &v.vault, &new).await, b"e2-b");
    assert_eq!(envelope_of(&b, &v.vault, &v.recovery).await, b"e2-r");
    assert_eq!(
        vault_row(&b, &v.vault).await.unwrap().recovery_envelope,
        encode_b64url(b"e2-r")
    );
    assert_eq!(b.manifest(&v.vault, &v.signer).await.unwrap().0.epoch, 2);
}

#[tokio::test]
async fn members_test__rotation_missing_one_envelope_is_invalid_and_changes_nothing() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let c = MemberChange {
        new_epoch: 2,
        envelopes: envelopes(&[(&v.signer, "x")]),
        ..change()
    };
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &c).await,
        Err(BackupError::Invalid)
    );
    assert_eq!(b.manifest(&v.vault, &v.signer).await.unwrap().0.epoch, 1);
    assert_eq!(envelope_of(&b, &v.vault, &v.signer).await, b"env-1");
}

#[tokio::test]
async fn members_test__stale_expected_epoch_is_conflict_a_wrong_new_epoch_is_invalid() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let stale = MemberChange {
        expected_epoch: 5,
        new_epoch: 5,
        ..change()
    };
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &stale).await,
        Err(BackupError::Conflict)
    );
    let wrong = MemberChange {
        new_epoch: 3,
        ..change()
    };
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &wrong).await,
        Err(BackupError::Invalid)
    );
}

#[tokio::test]
async fn members_test__sequential_racers_the_loser_gets_conflict_and_succeeds_after_retrying() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let (a, z) = (rand32(), rand32());
    let rotate = |extra: &[u8], epoch: i64, others: &[(&[u8], &str)]| {
        let mut env = envelopes(&[(&v.signer, "e"), (&v.recovery, "r"), (extra, "n")]);
        env.extend(envelopes(others));
        MemberChange {
            expected_epoch: epoch,
            new_epoch: epoch + 1,
            add: vec![added(extra)],
            envelopes: env,
            ..change()
        }
    };
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &rotate(&a, 1, &[]))
            .await,
        Ok(2)
    );
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &rotate(&z, 1, &[]))
            .await,
        Err(BackupError::Conflict)
    );
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &rotate(&z, 2, &[(&a, "n2")]))
            .await,
        Ok(3)
    );
}

#[tokio::test]
async fn members_test__removing_a_member_deletes_its_slot_row_and_file_and_member_turns_false() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let new = rand32();
    add_device(&b, &v.vault, &v.signer, &new).await.unwrap();
    put(&b, &v.vault, &new, &slot_id(&new), b"ciphertext", None, 1)
        .await
        .unwrap();
    let path = file_of(&b, &v.vault, &slot_id(&new)).await;
    assert!(b.store().read(&path).is_ok());

    assert_eq!(remove_device(&b, &v, &new, 1).await, Ok(2));
    assert!(!b.is_member(&v.vault, &new).await.unwrap());
    assert_eq!(
        b.get_slot(&v.vault, &slot_id(&new)).await,
        Err(BackupError::NotFound)
    );
    assert!(b.store().read(&path).is_err());
    assert_eq!(member_count(&b, &v.vault).await, 2);
}

#[tokio::test]
async fn members_test__a_late_cleanup_of_a_removed_slot_cannot_delete_the_file_of_its_replacement()
{
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let new = rand32();
    add_device(&b, &v.vault, &v.signer, &new).await.unwrap();
    put(&b, &v.vault, &new, &slot_id(&new), b"old", None, 1)
        .await
        .unwrap();
    let old_path = file_of(&b, &v.vault, &slot_id(&new)).await;
    remove_device(&b, &v, &new, 1).await.unwrap();

    // The same device comes back: same slot id, seq restarting at 1.
    let c = MemberChange {
        expected_epoch: 2,
        new_epoch: 2,
        add: vec![added(&new)],
        envelopes: envelopes(&[(&new, "env-new")]),
        ..change()
    };
    assert_eq!(b.update_members(&v.vault, &v.signer, &c).await, Ok(2));
    put(&b, &v.vault, &new, &slot_id(&new), b"new", None, 2)
        .await
        .unwrap();
    // The removal's file deletion, had it run only now.
    b.store().delete(&old_path);

    assert_eq!(
        b.get_slot(&v.vault, &slot_id(&new)).await,
        Ok((b"new".to_vec(), 1))
    );
}

#[tokio::test]
async fn members_test__a_member_change_counts_as_activity_for_the_idle_sweep() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let long_ago = UtcMicros::new(Utc::now() - Duration::days(200));
    backup_vaults::Entity::update_many()
        .col_expr(
            backup_vaults::Column::LastWriteAt,
            Expr::value(Some(long_ago)),
        )
        .col_expr(backup_vaults::Column::InsertedAt, Expr::value(long_ago))
        .filter(backup_vaults::Column::Id.eq(v.vault.as_str()))
        .exec(b.db().conn())
        .await
        .unwrap();

    add_device(&b, &v.vault, &v.signer, &rand32())
        .await
        .unwrap();

    assert_eq!(b.sweep(Utc::now()).await, Ok(0));
    assert!(vault_row(&b, &v.vault).await.is_some());
}

#[tokio::test]
async fn members_test__removing_without_rotation_is_invalid() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let new = rand32();
    add_device(&b, &v.vault, &v.signer, &new).await.unwrap();
    let c = MemberChange {
        remove: vec![new.clone()],
        ..change()
    };
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &c).await,
        Err(BackupError::Invalid)
    );
    assert!(b.is_member(&v.vault, &new).await.unwrap());
}

#[tokio::test]
async fn members_test__a_member_may_remove_itself() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let new = rand32();
    add_device(&b, &v.vault, &v.signer, &new).await.unwrap();
    let c = MemberChange {
        new_epoch: 2,
        remove: vec![new.clone()],
        envelopes: envelopes(&[(&v.signer, "a"), (&v.recovery, "r")]),
        ..change()
    };
    assert_eq!(b.update_members(&v.vault, &new, &c).await, Ok(2));
    assert!(!b.is_member(&v.vault, &new).await.unwrap());
}

#[tokio::test]
async fn members_test__the_recovery_signer_cannot_be_removed_without_a_replacement() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let c = MemberChange {
        new_epoch: 2,
        remove: vec![v.recovery.clone()],
        envelopes: envelopes(&[(&v.signer, "a")]),
        ..change()
    };
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &c).await,
        Err(BackupError::Invalid)
    );
    assert!(b.is_member(&v.vault, &v.recovery).await.unwrap());
}

#[tokio::test]
async fn members_test__recovery_replacement_swaps_signer_envelope_and_lookup_handle_atomically() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let r2 = rand32();
    let h2 = rand32();
    let c = MemberChange {
        new_epoch: 2,
        envelopes: envelopes(&[(&v.signer, "a")]),
        recovery: Some(recovery_change(&r2, "r2-env", hash(&h2))),
        ..change()
    };
    assert_eq!(b.update_members(&v.vault, &v.signer, &c).await, Ok(2));
    assert_eq!(b.lookup(&v.handle).await, Err(BackupError::NotFound));
    assert_eq!(b.lookup(&h2).await, Ok(v.vault.clone()));
    assert!(!b.is_member(&v.vault, &v.recovery).await.unwrap());
    assert!(b.is_member(&v.vault, &r2).await.unwrap());
    let (m, _) = b.manifest(&v.vault, &r2).await.unwrap();
    assert_eq!(m.recovery_signer, r2);
    assert_eq!(m.envelope, b"r2-env");
}

#[tokio::test]
async fn members_test__recovery_replacement_with_a_taken_lookup_hash_is_invalid_and_rolls_back() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let other = create_m(&b).await;
    let r2 = rand32();
    let c = MemberChange {
        new_epoch: 2,
        envelopes: envelopes(&[(&v.signer, "a")]),
        recovery: Some(recovery_change(&r2, "x", hash(&other.handle))),
        ..change()
    };
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &c).await,
        Err(BackupError::Invalid)
    );
    assert_eq!(b.manifest(&v.vault, &v.signer).await.unwrap().0.epoch, 1);
    assert!(b.is_member(&v.vault, &v.recovery).await.unwrap());
    assert!(!b.is_member(&v.vault, &r2).await.unwrap());
}

#[tokio::test]
async fn members_test__an_add_with_a_31_byte_box_pub_is_invalid() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let new = rand32();
    let c = MemberChange {
        add: vec![AddedMember {
            box_pub: vec![0; 31],
            ..added(&new)
        }],
        envelopes: envelopes(&[(&new, "e")]),
        ..change()
    };
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &c).await,
        Err(BackupError::Invalid)
    );
    assert!(!b.is_member(&v.vault, &new).await.unwrap());
}

#[tokio::test]
async fn members_test__a_added_members_box_pub_appears_in_the_manifest() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let new = rand32();
    add_device(&b, &v.vault, &v.signer, &new).await.unwrap();
    let (m, _) = b.manifest(&v.vault, &v.signer).await.unwrap();
    let entry = m.members.iter().find(|e| e.signer == new).unwrap();
    assert_eq!(entry.box_pub, box_of(&new));
    assert!(!entry.recovery);
    assert_eq!(
        m.members.iter().find(|e| e.recovery).unwrap().signer,
        v.recovery
    );
}

#[tokio::test]
async fn members_test__a_recovery_replacement_with_the_current_recovery_signer_is_invalid() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    let c = MemberChange {
        new_epoch: 2,
        envelopes: envelopes(&[(&v.signer, "a")]),
        recovery: Some(recovery_change(&v.recovery, "x", hash(&rand32()))),
        ..change()
    };
    assert_eq!(
        b.update_members(&v.vault, &v.signer, &c).await,
        Err(BackupError::Invalid)
    );
    assert_eq!(b.manifest(&v.vault, &v.signer).await.unwrap().0.epoch, 1);
}

#[tokio::test]
async fn members_test__the_17th_member_is_too_many_members() {
    let (_relay, b) = setup().await;
    let v = create_m(&b).await;
    for _ in 0..14 {
        assert_eq!(add_device(&b, &v.vault, &v.signer, &rand32()).await, Ok(1));
    }
    assert_eq!(member_count(&b, &v.vault).await, 16);
    assert_eq!(
        add_device(&b, &v.vault, &v.signer, &rand32()).await,
        Err(BackupError::TooManyMembers)
    );
}

// ---- Elixir-written rows ----------------------------------------------------

const FIXTURE_DB: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/elixir.db");

/// The vault, members and slot `Backup.create_vault`/`put_slot` wrote in
/// `elixir.db` (see `parity/elixir/gen-relay-fixtures.exs`) load through these
/// rules. The generator does not keep the slot file; it is rewritten here
/// with the 15 bytes the row records.
#[tokio::test]
async fn elixir_written_backup_rows_load() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("relay.db");
    std::fs::copy(FIXTURE_DB, &db_path).unwrap();
    let backup_dir = dir.path().join("backup");
    let relay = TestRelay::with_env(&[
        ("SQLITE_DB_PATH", db_path.to_str().unwrap()),
        ("BACKUP_DIR", backup_dir.to_str().unwrap()),
    ])
    .await;
    let b = Backup::from_state(&relay.state);
    let vault = "0a".repeat(16);
    let (signer, box_pub, recovery, recovery_box) = ([1u8; 32], [2u8; 32], [3u8; 32], [4u8; 32]);
    let slot = "11".repeat(8);

    let row = backup_slots::Entity::find_by_id((vault.clone(), slot.clone()))
        .one(b.db().conn())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.size, 15);
    b.store().write(&row.path, b"slot ciphertext").unwrap();

    assert!(b.vault_exists(&vault).await.unwrap());
    assert!(b.is_member(&vault, &signer).await.unwrap());
    assert!(b.is_member(&vault, &recovery).await.unwrap());

    let (m, etag) = b.manifest(&vault, &signer).await.unwrap();
    assert_eq!(m.epoch, 1);
    assert_eq!(m.envelope, b"envelope-one");
    assert_eq!(m.recovery_signer, recovery);
    assert_eq!(
        m.members,
        vec![
            ManifestMember {
                signer: signer.to_vec(),
                box_pub: box_pub.to_vec(),
                slot_id: slot.clone(),
                recovery: false,
            },
            ManifestMember {
                signer: recovery.to_vec(),
                box_pub: recovery_box.to_vec(),
                slot_id: "22".repeat(8),
                recovery: true,
            },
        ]
    );
    assert_eq!(m.slots.len(), 1);
    assert_eq!(
        (m.slots[0].seq, m.slots[0].epoch, m.slots[0].size),
        (1, 1, 15)
    );
    assert_eq!(m.slots[0].updated_at, row.updated_at.get());
    assert_eq!(
        etag,
        format!("\"1-1-2-{}\"", row.updated_at.get().timestamp_micros())
    );
    let (rm, _) = b.manifest(&vault, &recovery).await.unwrap();
    assert_eq!(rm.envelope, b"envelope-recovery");

    assert_eq!(
        b.get_slot(&vault, &slot).await,
        Ok((b"slot ciphertext".to_vec(), 1))
    );
    assert_eq!(
        put(&b, &vault, &signer, &slot, b"next", Some(1), 1).await,
        Ok(2)
    );
    assert!(b.store().read(&row.path).is_err());
    assert_eq!(b.get_slot(&vault, &slot).await, Ok((b"next".to_vec(), 2)));

    let new = rand32();
    assert_eq!(add_device(&b, &vault, &recovery, &new).await, Ok(1));
    assert_eq!(member_count(&b, &vault).await, 3);

    b.delete_vault(&vault).await.unwrap();
    assert!(!b.vault_exists(&vault).await.unwrap());
    assert!(!backup_dir.join(&vault).exists());
}

/// Holds SQLite's write lock (a DDL in an open transaction) until dropped
/// with `rollback`, so a write started meanwhile waits.
async fn hold_write_lock(db: &mydia_db::Db) -> sea_orm::DatabaseTransaction {
    use sea_orm::{ConnectionTrait as _, TransactionTrait as _};
    let txn = db.conn().begin().await.unwrap();
    txn.execute_unprepared("CREATE TABLE hold_write_lock (x)")
        .await
        .unwrap();
    txn
}

#[tokio::test]
async fn put_slot_runs_to_the_end_when_the_caller_is_dropped() {
    let (_relay, b) = setup().await;
    let v = create(&b).await;
    let lock = hold_write_lock(b.db()).await;
    // The client goes away while the write waits for the lock: hyper drops
    // the handler future.
    let dropped = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        put(&b, &v.vault, &v.signer, &v.slot, b"ciphertext", None, 1),
    )
    .await;
    assert!(dropped.is_err(), "the write should still be waiting");
    lock.rollback().await.unwrap();
    // The write finishes anyway: row and file together.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Ok(found) = b.get_slot(&v.vault, &v.slot).await {
            assert_eq!(found, (b"ciphertext".to_vec(), 1));
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the dropped write never landed"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}
