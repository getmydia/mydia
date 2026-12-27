//! Error shaping against a small schema: `details` at the top level, failed
//! fields as `null`, and no `data` when validation fails.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]
#![allow(clippy::unused_async, reason = "async-graphql resolvers must be async")]

use async_graphql::{EmptyMutation, EmptySubscription, Object, Schema};
use mydia_graphql::errors::{
    ComplexityLimit, absinthe_compat, message_with, to_json, unauthorized,
};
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

/// The message `query` is refused with, or `None` when it runs. Off the test
/// thread, so a document that is not refused in time fails the test instead
/// of hanging it.
fn refusal(query: String) -> Option<String> {
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
            .extension(ComplexityLimit::default())
            .finish();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let resp = runtime.block_on(schema.execute(query));
        let _ = done.send(resp.errors.first().map(|e| e.message.clone()));
    });
    answer
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap()
}

/// `f0` to `f<n>`, each spreading the next one `spreads` times.
fn fragments(n: usize, spreads: usize) -> String {
    use std::fmt::Write as _;
    let mut query = "{ ...f0 }".to_owned();
    for i in 0..n {
        let next = format!("...f{} ", i + 1).repeat(spreads);
        let _ = write!(query, " fragment f{i} on Query {{ {next} }}");
    }
    let _ = write!(query, " fragment f{n} on Query {{ ok }}");
    query
}

#[test]
fn a_document_that_expands_without_end_is_refused_at_once() {
    const TOO_LARGE: &str = "The query is too large once its fragments are expanded";
    assert_eq!(refusal(fragments(29, 3)).as_deref(), Some(TOO_LARGE));
    // A cycle, a chain long enough to use up the stack, and plain size.
    let cycle = "{ ...a } fragment a on Query { ...b ...b } fragment b on Query { ...a ...a }";
    assert_eq!(refusal(cycle.to_owned()).as_deref(), Some(TOO_LARGE));
    assert_eq!(refusal(fragments(20_000, 1)).as_deref(), Some(TOO_LARGE));
    let wide = format!("{{ {} }}", "ok ".repeat(20_000));
    assert_eq!(refusal(wide).as_deref(), Some(TOO_LARGE));
    // Nesting is refused by the parser.
    assert!(refusal("{ items ".repeat(100_000)).is_some());
    // Fragments used as intended run.
    assert_eq!(refusal(fragments(5, 2)), None);
}

#[test]
fn nested_introspection_is_refused_and_the_standard_query_is_not() {
    const TOO_DEEP: &str = "The query nests introspection fields too deeply";
    for query in [
        "{ __schema { types { fields { type { fields { name } } } } } }",
        "{ __type(name: \"Query\") { ...t } }
         fragment t on __Type { fields { type { ofType { ...u } } } }
         fragment u on __Type { possibleTypes { name } }",
    ] {
        assert_eq!(refusal(query.to_owned()).as_deref(), Some(TOO_DEEP));
    }
    let standard = "query IntrospectionQuery { __schema {
            queryType { name } mutationType { name } types { ...FullType }
            directives { name locations args { ...InputValue } } } }
        fragment FullType on __Type { kind name
            fields(includeDeprecated: true) { name args { ...InputValue } type { ...TypeRef } }
            inputFields { ...InputValue } interfaces { ...TypeRef }
            enumValues(includeDeprecated: true) { name } possibleTypes { ...TypeRef } }
        fragment InputValue on __InputValue { name type { ...TypeRef } defaultValue }
        fragment TypeRef on __Type { kind name ofType { kind name ofType { kind name } } }";
    assert_eq!(refusal(standard.to_owned()), None);
}
