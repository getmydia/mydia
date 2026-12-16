//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType`. Empty until a later Phase 2 task
//! fills them (conventions: `mydia_graphql`).

use async_graphql::{EmptyMutation, MergedObject};

/// Root query fields owned by `accounts`.
#[derive(Default, MergedObject)]
pub struct AccountsQuery(EmptyMutation);

/// Root mutation fields owned by `accounts`.
#[derive(Default, MergedObject)]
pub struct AccountsMutation(EmptyMutation);
