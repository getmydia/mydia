//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType`. Empty until a later Phase 2 task
//! fills them (conventions: `mydia_graphql`).

use async_graphql::{EmptyMutation, MergedObject};

/// Root query fields owned by `collections`.
#[derive(Default, MergedObject)]
pub struct CollectionsQuery(EmptyMutation);

/// Root mutation fields owned by `collections`.
#[derive(Default, MergedObject)]
pub struct CollectionsMutation(EmptyMutation);
