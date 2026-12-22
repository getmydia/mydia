//! Unrestricted reads of TV shows, their episodes and the version files
//! that cover each episode, for automation that works on the whole library
//! (the `collections` slice's Smart Space, Elixir `SmartSpace.Loader`).

use std::collections::{HashMap, HashSet};

use mydia_db::types::DbUuid;
use sea_orm::sea_query::Query;
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _,
};
use uuid::Uuid;

use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::files::versions;
use crate::{Library, LibraryError};

/// Ids per statement, below every backend's bind limit.
const CHUNK: usize = 500;

/// Which TV shows [`Library::tv_shows`] lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShowFilter {
    All,
    Only(Vec<Uuid>),
    Except(Vec<Uuid>),
}

/// A version file (untrashed, not an extra) and every episode it covers:
/// its `episode_id` plus its `media_file_episodes` links, sorted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoveringFile {
    pub id: Uuid,
    pub size: Option<i64>,
    pub episode_ids: Vec<Uuid>,
}

impl Library {
    /// `(id, title)` of TV shows by title then id.
    pub async fn tv_shows(&self, filter: &ShowFilter) -> Result<Vec<(Uuid, String)>, LibraryError> {
        let mut q = media_items::Entity::find()
            .select_only()
            .column(media_items::Column::Id)
            .column(media_items::Column::Title)
            .filter(media_items::Column::Type.eq("tv_show"))
            .order_by_asc(media_items::Column::Title)
            .order_by_asc(media_items::Column::Id);
        match filter {
            ShowFilter::All => {}
            ShowFilter::Only(ids) if ids.is_empty() => return Ok(Vec::new()),
            ShowFilter::Only(ids) => {
                q = q.filter(media_items::Column::Id.is_in(ids.iter().copied().map(DbUuid)));
            }
            ShowFilter::Except(ids) if ids.is_empty() => {}
            ShowFilter::Except(ids) => {
                q = q.filter(media_items::Column::Id.is_not_in(ids.iter().copied().map(DbUuid)));
            }
        }
        let rows: Vec<(DbUuid, String)> = q.into_tuple().all(self.db.conn()).await?;
        Ok(rows.into_iter().map(|(id, t)| (id.0, t)).collect())
    }

    /// Every episode row of `shows`, by season, number and id, grouped by
    /// show.
    pub async fn show_episodes(
        &self,
        shows: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<episodes::Model>>, LibraryError> {
        let mut out: HashMap<Uuid, Vec<episodes::Model>> = HashMap::new();
        for chunk in shows.chunks(CHUNK) {
            let rows = episodes::Entity::find()
                .filter(episodes::Column::MediaItemId.is_in(chunk.iter().copied().map(DbUuid)))
                .order_by_asc(episodes::Column::SeasonNumber)
                .order_by_asc(episodes::Column::EpisodeNumber)
                .order_by_asc(episodes::Column::Id)
                .all(self.db.conn())
                .await?;
            for e in rows {
                out.entry(e.media_item_id.0).or_default().push(e);
            }
        }
        Ok(out)
    }

    /// The untrashed files of `item`: its own and those of its episodes.
    pub async fn file_ids_of(&self, item: Uuid) -> Result<Vec<Uuid>, LibraryError> {
        let episodes = Query::select()
            .column(episodes::Column::Id)
            .from(episodes::Entity)
            .and_where(episodes::Column::MediaItemId.eq(DbUuid(item)))
            .to_owned();
        let linked = Query::select()
            .column(media_file_episodes::Column::MediaFileId)
            .from(media_file_episodes::Entity)
            .and_where(media_file_episodes::Column::EpisodeId.in_subquery(episodes.clone()))
            .to_owned();
        let ids: Vec<DbUuid> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::Id)
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(
                Condition::any()
                    .add(media_files::Column::MediaItemId.eq(DbUuid(item)))
                    .add(media_files::Column::EpisodeId.in_subquery(episodes))
                    .add(media_files::Column::Id.in_subquery(linked)),
            )
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(ids.into_iter().map(|id| id.0).collect())
    }

    /// For each of `episode_ids`, the version files covering it (by
    /// `episode_id` or a `media_file_episodes` link), by insertion time then
    /// id. Each file lists every episode it covers, inside or outside
    /// `episode_ids`.
    pub async fn covering_files(
        &self,
        episode_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<CoveringFile>>, LibraryError> {
        let mut file_ids: HashSet<DbUuid> = HashSet::new();
        for chunk in episode_ids.chunks(CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let direct: Vec<DbUuid> = versions()
                .select_only()
                .column(media_files::Column::Id)
                .filter(media_files::Column::EpisodeId.is_in(keys.clone()))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            let linked: Vec<DbUuid> = media_file_episodes::Entity::find()
                .select_only()
                .column(media_file_episodes::Column::MediaFileId)
                .filter(media_file_episodes::Column::EpisodeId.is_in(keys))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            file_ids.extend(direct);
            file_ids.extend(linked);
        }
        let file_ids: Vec<DbUuid> = file_ids.into_iter().collect();
        let mut files = Vec::new();
        let mut links: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for chunk in file_ids.chunks(CHUNK) {
            files.extend(
                versions()
                    .filter(media_files::Column::Id.is_in(chunk.to_vec()))
                    .all(self.db.conn())
                    .await?,
            );
            let rows: Vec<(DbUuid, DbUuid)> = media_file_episodes::Entity::find()
                .select_only()
                .column(media_file_episodes::Column::MediaFileId)
                .column(media_file_episodes::Column::EpisodeId)
                .filter(media_file_episodes::Column::MediaFileId.is_in(chunk.to_vec()))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            for (file, episode) in rows {
                links.entry(file.0).or_default().push(episode.0);
            }
        }
        files.sort_by(|a, b| {
            (a.inserted_at.get(), a.id.0.to_string())
                .cmp(&(b.inserted_at.get(), b.id.0.to_string()))
        });
        let mut out: HashMap<Uuid, Vec<CoveringFile>> = HashMap::new();
        for f in files {
            let mut covered: Vec<Uuid> = f.episode_id.map(|e| e.0).into_iter().collect();
            covered.extend(links.remove(&f.id.0).unwrap_or_default());
            covered.sort_by_key(Uuid::to_string);
            covered.dedup();
            let file = CoveringFile {
                id: f.id.0,
                size: f.size,
                episode_ids: covered.clone(),
            };
            for episode in covered {
                out.entry(episode).or_default().push(file.clone());
            }
        }
        Ok(out)
    }
}
