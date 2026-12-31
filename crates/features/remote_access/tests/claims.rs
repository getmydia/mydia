//! Claim codes and pairing: the code's shape and lifetime, the sealed relay
//! registration, consume-once under a race, the global guess limit, and the
//! expired-claim sweep, on every backend. The relay is an axum server on
//! localhost; no p2p node runs.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashSet;
use std::time::Duration;

use axum::http::StatusCode;
use chrono::TimeDelta;
use common::{Env, NODE_ADDR, closed_port, relay};
use mydia_db::harness::backends;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_p2p_core::pairing_seal;
use mydia_remote_access::claims::{CODE_ALPHABET, CODE_LENGTH, generate_code, sweep_expired};
use mydia_remote_access::entities::{pairing_claims, remote_devices};
use mydia_remote_access::pairing::{ClaimConsumed, DISABLED, MAX_GUESSES};
use mydia_remote_access::{ClaimError, PairingError};
use sea_orm::{ColumnTrait as _, EntityTrait as _, PaginatorTrait as _, QueryFilter as _};

async fn claim_row(env: &Env, code: &str) -> pairing_claims::Model {
    pairing_claims::Entity::find()
        .filter(pairing_claims::Column::Code.eq(code))
        .one(env.db.db().conn())
        .await
        .unwrap()
        .unwrap()
}

async fn device_count(env: &Env) -> u64 {
    remote_devices::Entity::find()
        .count(env.db.db().conn())
        .await
        .unwrap()
}

/// Waits for work the service leaves in the background.
async fn eventually(done: impl Fn() -> bool) {
    let waited = tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    assert!(waited.await.is_ok(), "it did not happen in time");
}

#[test]
fn generated_codes_use_the_whole_alphabet_only() {
    let mut seen = HashSet::new();
    for _ in 0..2000 {
        let code = generate_code();
        assert_eq!(code.len(), CODE_LENGTH);
        for c in code.bytes() {
            assert!(CODE_ALPHABET.contains(&c), "{code}");
            seen.insert(c);
        }
    }
    // 12,000 draws reach every one of the 31 characters.
    assert_eq!(seen.len(), CODE_ALPHABET.len());
}

#[tokio::test]
async fn claim_code_alphabet_length_and_ttl() {
    for backend in backends() {
        let (url, relay) = relay(StatusCode::NO_CONTENT).await;
        let env = Env::new(backend, &url).await;
        let user = env.user().await;

        let claim = env.claims().generate(user.user_id).await.unwrap();
        assert_eq!(claim.code.len(), 8, "{backend:?}");
        assert!(
            claim
                .code
                .bytes()
                .all(|c| b"ABCDEFGHJKMNPQRSTUVWXYZ23456789".contains(&c)),
            "{}",
            claim.code
        );
        assert_eq!(claim.expires_at, env.now() + TimeDelta::seconds(300));
        assert!(claim.typed_code);
        assert_eq!(claim.node_addr, NODE_ADDR);
        let instance_id = env
            .remote()
            .existing_config()
            .await
            .unwrap()
            .unwrap()
            .instance_id;
        assert_eq!(claim.instance_id, instance_id);

        // Stored for the user with the blinded lookup key.
        let row = claim_row(&env, &claim.code).await;
        assert_eq!(row.user_id, DbUuid(user.user_id));
        assert_eq!(row.expires_at, UtcSeconds::new(claim.expires_at));
        assert_eq!(row.used_at, None);

        // The relay got, for the code and for the six characters an older TV
        // player can enter, the lookup key and a seal only that code opens.
        eventually(|| relay.claims.lock().unwrap().len() == 2).await;
        let posted = relay.claims.lock().unwrap().clone();
        assert_eq!(
            row.lookup_key,
            Some(pairing_seal::lookup_key_for(&claim.code).unwrap())
        );
        for code in [&claim.code[..], &claim.code[..6]] {
            let lookup_key = pairing_seal::lookup_key_for(code).unwrap();
            let entry = posted
                .iter()
                .find(|entry| entry["lookup_key"] == lookup_key)
                .unwrap();
            let opened = pairing_seal::open_claim(code, entry["sealed"].as_str().unwrap()).unwrap();
            assert_eq!(opened.node_addr, NODE_ADDR);
            assert_eq!(opened.instance_id, instance_id);
        }
    }
}

