//! The `remote_access` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;
pub mod graphql;

use mydia_http::Feature;

/// The `remote_access` slice, mounted at `/api/v1/remote-access`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct RemoteAccessFeature;

impl Feature for RemoteAccessFeature {
    fn name(&self) -> &'static str {
        "remote-access"
    }
}
