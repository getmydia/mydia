//! This slice's GraphQL fields, executed through a schema of just its root
//! objects: `remoteAccessStatus`, `devices`, `revokeDevice`,
//! `registerDeviceNode` and `generateClaimCode`, and their SDL.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;

use async_graphql::{EmptySubscription, MergedObject, Schema};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::SystemClock;
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_graphql::{GqlCtx, Source, errors, sdl};
use mydia_http::AppState;
use mydia_http::services::ServicesBuilder;
use mydia_remote_access::RemoteAccess;
use mydia_remote_access::graphql::{RemoteAccessMutation, RemoteAccessQuery};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::common;

use common::{Env, closed_port};
use mydia_db::harness::backends;

const NODE_ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[derive(MergedObject, Default)]
#[graphql(name = "RootQueryType")]
struct Query(RemoteAccessQuery);

#[derive(MergedObject, Default)]
#[graphql(name = "RootMutationType")]
struct Mutation(RemoteAccessMutation);

fn schema() -> Schema<Query, Mutation, EmptySubscription> {
    Schema::build(Query::default(), Mutation::default(), EmptySubscription)
        .disable_suggestions()
        .finish()
}

async fn run(signed_in: bool) -> Value {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let mut services = ServicesBuilder::default();
    services
        .insert(Arc::new(RemoteAccess::new(
            test_db.db().clone(),
            config.clone(),
            Arc::new(SystemClock),
        )))
        .unwrap();
    let state = AppState {
        db: test_db.db().clone(),
        events: EventBus::new(4),
        config,
        clock: Arc::new(SystemClock),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    };
    let principal = signed_in.then(|| {
        Principal::new(
            Uuid::new_v4(),
            Role::User,
            Restrictions::default(),
            None,
            AuthMethod::Bearer,
        )
    });
    let ctx = GqlCtx::new(
        state,
        principal,
        Source::Http {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        },
        None,
    );
    let mut resp = schema()
        .execute(
            async_graphql::Request::new(
                "{ remoteAccessStatus { enabled endpointAddr connectedPeers } }",
            )
            .data(ctx),
        )
        .await;
    errors::absinthe_compat(&mut resp);
    errors::to_json(&resp)
}

#[tokio::test]
async fn remote_access_status_requires_a_user_and_reports_a_stopped_host() {
    let body = run(false).await;
    assert_eq!(body["errors"][0]["message"], "Authentication required");
    assert_eq!(body["data"]["remoteAccessStatus"], Value::Null);

    // Remote access is on by default, but no host runs here.
    let body = run(true).await;
    assert_eq!(
        body,
        json!({"data": {"remoteAccessStatus": {
            "enabled": false, "endpointAddr": null, "connectedPeers": 0,
        }}})
    );
}

#[test]
fn sdl_matches_elixir_for_remote_access_types() {
    let snapshot = include_str!("../../../../parity/graphql/schema.graphql");
    let names = [
        "remoteAccessStatus",
        "devices",
        "revokeDevice",
        "registerDeviceNode",
        "generateClaimCode",
        "RemoteAccessStatus",
        "RemoteDevice",
        "RevokeDeviceResult",
        "ClaimCode",
    ];
    let ours = sdl::canonicalize(&schema().sdl()).unwrap();
    let theirs = sdl::canonicalize(snapshot).unwrap();
    let (ours, theirs) = (
        sdl::definitions(&ours, &names),
        sdl::definitions(&theirs, &names),
    );
    assert_eq!(ours.len(), names.len(), "{ours:#?}");
    assert_eq!(ours, theirs);
}

/// Runs `query` against the slice's schema in the claim-test environment,
/// as `who`.
async fn gql(env: &Env, who: Option<&Principal>, query: &str) -> Value {
    let ctx = GqlCtx::new(
        env.state.clone(),
        who.cloned(),
        Source::Http {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        },
        None,
    );
    let mut resp = schema()
        .execute(async_graphql::Request::new(query).data(ctx))
        .await;
    errors::absinthe_compat(&mut resp);
    errors::to_json(&resp)
}

const DEVICE_FIELDS: &str = "id deviceName platform lastSeenAt online isRevoked createdAt nodeId";

