//! `/api/graphql` through the full app, with a test slice contributing a
//! guarded `secret` and a public `hello`: Absinthe's error texts, the
//! complexity limit, authentication (bearer, media token, cookie and CSRF)
//! and the executor hook p2p uses, on every backend.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]
#![allow(clippy::unused_async, reason = "async-graphql resolvers must be async")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_graphql::{Context, EmptyMutation, MergedObject, Object};
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_graphql::{CtxExt as _, GraphqlHandle, PeerConnection, RequireAuth, Source};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";

/// The test slice's query object.
#[derive(Default)]
struct TestQuery;

#[Object]
impl TestQuery {
    /// Needs a signed-in user.
    #[graphql(guard = "RequireAuth")]
    async fn secret(&self, ctx: &Context<'_>) -> async_graphql::Result<Option<String>> {
        Ok(Some(format!("for {}", ctx.user()?.user_id)))
    }

    /// Public.
    async fn hello(&self) -> Option<String> {
        Some("world".to_owned())
    }
}

#[derive(MergedObject, Default)]
#[graphql(name = "RootQueryType")]
struct TestRoot(TestQuery);

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl App {
    /// The app as the server boots it (the executor handle registered
    /// before `provide`), with the test slice's schema.
    async fn new(backend: mydia_db::Backend) -> App {
        let test_db = TestDb::migrated(backend).await;
        let env = HashMap::from([
            // No p2p node in tests (Elixir's `start_remote_access: false`).
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
            (
                "METADATA_RELAY_URL".to_owned(),
                "http://127.0.0.1:9".to_owned(),
            ),
            ("MYDIA_TOOLS_AUTO_PROVISION".to_owned(), "false".to_owned()),
            ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
            ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
            ("DATABASE_URL".to_owned(), test_db.url().to_owned()),
        ]);
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let features = mydia_server::features();
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(64),
            clock,
            config,
        };
        let mut services = ServicesBuilder::default();
        services.insert(Arc::new(GraphqlHandle::default())).unwrap();
        for f in &features {
            f.provide(&ctx, &mut services).unwrap();
        }
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: services.build(),
            settings: Arc::new(mydia_server::settings_registry(&features).unwrap()),
        };
        let schema = mydia_server::graphql::build_schema(TestRoot::default(), EmptyMutation);
        let router = mydia_server::app_with_graphql(state.clone(), &features, schema);
        App {
            router,
            state,
            _db: test_db,
        }
    }

    async fn send(&self, req: Request<Body>) -> Reply {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        Reply {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    /// POSTs `query` with the given extra headers.
    async fn post(&self, query: &str, headers: &[(&str, &str)]) -> Reply {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/graphql")
            .header(header::CONTENT_TYPE, "application/json");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        self.send(
            req.body(Body::from(json!({ "query": query }).to_string()))
                .unwrap(),
        )
        .await
    }

    async fn query(&self, query: &str) -> Reply {
        self.post(query, &[]).await
    }

    fn accounts(&self) -> Arc<Accounts> {
        self.state.services.get::<Accounts>().unwrap()
    }

    async fn user(&self, username: &str) -> Uuid {
        self.accounts()
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: None,
                role: Role::User,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap()
            .id
    }

    /// A signed-in user's session cookie (`mydia_session=...`).
    async fn session(&self, username: &str) -> String {
        self.user(username).await;
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/accounts/session")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-mydia-csrf", "1")
            .body(Body::from(
                json!({"username": username, "password": "password1"}).to_string(),
            ))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        res.headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with("mydia_session="))
            .and_then(|c| c.split(';').next())
            .unwrap()
            .to_owned()
    }

    fn executor(&self) -> Arc<dyn mydia_graphql::GraphqlExecutor> {
        self.state
            .services
            .get::<GraphqlHandle>()
            .unwrap()
            .get()
            .unwrap()
    }
}

/// `query <name> { a0: hello a1: hello ... }`: complexity `n`.
fn aliased_hellos(name: &str, n: usize) -> String {
    let fields: Vec<String> = (0..n).map(|i| format!("a{i}: hello")).collect();
    format!("query {name} {{ {} }}", fields.join(" "))
}

fn first_error(reply: &Reply) -> &str {
    reply.body["errors"][0]["message"].as_str().unwrap()
}

