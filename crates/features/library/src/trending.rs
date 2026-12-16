//! `Mydia.Media.TrendingInLibrary`: the titles a user owns and has not
//! finished, ranked by TMDB trending, then TMDB popular. The lists come
//! from the [`CuratedLists`] hook (`metadata`).
//!
//! The walk goes through `trending` pages 1..3, then `popular` pages 1..5,
//! each list stopping at its own `total_pages`. A title's rank is its
//! position among the distinct TMDB ids fetched so far, so a title already
//! seen on `trending` keeps that rank on `popular`. The walk halts once
//! `limit` owned, unwatched titles are found. A fetch error before any page
//! succeeded fails the call; after that it ends the walk.

use std::collections::{HashMap, HashSet};

use mydia_core::auth::Principal;
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QuerySelect as _,
    QueryTrait as _,
};
use uuid::Uuid;

use crate::entities::{episodes, media_files, media_items};
use crate::hooks::{CuratedListKind, CuratedLists, ItemKey};
use crate::watch::{self, EpisodeRef};
use crate::{Library, LibraryError, scope};

/// `@plan`: each list and how many of its pages to walk.
const PLAN: [(CuratedListKind, u32); 2] = [
    (CuratedListKind::Trending, 3),
    (CuratedListKind::Popular, 5),
];

/// Why the ranking failed.
#[derive(Debug, thiserror::Error)]
pub enum TrendingError {
    /// The first page could not be fetched (or no hook provides the lists).
    #[error("curated lists unavailable: {0}")]
    Unavailable(String),
    #[error(transparent)]
    Library(#[from] LibraryError),
}

impl Library {
    /// `TrendingInLibrary.list/4`: `(item, rank)` in rank order, at most
    /// `limit`. `kind` is `movie` or `tv_show`.
    pub async fn trending_in_library(
        &self,
        p: &Principal,
        kind: &str,
        limit: usize,
        lists: Option<&dyn CuratedLists>,
    ) -> Result<Vec<(media_items::Model, i64)>, TrendingError> {
        let Some(lists) = lists else {
            return Err(TrendingError::Unavailable("no metadata provider".into()));
        };
        let mut seen: HashSet<i64> = HashSet::new();
        let mut matches: Vec<(media_items::Model, i64)> = Vec::new();
        let mut fetched_any = false;
        'walk: for (list, pages) in PLAN {
            for page in 1..=pages {
                if matches.len() >= limit {
                    break 'walk;
                }
                let fetched = match lists.page(list, kind, page).await {
                    Ok(fetched) => fetched,
                    Err(reason) if !fetched_any => return Err(TrendingError::Unavailable(reason)),
                    Err(_) => break 'walk,
                };
                fetched_any = true;
                let mut new_ids: Vec<i64> = Vec::new();
                for id in fetched.tmdb_ids {
                    if !seen.contains(&id) && !new_ids.contains(&id) {
                        new_ids.push(id);
                    }
                }
                let first_rank = i64::try_from(seen.len()).unwrap_or(i64::MAX) + 1;
                let ranks: HashMap<i64, i64> = new_ids
                    .iter()
                    .zip(first_rank..)
                    .map(|(id, rank)| (*id, rank))
                    .collect();
                seen.extend(new_ids.iter().copied());
                let mut owned = self.owned_unwatched(p, kind, &new_ids).await?;
                owned.sort_by_key(|m| m.tmdb_id.map_or(i64::MAX, |id| ranks[&i64::from(id)]));
                matches.extend(owned.into_iter().filter_map(|m| {
                    let rank = *ranks.get(&i64::from(m.tmdb_id?))?;
                    Some((m, rank))
                }));
                if page >= fetched.total_pages.unwrap_or(page) {
                    break;
                }
            }
        }
        matches.truncate(limit);
        Ok(matches)
    }

    /// The items of `kind` with one of `tmdb_ids` that `p` may see, that own
    /// a file, and that `p` has not finished.
    async fn owned_unwatched(
        &self,
        p: &Principal,
        kind: &str,
        tmdb_ids: &[i64],
    ) -> Result<Vec<media_items::Model>, LibraryError> {
        let ids: Vec<i32> = tmdb_ids
            .iter()
            .filter_map(|id| i32::try_from(*id).ok())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let owners = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::MediaItemId)
            .filter(media_files::Column::MediaItemId.is_not_null())
            .into_query();
        let file_episodes = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::EpisodeId)
            .filter(media_files::Column::EpisodeId.is_not_null())
            .into_query();
        let shows = episodes::Entity::find()
            .select_only()
            .column(episodes::Column::MediaItemId)
            .filter(episodes::Column::Id.in_subquery(file_episodes))
            .into_query();
        let items = scope::restrict(media_items::Entity::find(), p)
            .filter(media_items::Column::Type.eq(kind))
            .filter(media_items::Column::TmdbId.is_in(ids))
            .filter(
                Condition::any()
                    .add(media_items::Column::Id.in_subquery(owners))
                    .add(media_items::Column::Id.in_subquery(shows)),
            )
            .all(self.db.conn())
            .await?;
        if items.is_empty() {
            return Ok(items);
        }
        if kind == "tv_show" {
            let show_ids: Vec<Uuid> = items.iter().map(|m| m.id.0).collect();
            let bundles = self.show_bundles(&show_ids).await?;
            let keys: Vec<ItemKey> = bundles
                .values()
                .flat_map(|b| b.episodes.iter().map(|e| ItemKey::Episode(e.id)))
                .collect();
            let progress = self.trending_progress(p, &keys).await?;
            Ok(items
                .into_iter()
                .filter(|m| {
                    let Some(bundle) = bundles.get(&m.id.0) else {
                        return true;
                    };
                    let eps: Vec<EpisodeRef> = bundle.episodes.clone();
                    let by_episode: HashMap<Uuid, _> = eps
                        .iter()
                        .filter_map(|e| {
                            progress
                                .get(&ItemKey::Episode(e.id))
                                .map(|p| (e.id, p.clone()))
                        })
                        .collect();
                    !watch::from_episodes(&eps, &bundle.with_files, &by_episode).watched
                })
                .collect())
        } else {
            let keys: Vec<ItemKey> = items.iter().map(|m| ItemKey::Movie(m.id.0)).collect();
            let progress = self.trending_progress(p, &keys).await?;
            Ok(items
                .into_iter()
                .filter(|m| {
                    !progress
                        .get(&ItemKey::Movie(m.id.0))
                        .is_some_and(|row| row.watched)
                })
                .collect())
        }
    }

    async fn trending_progress(
        &self,
        p: &Principal,
        keys: &[ItemKey],
    ) -> Result<HashMap<ItemKey, crate::hooks::ProgressData>, LibraryError> {
        match &self.watch {
            Some(watch) if !keys.is_empty() => watch
                .progress(p, keys)
                .await
                .map_err(LibraryError::WatchState),
            _ => Ok(HashMap::new()),
        }
    }
}
