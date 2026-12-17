//! The player GraphQL schema: each slice's root objects merged into
//! `RootQueryType` and `RootMutationType`, served at `/api/graphql` (and
//! `GraphiQL` at `/api/graphiql` in debug builds), and the
//! [`GraphqlExecutor`] that p2p runs it through.

use std::sync::Arc;

use async_graphql::parser::types::{DocumentOperations, OperationType};
use async_graphql::{EmptySubscription, MergedObject, ObjectType, Schema};
use async_trait::async_trait;
use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{FromRef, FromRequest, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use mydia_accounts::graphql::{AccountsMutation, AccountsQuery};
use mydia_collections::graphql::{CollectionsMutation, CollectionsQuery};
use mydia_core::auth::Principal;
use mydia_graphql::errors::{self, ComplexityLimit};
use mydia_graphql::{GqlCtx, GraphqlExecutor, GraphqlHandle, Source};
use mydia_http::auth::MaybeUser;
use mydia_http::{AppState, ClientIp};
use mydia_library::graphql::{LibraryMutation, LibraryQuery};
use mydia_remote_access::graphql::{RemoteAccessMutation, RemoteAccessQuery};
use mydia_streaming::graphql::{StreamingMutation, StreamingQuery};
use mydia_subtitles::graphql::{SubtitlesMutation, SubtitlesQuery};
use mydia_system::graphql::{SystemMutation, SystemQuery};
use serde_json::json;
use tower_http::trace::TraceLayer;

// Every slice's root query fields. (A doc comment would become a
// description, which Absinthe's root types do not have.)
#[derive(MergedObject, Default)]
#[graphql(name = "RootQueryType")]
pub struct RootQuery(
    AccountsQuery,
    SystemQuery,
    LibraryQuery,
    CollectionsQuery,
    SubtitlesQuery,
    StreamingQuery,
    RemoteAccessQuery,
);

// Every slice's root mutation fields.
#[derive(MergedObject, Default)]
#[graphql(name = "RootMutationType")]
pub struct RootMutation(
    AccountsMutation,
    SystemMutation,
    LibraryMutation,
    CollectionsMutation,
    SubtitlesMutation,
    StreamingMutation,
    RemoteAccessMutation,
);

/// The player schema. There is no subscription root.
pub type MydiaSchema = Schema<RootQuery, RootMutation, EmptySubscription>;

/// The player schema, as served.
pub fn schema() -> MydiaSchema {
    build_schema(RootQuery::default(), RootMutation::default())
}

/// The schema's SDL, for the parity gate.
pub fn sdl() -> String {
    schema().sdl()
}

/// A schema over `query` and `mutation` with the player conventions:
/// no suggestions in validation messages (Absinthe adds none) and
/// Absinthe's complexity limit (skipped for p2p requests).
pub fn build_schema<Q, M>(query: Q, mutation: M) -> Schema<Q, M, EmptySubscription>
where
    Q: ObjectType + 'static,
    M: ObjectType + 'static,
{
    Schema::build(query, mutation, EmptySubscription)
        .disable_suggestions()
        .extension(ComplexityLimit::default())
        .finish()
}

/// Runs requests against one schema with the request context, then
/// rewrites the errors to Absinthe's text. Shared by `/api/graphql` and,
/// through [`GraphqlHandle`], p2p.
struct SchemaExecutor<Q, M> {
    schema: Schema<Q, M, EmptySubscription>,
    state: AppState,
}

#[async_trait]
impl<Q, M> GraphqlExecutor for SchemaExecutor<Q, M>
where
    Q: ObjectType + 'static,
    M: ObjectType + 'static,
{
    async fn execute(
        &self,
        req: async_graphql::Request,
        principal: Option<Principal>,
        source: Source,
        device_profile: Option<String>,
    ) -> async_graphql::Response {
        let ctx = GqlCtx::new(self.state.clone(), principal, source, device_profile);
        let mut resp = self.schema.execute(req.data(ctx)).await;
        errors::absinthe_compat(&mut resp);
        resp
    }
}

#[derive(Clone)]
struct GraphqlState {
    app: AppState,
    executor: Arc<dyn GraphqlExecutor>,
}

impl FromRef<GraphqlState> for AppState {
    fn from_ref(state: &GraphqlState) -> AppState {
        state.app.clone()
    }
}

/// `GET`/`POST /api/graphql` (and `/api/graphiql` in debug builds) over
/// `schema`. Installs the executor in the [`GraphqlHandle`] registered in
/// `state.services`, if any.
pub fn routes<Q, M>(state: AppState, schema: Schema<Q, M, EmptySubscription>) -> Router
where
    Q: ObjectType + 'static,
    M: ObjectType + 'static,
{
    let executor: Arc<dyn GraphqlExecutor> = Arc::new(SchemaExecutor {
        schema,
        state: state.clone(),
    });
    if let Some(handle) = state.services.get::<GraphqlHandle>() {
        handle.set(Arc::clone(&executor));
    }
    let router = Router::new().route("/api/graphql", get(graphql).post(graphql));
    #[cfg(debug_assertions)]
    let router = router.route("/api/graphiql", get(graphiql));
    router
        .layer(TraceLayer::new_for_http())
        .with_state(GraphqlState {
            app: state,
            executor,
        })
}

/// The device profile header the streaming slice reads.
const DEVICE_PROFILE_HEADER: &str = "x-mydia-device-profile";

/// Authentication runs first (`MaybeUser`): a bad cookie, bearer or API
/// key is the Elixir 401 before any GraphQL, and a cookie `POST` without
/// `x-mydia-csrf: 1` is a 403. A media token is not a credential here.
async fn graphql(
    MaybeUser(principal): MaybeUser,
    ClientIp(ip): ClientIp,
    State(state): State<GraphqlState>,
    headers: HeaderMap,
    GqlRequest(request): GqlRequest,
) -> Response {
    // `MydiaWeb.Plugs.AbsintheContext`: a device-bound access token marks
    // its paired device seen, so an HTTP player does not read as offline.
    // A plain sign-in carries no `device_id` and changes nothing.
    if let Some(device_id) = principal.as_ref().and_then(|p| p.device_id)
        && let Some(devices) = state
            .app
            .services
            .get::<dyn mydia_accounts::hooks::DeviceDirectory>()
    {
        devices.touch(device_id).await;
    }
    let device_profile = headers
        .get(DEVICE_PROFILE_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let resp = state
        .executor
        .execute(request, principal, Source::Http { ip }, device_profile)
        .await;
    Json(errors::to_json(&resp)).into_response()
}

#[cfg(debug_assertions)]
async fn graphiql() -> axum::response::Html<String> {
    axum::response::Html(
        async_graphql::http::GraphiQLSource::build()
            .endpoint("/api/graphql")
            .header(mydia_http::CSRF_HEADER, "1")
            .finish(),
    )
}

/// A GraphQL request as Absinthe.Plug reads it: the query string for `GET`,
/// a JSON body (or an `application/graphql` document) for `POST`.
struct GqlRequest(async_graphql::Request);

/// Absinthe.Plug's answer to a request without a usable document.
fn no_document(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "errors": [{ "message": message }] })),
    )
        .into_response()
}

