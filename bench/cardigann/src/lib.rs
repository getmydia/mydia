//! Compares the two engines that run library indexers with a real Prowlarr. For
//! developers: the server does not depend on it. See `README.md`.

pub mod cli;
pub mod corpus;
pub mod engines;
pub mod grab;
pub mod matcher;
pub mod metrics;
pub mod oracle;
pub mod redact;
pub mod release;
pub mod report;
pub mod runner;
pub mod support;
