//! Favorites: each user's system collection named `Favorites` (created on
//! the first toggle, as `Collections.get_or_create_favorites/1`).

use std::collections::HashSet;

use mydia_core::auth::Principal;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, ConnectionTrait, DatabaseTransaction,
    EntityTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
};
use uuid::Uuid;

use crate::entities::{collection_items, collections};
use crate::service::{Collections, CollectionsError};

/// `get_or_create_favorites/1`'s collection name.
const NAME: &str = "Favorites";

impl Collections {
    /// The viewer's favorites, visible items only, by position (the order
    /// they were added in unless reordered): skips `after` and takes
    /// `first` (`Favorites.list_user_favorites/3`). Nobody has a favorites
    /// collection before their first toggle, and reading never creates one.
    pub async fn favorites(
        &self,
        p: &Principal,
        first: usize,
        after: usize,
    ) -> Result<Vec<Uuid>, CollectionsError> {
        let Some(favorites) = find(self.db.conn(), p.user_id).await? else {
            return Ok(Vec::new());
        };
        self.visible_members(p, favorites.id.0, first, after).await
    }

    /// Of `media_item_ids`, those the viewer has favorited and may see: a
    /// hidden item never reports as a favorite (`Collections.is_favorite?/2`).
    pub async fn favorited(
        &self,
        p: &Principal,
        media_item_ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, CollectionsError> {
        let Some(favorites) = find(self.db.conn(), p.user_id).await? else {
            return Ok(HashSet::new());
        };
        let members: HashSet<Uuid> = self
            .member_ids_on(self.db.conn(), favorites.id.0)
            .await?
            .into_iter()
            .collect();
        let asked: Vec<Uuid> = media_item_ids
            .iter()
            .copied()
            .filter(|id| members.contains(id))
            .collect();
        Ok(self
            .library
            .visible_item_ids(p, &asked)
            .await?
            .into_iter()
            .collect())
    }

    /// [`Collections::favorited`] inside the caller's transaction.
    pub async fn favorited_in(
        &self,
        txn: &DatabaseTransaction,
        p: &Principal,
        media_item_ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, CollectionsError> {
        let Some(favorites) = find(txn, p.user_id).await? else {
            return Ok(HashSet::new());
        };
        let members: HashSet<Uuid> = self
            .member_ids_on(txn, favorites.id.0)
            .await?
            .into_iter()
            .collect();
        let asked: Vec<Uuid> = media_item_ids
            .iter()
            .copied()
            .filter(|id| members.contains(id))
            .collect();
        Ok(self
            .library
            .visible_item_ids_in(txn, p, &asked)
            .await?
            .into_iter()
            .collect())
    }

    /// Adds `media_item_id` to the viewer's favorites, or removes it when
    /// it is there (`Collections.toggle_favorite/2`), and returns the new
    /// state: `true` when it is now a favorite. An item that does not
    /// exist or that the viewer's restrictions hide is
    /// [`CollectionsError::ItemNotFound`].
    pub async fn toggle_favorite(
        &self,
        p: &Principal,
        media_item_id: Uuid,
    ) -> Result<bool, CollectionsError> {
        let collections = self.clone();
        let p_owned = p.clone();
        self.db
            .write_txn_with(move |txn| {
                Box::pin(async move {
                    collections
                        .toggle_favorite_in(txn, &p_owned, media_item_id)
                        .await
                })
            })
            .await
    }

    /// [`Collections::toggle_favorite`] inside the caller's transaction.
    pub async fn toggle_favorite_in(
        &self,
        txn: &DatabaseTransaction,
        p: &Principal,
        media_item_id: Uuid,
    ) -> Result<bool, CollectionsError> {
        if self
            .library
            .visible_item_ids_in(txn, p, &[media_item_id])
            .await?
            .is_empty()
        {
            return Err(CollectionsError::ItemNotFound);
        }
        let user = p.user_id;
        let now = UtcSeconds::new(self.clock.now());
        let favorites = match find(txn, user).await? {
            Some(row) => row,
            None => create(txn, user, now).await?,
        };
        let existing = collection_items::Entity::find()
            .filter(collection_items::Column::CollectionId.eq(favorites.id))
            .filter(collection_items::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .one(txn)
            .await?;
        if let Some(item) = existing {
            collection_items::Entity::delete_by_id(item.id)
                .exec(txn)
                .await?;
            return Ok(false);
        }
        // `add_item/2`: the end of the collection.
        let last: Option<i32> = collection_items::Entity::find()
            .select_only()
            .column(collection_items::Column::Position)
            .filter(collection_items::Column::CollectionId.eq(favorites.id))
            .order_by_desc(collection_items::Column::Position)
            .limit(1)
            .into_tuple()
            .one(txn)
            .await?;
        collection_items::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            collection_id: Set(favorites.id),
            media_item_id: Set(DbUuid(media_item_id)),
            position: Set(last.unwrap_or(-1) + 1),
            inserted_at: Set(now),
        }
        .insert(txn)
        .await?;
        Ok(true)
    }
}

/// The user's `Favorites` system collection, if it exists.
async fn find<C: ConnectionTrait>(
    conn: &C,
    user: Uuid,
) -> Result<Option<collections::Model>, sea_orm::DbErr> {
    collections::Entity::find()
        .filter(collections::Column::UserId.eq(DbUuid(user)))
        .filter(collections::Column::IsSystem.eq(true))
        .filter(collections::Column::Name.eq(NAME))
        .order_by_asc(collections::Column::InsertedAt)
        .order_by_asc(collections::Column::Id)
        .one(conn)
        .await
}

/// `Collection.system_changeset/2`: a private manual system collection.
async fn create<C: ConnectionTrait>(
    conn: &C,
    user: Uuid,
    now: UtcSeconds,
) -> Result<collections::Model, sea_orm::DbErr> {
    collections::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        name: Set(NAME.to_owned()),
        description: Set(None),
        r#type: Set("manual".to_owned()),
        poster_path: Set(None),
        sort_order: Set("position".to_owned()),
        smart_rules: Set(None),
        visibility: Set("private".to_owned()),
        is_system: Set(true),
        position: Set(0),
        user_id: Set(DbUuid(user)),
        inserted_at: Set(now),
        updated_at: Set(now),
        pinned_position: Set(None),
        sidebar_icon: Set(None),
        exclusive: Set(false),
    }
    .insert(conn)
    .await
}
