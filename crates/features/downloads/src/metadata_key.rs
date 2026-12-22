//! Changes `download.metadata` without disturbing keys other writers set
//! meanwhile (`Mydia.Downloads.MetadataKey`).

use mydia_db::types::DbUuid;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _, sea_query};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::service::Downloads;

impl Downloads {
    /// Sets `key` in one transaction that reads and writes the row (locked on
    /// Postgres). No download event is published. A missing row is fine.
    pub(crate) async fn put_metadata_key(
        &self,
        id: Uuid,
        key: &'static str,
        value: Value,
    ) -> Result<(), DownloadsError> {
        let lock = self.db.backend() == mydia_db::Backend::Postgres;
        self.db
            .write_txn_with(|txn| {
                Box::pin(async move {
                    let query = downloads::Entity::find_by_id(DbUuid(id));
                    let query = if lock { query.lock_exclusive() } else { query };
                    let Some(row) = query.one(txn).await? else {
                        return Ok(());
                    };
                    let mut metadata = match crate::blacklist::download_metadata(&row) {
                        Value::Object(metadata) => metadata,
                        _ => Map::new(),
                    };
                    metadata.insert(key.to_owned(), value);
                    downloads::Entity::update_many()
                        .col_expr(
                            downloads::Column::Metadata,
                            sea_query::Expr::value(Some(Value::Object(metadata).to_string())),
                        )
                        .filter(downloads::Column::Id.eq(DbUuid(id)))
                        .exec(txn)
                        .await?;
                    Ok(())
                })
            })
            .await
    }
}
