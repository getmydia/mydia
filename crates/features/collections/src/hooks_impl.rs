//! The library hooks this slice implements: [`FavoriteState`] (the
//! `isFavorite` field of movies and shows) and [`SearchExtras`] (the
//! `COLLECTION` section of `search`).

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use mydia_core::auth::Principal;
use mydia_db::types::DbUuid;
use mydia_library::hooks::{EpisodeKeeps, FavoriteState, SearchExtras};
use mydia_library::search::{
    Normalized, SearchKind, SearchResult, SearchSection, contains_expr, rank_expr,
};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, PaginatorTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _,
};
use uuid::Uuid;

use crate::entities::collections;
use crate::service::{Collections, visible_to};
use crate::smart_space::Target;

/// Registers in `Services` as both hooks.
pub(crate) struct Hooks(pub(crate) Collections);

#[async_trait]
impl FavoriteState for Hooks {
    async fn is_favorite(
        &self,
        user: &Principal,
        media_item_ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, String> {
        self.0
            .favorited(user, media_item_ids)
            .await
            .map_err(|e| e.to_string())
    }

    /// `Deletion.in_use?/2`'s collection query.
    async fn in_other_users_collection(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<bool, String> {
        self.0
            .referenced_by_other_users(user_id, media_item_id)
            .await
            .map_err(|e| e.to_string())
    }
}

#[async_trait]
impl EpisodeKeeps for Hooks {
    async fn carry_to_seasons(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        media_item_id: Uuid,
    ) -> Result<usize, String> {
        self.0
            .carry_episode_keeps_to_seasons_on(txn, media_item_id)
            .await
            .map_err(|e| e.to_string())
    }

    async fn keep_restored_episode(
        &self,
        media_item_id: Uuid,
        episode_id: Uuid,
    ) -> Result<(), String> {
        self.0
            .keep(Target::Episode(media_item_id, episode_id), None)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

#[async_trait]
impl SearchExtras for Hooks {
    async fn collections(
        &self,
        user: &Principal,
        query: &Normalized,
        limit: u64,
    ) -> Result<Option<SearchSection>, String> {
        self.0
            .search_section(user, query, limit)
            .await
            .map_err(|e| e.to_string())
    }
}

impl Collections {
    /// `LibrarySearch.build_section(:collection, ...)`: the viewer's own and
    /// shared collections whose name holds every token, best rank first,
    /// then by name.
    async fn search_section(
        &self,
        p: &Principal,
        n: &Normalized,
        limit: u64,
    ) -> Result<Option<SearchSection>, crate::CollectionsError> {
        let conn = self.db.conn();
        let backend = self.db.backend();
        let name = r#""collections"."name""#;
        let mut base = collections::Entity::find().filter(visible_to(p));
        for token in &n.tokens {
            base = base.filter(contains_expr(backend, name, token));
        }
        let total_count = base.clone().count(conn).await?;
        if total_count == 0 {
            return Ok(None);
        }
        let ranked: Vec<(DbUuid, i32)> = base
            .select_only()
            .column(collections::Column::Id)
            .column_as(rank_expr(backend, name, n), "rank")
            .order_by_desc(Expr::cust("rank"))
            .order_by_asc(collections::Column::Name)
            .limit(limit)
            .into_tuple()
            .all(conn)
            .await?;
        let mut rows: HashMap<Uuid, collections::Model> = collections::Entity::find()
            .filter(collections::Column::Id.is_in(ranked.iter().map(|(id, _)| *id)))
            .all(conn)
            .await?
            .into_iter()
            .map(|c| (c.id.0, c))
            .collect();
        let mut results = Vec::with_capacity(ranked.len());
        for (id, rank) in ranked {
            let Some(row) = rows.remove(&id.0) else {
                continue;
            };
            // `collections.poster_path` is never written, so the poster is
            // the first visible item's, as on every other collection surface.
            let stored = row.poster_path.clone().filter(|p| !p.is_empty());
            let title = row.name.clone();
            let view = self.view(p, row).await?;
            results.push(SearchResult {
                id: id.0,
                kind: SearchKind::Collection,
                title,
                year: None,
                score: f64::from(rank),
                subtitle: Some(match view.item_count {
                    1 => "1 item".to_owned(),
                    count => format!("{count} items"),
                }),
                season_number: None,
                episode_number: None,
                parent_id: None,
                poster_path: stored.or_else(|| view.poster_paths.first().cloned()),
                backdrop_path: None,
                still_path: None,
                tmdb_id: None,
                tvdb_id: None,
                imdb_id: None,
            });
        }
        Ok(Some(SearchSection {
            kind: SearchKind::Collection,
            results,
            total_count,
        }))
    }
}
