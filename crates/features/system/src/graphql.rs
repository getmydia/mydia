//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType` (conventions: `mydia_graphql`).

use async_graphql::{Context, EmptyMutation, Object, Result};
use mydia_graphql::CtxExt as _;

use crate::compat::{MIN_PLAYER_VERSION, RECOMMENDED_PLAYER_VERSION, server_version};
use crate::hooks::InstanceIdentity;

/// This server's version and the player versions it supports. Public: a
/// client that cannot log in is exactly the one that may need to know why.
struct ServerCompatibility {
    instance_id: Option<String>,
}

#[Object]
impl ServerCompatibility {
    /// This server's own version
    async fn version(&self) -> String {
        server_version()
    }

    /// Oldest player version this server works with
    async fn min_player_version(&self) -> &'static str {
        MIN_PLAYER_VERSION
    }

    /// Oldest player version this server would rather you ran
    async fn recommended_player_version(&self) -> &'static str {
        RECOMMENDED_PLAYER_VERSION
    }

    /// This server's remote access instance ID, the one its pairing QR codes carry. Null until remote access has been enabled once.
    async fn instance_id(&self) -> Option<&str> {
        self.instance_id.as_deref()
    }
}

/// Root query fields owned by `system`.
#[derive(Default)]
pub struct SystemQuery;

#[Object]
impl SystemQuery {
    /// Get this server's version and the player versions it supports
    #[graphql(name = "serverCompatibility")]
    async fn server_compatibility(&self, ctx: &Context<'_>) -> Result<Option<ServerCompatibility>> {
        let identity = ctx.gql().state.services.get::<dyn InstanceIdentity>();
        let instance_id = match identity {
            Some(identity) => identity.instance_id().await,
            None => None,
        };
        Ok(Some(ServerCompatibility { instance_id }))
    }
}

/// Root mutation fields owned by `system`: none.
pub type SystemMutation = EmptyMutation;
