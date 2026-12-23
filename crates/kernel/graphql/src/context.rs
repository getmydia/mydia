//! The per-request context every resolver reads (`MydiaWeb.Plugs.AbsintheContext`).

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};

use async_graphql::{Context, Error};
use mydia_core::auth::Principal;
use mydia_http::AppState;

use crate::errors;

/// Inserted as request data for every GraphQL request, over HTTP and p2p.
#[derive(Clone)]
pub struct GqlCtx {
    pub state: AppState,
    /// The signed-in caller; `None` for an anonymous request.
    pub principal: Option<Principal>,
    pub source: Source,
    /// The raw `X-Mydia-Device-Profile` header value (p2p: the request's
    /// own field), parsed by the streaming slice.
    pub device_profile: Option<String>,
    /// Per-request values slices create on first use, such as their
    /// `DataLoader`s. Starts empty.
    pub loaders: Loaders,
}

impl GqlCtx {
    /// A context with no loaders yet.
    pub fn new(
        state: AppState,
        principal: Option<Principal>,
        source: Source,
        device_profile: Option<String>,
    ) -> Self {
        Self {
            state,
            principal,
            source,
            device_profile,
            loaders: Loaders::default(),
        }
    }
}

/// A per-request type map: each slice keeps its `DataLoader`s here, built
/// the first time a resolver asks, so the server needs to know none of them.
#[derive(Clone, Default)]
pub struct Loaders(Arc<Mutex<HashMap<TypeId, Box<dyn Any + Send + Sync>>>>);

impl Loaders {
    /// The request's `T`, built with `init` on first use.
    pub fn get_or_init<T: Any + Send + Sync>(&self, init: impl FnOnce() -> T) -> Arc<T> {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let key = TypeId::of::<T>();
        if let Some(value) = map.get(&key).and_then(|v| v.downcast_ref::<Arc<T>>()) {
            return Arc::clone(value);
        }
        let value = Arc::new(init());
        map.insert(key, Box::new(Arc::clone(&value)));
        value
    }
}

/// Where the request came from (Elixir's `context.source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `/api/graphql`, from the socket peer.
    Http { ip: IpAddr },
    /// A paired player over iroh.
    P2p { connection: PeerConnection },
}

/// How a p2p peer is connected (Elixir's `connection_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerConnection {
    Direct,
    Relay,
    Mixed,
    Unknown,
}

/// Access to [`GqlCtx`] from a resolver.
pub trait CtxExt {
    /// The request context. Panics if the schema was executed without one,
    /// which only the server and its executor do.
    fn gql(&self) -> &GqlCtx;

    /// The signed-in caller, or `Authentication required`.
    fn user(&self) -> Result<&Principal, Error>;
}

impl CtxExt for Context<'_> {
    fn gql(&self) -> &GqlCtx {
        self.data_unchecked::<GqlCtx>()
    }

    fn user(&self) -> Result<&Principal, Error> {
        self.data_opt::<GqlCtx>()
            .and_then(|c| c.principal.as_ref())
            .ok_or_else(errors::authentication_required)
    }
}
