//! The `Collections` service: the slice's public API for other slices and
//! its own GraphQL layer (Elixir `Mydia.Collections`, read side).
//!
//! Visibility is Elixir's: a collection is visible to its owner and, when
//! its `visibility` is `shared`, to everyone. Its items are then restricted
//! to what the viewer's content restrictions let them see, through the
//! library's public API, so a count always matches the list.

use std::sync::Arc;

use mydia_core::auth::Principal;
use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::types::DbUuid;
use mydia_db::{Db, DbError};
use mydia_http::AppState;
use mydia_library::{Library, LibraryError};
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _,
};
use uuid::Uuid;

use crate::entities::{collection_items, collections};

/// `Collections.poster_paths/3`'s count in the player's collection cards.
const POSTER_COUNT: usize = 4;

/// Errors from the `collections` service API.
#[derive(Debug, thiserror::Error)]
pub enum CollectionsError {
    /// A database statement failed.
    #[error(transparent)]
    Db(#[from] DbError),
    /// A library read failed.
    #[error(transparent)]
    Library(#[from] LibraryError),
    /// No such collection, or it is someone else's private one.
    #[error("Collection not found")]
    NotFound,
    /// No such media item, or the viewer's restrictions hide it.
    #[error("Media item not found")]
    ItemNotFound,
    /// Smart collections need the rule engine, which lands in Phase 3.
    #[error("Smart collections are not available yet")]
    SmartNotAvailable,
}

impl From<sea_orm::DbErr> for CollectionsError {
    fn from(err: sea_orm::DbErr) -> Self {
        CollectionsError::Db(DbError::Query(err))
    }
}

impl Classify for CollectionsError {
    fn kind(&self) -> ErrorKind {
        match self {
            CollectionsError::Db(err) => err.kind(),
            CollectionsError::Library(err) => err.kind(),
            CollectionsError::NotFound | CollectionsError::ItemNotFound => ErrorKind::NotFound,
            CollectionsError::SmartNotAvailable => ErrorKind::Unavailable,
        }
    }
}

/// A collection as the player shows it (`CollectionResolver.build_collection/2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionView {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    /// `manual` or `smart`.
    pub kind: String,
    /// `private` or `shared`.
    pub visibility: String,
    pub is_system: bool,
    pub owner: Uuid,
    /// Items the viewer may see. A smart collection counts `0` until its
    /// rules are ported (Phase 3).
    pub item_count: u64,
    /// Raw poster paths of the first (up to four) visible items that have
    /// one; feed them to `mydia_library::poster_url`.
    pub poster_paths: Vec<String>,
}

impl CollectionView {
    /// Whether the collection is rule-based.
    pub fn is_smart(&self) -> bool {
        self.kind == "smart"
    }
}

/// The collections service. Cheap to clone; handlers build it per request.
#[derive(Clone)]
pub struct Collections {
    pub(crate) db: Db,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) library: Library,
}

impl Collections {
    /// `library` decides which items a viewer may see.
    pub fn new(db: Db, clock: Arc<dyn Clock>, library: Library) -> Self {
        Self { db, clock, library }
    }

    /// The service over the server's state.
    pub fn from_state(state: &AppState) -> Self {
        Self::new(
            state.db.clone(),
            state.clock.clone(),
            Library::from_state(state),
        )
    }

    /// `Collections.list_collections/1` minus the system collections (the
    /// player lists none): the viewer's own and every shared collection,
    /// by `position`, then name.
    pub async fn list(&self, p: &Principal) -> Result<Vec<CollectionView>, CollectionsError> {
        self.list_first(p, usize::MAX).await
    }

    /// The first `first` of [`Collections::list`].
    pub async fn list_first(
        &self,
        p: &Principal,
        first: usize,
    ) -> Result<Vec<CollectionView>, CollectionsError> {
        let rows = collections::Entity::find()
            .filter(visible_to(p))
            .filter(collections::Column::IsSystem.eq(false))
            .order_by_asc(collections::Column::Position)
            .order_by_asc(collections::Column::Name)
            .order_by_asc(collections::Column::Id)
            .limit(i64::try_from(first).ok().map(i64::unsigned_abs))
            .all(self.db.conn())
            .await?;
        let mut views = Vec::with_capacity(rows.len());
        for row in rows {
            views.push(self.view(p, row).await?);
        }
        Ok(views)
    }

