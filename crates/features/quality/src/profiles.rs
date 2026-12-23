//! Quality profile reads other slices need (library's quality hooks,
//! `library_api` path options and accounts' add-preference validation).

use mydia_db::types::DbUuid;
use mydia_db::{Db, DbError};
use sea_orm::{
    ColumnTrait as _, ConnectionTrait, DatabaseTransaction, EntityTrait as _, QueryFilter as _,
    QueryOrder as _,
};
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
    profile_names_on(db.conn()).await
}

/// [`profile_names`] inside the caller's transaction.
pub async fn profile_names_in(txn: &DatabaseTransaction) -> Result<Vec<ProfileName>, DbError> {
    profile_names_on(txn).await
}

async fn profile_names_on<C: ConnectionTrait>(conn: &C) -> Result<Vec<ProfileName>, DbError> {
    Ok(quality_profiles::Entity::find()
        .order_by_asc(quality_profiles::Column::Name)
        .all(conn)
        .await
        .map_err(DbError::Query)?
        .into_iter()
        .map(|p| ProfileName {
            id: p.id.0,
            name: p.name,
        })
        .collect())
}

/// Whether a quality profile with this id exists (Elixir
/// `Settings.quality_profile_exists?/1`).
pub async fn quality_profile_exists(db: &Db, id: Uuid) -> Result<bool, DbError> {
    Ok(quality_profiles::Entity::find()
        .filter(quality_profiles::Column::Id.eq(DbUuid(id)))
        .one(db.conn())
        .await
        .map_err(DbError::Query)?
        .is_some())
}
