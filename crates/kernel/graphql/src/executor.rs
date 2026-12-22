//! The hook through which a slice (p2p) runs the server's schema.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use mydia_core::auth::Principal;

use crate::context::Source;

/// Runs a GraphQL request against the assembled schema, with the same
/// context and Absinthe-compatible errors as `/api/graphql`. A
/// [`Source::P2p`] request runs without the complexity limit.
#[async_trait]
pub trait GraphqlExecutor: Send + Sync {
    async fn execute(
        &self,
        req: async_graphql::Request,
        principal: Option<Principal>,
        source: Source,
        device_profile: Option<String>,
    ) -> async_graphql::Response;
}

/// The executor, filled once the server has built the schema. The server
/// registers it in `Services` before any feature's `provide`, so slices can
/// look it up from `AppState.services` and call [`GraphqlHandle::get`] per
/// request.
#[derive(Default)]
pub struct GraphqlHandle(OnceLock<Arc<dyn GraphqlExecutor>>);

impl GraphqlHandle {
    /// The executor; `None` until the schema is built.
    pub fn get(&self) -> Option<Arc<dyn GraphqlExecutor>> {
        self.0.get().cloned()
    }

    /// Installs the executor. Only the first call takes effect; it returns
    /// whether this call installed it.
    pub fn set(&self, executor: Arc<dyn GraphqlExecutor>) -> bool {
        self.0.set(executor).is_ok()
    }
}

impl std::fmt::Debug for GraphqlHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphqlHandle")
            .field("ready", &self.0.get().is_some())
            .finish()
    }
}
