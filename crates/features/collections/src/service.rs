//! The `Collections` service: the slice's public API for other slices and
//! its own GraphQL layer (Elixir `Mydia.Collections`, read side).
//!
//! Visibility is Elixir's: a collection is visible to its owner and, when
//! its `visibility` is `shared`, to everyone. Its items are then restricted
//! to what the viewer's content restrictions let them see, through the
//! library's public API, so a count always matches the list.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_core::auth::Principal;
use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::types::DbUuid;
use mydia_db::{Db, DbError};
use mydia_http::AppState;
use mydia_library::{FileRef, Library, LibraryError};
use sea_orm::{
    ColumnTrait as _, Condition, ConnectionTrait, DatabaseTransaction, EntityTrait as _,
    QueryFilter as _, QueryOrder as _, QuerySelect as _, QueryTrait as _,
};
use uuid::Uuid;

use crate::entities::{collection_items, collections};
use crate::rules;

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
    /// The caller does not own the collection, or may not share it.
    #[error("unauthorized")]
    Unauthorized,
    /// System collections (Favorites) cannot be edited or deleted.
    #[error("System collections cannot be edited")]
    SystemCollection,
    /// Items cannot be added to, removed from or reordered in a smart
    /// collection.
    #[error("smart collection")]
    SmartCollection,
    /// Only smart collections can be pinned as sections.
    #[error("only smart collections can be pinned")]
    NotSmart,
    /// No preset with that key.
    #[error("unknown preset")]
    UnknownPreset,
    /// A media item id does not exist.
    #[error("Media item not found")]
    MissingItems,
    /// Changeset errors, `(field, message)` in Ecto's order (the first is
    /// the one Elixir flashes); the message is the first one's.
    #[error("{}", .0.first().map_or("is invalid", |e| e.1.as_str()))]
    Validation(Vec<(String, String)>),
    /// Smart rules failed validation (`SmartRules.validate/1`'s messages).
    #[error("Invalid rules: {}", .0.join(", "))]
    InvalidRules(Vec<String>),
    /// A Smart Space keep names no TV show, or a season or episode that is
    /// not the show's.
    #[error("Could not keep that.")]
    InvalidTarget,
    /// Another slice's read failed (Smart Space's inputs).
    #[error("{0}")]
    Upstream(String),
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
            CollectionsError::Upstream(_) => ErrorKind::Internal,
            CollectionsError::NotFound
            | CollectionsError::ItemNotFound
            | CollectionsError::MissingItems => ErrorKind::NotFound,
            CollectionsError::Unauthorized | CollectionsError::SystemCollection => {
                ErrorKind::Forbidden
            }
            CollectionsError::SmartCollection
            | CollectionsError::NotSmart
            | CollectionsError::UnknownPreset
            | CollectionsError::Validation(_)
            | CollectionsError::InvalidRules(_)
            | CollectionsError::InvalidTarget => ErrorKind::Invalid,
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
    /// `position`, `title`, `year`, `added_date` or `rating`.
    pub sort_order: String,
    /// The stored rules JSON text of a smart collection.
    pub smart_rules: Option<String>,
    /// Set when pinned to the owner's sidebar.
    pub pinned_position: Option<i32>,
    pub sidebar_icon: Option<String>,
    /// A pinned section that claims its items away from `/movies` and `/tv`.
    pub exclusive: bool,
    /// Items the viewer may see (a smart collection: its rules' matches,
    /// capped by the rules' `limit`; 0 when the rules are unusable).
    pub item_count: u64,
    /// Raw poster paths of the first (up to four) visible items that have
    /// one; feed them to `mydia_library::poster_url`.
    pub poster_paths: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

impl CollectionView {
    /// Whether the collection is rule-based.
    pub fn is_smart(&self) -> bool {
        self.kind == "smart"
    }
}

/// One entry of a Play All queue (`Collections.get_playable_items/3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayableItem {
    /// `movie` or `episode`.
    pub kind: String,
    /// The movie's or episode's id.
    pub id: Uuid,
    /// The chosen version file's id.
    pub file_id: Uuid,
    pub title: String,
}

/// The collection row fields the plugin page hooks capture (`collection_state`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionRecord {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub kind: String,
    pub smart_rules: Option<String>,
    pub is_system: bool,
    pub owner: Uuid,
}