#[tokio::test]
async fn unknown_field_uses_absinthe_text() {
    for backend in backends() {
        let app = App::new(backend).await;
        let reply = app.query("{ nope }").await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?}");
        assert!(
            first_error(&reply)
                .starts_with(r#"Cannot query field "nope" on type "RootQueryType"."#),
            "{}",
            reply.body
        );
        assert_eq!(
            reply.body["errors"][0]["locations"],
            json!([{"line": 1, "column": 3}])
        );
        // Absinthe sends no `data` when validation fails.
        assert!(reply.body.get("data").is_none(), "{}", reply.body);
    }
}

#[tokio::test]
async fn unknown_argument_uses_absinthe_text() {
    for backend in backends() {
        let app = App::new(backend).await;
        let reply = app.query("{ hello(bogus: 1) }").await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?}");
        assert_eq!(
            first_error(&reply),
            r#"Unknown argument "bogus" on field "hello" of type "RootQueryType"."#
        );
    }
}

#[tokio::test]
async fn anonymous_protected_field_says_authentication_required() {
    for backend in backends() {
        let app = App::new(backend).await;
        let reply = app.query("{ secret hello }").await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?}");
        assert_eq!(
            reply.body["data"],
            json!({"secret": null, "hello": "world"})
        );
        assert_eq!(
            reply.body["errors"],
            json!([{
                "message": "Authentication required",
                "locations": [{"line": 1, "column": 3}],
                "path": ["secret"],
            }])
        );

        // A valid access token reaches the field; introspection is public.
        let user = app.user("alice").await;
        let (token, _) = app.accounts().issue_access_token(user, None);
        let reply = app
            .post(
                "{ secret __schema { queryType { name } } }",
                &[("authorization", &format!("Bearer {token}"))],
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(
            reply.body,
            json!({"data": {
                "secret": format!("for {user}"),
                "__schema": {"queryType": {"name": "RootQueryType"}},
            }})
        );
    }
}

#[tokio::test]
async fn bad_bearer_is_http_401() {
    for backend in backends() {
        let app = App::new(backend).await;
        let reply = app
            .post("{ hello }", &[("authorization", "Bearer not-a-token")])
            .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{backend:?}");
        assert_eq!(
            reply.body,
            json!({"error": "Unauthorized", "message": "Invalid authentication token"})
        );
    }
}

#[tokio::test]
async fn media_token_does_not_authenticate_graphql() {
    for backend in backends() {
        let app = App::new(backend).await;
        let user = app.user("alice").await;
        let (media, _) = app.accounts().issue_media_token(
            Uuid::new_v4(),
            user,
            &["stream", "download", "thumbnails"],
        );

        // As a bearer it is not an access token: refused before GraphQL.
        let reply = app
            .post(
                "{ secret }",
                &[("authorization", &format!("Bearer {media}"))],
            )
            .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{backend:?}");
        assert!(reply.body.get("data").is_none(), "{}", reply.body);

        // `?token=` (where stream routes read it) is not a credential here.
        let req = Request::builder()
            .method("POST")
            .uri(format!("/api/graphql?token={media}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"query": "{ secret }"}).to_string()))
            .unwrap();
        let reply = app.send(req).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body["data"], json!({"secret": null}));
        assert_eq!(first_error(&reply), "Authentication required");
    }
}

#[tokio::test]
async fn complexity_201_rejected_200_accepted() {
    for backend in backends() {
        let app = App::new(backend).await;

        let reply = app.query(&aliased_hellos("Big", 200)).await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?}");
        assert!(reply.body.get("errors").is_none(), "{}", reply.body);
        assert_eq!(reply.body["data"]["a199"], "world");

        let reply = app.query(&aliased_hellos("Big", 201)).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(
            reply.body,
            json!({"errors": [{
                "message": "Operation Big is too complex: complexity is 201 and maximum is 200",
                "locations": [{"line": 1, "column": 1}],
            }]})
        );

        // Anonymous operation; a fragment spread costs its fragment.
        let fields: Vec<String> = (0..201).map(|i| format!("a{i}: hello")).collect();
        let reply = app
            .query(&format!(
                "{{ ...F }} fragment F on RootQueryType {{ {} }}",
                fields.join(" ")
            ))
            .await;
        assert_eq!(
            reply.body["errors"],
            json!([
                {
                    "message": "Spread F is too complex: complexity is 201 and maximum is 200",
                    "locations": [{"line": 1, "column": 3}],
                },
                {
                    "message": "Operation is too complex: complexity is 201 and maximum is 200",
                    "locations": [{"line": 1, "column": 1}],
                },
            ])
        );

        // Other validation errors win over complexity, as in Absinthe.
        let reply = app.query(&format!("{{ nope {} }}", fields.join(" "))).await;
        assert!(first_error(&reply).starts_with("Cannot query field \"nope\""));
    }
}

