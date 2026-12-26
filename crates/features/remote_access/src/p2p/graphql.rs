//! GraphQL over p2p (`Mydia.P2p.Server.graphql_response/2`): the server's
//! schema through [`GraphqlExecutor`], as the access token's user (with no
//! complexity limit) or anonymously (with the limit of `/api/graphql`).

use mydia_graphql::{GraphqlHandle, PeerConnection, Source, errors};
use mydia_http::AppState;
use mydia_p2p_core::{GraphQLRequest, GraphQLResponse, PeerConnectionType};
use serde_json::{Value, json};
use tokio::task::JoinSet;

use crate::config::RemoteAccess;
use crate::host::{OPAQUE_FAILURE, Peer};

/// What a peer is told while remote access is off.
pub const DISABLED: &str = "Remote access is disabled on this server";

/// Runs one peer's GraphQL request. An invalid or expired `auth_token`
/// runs it anonymously (protected fields then fail with `Authentication
/// required`), never fails the request. The peer's connection type is the
/// request's source, so resolvers can apply relay limits.
pub async fn respond(state: &AppState, req: GraphQLRequest, peer: &Peer) -> GraphQLResponse {
    if !state
        .services
        .get::<RemoteAccess>()
        .is_some_and(|remote| remote.enabled())
    {
        tracing::debug!("P2P Request: GraphQL refused, remote access is disabled");
        return failure(DISABLED);
    }
    let Some(executor) = state
        .services
        .get::<GraphqlHandle>()
        .and_then(|handle| handle.get())
    else {
        tracing::error!("P2P GraphQL request: no GraphQL executor is installed");
        return failure(OPAQUE_FAILURE);
    };
    let principal = super::principal(state, req.auth_token.as_deref()).await;
    let mut request =
        async_graphql::Request::new(req.query).variables(variables(req.variables.as_deref()));
    if let Some(name) = req.operation_name.filter(|n| !n.is_empty()) {
        request = request.operation_name(name);
    }
    let source = Source::P2p {
        connection: connection(peer.connection_type),
    };
    // A resolver that panics fails this request only (`run_graphql/5`'s
    // rescue): the peer is told nothing more than that. The set aborts the
    // task when this request is dropped at its deadline, so the work never
    // outlives the request slot it was admitted under.
    let device_profile = req.device_profile;
    let mut run = JoinSet::new();
    run.spawn(async move {
        executor
            .execute(request, principal, source, device_profile)
            .await
    });
    match run.join_next().await {
        Some(Ok(response)) => from_json(&errors::to_json(&response)),
        failed => {
            tracing::error!("P2P GraphQL request crashed: {failed:?}");
            failure(OPAQUE_FAILURE)
        }
    }
}

/// The request's variables: a JSON object, else none
/// (`parse_graphql_variables/1`).
fn variables(raw: Option<&str>) -> async_graphql::Variables {
    raw.and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .filter(Value::is_object)
        .map(async_graphql::Variables::from_json)
        .unwrap_or_default()
}

/// How the peer is connected, for the resolvers' relay limits.
fn connection(connection_type: Option<PeerConnectionType>) -> PeerConnection {
    match connection_type {
        Some(PeerConnectionType::Direct) => PeerConnection::Direct,
        Some(PeerConnectionType::Relay) => PeerConnection::Relay,
        Some(PeerConnectionType::Mixed) => PeerConnection::Mixed,
        Some(PeerConnectionType::None) | None => PeerConnection::Unknown,
    }
}

/// `build_graphql_response/1`: `data` and `errors` as JSON strings, `data`
/// absent when null, each error reduced to its `message`, `locations` and
/// `path` (`encode_graphql_errors/1`; extra keys such as `details` do not
/// travel over p2p).
fn from_json(body: &Value) -> GraphQLResponse {
    let data = body
        .get("data")
        .filter(|data| !data.is_null())
        .map(Value::to_string);
    let errors = body
        .get("errors")
        .and_then(Value::as_array)
        .filter(|errors| !errors.is_empty())
        .map(|errors| {
            let reduced: Vec<Value> = errors
                .iter()
                .map(|error| {
                    let mut out = serde_json::Map::new();
                    for key in ["message", "locations", "path"] {
                        if let Some(value) = error.get(key).filter(|v| !v.is_null()) {
                            out.insert(key.to_owned(), value.clone());
                        }
                    }
                    Value::Object(out)
                })
                .collect();
            Value::Array(reduced).to_string()
        });
    GraphQLResponse { data, errors }
}

/// A response that is one error message.
fn failure(message: &str) -> GraphQLResponse {
    GraphQLResponse {
        data: None,
        errors: Some(json!([{ "message": message }]).to_string()),
    }
}
