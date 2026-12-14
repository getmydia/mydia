//! Database kernel: connection, pinned SQLite settings, write transactions.

mod connect;
mod error;
#[cfg(feature = "harness")]
pub mod harness;
mod txn;

pub use connect::{Backend, Db, DbConfig, connect};
pub use error::DbError;