    /// One collection the viewer may see (`Collections.get_collection/2`),
    /// system ones included.
    pub async fn get(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<Option<CollectionView>, CollectionsError> {
        match self.visible(p, id).await? {
            Some(row) => Ok(Some(self.view(p, row).await?)),
            None => Ok(None),
        }
    }

    /// The viewer's visible items of collection `id` by position, skipping
    /// `after` and taking `first` (`Collections.list_collection_items/3`).
    /// Smart collections fail with [`CollectionsError::SmartNotAvailable`]
    /// and an unknown or private one with [`CollectionsError::NotFound`].
    pub async fn items(
        &self,
        p: &Principal,
        id: Uuid,
        first: usize,
        after: usize,
    ) -> Result<Vec<Uuid>, CollectionsError> {
        let row = self
            .visible(p, id)
            .await?
            .ok_or(CollectionsError::NotFound)?;
        if row.r#type == "smart" {
            return Err(CollectionsError::SmartNotAvailable);
        }
        self.visible_members(p, id, first, after).await
    }

    /// A collection the viewer owns or that is shared.
    async fn visible(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<Option<collections::Model>, CollectionsError> {
        Ok(collections::Entity::find_by_id(DbUuid(id))
            .filter(visible_to(p))
            .one(self.db.conn())
            .await?)
    }

    pub(crate) async fn view(
        &self,
        p: &Principal,
        row: collections::Model,
    ) -> Result<CollectionView, CollectionsError> {
        let (item_count, poster_paths) = if row.r#type == "smart" {
            (0, Vec::new())
        } else {
            let ids = self.member_ids(row.id.0).await?;
            let visible = self.library.visible_item_ids(p, &ids).await?;
            let first: Vec<Uuid> = visible.iter().copied().take(POSTER_COUNT).collect();
            let mut paths = self.library.poster_paths(&first).await?;
            let posters = first.iter().filter_map(|id| paths.remove(id)).collect();
            (visible.len() as u64, posters)
        };
        Ok(CollectionView {
            id: row.id.0,
            name: row.name,
            description: row.description,
            kind: row.r#type,
            visibility: row.visibility,
            is_system: row.is_system,
            owner: row.user_id.0,
            item_count,
            poster_paths,
        })
    }

    /// The collection's media item ids by position (ties by insertion).
    pub(crate) async fn member_ids(&self, collection: Uuid) -> Result<Vec<Uuid>, CollectionsError> {
        let ids: Vec<DbUuid> = collection_items::Entity::find()
            .select_only()
            .column(collection_items::Column::MediaItemId)
            .filter(collection_items::Column::CollectionId.eq(DbUuid(collection)))
            .order_by_asc(collection_items::Column::Position)
            .order_by_asc(collection_items::Column::InsertedAt)
            .order_by_asc(collection_items::Column::Id)
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(ids.into_iter().map(|id| id.0).collect())
    }

    /// The members `p` may see, skipping `after` and taking `first`.
    pub(crate) async fn visible_members(
        &self,
        p: &Principal,
        collection: Uuid,
        first: usize,
        after: usize,
    ) -> Result<Vec<Uuid>, CollectionsError> {
        let ids = self.member_ids(collection).await?;
        let visible = self.library.visible_item_ids(p, &ids).await?;
        Ok(visible.into_iter().skip(after).take(first).collect())
    }
}

/// The collections `p` owns or that are shared.
pub(crate) fn visible_to(p: &Principal) -> Condition {
    Condition::any()
        .add(collections::Column::UserId.eq(DbUuid(p.user_id)))
        .add(collections::Column::Visibility.eq("shared"))
}
