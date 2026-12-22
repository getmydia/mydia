//! The relay's SQLite database: connection and baseline schema.

pub mod entities;
mod schema;

use mydia_db::{Db, DbConfig, connect};

use crate::config::Config;

pub use schema::{SchemaError, SchemaOutcome, baseline_versions, ensure_schema};

/// SQLite pool size (spec section 4.1).
pub const POOL_SIZE: u32 = 5;

/// Opens the relay database (WAL, pool of [`POOL_SIZE`], pinned settings from
/// `mydia_db::connect`) and runs [`ensure_schema`].
pub async fn open(cfg: &Config) -> Result<Db, SchemaError> {
    let db = connect(&DbConfig {
        url: format!("sqlite://{}", cfg.sqlite_db_path.display()),
        pool_size: POOL_SIZE,
    })
    .await
    .map_err(SchemaError::Db)?;
    ensure_schema(&db).await?;
    Ok(db)
}
