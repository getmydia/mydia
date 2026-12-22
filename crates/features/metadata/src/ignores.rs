//! `Mydia.Accounts.DiscoverIgnores`: each user's Discover ignore list
//! (`discover_ignored_titles`). Keys are `(media_type, ref)`: TMDB numbers
//! movies and shows separately, so the ref alone would let a movie ignore
//! hide an unrelated show.

use std::collections::HashSet;

use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::sea_query::OnConflict;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};
use uuid::Uuid;

use crate::entities::discover_ignored_titles::{self as ignored, Column, Entity};
use crate::error::MetadataError;
use crate::service::Metadata;
use crate::types::{MediaKind, Provider, Ref, SearchResult};

/// One ignored title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IgnoreKey {
    pub media_type: MediaKind,
    pub r#ref: Ref,
}

impl IgnoreKey {
    /// `key_for/2`: a result's own type, its ref.
    pub fn for_result(result: &SearchResult) -> Option<Self> {
        Some(Self {
            media_type: result.media_type,
            r#ref: Ref::from_search_result(result)?,
        })
    }
}

impl Metadata {
    /// `ignore/3`. Idempotent: ignoring an ignored title is `Ok`.
    pub async fn ignore(&self, user_id: Uuid, key: IgnoreKey) -> Result<(), MetadataError> {
        let id = i32::try_from(key.r#ref.id)
            .map_err(|_| MetadataError::InvalidRequest("provider id out of range".into()))?;
        let row = ignored::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(user_id)),
            media_type: Set(key.media_type.as_str().to_owned()),
            provider: Set(key.r#ref.provider.as_str().to_owned()),
            provider_id: Set(id),
            inserted_at: Set(UtcSeconds::new(self.now())),
        };
        Entity::insert(row)
            .on_conflict(
                OnConflict::columns([
                    Column::UserId,
                    Column::MediaType,
                    Column::Provider,
                    Column::ProviderId,
                ])
                .do_nothing()
                .to_owned(),
            )
            .exec_without_returning(self.db.conn())
            .await?;
        Ok(())
    }

    /// `unignore/3`. Idempotent.
    pub async fn unignore(&self, user_id: Uuid, key: IgnoreKey) -> Result<(), MetadataError> {
        let Ok(id) = i32::try_from(key.r#ref.id) else {
            return Ok(());
        };
        Entity::delete_many()
            .filter(Column::UserId.eq(DbUuid(user_id)))
            .filter(Column::MediaType.eq(key.media_type.as_str()))
            .filter(Column::Provider.eq(key.r#ref.provider.as_str()))
            .filter(Column::ProviderId.eq(id))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// `keys/1`: the user's ignored titles. Rows with an unknown media type
    /// or provider are skipped.
    pub async fn ignored(&self, user_id: Uuid) -> Result<HashSet<IgnoreKey>, MetadataError> {
        let rows = Entity::find()
            .filter(Column::UserId.eq(DbUuid(user_id)))
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                Some(IgnoreKey {
                    media_type: MediaKind::parse(&r.media_type)?,
                    r#ref: Ref {
                        provider: Provider::parse(&r.provider)?,
                        id: i64::from(r.provider_id),
                    },
                })
            })
            .collect())
    }
}
