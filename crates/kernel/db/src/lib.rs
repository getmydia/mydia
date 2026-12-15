//! Database kernel: connection, pinned SQLite settings, write transactions,
//! schema migrations, column codecs and backend-specific SQL helpers.

mod connect;
pub mod dialect;
pub mod entities;
mod error;
#[cfg(feature = "harness")]
pub mod harness;
pub mod migrate;
mod txn;
pub mod types;

pub use connect::{Backend, Db, DbConfig, connect, location, redact_url};
pub use error::{DbError, is_foreign_key_violation};
pub use migrate::{BASELINE_ELIXIR_VERSION, MigrateOutcome, Migration, migrate};
