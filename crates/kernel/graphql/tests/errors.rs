//! Error shaping against a small schema: `details` at the top level, failed
//! fields as `null`, and no `data` when validation fails.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]
#![allow(clippy::unused_async, reason = "async-graphql resolvers must be async")]

use async_graphql::{EmptyMutation, EmptySubscription, Object, Schema};
use mydia_graphql::errors::{absinthe_compat, message_with, to_json, unauthorized};
use serde_json::json;

#[derive(Default)]
struct Query;

#[Object]
impl Query {
    async fn refused(&self) -> async_graphql::Result<Option<String>> {
        Err(unauthorized())
    }

    async fn detailed(&self) -> async_graphql::Result<Option<String>> {
        Err(message_with(
            "Failed to revoke device",
            json!({"name": ["can't be blank"]}),
        ))
    }

    async fn items(&self) -> Vec<ItemObj> {
        vec![ItemObj(1), ItemObj(2)]
    }

    async fn ok(&self) -> bool {
        true
    }
}

struct ItemObj(u32);

#[Object]
impl ItemObj {
    async fn id(&self) -> u32 {
        self.0
    }

    async fn label(&self) -> async_graphql::Result<Option<String>> {
        if self.0 == 2 {
            Err("bad item".into())
        } else {
            Ok(Some("one".to_owned()))
        }
    }
}

async fn run(query: &str) -> serde_json::Value {
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .disable_suggestions()
        .finish();
    let mut resp = schema.execute(query).await;
    absinthe_compat(&mut resp);
    to_json(&resp)
}

#[tokio::test]
async fn errors_read_as_absinthe() {
    assert_eq!(
        run("{ refused detailed }").await,
        json!({
            "data": {"refused": null, "detailed": null},
            "errors": [
                {
                    "message": "unauthorized",
                    "locations": [{"line": 1, "column": 3}],
                    "path": ["refused"],
                },
                {
                    "message": "Failed to revoke device",
                    "locations": [{"line": 1, "column": 11}],
                    "path": ["detailed"],
                    "details": {"name": ["can't be blank"]},
                },
            ],
        })
    );

    assert_eq!(
        run("{ ok items { id label } }").await,
        json!({
            "data": {
                "ok": true,
                "items": [{"id": 1, "label": "one"}, {"id": 2, "label": null}],
            },
            "errors": [{
                "message": "bad item",
                "locations": [{"line": 1, "column": 17}],
                "path": ["items", 1, "label"],
            }],
        })
    );

    assert_eq!(
        run("{ nope }").await,
        json!({"errors": [{
            "message": r#"Cannot query field "nope" on type "Query"."#,
            "locations": [{"line": 1, "column": 3}],
        }]})
    );
}
