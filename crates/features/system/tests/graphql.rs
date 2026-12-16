//! `serverCompatibility`, executed through a schema of just this slice's
//! objects.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;

use async_graphql::{EmptyMutation, EmptySubscription, MergedObject, Schema};
use async_trait::async_trait;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::SystemClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_graphql::{GqlCtx, Source, errors, sdl};
use mydia_http::AppState;
use mydia_http::services::ServicesBuilder;
use mydia_system::graphql::SystemQuery;
use mydia_system::hooks::InstanceIdentity;
use serde_json::{Value, json};

#[derive(MergedObject, Default)]
#[graphql(name = "RootQueryType")]
struct Query(SystemQuery);

fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query::default(), EmptyMutation, EmptySubscription)
        .disable_suggestions()
        .finish()
}

struct Identity;

#[async_trait]
impl InstanceIdentity for Identity {
    async fn instance_id(&self) -> Option<String> {
        Some("instance-123".to_owned())
    }
}

async fn run(backend: mydia_db::Backend, identity: bool) -> Value {
    let test_db = TestDb::migrated(backend).await;
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let mut services = ServicesBuilder::default();
    if identity {
        services
            .insert::<dyn InstanceIdentity>(Arc::new(Identity))
            .unwrap();
    }
    let state = AppState {
        db: test_db.db().clone(),
        events: EventBus::new(4),
        config,
        clock: Arc::new(SystemClock),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    };
    let ctx = GqlCtx {
        state,
        // Anonymous: the field is public.
        principal: None,
        source: Source::Http {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        },
        device_profile: None,
    };
    let query =
        "{ serverCompatibility { version minPlayerVersion recommendedPlayerVersion instanceId } }";
    let mut resp = schema()
        .execute(async_graphql::Request::new(query).data(ctx))
        .await;
    errors::absinthe_compat(&mut resp);
    errors::to_json(&resp)
}

#[tokio::test]
async fn server_compatibility_is_public_and_reports_build_version() {
    for backend in backends() {
        let body = run(backend, false).await;
        assert_eq!(
            body,
            json!({"data": {"serverCompatibility": {
                // No BUILD_VERSION or BUILD_COMMIT at build time.
                "version": "0.0.0-dev",
                "minPlayerVersion": "0.9.0",
                "recommendedPlayerVersion": "0.9.0",
                "instanceId": null,
            }}})
        );
        let body = run(backend, true).await;
        assert_eq!(
            body["data"]["serverCompatibility"]["instanceId"],
            "instance-123"
        );
    }
}

#[test]
fn sdl_matches_elixir_for_system_types() {
    let parity = include_str!("../PARITY.toml");
    let snapshot = include_str!("../../../../parity/graphql/schema.graphql");
    let mut names = BTreeSet::new();
    for line in parity.lines() {
        let Some(id) = line.strip_prefix("id = \"gql:") else {
            continue;
        };
        let (ty, field) = id.trim_end_matches('"').split_once('.').unwrap();
        names.insert(
            if matches!(ty, "Query" | "Mutation") {
                field
            } else {
                ty
            }
            .to_owned(),
        );
    }
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    let ours = sdl::canonicalize(&schema().sdl()).unwrap();
    let theirs = sdl::canonicalize(snapshot).unwrap();
    let (ours, theirs) = (
        sdl::definitions(&ours, &names),
        sdl::definitions(&theirs, &names),
    );
    assert_eq!(ours.len(), 2, "{ours:#?}");
    assert_eq!(ours, theirs);
}
