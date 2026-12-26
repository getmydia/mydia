//! Player GraphQL conventions shared by every slice: the request context,
//! Absinthe-compatible errors and complexity limit, node IDs, cursors,
//! scalars, the auth guard, the SDL canonicalizer and the executor hook.
//!
//! The server assembles one schema from each slice's `graphql` objects and
//! serves it at `/api/graphql`; `remote_access` runs it over p2p through
//! [`GraphqlHandle`].

pub mod context;
pub mod cursor;
pub mod errors;
pub mod executor;
mod expansion;
pub mod guard;
pub mod node_id;
pub mod scalars;
pub mod sdl;

pub use context::{CtxExt, GqlCtx, Loaders, PeerConnection, Source};
pub use executor::{GraphqlExecutor, GraphqlHandle};
pub use guard::RequireAuth;
pub use scalars::{GqlDate, GqlDateTime};
