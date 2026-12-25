//! `mydia-net`: the shared outbound HTTP client, with the proxy rules of
//! Elixir's `Mydia.Net` (`Mydia.Net.Proxy`, `Mydia.Net.Proxy.Bypass`,
//! `Mydia.Net.ProxyAdapter`) for the `other` egress category, plus a
//! never-proxied client for Elixir's `:direct` category.

mod bypass;
mod client;
pub mod gate;
mod proxy;
mod raw;
mod tunnel_dns;
pub mod vpn;

pub use client::{BodyStream, Client, JsonReply, NetError, NetworkMeter, user_agent};
pub use proxy::{
    Egress, ProxyOverview, ProxyRule, ProxyTest, ProxyUrlError, masked_url as masked_proxy_url,
    overview as proxy_overview, settings as proxy_settings, test_connection as test_proxy,
    unmask_url as unmask_proxy_url, validate_declared as validate_proxy,
};
pub use raw::{Method, RawReply, RawRequest};
