//! `mydia-net`: the shared outbound HTTP client, with the proxy rules of
//! Elixir's `Mydia.Net` (`Mydia.Net.Proxy`, `Mydia.Net.Proxy.Bypass`,
//! `Mydia.Net.ProxyAdapter`) for the `other` egress category, plus a
//! never-proxied client for Elixir's `:direct` category.

mod bypass;
mod client;
mod proxy;
mod raw;
pub mod vpn;

pub use client::{Client, JsonReply, NetError, user_agent};
pub use proxy::{Egress, ProxyRule, settings as proxy_settings};
pub use raw::{Method, RawReply, RawRequest};
