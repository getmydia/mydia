//! `MydiaWeb.Schema.Middleware.RequireAuth`, as a field guard.

use async_graphql::{Context, Guard, Result};

use crate::context::CtxExt as _;

/// Fails the field with `Authentication required` when nobody is signed
/// in. Every root field outside the public list (`login`, `verifyTotp`,
/// `refreshMediaToken`, `refreshAccessToken`, `serverCompatibility`,
/// introspection) carries it: `#[graphql(guard = "RequireAuth")]`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RequireAuth;

impl Guard for RequireAuth {
    async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        ctx.user().map(|_| ())
    }
}