#[tokio::test]
async fn cookie_post_needs_csrf_header() {
    for backend in backends() {
        let app = App::new(backend).await;
        let cookie = app.session("alice").await;

        let reply = app.post("{ secret }", &[("cookie", &cookie)]).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{backend:?}");
        assert_eq!(
            reply.body,
            json!({"error": "Forbidden", "message": "Missing CSRF header"})
        );

        let reply = app
            .post("{ secret }", &[("cookie", &cookie), ("x-mydia-csrf", "1")])
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(reply.body["data"]["secret"].is_string(), "{}", reply.body);

        // GET is a safe method and needs no header.
        let req = Request::builder()
            .uri("/api/graphql?query=%7B%20secret%20%7D")
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap();
        let reply = app.send(req).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(reply.body["data"]["secret"].is_string(), "{}", reply.body);
    }
}

/// The `/player` web player: the shell hands it the session JWT, which it
/// sends as `Authorization: Bearer` while the browser also sends the
/// cookie, and it never sends `x-mydia-csrf`. The bearer wins, so the
/// request is CSRF-exempt.
#[tokio::test]
async fn web_player_cookie_plus_bearer_needs_no_csrf_header() {
    for backend in backends() {
        let app = App::new(backend).await;
        let cookie = app.session("alice").await;
        let token = cookie.trim_start_matches("mydia_session=").to_owned();
        let bearer = format!("Bearer {token}");
        let headers = [("cookie", cookie.as_str()), ("authorization", &bearer)];

        let reply = app.post("{ secret }", &headers).await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?} {}", reply.body);
        assert!(reply.body["data"]["secret"].is_string(), "{}", reply.body);

        let mut req = Request::builder()
            .method("POST")
            .uri("/api/v1/hls/start")
            .header(header::CONTENT_TYPE, "application/json");
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let body = json!({ "media_file_id": Uuid::new_v4().to_string() }).to_string();
        let reply = app.send(req.body(Body::from(body)).unwrap()).await;
        // Authenticated and past CSRF: the unknown file is a 404.
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.body);
        assert_eq!(reply.body, json!({ "error": "Media file not found" }));
    }
}

#[tokio::test]
async fn requests_are_read_as_absinthe_plug_reads_them() {
    for backend in backends() {
        let app = App::new(backend).await;
        let get = |uri: &str| Request::builder().uri(uri).body(Body::empty()).unwrap();

        let reply = app.send(get("/api/graphql?query=%7B%20hello%20%7D")).await;
        assert_eq!(reply.status, StatusCode::OK, "{backend:?}");
        assert_eq!(reply.body, json!({"data": {"hello": "world"}}));

        let reply = app
            .send(get("/api/graphql?query=mutation%20%7B%20hello%20%7D"))
            .await;
        assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(reply.headers[header::ALLOW], "GET, POST");
        assert_eq!(
            reply.body,
            json!({"errors": [{"message": "Can only perform a mutation from a POST request"}]})
        );

        for req in [
            get("/api/graphql"),
            Request::builder()
                .method("POST")
                .uri("/api/graphql")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        ] {
            let reply = app.send(req).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST);
            assert_eq!(
                reply.body,
                json!({"errors": [{"message": "No query document supplied"}]})
            );
        }

        let req = Request::builder()
            .method("POST")
            .uri("/api/graphql")
            .header(header::CONTENT_TYPE, "application/graphql")
            .body(Body::from("{ hello }"))
            .unwrap();
        let reply = app.send(req).await;
        assert_eq!(reply.body, json!({"data": {"hello": "world"}}));
    }
}

