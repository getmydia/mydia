//! Where the server is reached from outside, and who is calling.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::uri::Authority;
use axum::http::{HeaderMap, Uri, header};
use mydia_config::ServerConfig;

/// `{url_scheme}://{url_host}[:port]`: the port is left out for `https`
/// (Elixir's production endpoint URL is port 443) and for `http` on 80.
/// Used when a request has no usable origin (feed event `URL`s, calendar
/// feed URL fallbacks, relying-party checks; see [`request_origin`]).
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

/// Another origin the server itself has, such as its address on a tailnet, in
/// the extensions of each request that came in on it. The listener that owns
/// the address sets it, so unlike [`request_origin`] it never comes from
/// what a client sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenerOrigin(pub String);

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

/// The origin a request came in on, as Elixir's `conn` sees it after
/// `Plug.RewriteOn, [:x_forwarded_port, :x_forwarded_proto]`: scheme `http`
/// (the server listens on plain HTTP), host and port from `Host` (or the
/// request target's authority), the port defaulting to the scheme's; then a
/// single `X-Forwarded-Port` replaces the port and a single
/// `X-Forwarded-Proto` of `http`, `https` or `wss` the scheme (an `http` on
/// 80 switched to `https` moves to 443, and back). The port is left out
/// when it is the scheme's default. `None` without a host, or when it is not
/// a plain `host[:port]` authority, for the caller to fall back to
/// [`public_origin`].
///
/// Elixir uses it for links that must work for whoever asked (calendar feed
/// event `URL`s), because the configured host is often a placeholder.
#[must_use]
pub fn request_origin(uri: &Uri, headers: &HeaderMap) -> Option<String> {
    let authority = match headers.get(header::HOST) {
        Some(value) => value.to_str().ok()?.trim().to_owned(),
        None => uri.authority()?.as_str().to_owned(),
    };
    // Only a plain `host[:port]` is echoed into links: no path, query,
    // userinfo or out-of-range port.
    let parsed = authority.parse::<Authority>().ok()?;
    if parsed.as_str().contains('@') || authority.ends_with(':') {
        return None;
    }
    let (host, port) = split_host_port(&authority);
    if host.is_empty() || port.is_some_and(|p| p > u32::from(u16::MAX)) {
        return None;
    }
    let mut https = false;
    let mut port = port.unwrap_or(80);
    if let [value] = single(headers, "x-forwarded-port").as_slice()
        && value.len() <= 5
        && let Ok(p) = value.parse::<u32>()
        && value.bytes().all(|b| b.is_ascii_digit())
    {
        port = p;
    }
    match single(headers, "x-forwarded-proto").as_slice() {
        [proto] if *proto == "https" || *proto == "wss" => {
            if !https && port == 80 {
                port = 443;
            }
            https = true;
        }
        [proto] if *proto == "http" => {
            if https && port == 443 {
                port = 80;
            }
            https = false;
        }
        _ => {}
    }
    let scheme = if https { "https" } else { "http" };
    let default = if https { 443 } else { 80 };
    Some(if port == default {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    })
}

/// Every value of `name`, one per header line (Plug's `get_req_header`).
fn single<'a>(headers: &'a HeaderMap, name: &str) -> Vec<&'a str> {
    headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect()
}

/// `host[:port]`, with IPv6 hosts in brackets (kept as given).
fn split_host_port(authority: &str) -> (&str, Option<u32>) {
    if let Some((host, port)) = authority.rsplit_once(':')
        && (!host.contains(':') || host.ends_with(']'))
        && !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
        && let Ok(port) = port.parse()
    {
        return (host, Some(port));
    }
    (authority, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(pairs: &[(&'static str, &'static str)]) -> Option<String> {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, value.parse().unwrap_or_else(|_| unreachable!()));
        }
        request_origin(&Uri::from_static("/x"), &headers)
    }

    #[test]
    fn request_origin_follows_plug_rewrite_on() {
        assert_eq!(origin(&[]), None);
        assert_eq!(
            origin(&[("host", "a.lan")]).as_deref(),
            Some("http://a.lan")
        );
        assert_eq!(
            origin(&[("host", "a.lan:80")]).as_deref(),
            Some("http://a.lan")
        );
        assert_eq!(
            origin(&[("host", "10.0.0.2:4000")]).as_deref(),
            Some("http://10.0.0.2:4000")
        );
        assert_eq!(
            origin(&[("host", "[::1]")]).as_deref(),
            Some("http://[::1]")
        );
        assert_eq!(
            origin(&[("host", "a.lan"), ("x-forwarded-proto", "https")]).as_deref(),
            Some("https://a.lan")
        );
        // Only an http request on 80 moves to 443.
        assert_eq!(
            origin(&[("host", "a.lan:4000"), ("x-forwarded-proto", "https")]).as_deref(),
            Some("https://a.lan:4000")
        );
        assert_eq!(
            origin(&[
                ("host", "a.lan:4000"),
                ("x-forwarded-port", "443"),
                ("x-forwarded-proto", "https")
            ])
            .as_deref(),
            Some("https://a.lan")
        );
        // Two header lines, a list or junk are ignored, as Plug does.
        assert_eq!(
            origin(&[
                ("host", "a.lan"),
                ("x-forwarded-proto", "https"),
                ("x-forwarded-proto", "https")
            ])
            .as_deref(),
            Some("http://a.lan")
        );
        assert_eq!(
            origin(&[("host", "a.lan"), ("x-forwarded-proto", "https, http")]).as_deref(),
            Some("http://a.lan")
        );
        assert_eq!(
            origin(&[("host", "a.lan"), ("x-forwarded-port", "123456")]).as_deref(),
            Some("http://a.lan")
        );
        assert_eq!(
            request_origin(&Uri::from_static("http://b.lan:8080/x"), &HeaderMap::new()).as_deref(),
            Some("http://b.lan:8080")
        );
    }

    #[test]
    fn request_origin_refuses_a_host_that_is_not_an_authority() {
        for host in [
            "evil.example/path",
            "a.lan\"><script>",
            "user@a.lan",
            "a.lan?x=1",
            "a.lan#frag",
            "a.lan:99999",
            "a.lan:",
            "",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::HOST,
                host.parse().unwrap_or_else(|_| unreachable!()),
            );
            assert_eq!(
                request_origin(&Uri::from_static("/x"), &headers),
                None,
                "{host}"
            );
        }
    }
}