#[tokio::test]
async fn device_fields_match_the_resolvers() {
    for backend in backends() {
        let env = Env::new(backend, &closed_port().await).await;
        let (alice, bob) = (env.user().await, env.user().await);

        // generateClaimCode, then pair with it.
        let body = gql(
            &env,
            Some(&alice),
            "mutation { generateClaimCode { code expiresAt relayRegistered } }",
        )
        .await;
        let claim = &body["data"]["generateClaimCode"];
        assert_eq!(claim["expiresAt"], "2026-12-15T12:05:00Z", "{body}");
        assert_eq!(claim["relayRegistered"], false);
        let code = claim["code"].as_str().unwrap();
        let paired = env.pairing().complete(code, "Phone", "ios").await.unwrap();
        let id = paired.device_id;

        let body = gql(
            &env,
            Some(&alice),
            &format!("{{ devices {{ {DEVICE_FIELDS} }} }}"),
        )
        .await;
        assert_eq!(
            body,
            json!({"data": {"devices": [{
                "id": id.to_string(), "deviceName": "Phone", "platform": "ios",
                "lastSeenAt": "2026-12-15T12:00:00Z", "online": true, "isRevoked": false,
                "createdAt": "2026-12-15T12:00:00Z", "nodeId": null,
            }]}}),
            "{backend:?}"
        );
        assert_eq!(
            gql(&env, Some(&bob), "{ devices { id } }").await,
            json!({"data": {"devices": []}})
        );
        let anonymous = gql(&env, None, "{ devices { id } }").await;
        assert_eq!(anonymous["errors"][0]["message"], "Authentication required");

        // registerDeviceNode: keyed on the token's device.
        let register = |node: &str| {
            format!("mutation {{ registerDeviceNode(nodeId: \"{node}\") {{ id nodeId }} }}")
        };
        let body = gql(&env, Some(&alice), &register(NODE_ID)).await;
        assert_eq!(body["errors"][0]["message"], "unauthorized");
        assert_eq!(body["data"]["registerDeviceNode"], Value::Null);
        let mut device = alice.clone();
        device.device_id = Some(id);
        let body = gql(&env, Some(&device), &register("short")).await;
        assert_eq!(body["errors"][0]["message"], "Invalid node ID");
        assert_eq!(
            body["errors"][0]["details"],
            json!({"node_id": ["should be at least 32 character(s)"]})
        );
        let body = gql(&env, Some(&device), &register(NODE_ID)).await;
        assert_eq!(
            body,
            json!({"data": {"registerDeviceNode": {"id": id.to_string(), "nodeId": NODE_ID}}})
        );

        // revokeDevice: the owner only.
        let revoke = |id: &str| {
            format!(
                "mutation {{ revokeDevice(id: \"{id}\") {{ success device {{ id isRevoked }} }} }}"
            )
        };
        let body = gql(&env, Some(&bob), &revoke(&id.to_string())).await;
        assert_eq!(body["errors"][0]["message"], "forbidden");
        let body = gql(&env, Some(&alice), &revoke(&Uuid::new_v4().to_string())).await;
        assert_eq!(body["errors"][0]["message"], "not_found");
        let body = gql(&env, Some(&alice), &revoke("not-a-uuid")).await;
        assert_eq!(body["errors"][0]["message"], "not_found");
        let body = gql(&env, Some(&alice), &revoke(&id.to_string())).await;
        assert_eq!(
            body,
            json!({"data": {"revokeDevice": {
                "success": true, "device": {"id": id.to_string(), "isRevoked": true},
            }}})
        );
        // Revoked devices stay listed.
        let body = gql(&env, Some(&alice), "{ devices { isRevoked } }").await;
        assert_eq!(body["data"]["devices"], json!([{"isRevoked": true}]));
    }
}

#[tokio::test]
async fn generate_claim_code_fails_while_disabled() {
    let env = Env::with_env(
        mydia_db::Backend::Sqlite,
        &closed_port().await,
        &[("ENABLE_REMOTE_ACCESS", "false")],
    )
    .await;
    let alice = env.user().await;
    let body = gql(
        &env,
        Some(&alice),
        "mutation { generateClaimCode { code } }",
    )
    .await;
    assert_eq!(
        body,
        json!({
            "data": {"generateClaimCode": null},
            "errors": [{
                "message": "Failed to generate claim code",
                "locations": [{"line": 1, "column": 12}],
                "path": ["generateClaimCode"],
            }],
        })
    );
}