impl<S: Send + Sync> FromRequest<S> for GqlRequest {
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let get = req.method() == Method::GET;
        let request = if get {
            async_graphql::http::parse_query_string(req.uri().query().unwrap_or_default())
                .map_err(|e| no_document(&e.to_string()))?
        } else {
            let is_graphql = req
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.starts_with("application/graphql"));
            let body = Bytes::from_request(req, state)
                .await
                .map_err(IntoResponse::into_response)?;
            if is_graphql {
                async_graphql::Request::new(String::from_utf8_lossy(&body))
            } else {
                serde_json::from_slice(&body).map_err(|e| no_document(&e.to_string()))?
            }
        };
        if request.query.trim().is_empty() {
            return Err(no_document("No query document supplied"));
        }
        if get && is_mutation(&request) {
            let body = json!({ "errors": [{
                "message": "Can only perform a mutation from a POST request",
            }] });
            return Err((
                StatusCode::METHOD_NOT_ALLOWED,
                [(header::ALLOW, "GET, POST")],
                Json(body),
            )
                .into_response());
        }
        Ok(GqlRequest(request))
    }
}

/// Whether the operation `request` selects is a mutation (Absinthe.Plug
/// refuses those over `GET`). A document that does not parse is left for
/// the executor to report.
fn is_mutation(request: &async_graphql::Request) -> bool {
    let Ok(doc) = async_graphql::parser::parse_query(&request.query) else {
        return false;
    };
    let op = match (&doc.operations, request.operation_name.as_deref()) {
        (DocumentOperations::Single(op), _) => Some(op),
        (DocumentOperations::Multiple(ops), Some(name)) => ops.get(name),
        (DocumentOperations::Multiple(ops), None) if ops.len() == 1 => ops.values().next(),
        _ => None,
    };
    op.is_some_and(|op| op.node.ty == OperationType::Mutation)
}
