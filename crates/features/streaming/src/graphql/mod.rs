//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType` (conventions: `mydia_graphql`).

mod candidates;

use async_graphql::{EmptyMutation, MergedObject};

pub use candidates::{
    CandidatesQuery, StreamingCandidate, StreamingCandidateStrategy, StreamingCandidatesResult,
    StreamingMetadataObject,
};

/// Root query fields owned by `streaming`.
#[derive(Default, MergedObject)]
pub struct StreamingQuery(CandidatesQuery);

/// Root mutation fields owned by `streaming`.
#[derive(Default, MergedObject)]
pub struct StreamingMutation(EmptyMutation);
