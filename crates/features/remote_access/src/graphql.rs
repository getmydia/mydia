//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType` (conventions: `mydia_graphql`).

use async_graphql::{Context, EmptyMutation, MergedObject, Object, Result, SimpleObject};
use mydia_graphql::{CtxExt as _, RequireAuth};

use crate::config::RemoteAccess;

/// Remote access / P2P connection status
#[derive(SimpleObject)]
#[graphql(name = "RemoteAccessStatus")]
pub struct RemoteAccessStatusObject {
    /// Whether remote access is enabled and running
    enabled: bool,
    /// The node's endpoint address for sharing
    endpoint_addr: Option<String>,
    /// Number of connected peers
    connected_peers: i32,
}

/// Root query fields owned by `remote_access`.
#[derive(Default)]
pub struct RemoteAccessQuery;

#[Object]
impl RemoteAccessQuery {
    /// Get remote access / P2P connection status
    #[graphql(name = "remoteAccessStatus", guard = "RequireAuth")]
    #[allow(clippy::unused_async, reason = "async-graphql resolvers must be async")]
    async fn remote_access_status(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<RemoteAccessStatusObject>> {
        let status = ctx
            .gql()
            .state
            .services
            .get::<RemoteAccess>()
            .map(|remote| remote.status())
            .unwrap_or_default();
        Ok(Some(RemoteAccessStatusObject {
            enabled: status.enabled,
            endpoint_addr: status.endpoint_addr,
            connected_peers: i32::try_from(status.connected_peers).unwrap_or(i32::MAX),
        }))
    }
}

/// Root mutation fields owned by `remote_access`.
#[derive(Default, MergedObject)]
pub struct RemoteAccessMutation(EmptyMutation);
