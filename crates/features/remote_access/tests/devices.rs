//! The devices service: listing (revoked included), owner-only revoke and
//! delete, clearing the inactive ones, a device registering its node id,
//! and what a revoked device's tokens can still do, on every backend.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use chrono::TimeDelta;
use common::{Env, closed_port};
use mydia_core::auth::{MediaPermission, Principal};
use mydia_db::harness::backends;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_remote_access::{DeviceError, Devices, Paired};
use serde_json::json;
use uuid::Uuid;

/// Pairs a device for `user` through a claim code.
async fn pair(env: &Env, user: &Principal, name: &str) -> Paired {
    let claim = env.claims().generate(user.user_id).await.unwrap();
    env.pairing()
        .complete(&claim.code, name, "ios")
        .await
        .unwrap()
}

fn devices(env: &Env) -> Devices {
    Devices::from_state(&env.state)
}

fn with_device(p: &Principal, device: Uuid) -> Principal {
    let mut p = p.clone();
    p.device_id = Some(device);
    p
}

const NODE_ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[tokio::test]
async fn register_node_requires_device_claim() {
    for backend in backends() {
        let env = Env::new(backend, &closed_port().await).await;
        let (alice, bob) = (env.user().await, env.user().await);
        let device = pair(&env, &alice, "Phone").await.device_id;

        // A plain sign-in carries no device: nothing to record.
        assert!(matches!(
            devices(&env).register_node(&alice, NODE_ID).await,
            Err(DeviceError::Unauthorized)
        ));
        // Another user's device id in the token.
        assert!(matches!(
            devices(&env)
                .register_node(&with_device(&bob, device), NODE_ID)
                .await,
            Err(DeviceError::Forbidden)
        ));
        assert!(matches!(
            devices(&env)
                .register_node(&with_device(&alice, Uuid::new_v4()), NODE_ID)
                .await,
            Err(DeviceError::NotFound)
        ));

        let me = with_device(&alice, device);
        for (bad, message) in [
            ("", "can't be blank"),
            ("short", "should be at least 32 character(s)"),
            (&*"x".repeat(129), "should be at most 128 character(s)"),
        ] {
            match devices(&env).register_node(&me, bad).await {
                Err(DeviceError::InvalidNodeId { details }) => {
                    assert_eq!(details, json!({"node_id": [message]}), "{backend:?}");
                }
                other => panic!("{bad}: {other:?}"),
            }
        }

        let recorded = devices(&env).register_node(&me, NODE_ID).await.unwrap();
        assert_eq!(recorded.node_id.as_deref(), Some(NODE_ID));
        assert_eq!(
            devices(&env).list(alice.user_id).await.unwrap()[0]
                .node_id
                .as_deref(),
            Some(NODE_ID)
        );

        // A revoked device holding a live token may not re-register.
        devices(&env).revoke(&alice, device).await.unwrap();
        assert!(matches!(
            devices(&env).register_node(&me, NODE_ID).await,
            Err(DeviceError::Unauthorized)
        ));
    }
}

#[tokio::test]
async fn list_revoke_delete_and_clear_inactive() {
    for backend in backends() {
        let env = Env::new(backend, &closed_port().await).await;
        let (alice, bob) = (env.user().await, env.user().await);
        let old = pair(&env, &alice, "Old").await.device_id;
        env.clock.advance(TimeDelta::seconds(1000));
        let revoked = pair(&env, &alice, "Revoked").await.device_id;
        let active = pair(&env, &alice, "Active").await.device_id;
        let bobs = pair(&env, &bob, "Bob's").await.device_id;

        // Someone else's device is not the caller's to touch.
        assert!(matches!(
            devices(&env).revoke(&alice, bobs).await,
            Err(DeviceError::Forbidden)
        ));
        assert!(matches!(
            devices(&env).delete(&alice, bobs).await,
            Err(DeviceError::Forbidden)
        ));
        assert!(matches!(
            devices(&env).revoke(&alice, Uuid::new_v4()).await,
            Err(DeviceError::NotFound)
        ));

        let info = devices(&env).revoke(&alice, revoked).await.unwrap();
        assert!(info.is_revoked());
        assert_eq!(info.revoked_at, Some(env.now()));

        // Newest pairing first, revoked included; "Old" was seen 1000 s ago.
        let listed = devices(&env).list(alice.user_id).await.unwrap();
        let names: Vec<(&str, bool, bool)> = listed
            .iter()
            .map(|d| (d.device_name.as_str(), d.online, d.is_revoked()))
            .collect();
        assert_eq!(names.len(), 3, "{backend:?}");
        assert!(names.contains(&("Old", false, false)));
        assert!(names.contains(&("Revoked", true, true)));
        assert!(names.contains(&("Active", true, false)));
        assert_eq!(listed[2].id, old, "oldest pairing last");

        // Offline or revoked go; the online one and Bob's stay.
        assert_eq!(
            devices(&env).clear_inactive(alice.user_id).await.unwrap(),
            2
        );
        let left = devices(&env).list(alice.user_id).await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, active);
        assert_eq!(devices(&env).list(bob.user_id).await.unwrap().len(), 1);

        devices(&env).delete(&alice, active).await.unwrap();
        assert!(devices(&env).list(alice.user_id).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn revoked_device_tokens_refused() {
    for backend in backends() {
        let env = Env::new(backend, &closed_port().await).await;
        let alice = env.user().await;
        let paired = pair(&env, &alice, "Phone").await;
        let auth: Arc<dyn Authenticator> = env.state.services.get::<dyn Authenticator>().unwrap();

        // Paired: the access token names the device, the media token streams.
        let creds = Credentials {
            session: None,
            bearer: Some(paired.access_token.clone()),
            api_key: None,
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let p = auth.authenticate(&creds).await.unwrap().unwrap();
        assert_eq!(
            (p.user_id, p.device_id),
            (alice.user_id, Some(paired.device_id))
        );
        let p = auth
            .media_token(&paired.media_token, MediaPermission::Stream)
            .await
            .unwrap();
        assert_eq!(p.user_id, alice.user_id);

        devices(&env)
            .revoke(&alice, paired.device_id)
            .await
            .unwrap();
        assert!(matches!(
            auth.media_token(&paired.media_token, MediaPermission::Stream)
                .await,
            Err(MediaAuthFailure::DeviceRevoked)
        ));
        assert!(matches!(
            auth.authenticate(&creds).await,
            Err(AuthFailure::InvalidToken)
        ));
        devices(&env)
            .delete(&alice, paired.device_id)
            .await
            .unwrap();
        assert!(matches!(
            auth.authenticate(&creds).await,
            Err(AuthFailure::InvalidToken)
        ));
    }
}