impl CollectionRecord {
    fn from_model(row: collections::Model) -> Self {
        Self {
            id: row.id.0,
            name: row.name,
            description: row.description,
            kind: row.r#type,
            smart_rules: row.smart_rules,
            is_system: row.is_system,
            owner: row.user_id.0,
        }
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

    /// The viewer's own collections, system ones included
    /// (`Collections.list_collections/2` with `include_shared: false`), by
    /// `position` then name. The plugin `collection` data-list namespace uses
    /// this list.
    pub async fn list_owned(&self, p: &Principal) -> Result<Vec<CollectionView>, CollectionsError> {
        let rows = collections::Entity::find()
            .filter(collections::Column::UserId.eq(DbUuid(p.user_id)))
            .order_by_asc(collections::Column::Position)
            .order_by_asc(collections::Column::Name)
            .order_by_asc(collections::Column::Id)
            .all(self.db.conn())
            .await?;
        let mut views = Vec::with_capacity(rows.len());
        for row in rows {
            views.push(self.view(p, row).await?);
        }
        Ok(views)
    }

    /// Whether `media_item_id` sits in a collection owned by someone other
    /// than `user_id` (`Deletion.in_use?/2`'s collection query).
    pub async fn referenced_by_other_users(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<bool, CollectionsError> {
        let others = collections::Entity::find()
            .select_only()
            .column(collections::Column::Id)
            .filter(collections::Column::UserId.ne(DbUuid(user_id)))
            .into_query();
        let found = collection_items::Entity::find()
            .filter(collection_items::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .filter(collection_items::Column::CollectionId.in_subquery(others))
            .limit(1)
            .one(self.db.conn())
            .await?;
        Ok(found.is_some())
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

    /// The collection row fields of one the viewer may see, without the
    /// view's counts and posters.
    pub async fn record(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<Option<CollectionRecord>, CollectionsError> {
        Ok(self.visible(p, id).await?.map(CollectionRecord::from_model))
    }

    /// [`Collections::record`] inside the caller's transaction.
    pub async fn record_in(
        &self,
        txn: &DatabaseTransaction,
        p: &Principal,
        id: Uuid,
    ) -> Result<Option<CollectionRecord>, CollectionsError> {
        Ok(self
            .visible_on(txn, p, id)
            .await?
            .map(CollectionRecord::from_model))
    }

    /// The viewer's visible items of collection `id` by position, skipping
    /// `after` and taking `first` (`Collections.list_collection_items/3`).
    /// A smart collection lists its rules' matches (`first` replaces the
    /// rules' own `limit`; unusable rules list nothing); an unknown or
    /// private one is [`CollectionsError::NotFound`].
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
            let first = u64::try_from(first).unwrap_or(u64::MAX);
            let after = u64::try_from(after).unwrap_or(u64::MAX);
            return self
                .smart_ids(
                    Some(p),
                    row.smart_rules.as_deref(),
                    Some(first),
                    Some(after),
                )
                .await;
        }
        self.visible_members(p, id, first, after).await
    }

    /// The playable files of the collection's first `first` items for Play
    /// All (`Collections.get_playable_items/3`): a movie with its
    /// `resolution_priority` winner, a show's episodes by season and episode
    /// with one each. Empty when nothing has a file.
    pub async fn playable_items(
        &self,
        p: &Principal,
        id: Uuid,
        first: usize,
    ) -> Result<Vec<PlayableItem>, CollectionsError> {
        let ids = self.items(p, id, first, 0).await?;
        let rows = self.library.visible_items(p, &ids).await?;
        let shows: Vec<Uuid> = rows
            .iter()
            .filter(|r| r.r#type == "tv_show")
            .map(|r| r.id.0)
            .collect();
        let mut episodes = self.library.show_episodes(&shows).await?;
        let mut items = Vec::new();
        for row in rows {
            match row.r#type.as_str() {
                "movie" => {
                    match self
                        .library
                        .playable_file_by_resolution_priority(p, FileRef::Movie(row.id.0))
                        .await
                    {
                        Ok(file) => items.push(PlayableItem {
                            kind: "movie".to_owned(),
                            id: row.id.0,
                            file_id: file.id,
                            title: row.title,
                        }),
                        Err(LibraryError::NoFiles | LibraryError::NotFound) => {}
                        Err(e) => return Err(CollectionsError::from(e)),
                    }
                }
                "tv_show" => {
                    for ep in episodes.remove(&row.id.0).unwrap_or_default() {
                        match self
                            .library
                            .playable_file_by_resolution_priority(p, FileRef::Episode(ep.id.0))
                            .await
                        {
                            Ok(file) => {
                                let mut title = format!(
                                    "{} - S{:02}E{:02}",
                                    row.title, ep.season_number, ep.episode_number
                                );
                                if let Some(name) = ep.title.as_deref().filter(|n| !n.is_empty()) {
                                    title = format!("{title} - {name}");
                                }
                                items.push(PlayableItem {
                                    kind: "episode".to_owned(),
                                    id: ep.id.0,
                                    file_id: file.id,
                                    title,
                                });
                            }
                            Err(LibraryError::NoFiles | LibraryError::NotFound) => {}
                            Err(e) => return Err(CollectionsError::from(e)),
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(items)
    }

    /// The viewed collection's item ids inside the caller's transaction.
    pub async fn item_ids_in(
        &self,
        txn: &DatabaseTransaction,
        p: &Principal,
        id: Uuid,
    ) -> Result<Vec<Uuid>, CollectionsError> {
        let row = self
            .visible_on(txn, p, id)
            .await?
            .ok_or(CollectionsError::NotFound)?;
        if row.r#type == "smart" {
            return self.items(p, id, usize::MAX, 0).await;
        }
        let ids = self.member_ids_on(txn, row.id.0).await?;
        let visible = self.library.visible_item_ids_in(txn, p, &ids).await?;
        Ok(visible)
    }

    /// A collection the viewer owns or that is shared.
    pub(crate) async fn visible(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<Option<collections::Model>, CollectionsError> {
        self.visible_on(self.db.conn(), p, id).await
    }

    pub(crate) async fn visible_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        p: &Principal,
        id: Uuid,
    ) -> Result<Option<collections::Model>, CollectionsError> {
        Ok(collections::Entity::find_by_id(DbUuid(id))
            .filter(visible_to(p))
            .one(conn)
            .await?)
    }

    pub(crate) async fn view(
        &self,
        p: &Principal,
        row: collections::Model,
    ) -> Result<CollectionView, CollectionsError> {
        let (item_count, first) = if row.r#type == "smart" {
            let rules = row.smart_rules.as_deref();
            let count = self.smart_count(Some(p), rules).await?;
            let first = self
                .smart_ids(Some(p), rules, Some(POSTER_COUNT as u64), None)
                .await?;
            (count, first)
        } else {
            let ids = self.member_ids(row.id.0).await?;
            let visible = self.library.visible_item_ids(p, &ids).await?;
            let first: Vec<Uuid> = visible.iter().copied().take(POSTER_COUNT).collect();
            (visible.len() as u64, first)
        };
        let mut paths = self.library.poster_paths(&first).await?;
        let poster_paths = first.iter().filter_map(|id| paths.remove(id)).collect();
        Ok(CollectionView {
            id: row.id.0,
            name: row.name,
            description: row.description,
            kind: row.r#type,
            visibility: row.visibility,
            is_system: row.is_system,
            owner: row.user_id.0,
            sort_order: row.sort_order,
            smart_rules: row.smart_rules,
            pinned_position: row.pinned_position,
            sidebar_icon: row.sidebar_icon,
            exclusive: row.exclusive,
            item_count,
            poster_paths,
            updated_at: row.updated_at.get(),
        })
    }

    /// The collection's media item ids by position (ties by insertion).
    pub(crate) async fn member_ids(&self, collection: Uuid) -> Result<Vec<Uuid>, CollectionsError> {
        self.member_ids_on(self.db.conn(), collection).await
    }

    pub(crate) async fn member_ids_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        collection: Uuid,
    ) -> Result<Vec<Uuid>, CollectionsError> {
        let ids: Vec<DbUuid> = collection_items::Entity::find()
            .select_only()
            .column(collection_items::Column::MediaItemId)
            .filter(collection_items::Column::CollectionId.eq(DbUuid(collection)))
            .order_by_asc(collection_items::Column::Position)
            .order_by_asc(collection_items::Column::InsertedAt)
            .order_by_asc(collection_items::Column::Id)
            .into_tuple()
            .all(conn)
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

impl Collections {
    /// `SmartRules.execute_query!/3`: the ids matching `rules` (`None` is
    /// `"{}"`, every item) for `p` (`None`: unrestricted), sorted and cut
    /// by the rules; `limit` replaces the rules' own. Unusable rules match
    /// nothing.
    pub async fn smart_ids(
        &self,
        p: Option<&Principal>,
        rules: Option<&str>,
        limit: Option<u64>,
        offset: Option<u64>,
    ) -> Result<Vec<Uuid>, CollectionsError> {
        match rules::compile_text(rules.unwrap_or("{}"), self.clock.now()) {
            Ok(compiled) => Ok(self
                .library
                .filter_item_ids(p, &compiled.query(limit, offset))
                .await?),
            Err(_) => Ok(Vec::new()),
        }
    }

    /// `SmartRules.execute_count/2`: how many items match, capped by the
    /// rules' `limit`; 0 for unusable rules.
    pub async fn smart_count(
        &self,
        p: Option<&Principal>,
        rules: Option<&str>,
    ) -> Result<u64, CollectionsError> {
        match rules::compile_text(rules.unwrap_or("{}"), self.clock.now()) {
            Ok(compiled) => Ok(self
                .library
                .count_filtered(p, &compiled.predicate, compiled.limit)
                .await?),
            Err(_) => Ok(0),
        }
    }
}

/// The collections `p` owns or that are shared.
pub(crate) fn visible_to(p: &Principal) -> Condition {
    Condition::any()
        .add(collections::Column::UserId.eq(DbUuid(p.user_id)))
        .add(collections::Column::Visibility.eq("shared"))
}
