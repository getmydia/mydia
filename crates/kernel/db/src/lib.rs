//! Database kernel: connection, pinned SQLite settings, write transactions,
//! schema migrations, column codecs and backend-specific SQL helpers.

pub mod backup;
mod connect;
pub mod dialect;
pub mod entities;
mod error;
#[cfg(feature = "harness")]
pub mod harness;
pub mod migrate;
pub mod table_archive;
mod txn;
pub mod types;

pub use connect::{Backend, Db, DbConfig, connect, location, redact_url};
pub use error::{DbError, is_foreign_key_violation};
pub use migrate::{
    BASELINE_ELIXIR_VERSION, ElixirState, MigrateOutcome, Migration, elixir_state, migrate,
    migration_applied_at,
};