#[tokio::test]
async fn relay_registered_false_when_relay_down() {
    let env = Env::new(mydia_db::Backend::Sqlite, &closed_port()).await;
    let user = env.user().await;
    let claim = env.claims().generate(user.user_id).await.unwrap();
    assert!(!claim.typed_code);
    // QR pairing still works: the claim is stored.
    claim_row(&env, &claim.code).await;

    // A relay answering anything but 204 is not a registration either.
    let (url, _) = relay(StatusCode::INTERNAL_SERVER_ERROR).await;
    let env = Env::new(mydia_db::Backend::Sqlite, &url).await;
    let user = env.user().await;
    assert!(
        !env.claims()
            .generate(user.user_id)
            .await
            .unwrap()
            .typed_code
    );
}

#[tokio::test]
async fn a_published_code_needs_no_relay() {
    let env = Env::new(mydia_db::Backend::Sqlite, &closed_port()).await;
    let user = env.user().await;
    let codes = env.remote().host().simulate_publishing(NODE_ADDR);
    let claim = env.claims().generate(user.user_id).await.unwrap();
    assert!(claim.typed_code);
    assert_eq!(*codes.lock().unwrap(), [claim.code]);
}

#[tokio::test]
async fn claims_refused_when_disabled_or_not_ready() {
    let url = closed_port();
    let env = Env::with_env(
        mydia_db::Backend::Sqlite,
        &url,
        &[("ENABLE_REMOTE_ACCESS", "false")],
    )
    .await;
    let user = env.user().await;
    assert!(matches!(
        env.claims().generate(user.user_id).await,
        Err(ClaimError::Disabled)
    ));
    let response = env
        .pairing()
        .handle("ABCDEF", "Phone", Some("ios"), None)
        .await;
    assert!(!response.success);
    assert_eq!(response.error.as_deref(), Some(DISABLED));

    // On, but no node address yet.
    let env = Env::new(mydia_db::Backend::Sqlite, &url).await;
    let user = env.user().await;
    let fresh = mydia_remote_access::Claims::new(
        env.db.db().clone(),
        env.state.config.clone(),
        env.clock.clone(),
        std::sync::Arc::new(mydia_remote_access::RemoteAccess::new(
            env.db.db().clone(),
            env.state.config.clone(),
            env.clock.clone(),
        )),
    );
    assert!(matches!(
        fresh.generate(user.user_id).await,
        Err(ClaimError::P2pNotReady)
    ));
}

