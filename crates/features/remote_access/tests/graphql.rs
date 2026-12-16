//! `remoteAccessStatus`, executed through a schema of just this slice's
//! query object.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;

use async_graphql::{EmptyMutation, EmptySubscription, MergedObject, Schema};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::SystemClock;
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_graphql::{GqlCtx, Source, errors, sdl};
use mydia_http::AppState;
use mydia_http::services::ServicesBuilder;
use mydia_remote_access::RemoteAccess;
use mydia_remote_access::graphql::RemoteAccessQuery;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(MergedObject, Default)]
#[graphql(name = "RootQueryType")]
struct Query(RemoteAccessQuery);

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query::default(), EmptyMutation, EmptySubscription)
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
fn sdl_matches_elixir_for_remote_access_status() {
    let snapshot = include_str!("../../../../parity/graphql/schema.graphql");
    let names = ["remoteAccessStatus", "RemoteAccessStatus"];
    let ours = sdl::canonicalize(&schema().sdl()).unwrap();
    let theirs = sdl::canonicalize(snapshot).unwrap();
    let (ours, theirs) = (
        sdl::definitions(&ours, &names),
        sdl::definitions(&theirs, &names),
    );
    assert_eq!(ours.len(), 2, "{ours:#?}");
    assert_eq!(ours, theirs);
}
