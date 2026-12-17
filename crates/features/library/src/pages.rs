//! Keyset pages of media items for the plugin `media_item` and
//! `library_item` data-list namespaces (`Media.list_items_page/2` and
//! `Media.list_library_items_page/2`).

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use mydia_core::auth::Principal;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, JoinType, QueryFilter as _, QueryOrder as _,
    QuerySelect as _,
};
use serde_json::Value;
use uuid::Uuid;

use crate::detail::{Meta, effective_poster, genres};
use crate::entities::{episodes, media_files, media_items};
use crate::{Library, LibraryError, scope};

/// One row of the `media_item` data-list namespace (`project_media_item/1`).
#[derive(Debug, Clone, PartialEq)]
pub struct MediaItemPageRow {
    pub id: Uuid,
    pub item_type: String,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub runtime: Option<i64>,
    pub genres: Vec<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub rating: Option<f64>,
    pub updated_at: DateTime<Utc>,
}

/// One row of the `library_item` data-list namespace: the item plus whether
/// the library owns a file for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryItemPageRow {
    pub id: Uuid,
    pub item_type: String,
    pub title: String,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub owned: bool,
    pub updated_at: DateTime<Utc>,
}

impl Library {
    /// One keyset page of media items ordered by `(updated_at, id)`, with the
    /// viewer's content restrictions when a principal is given
    /// (`Media.list_items_page/2`): rows updated at or after `updated_since`,
    /// strictly after `after`.
    pub async fn list_items_page(
        &self,
        p: Option<&Principal>,
        after: Option<(DateTime<Utc>, Uuid)>,
        updated_since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<MediaItemPageRow>, LibraryError> {
        let mut query = media_items::Entity::find();
        if let Some(p) = p {
            query = scope::restrict(query, p);
        }
        query = query
            .order_by_asc(media_items::Column::UpdatedAt)
            .order_by_asc(media_items::Column::Id);
        if let Some(since) = updated_since {
            query = query.filter(media_items::Column::UpdatedAt.gte(UtcSeconds::new(since)));
        }
        if let Some((ts, id)) = after {
            let ts = UtcSeconds::new(ts);
            query = query.filter(
                Condition::any()
                    .add(media_items::Column::UpdatedAt.gt(ts))
                    .add(
                        Condition::all()
                            .add(media_items::Column::UpdatedAt.eq(ts))
                            .add(media_items::Column::Id.gt(DbUuid(id))),
                    ),
            );
        }
        let limit = u64::try_from(limit).unwrap_or(u64::MAX);
        let rows = query.limit(limit).all(self.db.conn()).await?;
        Ok(rows
            .into_iter()
            .map(|item| {
                let meta = Meta::parse(item.metadata.as_deref());
                let poster_path = effective_poster(&item, &meta);
                MediaItemPageRow {
                    updated_at: item.updated_at.get(),
                    id: item.id.0,
                    item_type: item.r#type,
                    title: item.title,
                    original_title: item.original_title,
                    year: item.year,
                    tmdb_id: item.tmdb_id,
                    tvdb_id: item.tvdb_id,
                    imdb_id: item.imdb_id.clone().or_else(|| meta.present("imdb_id")),
                    overview: meta.str("overview"),
                    tagline: meta.present("tagline"),
                    runtime: meta.0.get("runtime").and_then(Value::as_i64),
                    genres: genres(&meta),
                    poster_path,
                    backdrop_path: meta.present("backdrop_path"),
                    rating: meta.0.get("vote_average").and_then(Value::as_f64),
                }
            })
            .collect())
    }

    /// [`Library::list_items_page`] plus the ownership flag
    /// (`Media.list_library_items_page/2`): a movie is owned when it has an
    /// untrashed version file, a show when any episode has one.
    pub async fn list_library_items_page(
        &self,
        p: Option<&Principal>,
        after: Option<(DateTime<Utc>, Uuid)>,
        updated_since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<LibraryItemPageRow>, LibraryError> {
        let items = self.list_items_page(p, after, updated_since, limit).await?;
        let ids: Vec<Uuid> = items.iter().map(|item| item.id).collect();
        let owned = self.owned_media_item_ids(&ids).await?;
        Ok(items
            .into_iter()
            .map(|item| LibraryItemPageRow {
                id: item.id,
                item_type: item.item_type,
                title: item.title,
                year: item.year,
                tmdb_id: item.tmdb_id,
                tvdb_id: item.tvdb_id,
                imdb_id: item.imdb_id,
                owned: owned.contains(&item.id),
                updated_at: item.updated_at,
            })
            .collect())
    }

    /// `owned_media_item_ids/1`: untrashed non-extra files directly on the
    /// item or on one of its episodes.
    async fn owned_media_item_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, LibraryError> {
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let keys: Vec<DbUuid> = ids.iter().copied().map(DbUuid).collect();
        let direct: Vec<Option<DbUuid>> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::MediaItemId)
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(media_files::Column::ExtraKind.is_null())
            .filter(media_files::Column::MediaItemId.is_in(keys.clone()))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let via_episodes: Vec<DbUuid> = media_files::Entity::find()
            .select_only()
            .tbl_col_as(
                (episodes::Entity, episodes::Column::MediaItemId),
                "media_item_id",
            )
            .join(
                JoinType::InnerJoin,
                media_files::Entity::belongs_to(episodes::Entity)
                    .from(media_files::Column::EpisodeId)
                    .to(episodes::Column::Id)
                    .into(),
            )
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(media_files::Column::ExtraKind.is_null())
            .filter(episodes::Column::MediaItemId.is_in(keys))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(direct
            .into_iter()
            .flatten()
            .chain(via_episodes)
            .map(|id| id.0)
            .collect())
    }
}
