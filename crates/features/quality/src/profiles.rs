//! Quality profile reads other slices need (library's quality hooks and
//! `library_api` path options).

use mydia_db::{Db, DbError};
use sea_orm::{EntityTrait as _, QueryOrder as _};
use uuid::Uuid;

use crate::entities::quality_profiles;

/// A quality profile's id and name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileName {
    pub id: Uuid,
    pub name: String,
}

/// Every quality profile ordered by name (Elixir
/// `Settings.list_quality_profiles/0`).
pub async fn profile_names(db: &Db) -> Result<Vec<ProfileName>, DbError> {
    Ok(quality_profiles::Entity::find()
        .order_by_asc(quality_profiles::Column::Name)
        .all(db.conn())
        .await
        .map_err(DbError::Query)?
        .into_iter()
        .map(|p| ProfileName {
            id: p.id.0,
            name: p.name,
        })
        .collect())
}
