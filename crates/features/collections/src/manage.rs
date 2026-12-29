//! Collection management (Elixir `Mydia.Collections`, write side, and
//! `Collection.changeset/2`): listing with filters, create, update,
//! delete, presets, and the items of manual collections.

use std::collections::HashSet;

use mydia_core::auth::Principal;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_library::filter::{FilterValue, ItemField, ItemPredicate, ItemQuery};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, ConnectionTrait, DatabaseTransaction,
    EntityTrait as _, IntoActiveModel as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
    Set,
};
use uuid::Uuid;

use crate::entities::{collection_items, collections};
use crate::presets;
use crate::rules;
use crate::service::{CollectionView, Collections, CollectionsError, visible_to};

/// `@type_values`.
pub const TYPES: &[&str] = &["manual", "smart"];
/// `@visibility_values`.
pub const VISIBILITIES: &[&str] = &["private", "shared"];
/// `@sort_order_values`.
pub const SORT_ORDERS: &[&str] = &["position", "title", "year", "added_date", "rating"];
/// `@sidebar_icons`.
pub const SIDEBAR_ICONS: &[&str] = &[
    "hero-sparkles",
    "hero-film",
    "hero-tv",
    "hero-star",
    "hero-bolt",
    "hero-fire",
    "hero-globe-alt",
    "hero-face-smile",
    "hero-rocket-launch",
    "hero-squares-2x2",
    "hero-book-open",
    "hero-beaker",
];

/// `list_collections/2`'s filters plus the page's name search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListFilter {
    /// `manual` or `smart`; other values are ignored (`Filterable`).
    pub kind: Option<String>,
    /// `private` or `shared`; other values are ignored.
    pub visibility: Option<String>,
    /// Case-insensitive substring of the name.
    pub search: Option<String>,
}

/// The attributes `Collection.changeset/2` casts. `None` leaves a field
/// unchanged (on create: its default).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CollectionAttrs {
    pub name: Option<String>,
    /// `Some(None)` clears it.
    pub description: Option<Option<String>>,
    pub kind: Option<String>,
    pub visibility: Option<String>,
    pub sort_order: Option<String>,
    /// The rules JSON text; `Some(None)` clears it.
    pub smart_rules: Option<Option<String>>,
    pub sidebar_icon: Option<Option<String>>,
    pub pinned_position: Option<Option<i32>>,
    pub exclusive: Option<bool>,
    pub position: Option<i32>,
}

/// Ecto's `validate_required`: missing, or only whitespace.
fn blank(v: Option<&str>) -> bool {
    v.is_none_or(|s| s.trim().is_empty())
}

