//! Library path lookups other slices use through the public API.

use mydia_db::Db;
use mydia_db::types::DbUuid;
use sea_orm::{ColumnTrait as _, EntityTrait as _, PaginatorTrait as _, QueryFilter as _};
use uuid::Uuid;

use crate::SettingsError;
use crate::entities::library_paths;

/// Whether a `library_paths` row with this id exists.
pub async fn library_path_exists(db: &Db, id: Uuid) -> Result<bool, SettingsError> {
    let count = library_paths::Entity::find()
        .filter(library_paths::Column::Id.eq(DbUuid(id)))
        .count(db.conn())
        .await?;
    Ok(count > 0)
}
