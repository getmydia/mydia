//! `MetadataRelay.ClientIp`: the caller's address, the identity rate limits,
//! the report budget, backup address limits and `source_ip` columns key on.
//!
//! The TCP peer, replaced by the rightmost `X-Forwarded-For` hop only when the
//! peer is a trusted proxy. `CF-Connecting-IP` is never read here (see the
//! Elixir moduledoc); only `GET /ip` reads it.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use ipnet::IpNet;

use super::trusted_proxy;
use crate::AppState;

/// The peer of a request with no socket (tests through `oneshot`): Plug.Test's
/// default `remote_ip`.
pub const DEFAULT_PEER: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// The caller's address as `ClientIp.resolve/1` sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp(pub IpAddr);

/// The TCP peer of a request (`conn.remote_ip`).
pub fn peer(parts: &Parts) -> IpAddr {
    parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map_or(DEFAULT_PEER, |ConnectInfo(addr)| addr.ip())
}

/// `ClientIp.resolve/1`.
///
/// Deviation: Elixir returns the rightmost hop as an unparsed string. Here the
/// identity is an address, so a hop that does not parse as one falls back to
/// the peer, as an empty hop does in Elixir.
pub fn resolve(peer: IpAddr, headers: &HeaderMap, trusted_cidrs: &[IpNet]) -> IpAddr {
    if !trusted_proxy::trusted(peer, trusted_cidrs) {
        return peer;
    }
    headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|forwarded| forwarded.rsplit(',').next())
        .map(str::trim)
        .and_then(|hop| hop.parse().ok())
        .unwrap_or(peer)
}

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Infallible> {
        Ok(ClientIp(resolve(
            peer(parts),
            &parts.headers,
            &state.config.trusted_proxy_cidrs,
        )))
    }
}