#[tokio::test]
async fn executor_handle_runs_p2p_without_complexity_limit() {
    for backend in backends() {
        let app = App::new(backend).await;
        let executor = app.executor();
        let big = aliased_hellos("Big", 201);
        let user = app.user("alice").await;
        let principal = mydia_core::auth::Principal::new(
            user,
            Role::User,
            mydia_core::auth::Restrictions::default(),
            None,
            mydia_core::auth::AuthMethod::Bearer,
        );

        let resp = executor
            .execute(
                async_graphql::Request::new(&big),
                Some(principal.clone()),
                Source::P2p {
                    connection: PeerConnection::Relay,
                },
                None,
            )
            .await;
        assert!(resp.errors.is_empty(), "{backend:?}: {:?}", resp.errors);

        // Everyone else has it, a peer that has not signed in included.
        for source in [
            Source::Http {
                ip: "127.0.0.1".parse().unwrap(),
            },
            Source::P2p {
                connection: PeerConnection::Relay,
            },
        ] {
            let resp = executor
                .execute(async_graphql::Request::new(&big), None, source, None)
                .await;
            assert_eq!(
                resp.errors[0].message,
                "Operation Big is too complex: complexity is 201 and maximum is 200"
            );
        }

        // The principal it is given is the caller; errors are Absinthe's.
        let resp = executor
            .execute(
                async_graphql::Request::new("{ secret }"),
                Some(principal.clone()),
                Source::P2p {
                    connection: PeerConnection::Direct,
                },
                None,
            )
            .await;
        assert!(resp.errors.is_empty(), "{:?}", resp.errors);
        assert_eq!(
            resp.data.into_json().unwrap(),
            json!({"secret": format!("for {user}")})
        );
        let resp = executor
            .execute(
                async_graphql::Request::new("{ secret nope }"),
                Some(principal),
                Source::P2p {
                    connection: PeerConnection::Direct,
                },
                None,
            )
            .await;
        assert!(
            resp.errors[0]
                .message
                .starts_with(r#"Cannot query field "nope""#)
        );
        let resp = executor
            .execute(
                async_graphql::Request::new("{ secret }"),
                None,
                Source::P2p {
                    connection: PeerConnection::Direct,
                },
                None,
            )
            .await;
        assert_eq!(resp.errors[0].message, "Authentication required");
    }
}

/// The served schema's roots are Absinthe's names, with no subscription.
/// (Its SDL is compared with Elixir's once the slices have fields; an
/// object type without fields does not parse as SDL.)
#[tokio::test]
async fn player_schema_roots_are_absinthe_names() {
    let resp = mydia_server::graphql::schema()
        .execute(
            "{ __schema { queryType { name } mutationType { name } subscriptionType { name } } }",
        )
        .await;
    assert!(resp.errors.is_empty(), "{:?}", resp.errors);
    assert_eq!(
        resp.data.into_json().unwrap(),
        json!({"__schema": {
            "queryType": {"name": "RootQueryType"},
            "mutationType": {"name": "RootMutationType"},
            "subscriptionType": null,
        }})
    );
    let elixir = include_str!("../../../parity/graphql/schema.graphql");
    assert!(elixir.contains("schema {\n  mutation: RootMutationType\n  query: RootQueryType\n}"));
}

/// `ENABLE_PLAYER=false`: the assembled app answers 404 on `/api/graphql`
/// with the Elixir `RequirePlayer` body, and on `/player` in plain text.
#[tokio::test]
async fn player_disabled_404s_graphql() {
    let app = App::new(mydia_db::Backend::Sqlite).await;
    assert_eq!(app.query("{ hello }").await.status, StatusCode::OK);

    mydia_streaming::player_switch::set_for_test(false);
    let reply = app.query("{ hello }").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(
        first_error(&reply),
        "The player is disabled on this server."
    );
    assert_eq!(
        reply.body["errors"][0]["extensions"]["code"],
        "PLAYER_DISABLED"
    );
    let req = Request::get("/player").body(Body::empty()).unwrap();
    assert_eq!(app.send(req).await.status, StatusCode::NOT_FOUND);
    // Other paths are untouched.
    let req = Request::get("/api/v1/accounts/bootstrap")
        .body(Body::empty())
        .unwrap();
    assert_eq!(app.send(req).await.status, StatusCode::OK);
}

/// `/api/graphiql` is Elixir's dev-only route: the page is served in debug
/// builds, pointing at `/api/graphql` and sending the CSRF header.
#[cfg(debug_assertions)]
#[tokio::test]
async fn graphiql_page_is_served_in_debug_builds() {
    let app = App::new(mydia_db::Backend::Sqlite).await;
    let req = Request::get("/api/graphiql").body(Body::empty()).unwrap();
    let resp = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(html.contains("/api/graphql"), "{html}");
    assert!(html.contains("x-mydia-csrf"), "{html}");
}
