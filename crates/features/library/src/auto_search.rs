//! `Mydia.Media.partition_for_auto_search/1`: which selected media items
//! need an automatic release search, and how many do not.
//!
//! A movie needs a search when it has no untrashed version file and no
//! occupying download; its `monitored` flag is not part of the rule (a
//! `MovieSearch` in `specific` mode does not check it either). A TV show needs
//! a search when at least one of its episodes is monitored (both the episode
//! and the show), has aired (`air_date <= Date.utc_today`), has no untrashed
//! version file, and has no occupying download, excluding S00 specials unless
//! `:monitor_special_episodes` is set.
//!
//! The caller's restrictions decide which ids count: hidden or missing ids
//! are in neither the items nor the skipped count, matching Elixir's handling
//! of ids that no longer exist (its caller has already filtered by scope).

use std::collections::HashSet;

use mydia_core::auth::Principal;
use mydia_db::types::{DbDate, DbUuid};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use uuid::Uuid;

use crate::entities::{episodes, media_files};
use crate::files::versions;
use crate::{Library, LibraryError};

/// Bounded `IN` lists, under both backends' bind-parameter ceilings.
const ID_CHUNK: usize = 500;

// SIMPLIFIED(library): Elixir's `:mydia, :episode_monitor` option
// `monitor_special_episodes` defaults to false and is not exposed as a
// setting or environment variable; S00 specials are therefore always
// excluded here.
const MONITOR_SPECIAL_EPISODES: bool = false;

/// A media item that needs an automatic search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoSearchItem {
    pub id: Uuid,
    /// `movie` or `tv_show`.
    pub kind: String,
}

/// The result of partitioning selected ids: the items needing a search (in
/// Elixir's movie-then-show order) and how many existing visible items did
/// not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoSearchPartition {
    pub items: Vec<AutoSearchItem>,
    pub skipped: u64,
}

impl Library {
    /// `Media.partition_for_auto_search/1` restricted to what `p` may see.
    pub async fn partition_for_auto_search(
        &self,
        p: &Principal,
        ids: &[Uuid],
    ) -> Result<AutoSearchPartition, LibraryError> {
        let mut seen = HashSet::new();
        let ids: Vec<Uuid> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
        if ids.is_empty() {
            return Ok(AutoSearchPartition::default());
        }
        let rows = self.visible_items(p, &ids).await?;
        let existing = u64::try_from(rows.len()).unwrap_or(u64::MAX);
        let movie_ids: Vec<Uuid> = rows
            .iter()
            .filter(|item| item.r#type == "movie")
            .map(|item| item.id.0)
            .collect();
        let show_ids: Vec<Uuid> = rows
            .iter()
            .filter(|item| item.r#type == "tv_show" && item.monitored == Some(true))
            .map(|item| item.id.0)
            .collect();

        let mut items = self.movies_needing_search(&movie_ids).await?;
        items.extend(self.shows_needing_search(&show_ids).await?);
        let found = u64::try_from(items.len()).unwrap_or(u64::MAX);
        Ok(AutoSearchPartition {
            items,
            skipped: existing.saturating_sub(found),
        })
    }

    /// Movies with no version file and no occupying download.
    async fn movies_needing_search(
        &self,
        ids: &[Uuid],
    ) -> Result<Vec<AutoSearchItem>, LibraryError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let occupied = self.auto_search_in_flight_items(ids).await?;
        let mut with_files = HashSet::new();
        for chunk in ids.chunks(ID_CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let rows: Vec<Option<DbUuid>> = versions()
                .select_only()
                .column(media_files::Column::MediaItemId)
                .filter(media_files::Column::MediaItemId.is_in(keys))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            with_files.extend(rows.into_iter().flatten().map(|id| id.0));
        }
        Ok(ids
            .iter()
            .copied()
            .filter(|id| !with_files.contains(id) && !occupied.contains(id))
            .map(|id| AutoSearchItem {
                id,
                kind: "movie".to_owned(),
            })
            .collect())
    }

    /// Shows with at least one aired, monitored episode that has no version
    /// file and no occupying download, excluding S00 specials.
    async fn shows_needing_search(
        &self,
        ids: &[Uuid],
    ) -> Result<Vec<AutoSearchItem>, LibraryError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let today = self.clock.now().date_naive();
        let mut candidates: Vec<(Uuid, Uuid)> = Vec::new();
        for chunk in ids.chunks(ID_CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let mut select = episodes::Entity::find()
                .select_only()
                .column(episodes::Column::Id)
                .column(episodes::Column::MediaItemId)
                .filter(episodes::Column::MediaItemId.is_in(keys))
                .filter(episodes::Column::Monitored.eq(true))
                .filter(episodes::Column::AirDate.lte(DbDate(today)));
            if !MONITOR_SPECIAL_EPISODES {
                select = select.filter(episodes::Column::SeasonNumber.ne(0));
            }
            let rows: Vec<(DbUuid, DbUuid)> = select.into_tuple().all(self.db.conn()).await?;
            candidates.extend(rows.into_iter().map(|(episode, show)| (episode.0, show.0)));
        }
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let episode_ids: Vec<Uuid> = candidates.iter().map(|(episode, _)| *episode).collect();
        let occupied = self.auto_search_in_flight_episodes(&episode_ids).await?;
        let mut with_files = HashSet::new();
        for chunk in episode_ids.chunks(ID_CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let rows: Vec<Option<DbUuid>> = versions()
                .select_only()
                .column(media_files::Column::EpisodeId)
                .filter(media_files::Column::EpisodeId.is_in(keys))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            with_files.extend(rows.into_iter().flatten().map(|id| id.0));
        }
        let mut seen = HashSet::new();
        let mut shows = Vec::new();
        for (episode, show) in candidates {
            if occupied.contains(&episode) || with_files.contains(&episode) {
                continue;
            }
            if seen.insert(show) {
                shows.push(AutoSearchItem {
                    id: show,
                    kind: "tv_show".to_owned(),
                });
            }
        }
        Ok(shows)
    }

    /// Of `ids`, the media items with an occupying download (the library
    /// hook's in-flight rows; no hook means none).
    // SIMPLIFIED(library): Elixir `Download.occupying/1` ignores
    // `removal_requested_at`/`client_removed_at`; the library hook exposes
    // Elixir's `in_flight/1` rule instead, so a download queued for removal
    // does not block a batch search here.
    async fn auto_search_in_flight_items(
        &self,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, LibraryError> {
        let Some(hook) = &self.activity else {
            return Ok(HashSet::new());
        };
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        hook.in_flight_items(ids)
            .await
            .map_err(LibraryError::DownloadActivity)
    }

    /// Of `ids`, the episodes with an occupying download (the library hook's
    /// in-flight rows; no hook means none).
    // SIMPLIFIED(library): same occupying/in_flight difference as
    // `auto_search_in_flight_items`.
    async fn auto_search_in_flight_episodes(
        &self,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, LibraryError> {
        let Some(hook) = &self.activity else {
            return Ok(HashSet::new());
        };
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        hook.in_flight_episodes(ids)
            .await
            .map_err(LibraryError::DownloadActivity)
    }
}