#[tokio::test]
async fn pairing_issues_tokens_and_consumes_the_claim() {
    for backend in backends() {
        let (url, relay) = relay(StatusCode::NO_CONTENT).await;
        let env = Env::new(backend, &url).await;
        let user = env.user().await;
        let mut consumed = env.events.subscribe::<ClaimConsumed>();
        let claim = env.claims().generate(user.user_id).await.unwrap();

        // Typed by hand: lower case and a dash are fine.
        let typed = format!("{}-{}", &claim.code[..3], &claim.code[3..]).to_lowercase();
        let response = env
            .pairing()
            .handle(&typed, "Living room TV", Some(""), Some("android"))
            .await;
        assert!(response.success, "{backend:?} {:?}", response.error);
        assert_eq!(response.error, None);
        assert!(response.direct_urls.is_empty());
        assert!(response.access_token.is_some());
        assert!(response.media_token.is_some());
        let device_token = response.device_token.unwrap();
        assert_eq!(device_token.len(), 43, "32 bytes, unpadded base64");

        let row = claim_row(&env, &claim.code).await;
        assert_eq!(row.used_at, Some(UtcSeconds::new(env.now())));
        let device = remote_devices::Entity::find_by_id(row.device_id.unwrap())
            .one(env.db.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(device.user_id, DbUuid(user.user_id));
        assert_eq!(device.device_name, "Living room TV");
        assert_eq!(device.platform, "android", "an empty type falls to the OS");
        assert_eq!(device.last_seen_at, Some(UtcSeconds::new(env.now())));
        assert!(
            mydia_accounts::crypto::api_key::verify(&device_token, &device.token_hash),
            "only the hash is stored"
        );

        assert_eq!(
            consumed.recv().await.unwrap().user_id,
            user.user_id,
            "{backend:?}"
        );
        // The relay entries are deleted in the background.
        eventually(|| relay.deleted.lock().unwrap().len() == 2).await;
        assert_eq!(
            relay.deleted.lock().unwrap().clone(),
            vec![
                row.lookup_key.clone().unwrap(),
                pairing_seal::lookup_key_for(&claim.code[..6]).unwrap()
            ]
        );

        // A second use of the code fails; no device is added.
        let again = env
            .pairing()
            .handle(&claim.code, "Other", Some("ios"), None)
            .await;
        assert!(!again.success);
        // No live claim is left, so the request is refused before lookup.
        assert_eq!(again.error.as_deref(), Some(":not_found"));
        assert_eq!(device_count(&env).await, 1);
    }
}

/// A TV player released before 8-character codes submits at the sixth.
#[tokio::test]
async fn an_older_tv_player_pairs_with_the_first_six_characters() {
    for backend in backends() {
        let env = Env::new(backend, &closed_port()).await;
        let user = env.user().await;
        let claim = env.claims().generate(user.user_id).await.unwrap();
        let six = &claim.code[..6];

        // Neither fewer characters nor a pattern is a short form.
        for wrong in [&claim.code[..5], &claim.code[..7], "%%%%%%", "______"] {
            assert_eq!(
                env.pairing().complete(wrong, "TV", "android").await,
                Err(PairingError::NotFound),
                "{backend:?} {wrong}"
            );
        }

        let paired = env.pairing().complete(six, "TV", "android").await.unwrap();
        assert_eq!(paired.user_id, user.user_id);
        let row = claim_row(&env, &claim.code).await;
        assert_eq!(row.device_id, Some(DbUuid(paired.device_id)));

        // The whole code is used up with it. Another claim keeps the lookup going.
        env.claims().generate(user.user_id).await.unwrap();
        for used in [six, &claim.code] {
            assert_eq!(
                env.pairing().complete(used, "TV", "android").await,
                Err(PairingError::AlreadyUsed),
                "{backend:?}"
            );
        }
    }
}

/// A 6-character claim made before the server was updated.
#[tokio::test]
async fn a_code_from_before_the_update_still_pairs() {
    for backend in backends() {
        let env = Env::new(backend, &closed_port()).await;
        let user = env.user().await;
        let claim = env.claims().generate(user.user_id).await.unwrap();
        pairing_claims::Entity::update_many()
            .col_expr(pairing_claims::Column::Code, "OLD234".into())
            .filter(pairing_claims::Column::Code.eq(&claim.code))
            .exec(env.db.db().conn())
            .await
            .unwrap();
        assert!(
            env.pairing()
                .complete("OLD234", "TV", "android")
                .await
                .is_ok()
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pairing_consumes_claim_once_under_race() {
    for backend in backends() {
        let env = Env::new(backend, &closed_port()).await;
        let user = env.user().await;
        let claim = env.claims().generate(user.user_id).await.unwrap();
        let (a, b) = (env.pairing(), env.pairing());
        let (ra, rb) = tokio::join!(
            a.complete(&claim.code, "A", "ios"),
            b.complete(&claim.code, "B", "android"),
        );
        let (won, lost) = match (ra, rb) {
            (Ok(won), Err(lost)) | (Err(lost), Ok(won)) => (won, lost),
            other => panic!("{backend:?}: exactly one pairing must win: {other:?}"),
        };
        // The loser either saw the claim used or lost the conditional UPDATE,
        // which both read as already used, or it started after the winner had
        // finished: no live claim is left then, so it is refused before lookup.
        assert!(
            matches!(lost, PairingError::AlreadyUsed | PairingError::NotFound),
            "{backend:?}: {lost:?}"
        );
        // The loser's device was rolled back.
        assert_eq!(device_count(&env).await, 1, "{backend:?}");
        let row = claim_row(&env, &claim.code).await;
        assert_eq!(row.device_id, Some(DbUuid(won.device_id)));
    }
}

#[tokio::test]
async fn eleventh_guess_in_window_refused() {
    for backend in backends() {
        let env = Env::new(backend, &closed_port()).await;
        let user = env.user().await;

        // No live claim: refused without being counted.
        for _ in 0..20 {
            assert_eq!(
                env.pairing().complete("WRONG1", "x", "ios").await,
                Err(PairingError::NotFound)
            );
        }

        let claim = env.claims().generate(user.user_id).await.unwrap();
        for _ in 0..MAX_GUESSES {
            assert_eq!(
                env.pairing().complete("WRONG1", "x", "ios").await,
                Err(PairingError::NotFound),
                "{backend:?}"
            );
        }
        // The 11th guess in the window is refused, even with the right code.
        assert_eq!(
            env.pairing().complete(&claim.code, "x", "ios").await,
            Err(PairingError::TooManyAttempts)
        );
        let refused = env
            .pairing()
            .handle(&claim.code, "x", Some("ios"), None)
            .await;
        assert_eq!(refused.error.as_deref(), Some(":too_many_attempts"));
        assert_eq!(device_count(&env).await, 0);

        // A new code clears the counter.
        let fresh = env.claims().generate(user.user_id).await.unwrap();
        assert!(
            env.pairing()
                .complete(&fresh.code, "x", "ios")
                .await
                .is_ok()
        );

        // The window passes: guesses count from zero again.
        let claim = env.claims().generate(user.user_id).await.unwrap();
        for _ in 0..MAX_GUESSES {
            let _ = env.pairing().complete("WRONG1", "x", "ios").await;
        }
        env.clock.advance(TimeDelta::seconds(301));
        // ...but the claim expired with it.
        assert_eq!(
            env.pairing().complete(&claim.code, "x", "ios").await,
            Err(PairingError::NotFound)
        );
    }
}

#[tokio::test]
async fn expired_and_invalid_claims_are_refused() {
    for backend in backends() {
        let env = Env::new(backend, &closed_port()).await;
        let user = env.user().await;
        let old = env.claims().generate(user.user_id).await.unwrap();
        env.clock.advance(TimeDelta::seconds(200));
        // Keeps a claim live, so the old one is looked up.
        let live = env.claims().generate(user.user_id).await.unwrap();
        env.clock.advance(TimeDelta::seconds(100));
        assert_eq!(
            env.pairing().complete(&old.code, "x", "ios").await,
            Err(PairingError::Expired),
            "{backend:?}"
        );
        // A bad device name rolls back and leaves the claim usable.
        let long = "n".repeat(101);
        assert_eq!(
            env.pairing().complete(&live.code, &long, "ios").await,
            Err(PairingError::InvalidDevice(
                "device_name should be at most 100 character(s)".to_owned()
            ))
        );
        assert_eq!(device_count(&env).await, 0);
        assert!(
            env.pairing()
                .complete(&live.code, "ok", "ios")
                .await
                .is_ok()
        );

        // The sweep deletes expired claims, used or not.
        env.clock.advance(TimeDelta::seconds(400));
        assert_eq!(sweep_expired(env.db.db(), env.now()).await.unwrap(), 2);
    }
}
