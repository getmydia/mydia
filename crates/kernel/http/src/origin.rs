//! Where the server is reached from outside, and who is calling.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use mydia_config::ServerConfig;

/// `{url_scheme}://{url_host}[:port]`: the port is left out for `https`
/// (Elixir's production endpoint URL is port 443) and for `http` on 80.
/// Used for links the server hands out (calendar feed URLs, event `URL`s).
pub fn public_origin(server: &ServerConfig) -> String {
    let default_port = server.url_scheme == "https" || server.port == 80;
    if default_port {
        format!("{}://{}", server.url_scheme, server.url_host)
    } else {
        format!(
            "{}://{}:{}",
            server.url_scheme, server.url_host, server.port
        )
    }
}

/// The client's socket address from `ConnectInfo` (Elixir does not trust
/// `X-Forwarded-For`), or `0.0.0.0` when the server was not started with
/// connect info.
#[derive(Debug, Clone, Copy)]
pub struct ClientIp(pub IpAddr);

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(ClientIp(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |c| c.0.ip()),
        ))
    }
}
