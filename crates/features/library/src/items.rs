//! Reads other slices need to turn item ids they hold (a collection's
//! members) into what a principal may see: ids and rows in the order given,
//! content arrival times and poster paths. Everything is restricted through
//! [`scope`], so a hidden item never leaves the library.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use mydia_core::auth::Principal;
use mydia_db::types::DbUuid;
use sea_orm::{
    ColumnTrait as _, ConnectionTrait, DatabaseTransaction, EntityTrait as _, QueryFilter as _,
    QuerySelect as _,
};
use uuid::Uuid;

use crate::detail::{Meta, effective_poster};
use crate::entities::media_items;
use crate::legacy::image_url_opt;
use crate::{Library, LibraryError, listing, scope};

/// Ids per statement, below every backend's bind limit.
const CHUNK: usize = 500;

/// `ImageUrl.poster_url/1` (`w500`) of a poster path from
/// [`Library::poster_paths`] or a search hit; `None` for an empty path.
pub fn poster_url(path: &str) -> Option<String> {
    image_url_opt(Some(path), "w500")
}

impl Library {
    /// Of `ids`, those `p` may see, in the order given (a repeated id keeps
    /// its first place).
    pub async fn visible_item_ids(
        &self,
        p: &Principal,
        ids: &[Uuid],
    ) -> Result<Vec<Uuid>, LibraryError> {
        self.visible_item_ids_on(self.db.conn(), p, ids).await
    }

    /// [`Library::visible_item_ids`] inside the caller's transaction.
    pub async fn visible_item_ids_in(
        &self,
        txn: &DatabaseTransaction,
        p: &Principal,
        ids: &[Uuid],
    ) -> Result<Vec<Uuid>, LibraryError> {
        self.visible_item_ids_on(txn, p, ids).await
    }

    async fn visible_item_ids_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        p: &Principal,
        ids: &[Uuid],
    ) -> Result<Vec<Uuid>, LibraryError> {
        let mut found = HashSet::new();
        for chunk in ids.chunks(CHUNK) {
            let rows: Vec<DbUuid> = scope::restrict(media_items::Entity::find(), p)
                .select_only()
                .column(media_items::Column::Id)
                .filter(media_items::Column::Id.is_in(chunk.iter().map(|i| DbUuid(*i))))
                .into_tuple()
                .all(conn)
                .await?;
            found.extend(rows.into_iter().map(|id| id.0));
        }
        Ok(ids.iter().copied().filter(|id| found.remove(id)).collect())
    }

    /// The rows of [`Library::visible_item_ids`], in the same order.
    pub async fn visible_items(
        &self,
        p: &Principal,
        ids: &[Uuid],
    ) -> Result<Vec<media_items::Model>, LibraryError> {
        let mut rows = HashMap::new();
        for chunk in ids.chunks(CHUNK) {
            let found = scope::restrict(media_items::Entity::find(), p)
                .filter(media_items::Column::Id.is_in(chunk.iter().map(|i| DbUuid(*i))))
                .all(self.db.conn())
                .await?;
            rows.extend(found.into_iter().map(|m| (m.id.0, m)));
        }
        Ok(ids.iter().filter_map(|id| rows.remove(id)).collect())
    }

    /// When each of `ids` last received content (`RecentlyAdded.added_at_map/1`);
    /// an item without a file is absent.
    pub async fn added_at(
        &self,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, DateTime<Utc>>, LibraryError> {
        listing::query::added_at(&self.db, ids).await
    }

    /// The effective poster path (`Posters.effective_path/1`: the override,
    /// else the metadata's) of each of `ids` that has one. Not restricted:
    /// pass ids from [`Library::visible_item_ids`].
    pub async fn poster_paths(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, LibraryError> {
        let mut out = HashMap::new();
        for chunk in ids.chunks(CHUNK) {
            let rows = media_items::Entity::find()
                .filter(media_items::Column::Id.is_in(chunk.iter().map(|i| DbUuid(*i))))
                .all(self.db.conn())
                .await?;
            for row in rows {
                let meta = Meta::parse(row.metadata.as_deref());
                if let Some(path) = effective_poster(&row, &meta) {
                    out.insert(row.id.0, path);
                }
            }
        }
        Ok(out)
    }
}
