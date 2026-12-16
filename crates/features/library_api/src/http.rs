//! `GET`/`POST /api/library/graphql` (the router's `:library_api` pipeline
//! and `Absinthe.Plug`): content negotiation, `MydiaWeb.Plugs.LibraryApiAuth`,
//! then the schema.

use std::sync::Arc;

use async_graphql::parser::types::{DocumentOperations, OperationType};
use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Extension, FromRequest, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_http::auth::{AuthFailure, Authenticator, LibraryKey};
use mydia_http::{AppState, ClientIp};
use serde_json::json;
use subtle::ConstantTimeEq as _;

use crate::schema::{self, LibCtx, LibrarySchema};

/// The header the key must come in; the `api_key` query parameter, a
/// session, a bearer token and a media token are all refused.
pub const KEY_HEADER: &str = "x-api-key";

/// The configured `LIBRARY_API_KEY`, if any.
#[derive(Clone, Default)]
pub struct EnvKey(pub Option<Arc<str>>);

impl std::fmt::Debug for EnvKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("EnvKey")
            .field(&self.0.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// What the route needs besides the app state.
struct RouteConfig {
    schema: LibrarySchema,
}

/// The route, over `schema`. The environment admin key is the [`EnvKey`]
/// registered in `Services` (none: database keys only).
pub fn routes(schema: LibrarySchema) -> Router<AppState> {
    Router::new()
        .route("/api/library/graphql", get(graphql).post(graphql))
        .layer(Extension(Arc::new(RouteConfig { schema })))
}

fn json_error(status: StatusCode, error: &str, message: &str) -> Response {
    (status, Json(json!({ "error": error, "message": message }))).into_response()
}

/// Phoenix's `accepts ["json"]`: a request whose `Accept` header names
/// formats but not JSON (or a wildcard) is refused with 406.
fn accepts_json(headers: &HeaderMap) -> bool {
    let Some(accept) = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let accept = accept.trim();
    if accept.is_empty() {
        return true;
    }
    accept.split(',').any(|part| {
        let media = part
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        matches!(media.as_str(), "*/*" | "application/*" | "application/json")
    })
}

/// `LibraryApiAuth`: the environment key, compared in constant time and
/// never rate limited, else a database key with the `admin` permission on
/// an admin's account.
async fn authenticate(
    app: &AppState,
    headers: &HeaderMap,
    ip: std::net::IpAddr,
) -> Result<Principal, Response> {
    let Some(key) = headers.get(KEY_HEADER) else {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "Unauthorized",
            "Missing API key",
        ));
    };
    let key = String::from_utf8_lossy(key.as_bytes()).into_owned();
    let env_key = app.services.get::<EnvKey>();
    if let Some(configured) = env_key.as_ref().and_then(|k| k.0.as_ref())
        && bool::from(configured.as_bytes().ct_eq(key.as_bytes()))
    {
        return Ok(Principal::new(
            uuid::Uuid::nil(),
            Role::Admin,
            Restrictions::default(),
            None,
            AuthMethod::LibraryEnvKey,
        ));
    }
    let Some(auth) = app.services.get::<dyn Authenticator>() else {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "Unauthorized",
            "Invalid API key",
        ));
    };
    match auth.library_api_key(&key, ip).await {
        Ok(LibraryKey::Admin { principal, .. }) => Ok(principal),
        Ok(LibraryKey::NotPermitted) => Err(json_error(
            StatusCode::FORBIDDEN,
            "Forbidden",
            "This key cannot use the Library API",
        )),
        Err(AuthFailure::RateLimited) => Err(json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too Many Requests",
            "Rate limit exceeded",
        )),
        Err(AuthFailure::Internal) => Err(AuthFailure::Internal.into_response()),
        Err(_) => Err(json_error(
            StatusCode::UNAUTHORIZED,
            "Unauthorized",
            "Invalid API key",
        )),
    }
}

async fn graphql(
    ClientIp(ip): ClientIp,
    State(app): State<AppState>,
    Extension(config): Extension<Arc<RouteConfig>>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    if !accepts_json(&headers) {
        return (StatusCode::NOT_ACCEPTABLE, "Not Acceptable").into_response();
    }
    let principal = match authenticate(&app, &headers, ip).await {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let request = match GqlRequest::from_request(request, &()).await {
        Ok(GqlRequest(r)) => r,
        Err(resp) => return resp,
    };
    let ctx = LibCtx {
        state: app,
        principal,
    };
    let resp = schema::execute(&config.schema, request, ctx).await;
    Json(schema::to_json(&resp)).into_response()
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
/// refuses those over `GET`).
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