/// Applies `attrs` to `row` and runs `Collection.changeset/2`'s
/// validations. `new` is a record without an id yet.
fn changeset(
    row: &mut collections::Model,
    attrs: &CollectionAttrs,
    new: bool,
) -> Result<(), CollectionsError> {
    let rules_change = attrs
        .smart_rules
        .clone()
        .filter(|r| r.as_deref() != row.smart_rules.as_deref() || new);
    // Cast: an empty string becomes nil, as Ecto's `empty_values`.
    let empty_to_none = |v: Option<String>| v.filter(|s| !s.trim().is_empty());
    let mut name: Option<String> = if new { None } else { Some(row.name.clone()) };
    if let Some(n) = &attrs.name {
        name = empty_to_none(Some(n.clone()));
    }
    if let Some(d) = &attrs.description {
        row.description = empty_to_none(d.clone());
    }
    let mut kind = Some(row.r#type.clone());
    if let Some(k) = &attrs.kind {
        kind = empty_to_none(Some(k.clone()));
    }
    let mut visibility = Some(row.visibility.clone());
    if let Some(v) = &attrs.visibility {
        visibility = empty_to_none(Some(v.clone()));
    }
    if let Some(s) = &attrs.sort_order {
        row.sort_order.clone_from(s);
    }
    if let Some(r) = &attrs.smart_rules {
        row.smart_rules = empty_to_none(r.clone());
    }
    if let Some(i) = &attrs.sidebar_icon {
        row.sidebar_icon = empty_to_none(i.clone());
    }
    if let Some(p) = attrs.pinned_position {
        row.pinned_position = p;
    }
    if let Some(e) = attrs.exclusive {
        row.exclusive = e;
    }
    if let Some(p) = attrs.position {
        row.position = p;
    }

    let mut errors: Vec<(String, String)> = Vec::new();
    // Ecto prepends each error; the flash shows the newest first.
    let mut add = |field: &str, msg: &str| errors.insert(0, (field.to_owned(), msg.to_owned()));
    for (field, value) in [
        ("name", name.as_deref()),
        ("type", kind.as_deref()),
        ("visibility", visibility.as_deref()),
    ] {
        if blank(value) {
            add(field, "can't be blank");
        }
    }
    if let Some(k) = kind.as_deref()
        && !TYPES.contains(&k)
    {
        add("type", "is invalid");
    }
    if let Some(v) = visibility.as_deref()
        && !VISIBILITIES.contains(&v)
    {
        add("visibility", "is invalid");
    }
    if !SORT_ORDERS.contains(&row.sort_order.as_str()) {
        add("sort_order", "is invalid");
    }
    if let Some(icon) = row.sidebar_icon.as_deref()
        && !SIDEBAR_ICONS.contains(&icon)
    {
        add("sidebar_icon", "is not a supported icon");
    }
    // validate_smart_rules/1
    let changed_rules = rules_change.flatten().filter(|s| !s.trim().is_empty());
    match (kind.as_deref(), changed_rules.as_deref()) {
        (Some("smart"), Some(text)) => {
            if let Some(msg) = rules::changeset_error(text) {
                add("smart_rules", msg);
            }
        }
        (Some("smart"), None) if new => {
            add(
                "smart_rules",
                "smart collections require at least one rule condition",
            );
        }
        (Some("manual"), Some(_)) => {
            add("smart_rules", "should not be set for manual collections");
        }
        _ => {}
    }
    // validate_pinned_section_type/1
    if kind.as_deref() == Some("manual") && row.pinned_position.is_some() {
        add("pinned_position", "only smart collections can be pinned");
    }
    if !errors.is_empty() {
        return Err(CollectionsError::Validation(errors));
    }
    row.name = name.unwrap_or_default();
    row.r#type = kind.unwrap_or_default();
    row.visibility = visibility.unwrap_or_default();
    Ok(())
}

impl Collections {
    /// `list_collections/2` (own and shared, system ones included, by
    /// `position` then name) with the index page's filters.
    pub async fn list_filtered(
        &self,
        p: &Principal,
        filter: &ListFilter,
    ) -> Result<Vec<CollectionView>, CollectionsError> {
        let mut query = collections::Entity::find().filter(visible_to(p));
        if let Some(k) = filter.kind.as_deref().filter(|k| TYPES.contains(k)) {
            query = query.filter(collections::Column::Type.eq(k));
        }
        if let Some(v) = filter
            .visibility
            .as_deref()
            .filter(|v| VISIBILITIES.contains(v))
        {
            query = query.filter(collections::Column::Visibility.eq(v));
        }
        let rows = query
            .order_by_asc(collections::Column::Position)
            .order_by_asc(collections::Column::Name)
            .order_by_asc(collections::Column::Id)
            .all(self.db.conn())
            .await?;
        let needle = filter
            .search
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            if let Some(n) = &needle
                && !row.name.to_lowercase().contains(n)
            {
                continue;
            }
            out.push(self.view(p, row).await?);
        }
        Ok(out)
    }

    /// The lowercased names of every collection the viewer can see (the
    /// preset gallery's "already added" hint).
    pub async fn names(&self, p: &Principal) -> Result<HashSet<String>, CollectionsError> {
        let names: Vec<String> = collections::Entity::find()
            .select_only()
            .column(collections::Column::Name)
            .filter(visible_to(p))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(names.into_iter().map(|n| n.to_lowercase()).collect())
    }

    /// `create_collection/2`: only admins may create a shared collection.
    pub async fn create(
        &self,
        p: &Principal,
        attrs: CollectionAttrs,
    ) -> Result<CollectionView, CollectionsError> {
        let collections = self.clone();
        let p_owned = p.clone();
        let id = self
            .db
            .write_txn_with(move |txn| {
                Box::pin(async move { collections.create_in(txn, &p_owned, attrs).await })
            })
            .await?;
        self.get(p, id).await?.ok_or(CollectionsError::NotFound)
    }

    /// [`Collections::create`] inside the caller's transaction, returning the
    /// new collection's id.
    pub async fn create_in(
        &self,
        txn: &DatabaseTransaction,
        p: &Principal,
        attrs: CollectionAttrs,
    ) -> Result<Uuid, CollectionsError> {
        if attrs.visibility.as_deref() == Some("shared") && !p.is_admin() {
            return Err(CollectionsError::Unauthorized);
        }
        let now = UtcSeconds::new(self.clock.now());
        let mut row = collections::Model {
            id: DbUuid(Uuid::new_v4()),
            name: String::new(),
            description: None,
            r#type: "manual".to_owned(),
            poster_path: None,
            sort_order: "position".to_owned(),
            smart_rules: None,
            visibility: "private".to_owned(),
            is_system: false,
            position: 0,
            user_id: DbUuid(p.user_id),
            inserted_at: now,
            updated_at: now,
            pinned_position: None,
            sidebar_icon: None,
            exclusive: false,
        };
        changeset(&mut row, &attrs, true)?;
        let saved = row.into_active_model().reset_all().insert(txn).await?;
        Ok(saved.id.0)
    }

    /// The viewer's own collection `id`, editable: someone else's (even
    /// shared) is `Unauthorized`, a system one `SystemCollection`.
    pub(crate) async fn owned(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<collections::Model, CollectionsError> {
        self.owned_on(self.db.conn(), p, id).await
    }

    pub(crate) async fn owned_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        p: &Principal,
        id: Uuid,
    ) -> Result<collections::Model, CollectionsError> {
        let row = self
            .visible_on(conn, p, id)
            .await?
            .ok_or(CollectionsError::NotFound)?;
        if row.user_id.0 != p.user_id {
            return Err(CollectionsError::Unauthorized);
        }
        if row.is_system {
            return Err(CollectionsError::SystemCollection);
        }
        Ok(row)
    }

    /// `update_collection/3`: only the owner, never a system collection,
    /// and only an admin may make one shared.
    pub async fn update(
        &self,
        p: &Principal,
        id: Uuid,
        attrs: CollectionAttrs,
    ) -> Result<CollectionView, CollectionsError> {
        let collections = self.clone();
        let p_owned = p.clone();
        self.db
            .write_txn_with(move |txn| {
                Box::pin(async move { collections.update_in(txn, &p_owned, id, attrs).await })
            })
            .await?;
        self.get(p, id).await?.ok_or(CollectionsError::NotFound)
    }

    /// [`Collections::update`] inside the caller's transaction.
    pub async fn update_in(
        &self,
        txn: &DatabaseTransaction,
        p: &Principal,
        id: Uuid,
        attrs: CollectionAttrs,
    ) -> Result<(), CollectionsError> {
        let row = self.owned_on(txn, p, id).await?;
        self.update_row_on(txn, p, row, &attrs).await?;
        Ok(())
    }

    pub(crate) async fn update_row(
        &self,
        p: &Principal,
        row: collections::Model,
        attrs: &CollectionAttrs,
    ) -> Result<CollectionView, CollectionsError> {
        let saved = self.update_row_on(self.db.conn(), p, row, attrs).await?;
        self.view(p, saved).await
    }

    pub(crate) async fn update_row_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        p: &Principal,
        row: collections::Model,
        attrs: &CollectionAttrs,
    ) -> Result<collections::Model, CollectionsError> {
        if attrs.visibility.as_deref() == Some("shared") && !p.is_admin() {
            return Err(CollectionsError::Unauthorized);
        }
        let mut next = row.clone();
        changeset(&mut next, attrs, false)?;
        if next == row {
            return Ok(row);
        }
        next.updated_at = UtcSeconds::new(self.clock.now());
        let mut active = row.into_active_model();
        active.name = Set(next.name);
        active.description = Set(next.description);
        active.r#type = Set(next.r#type);
        active.sort_order = Set(next.sort_order);
        active.smart_rules = Set(next.smart_rules);
        active.visibility = Set(next.visibility);
        active.position = Set(next.position);
        active.pinned_position = Set(next.pinned_position);
        active.sidebar_icon = Set(next.sidebar_icon);
        active.exclusive = Set(next.exclusive);
        active.updated_at = Set(next.updated_at);
        Ok(active.update(conn).await?)
    }

    /// `delete_collection/2`: only the owner, never a system collection.
    /// Its items go with it (`ON DELETE CASCADE`).
    pub async fn delete(&self, p: &Principal, id: Uuid) -> Result<(), CollectionsError> {
        let row = self.owned(p, id).await?;
        collections::Entity::delete_by_id(row.id)
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// `add_preset/2`: a private smart collection stamped from the catalog.
    pub async fn add_preset(
        &self,
        p: &Principal,
        key: &str,
    ) -> Result<CollectionView, CollectionsError> {
        let preset = presets::get(key).ok_or(CollectionsError::UnknownPreset)?;
        self.create(
            p,
            CollectionAttrs {
                name: Some(preset.name.to_owned()),
                description: Some(Some(preset.description.to_owned())),
                kind: Some("smart".to_owned()),
                visibility: Some("private".to_owned()),
                sidebar_icon: Some(Some(preset.icon.to_owned())),
                smart_rules: Some(Some(preset.rules.to_string())),
                ..CollectionAttrs::default()
            },
        )
        .await
    }

    /// A manual collection the viewer owns, for item edits.
    async fn owned_manual(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<collections::Model, CollectionsError> {
        self.owned_manual_on(self.db.conn(), p, id).await
    }

    async fn owned_manual_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        p: &Principal,
        id: Uuid,
    ) -> Result<collections::Model, CollectionsError> {
        let row = self
            .visible_on(conn, p, id)
            .await?
            .ok_or(CollectionsError::NotFound)?;
        if row.user_id.0 != p.user_id {
            return Err(CollectionsError::Unauthorized);
        }
        if row.r#type == "smart" {
            return Err(CollectionsError::SmartCollection);
        }
        Ok(row)
    }

    /// `add_items/2`: appends the ids in order after the last position,
    /// skipping ones already there; every id must name an existing item
    /// (`MissingItems` otherwise). Returns how many were added.
    pub async fn add_items(
        &self,
        p: &Principal,
        id: Uuid,
        media_item_ids: &[Uuid],
    ) -> Result<u64, CollectionsError> {
        let collections = self.clone();
        let p_owned = p.clone();
        let ids = media_item_ids.to_vec();
        self.db
            .write_txn_with(move |txn| {
                Box::pin(async move { collections.add_items_in(txn, &p_owned, id, &ids).await })
            })
            .await
    }

    /// [`Collections::add_items`] inside the caller's transaction.
    pub async fn add_items_in(
        &self,
        txn: &DatabaseTransaction,
        p: &Principal,
        id: Uuid,
        media_item_ids: &[Uuid],
    ) -> Result<u64, CollectionsError> {
        let row = self.owned_manual_on(txn, p, id).await?;
        let mut wanted: Vec<Uuid> = Vec::new();
        for item in media_item_ids {
            if !wanted.contains(item) {
                wanted.push(*item);
            }
        }
        let found = self
            .library
            .filter_item_ids_in(
                txn,
                None,
                &ItemQuery::new(ItemPredicate::In(
                    ItemField::Id,
                    wanted.iter().map(|u| FilterValue::Uuid(*u)).collect(),
                )),
            )
            .await?;
        if found.len() != wanted.len() {
            return Err(CollectionsError::MissingItems);
        }
        let now = UtcSeconds::new(self.clock.now());
        let collection = row.id;
        let existing: HashSet<Uuid> = collection_items::Entity::find()
            .select_only()
            .column(collection_items::Column::MediaItemId)
            .filter(collection_items::Column::CollectionId.eq(collection))
            .into_tuple::<DbUuid>()
            .all(txn)
            .await?
            .into_iter()
            .map(|u| u.0)
            .collect();
        let last: Option<i32> = collection_items::Entity::find()
            .select_only()
            .column(collection_items::Column::Position)
            .filter(collection_items::Column::CollectionId.eq(collection))
            .order_by_desc(collection_items::Column::Position)
            .limit(1)
            .into_tuple()
            .one(txn)
            .await?;
        // `Enum.with_index(max + 1)`: a skipped duplicate still
        // takes its position number.
        let start = last.unwrap_or(-1) + 1;
        let mut seen = existing;
        let mut added = 0u64;
        for (offset, item) in media_item_ids.iter().copied().enumerate() {
            if !seen.insert(item) {
                continue;
            }
            collection_items::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                collection_id: Set(collection),
                media_item_id: Set(DbUuid(item)),
                position: Set(start + i32::try_from(offset).unwrap_or(i32::MAX)),
                inserted_at: Set(now),
            }
            .insert(txn)
            .await?;
            added += 1;
        }
        Ok(added)
    }

    /// `Collections.add_item/2` for an internal system add
    /// (`ImportLists.maybe_add_to_target_collection/2`): append
    /// `media_item_id` to manual collection `collection_id` at the end,
    /// skipping an id already there, a smart collection and an unknown one.
    /// Returns whether a row was added. No viewer check: the caller runs as
    /// the system, as Elixir's import lists do.
    pub async fn append_item(
        &self,
        collection_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<bool, CollectionsError> {
        let Some(row) = collections::Entity::find_by_id(DbUuid(collection_id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(false);
        };
        if row.r#type != "manual" {
            return Ok(false);
        }
        let existing = collection_items::Entity::find()
            .filter(collection_items::Column::CollectionId.eq(DbUuid(collection_id)))
            .filter(collection_items::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .one(self.db.conn())
            .await?;
        if existing.is_some() {
            return Ok(false);
        }
        let last: Option<i32> = collection_items::Entity::find()
            .select_only()
            .column(collection_items::Column::Position)
            .filter(collection_items::Column::CollectionId.eq(DbUuid(collection_id)))
            .order_by_desc(collection_items::Column::Position)
            .limit(1)
            .into_tuple()
            .one(self.db.conn())
            .await?;
        let position = last.unwrap_or(-1).saturating_add(1);
        collection_items::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            collection_id: Set(DbUuid(collection_id)),
            media_item_id: Set(DbUuid(media_item_id)),
            position: Set(position),
            inserted_at: Set(UtcSeconds::new(self.clock.now())),
        }
        .insert(self.db.conn())
        .await?;
        Ok(true)
    }

    /// `remove_item/2`: `ItemNotFound` when the item is not in it.
    pub async fn remove_item(
        &self,
        p: &Principal,
        id: Uuid,
        media_item_id: Uuid,
    ) -> Result<(), CollectionsError> {
        let collections = self.clone();
        let p_owned = p.clone();
        self.db
            .write_txn_with(move |txn| {
                Box::pin(async move {
                    collections
                        .remove_item_in(txn, &p_owned, id, media_item_id)
                        .await
                })
            })
            .await
    }

    /// [`Collections::remove_item`] inside the caller's transaction.
    pub async fn remove_item_in(
        &self,
        txn: &DatabaseTransaction,
        p: &Principal,
        id: Uuid,
        media_item_id: Uuid,
    ) -> Result<(), CollectionsError> {
        let row = self.owned_manual_on(txn, p, id).await?;
        let result = collection_items::Entity::delete_many()
            .filter(collection_items::Column::CollectionId.eq(row.id))
            .filter(collection_items::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .exec(txn)
            .await?;
        if result.rows_affected == 0 {
            return Err(CollectionsError::ItemNotFound);
        }
        Ok(())
    }

    /// Removes several items at once and answers how many were in the
    /// collection; the others are ignored. Elixir removes one at a time.
    pub async fn remove_items(
        &self,
        p: &Principal,
        id: Uuid,
        media_item_ids: &[Uuid],
    ) -> Result<u64, CollectionsError> {
        let collections = self.clone();
        let p_owned = p.clone();
        let ids: Vec<DbUuid> = media_item_ids.iter().copied().map(DbUuid).collect();
        self.db
            .write_txn_with(move |txn| {
                Box::pin(async move {
                    let row = collections.owned_manual_on(txn, &p_owned, id).await?;
                    let mut removed = 0;
                    for chunk in ids.chunks(500) {
                        removed += collection_items::Entity::delete_many()
                            .filter(collection_items::Column::CollectionId.eq(row.id))
                            .filter(collection_items::Column::MediaItemId.is_in(chunk.to_vec()))
                            .exec(txn)
                            .await?
                            .rows_affected;
                    }
                    Ok(removed)
                })
            })
            .await
    }

    /// `reorder_items/2`: each id's position becomes its index.
    pub async fn reorder(
        &self,
        p: &Principal,
        id: Uuid,
        media_item_ids: &[Uuid],
    ) -> Result<(), CollectionsError> {
        let row = self.owned_manual(p, id).await?;
        let ids = media_item_ids.to_vec();
        let collection = row.id;
        self.db
            .write_txn(move |txn| {
                Box::pin(async move {
                    for (position, item) in ids.into_iter().enumerate() {
                        collection_items::Entity::update_many()
                            .col_expr(
                                collection_items::Column::Position,
                                sea_orm::sea_query::Expr::value(
                                    i32::try_from(position).unwrap_or(i32::MAX),
                                ),
                            )
                            .filter(collection_items::Column::CollectionId.eq(collection))
                            .filter(collection_items::Column::MediaItemId.eq(DbUuid(item)))
                            .exec(txn)
                            .await?;
                    }
                    Ok(())
                })
            })
            .await?;
        Ok(())
    }

    /// `collections_for_item/2`: the viewer's own and shared manual
    /// collections holding the item, by name.
    pub async fn collections_for_item(
        &self,
        p: &Principal,
        media_item_id: Uuid,
    ) -> Result<Vec<CollectionView>, CollectionsError> {
        let ids: Vec<DbUuid> = collection_items::Entity::find()
            .select_only()
            .column(collection_items::Column::CollectionId)
            .filter(collection_items::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let rows = collections::Entity::find()
            .filter(collections::Column::Id.is_in(ids))
            .filter(visible_to(p))
            .order_by_asc(collections::Column::Name)
            .all(self.db.conn())
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(self.view(p, row).await?);
        }
        Ok(out)
    }
}
