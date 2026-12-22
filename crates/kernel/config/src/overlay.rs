//! Reading the `config_settings` table.

use std::collections::BTreeMap;

use mydia_db::Db;
use sea_orm::sea_query::{Alias, Query};
use sea_orm::{ConnectionTrait, DbErr};

use crate::ConfigError;

/// All `(key, value)` rows with a non-null value. Later rows win on duplicates.
pub(crate) async fn read(db: &Db) -> Result<BTreeMap<String, String>, ConfigError> {
    let conn = db.conn();
    let query = Query::select()
        .columns([Alias::new("key"), Alias::new("value")])
        .from(Alias::new("config_settings"))
        .to_owned();
    let rows = conn
        .query_all(&query)
        .await
        .map_err(|e: DbErr| ConfigError::Overlay(e.to_string()))?;
    let mut out = BTreeMap::new();
    for row in rows {
        let key: String = row
            .try_get("", "key")
            .map_err(|e| ConfigError::Overlay(e.to_string()))?;
        let value: Option<String> = row
            .try_get("", "value")
            .map_err(|e| ConfigError::Overlay(e.to_string()))?;
        if let Some(value) = value {
            out.insert(key, value);
        }
    }
    Ok(out)
}
