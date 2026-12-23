//! The reads behind the player's browse API (Elixir `BrowseResolver` and
//! `MediaResolver`): items, episodes and seasons as a principal may see
//! them, a show's episodes and files for the watch rollups, and files and
//! segments by owner. The GraphQL layer (`crate::graphql`) only shapes them.

use std::collections::{BTreeMap, HashMap, HashSet};

use mydia_core::auth::Principal;
use mydia_db::Backend;
use mydia_db::dialect::ScanOrder as _;
use mydia_db::types::DbUuid;
use sea_orm::{
    ColumnTrait as _, Condition, ConnectionTrait, EntityTrait as _, QueryFilter as _,
    QueryOrder as _, QuerySelect as _, QueryTrait as _, Select,
};
use uuid::Uuid;

use crate::entities::{episodes, media_file_episodes, media_files, media_items, media_segments};
use crate::files::versions;
use crate::watch::EpisodeRef;
use crate::{Library, LibraryError, scope};

/// Segments below this confidence are kept for the operator but never
/// shown to players (`MediaResolver`'s `@segment_confidence_floor`).
const SEGMENT_CONFIDENCE_FLOOR: f64 = 0.4;

/// A season, which has no row of its own: a show's visible episodes with
/// one season number (Elixir's virtual season map).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeasonData {
    pub show_id: Uuid,
    pub season_number: i32,
    /// In episode order.
    pub episodes: Vec<episodes::Model>,
    /// Episodes aired on or before today (UTC, `Date.utc_today/0`).
    pub aired_episode_count: i64,
    /// Whether any episode has a version file (by `media_files.episode_id`).
    pub has_files: bool,
}

/// What the show rollups need (Elixir `WatchStatus.load_shows/2`): every
/// episode, in season and episode order, those with a version file named by
/// `media_files.episode_id`, and those any version file covers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShowBundle {
    pub episodes: Vec<EpisodeRef>,
    pub with_files: HashSet<Uuid>,
    /// Also the later episodes of a multi-episode file, which only
    /// `media_file_episodes` names (`Episode.media_files`).
    pub covered: HashSet<Uuid>,
}

/// Orders episodes as stored. A show's episodes are written together, within
/// one second, so on Postgres their numbers decide before their ids.
pub(crate) fn episodes_as_stored(
    select: Select<episodes::Entity>,
    backend: Backend,
) -> Select<episodes::Entity> {
    match backend {
        Backend::Sqlite => select.order_by_stored(
            backend,
            episodes::Entity,
            episodes::Column::InsertedAt,
            episodes::Column::Id,
        ),
        Backend::Postgres => select
            .order_by_asc(episodes::Column::InsertedAt)
            .order_by_asc(episodes::Column::SeasonNumber)
            .order_by_asc(episodes::Column::EpisodeNumber)
            .order_by_asc(episodes::Column::Id),
    }
}

fn item_versions(items: &[Uuid]) -> Select<media_files::Entity> {
    let keys: Vec<DbUuid> = items.iter().copied().map(DbUuid).collect();
    versions().filter(media_files::Column::MediaItemId.is_in(keys))
}

impl ShowBundle {
    /// The episodes a version file covers, in order (`get_next_episode/2`'s
    /// candidates).
    pub fn playable_episodes(&self) -> Vec<Uuid> {
        self.episodes
            .iter()
            .filter(|e| self.covered.contains(&e.id))
            .map(|e| e.id)
            .collect()
    }
}

/// A skippable segment shown to players.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentData {
    /// `intro`, `credits` or `commercial`.
    pub kind: String,
    pub start_ms: i32,
    pub end_ms: i32,
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl Library {
    /// The episode `id` as `p` may see it (its show visible), or `NotFound`.
    pub(crate) async fn visible_episode(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<episodes::Model, LibraryError> {
        scope::restrict_episodes(episodes::Entity::find_by_id(DbUuid(id)), p)
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)
    }

    /// The item `id` when `p` may see it.
    pub async fn item_for(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<media_items::Model, LibraryError> {
        self.visible_item(p, id).await
    }

    /// The episode `id` when `p` may see it.
    pub async fn episode_for(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<episodes::Model, LibraryError> {
        self.visible_episode(p, id).await
    }

    /// `Media.list_episodes/2`: the show's episodes `p` may see, in season
    /// and episode order (none when the show is hidden).
    pub async fn episodes_of(
        &self,
        p: &Principal,
        show: Uuid,
    ) -> Result<Vec<episodes::Model>, LibraryError> {
        Ok(scope::restrict_episodes(episodes::Entity::find(), p)
            .filter(episodes::Column::MediaItemId.eq(DbUuid(show)))
            .order_by_asc(episodes::Column::SeasonNumber)
            .order_by_asc(episodes::Column::EpisodeNumber)
            .all(self.db.conn())
            .await?)
    }

    /// Of `ids`, the episodes with a version file named by
    /// `media_files.episode_id` (`get_media_files_for_episode/1 != []`).
    pub async fn episodes_with_files(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, LibraryError> {
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let keys: Vec<DbUuid> = ids.iter().copied().map(DbUuid).collect();
        let rows = versions()
            .filter(media_files::Column::EpisodeId.is_in(keys))
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|f| f.episode_id.map(|u| u.0))
            .collect())
    }

    /// `MediaResolver.resolve_seasons/3`: the show's seasons as `p` sees
    /// them, by season number.
    pub async fn seasons_of(
        &self,
        p: &Principal,
        show: Uuid,
    ) -> Result<Vec<SeasonData>, LibraryError> {
        let eps = self.episodes_of(p, show).await?;
        let ids: Vec<Uuid> = eps.iter().map(|e| e.id.0).collect();
        let with_files = self.episodes_with_files(&ids).await?;
        let today = self.clock.now().date_naive();
        let mut by_season: BTreeMap<i32, Vec<episodes::Model>> = BTreeMap::new();
        for e in eps {
            by_season.entry(e.season_number).or_default().push(e);
        }
        Ok(by_season
            .into_iter()
            .map(|(season_number, mut episodes)| {
                episodes.sort_by_key(|e| e.episode_number);
                SeasonData {
                    show_id: show,
                    season_number,
                    aired_episode_count: count(
                        episodes
                            .iter()
                            .filter(|e| e.air_date.is_some_and(|d| d.0 <= today))
                            .count(),
                    ),
                    has_files: episodes.iter().any(|e| with_files.contains(&e.id.0)),
                    episodes,
                }
            })
            .collect())
    }

    /// `BrowseResolver.get_season/3`: `NotFound` when the show is hidden or
    /// missing, `Ok(None)` when it has no such season.
    pub async fn season_of(
        &self,
        p: &Principal,
        show: Uuid,
        season_number: i32,
    ) -> Result<Option<SeasonData>, LibraryError> {
        self.visible_item(p, show).await?;
        Ok(self
            .seasons_of(p, show)
            .await?
            .into_iter()
            .find(|s| s.season_number == season_number))
    }

    /// `WatchStatus.load_shows/2`, without the progress (the caller reads
    /// it through the `WatchState` hook). Unrestricted: the caller holds
    /// visible shows.
    pub async fn show_bundles(
        &self,
        shows: &[Uuid],
    ) -> Result<HashMap<Uuid, ShowBundle>, LibraryError> {
        let mut out: HashMap<Uuid, ShowBundle> =
            shows.iter().map(|s| (*s, ShowBundle::default())).collect();
        if shows.is_empty() {
            return Ok(out);
        }
        let keys: Vec<DbUuid> = shows.iter().copied().map(DbUuid).collect();
        let eps = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.is_in(keys))
            .order_by_asc(episodes::Column::SeasonNumber)
            .order_by_asc(episodes::Column::EpisodeNumber)
            .all(self.db.conn())
            .await?;
        let ids: Vec<Uuid> = eps.iter().map(|e| e.id.0).collect();
        let with_files = self.episodes_with_files(&ids).await?;
        let covered = self.covering_file_ids(&ids).await?;
        for e in eps {
            if let Some(bundle) = out.get_mut(&e.media_item_id.0) {
                if with_files.contains(&e.id.0) {
                    bundle.with_files.insert(e.id.0);
                }
                if covered.contains_key(&e.id.0) {
                    bundle.covered.insert(e.id.0);
                }
                bundle.episodes.push(EpisodeRef {
                    id: e.id.0,
                    season_number: e.season_number,
                });
            }
        }
        Ok(out)
    }

    /// Episodes by id, unrestricted (the caller decides visibility through
    /// their shows): for slices that hold episode ids from their own rows.
    pub async fn episodes_by_id(
        &self,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, episodes::Model>, LibraryError> {
        self.episodes_by_id_on(self.db.conn(), ids).await
    }

    /// [`Library::episodes_by_id`] over a caller's connection or transaction,
    /// for a hook that must read episodes inside the library's transaction
    /// (the provider switch's Smart Space keep carry).
    pub async fn episodes_by_id_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, episodes::Model>, LibraryError> {
        let mut out = HashMap::new();
        for chunk in ids.chunks(500) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let rows = episodes::Entity::find()
                .filter(episodes::Column::Id.is_in(keys))
                .all(conn)
                .await?;
            out.extend(rows.into_iter().map(|e| (e.id.0, e)));
        }
        Ok(out)
    }

    /// Of `items`, those with a version file named by
    /// `media_files.media_item_id` (extras do not count).
    pub async fn items_with_files(&self, items: &[Uuid]) -> Result<HashSet<Uuid>, LibraryError> {
        if items.is_empty() {
            return Ok(HashSet::new());
        }
        Ok(self.item_files(items).await?.into_keys().collect())
    }

    /// Version files by `media_files.media_item_id` (the
    /// `MediaItem.media_files` preload), in stored order.
    pub(crate) async fn item_files(
        &self,
        items: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<media_files::Model>>, LibraryError> {
        let rows = item_versions(items).order_by_stored(
            self.db.backend(),
            media_files::Entity,
            media_files::Column::InsertedAt,
            media_files::Column::Id,
        );
        self.by_item(rows).await
    }

    /// Version files of movies as `get_media_files_for_item/1` lists them.
    /// Its query matches the item or the file's episode's item, so SQLite
    /// cannot look the item up: it walks the index of untrashed files and
    /// answers by library, then path. Postgres reads the table instead,
    /// nearest to the stored order.
    pub(crate) async fn listed_item_files(
        &self,
        items: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<media_files::Model>>, LibraryError> {
        match self.db.backend() {
            Backend::Sqlite => {
                let rows = item_versions(items)
                    .order_by_asc(media_files::Column::LibraryPathId)
                    .order_by_asc(media_files::Column::RelativePath);
                self.by_item(rows).await
            }
            Backend::Postgres => self.item_files(items).await,
        }
    }

    async fn by_item(
        &self,
        rows: Select<media_files::Entity>,
    ) -> Result<HashMap<Uuid, Vec<media_files::Model>>, LibraryError> {
        let rows = rows.all(self.db.conn()).await?;
        let mut out: HashMap<Uuid, Vec<media_files::Model>> = HashMap::new();
        for f in rows {
            if let Some(item) = f.media_item_id {
                out.entry(item.0).or_default().push(f);
            }
        }
        Ok(out)
    }

    /// Version files by `media_files.episode_id`
    /// (`get_media_files_for_episode/1`), in stored order.
    pub(crate) async fn episode_files_by_id(
        &self,
        eps: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<media_files::Model>>, LibraryError> {
        let keys: Vec<DbUuid> = eps.iter().copied().map(DbUuid).collect();
        let rows = versions()
            .filter(media_files::Column::EpisodeId.is_in(keys))
            .order_by_stored(
                self.db.backend(),
                media_files::Entity,
                media_files::Column::InsertedAt,
                media_files::Column::Id,
            )
            .all(self.db.conn())
            .await?;
        let mut out: HashMap<Uuid, Vec<media_files::Model>> = HashMap::new();
        for f in rows {
            if let Some(ep) = f.episode_id {
                out.entry(ep.0).or_default().push(f);
            }
        }
        Ok(out)
    }

    /// The version files covering each episode, ordered by file id
    /// (`Episode.media_files`, a `many_to_many` through
    /// `media_file_episodes` with `preload_order: [asc: :id]`). A file that
    /// only names the episode in `media_files.episode_id` counts too; every
    /// write path links it as well.
    async fn covering_file_ids(
        &self,
        eps: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<Uuid>>, LibraryError> {
        let mut out: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for chunk in eps.chunks(500) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let versions = versions()
                .select_only()
                .column(media_files::Column::Id)
                .into_query();
            let mut rows: Vec<(DbUuid, DbUuid)> = media_file_episodes::Entity::find()
                .select_only()
                .column(media_file_episodes::Column::EpisodeId)
                .column(media_file_episodes::Column::MediaFileId)
                .filter(media_file_episodes::Column::EpisodeId.is_in(keys.clone()))
                .filter(media_file_episodes::Column::MediaFileId.in_subquery(versions))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            rows.extend(
                self::versions()
                    .select_only()
                    .column(media_files::Column::EpisodeId)
                    .column(media_files::Column::Id)
                    .filter(media_files::Column::EpisodeId.is_in(keys))
                    .into_tuple::<(DbUuid, DbUuid)>()
                    .all(self.db.conn())
                    .await?,
            );
            for (episode, file) in rows {
                out.entry(episode.0).or_default().push(file.0);
            }
        }
        for files in out.values_mut() {
            files.sort_unstable();
            files.dedup();
        }
        Ok(out)
    }

    /// The version files covering each episode (`Episode.media_files`), a
    /// multi-episode file under every episode it covers.
    pub(crate) async fn covering_episode_files(
        &self,
        eps: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<media_files::Model>>, LibraryError> {
        let covering = self.covering_file_ids(eps).await?;
        let ids: Vec<Uuid> = covering.values().flatten().copied().collect();
        let files: HashMap<Uuid, media_files::Model> = self
            .files_by_id(&ids)
            .await?
            .into_iter()
            .map(|f| (f.id.0, f))
            .collect();
        Ok(covering
            .into_iter()
            .map(|(episode, ids)| {
                let files = ids.iter().filter_map(|id| files.get(id).cloned());
                (episode, files.collect())
            })
            .collect())
    }

    /// Files by id, trashed and extras included (for loaders that already
    /// hold visible file ids).
    pub(crate) async fn files_by_id(
        &self,
        ids: &[Uuid],
    ) -> Result<Vec<media_files::Model>, LibraryError> {
        let keys: Vec<DbUuid> = ids.iter().copied().map(DbUuid).collect();
        Ok(media_files::Entity::find()
            .filter(media_files::Column::Id.is_in(keys))
            .all(self.db.conn())
            .await?)
    }

    /// Each file's segments at or above the confidence floor, by start
    /// (`MediaResolver.visible_segments/1`).
    pub async fn segments(
        &self,
        files: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<SegmentData>>, LibraryError> {
        let keys: Vec<DbUuid> = files.iter().copied().map(DbUuid).collect();
        let rows = media_segments::Entity::find()
            .filter(media_segments::Column::MediaFileId.is_in(keys))
            .order_by_asc(media_segments::Column::StartMs)
            .all(self.db.conn())
            .await?;
        let mut out: HashMap<Uuid, Vec<SegmentData>> = HashMap::new();
        for s in rows
            .into_iter()
            .filter(|s| s.confidence.0 >= SEGMENT_CONFIDENCE_FLOOR)
        {
            out.entry(s.media_file_id.0).or_default().push(SegmentData {
                kind: s.r#type,
                start_ms: s.start_ms,
                end_ms: s.end_ms,
            });
        }
        Ok(out)
    }

    /// `Media.list_media_items/2` with `type`, `has_files: true` and an
    /// optional `category`, for the `movies` and `tvShows` connections:
    /// the items of `kind` `p` may see that own a media file (a movie by
    /// `media_files.media_item_id`, a show through an episode's
    /// `media_files.episode_id`; as Elixir's `filter_by_has_files/1`, a
    /// trashed file still counts). `kind` `None` is both kinds. The order is
    /// the tie order of every sort: as stored, but with neither a kind nor a
    /// category the movies then the shows, each by id, because `SQLite` then
    /// has no index to scan and reads the two file subqueries in turn.
    pub async fn list_with_files(
        &self,
        p: &Principal,
        kind: Option<&str>,
        category: Option<&str>,
    ) -> Result<Vec<media_items::Model>, LibraryError> {
        let mut select = scope::restrict(media_items::Entity::find(), p).filter(owns_a_file());
        if let Some(kind) = kind {
            select = select.filter(media_items::Column::Type.eq(kind));
        }
        if let Some(category) = category {
            select = select.filter(media_items::Column::Category.eq(category));
        }
        let select = if kind.is_none() && category.is_none() {
            select
                .order_by_asc(media_items::Column::Type)
                .order_by_asc(media_items::Column::Id)
        } else {
            select.order_by_stored(
                self.db.backend(),
                media_items::Entity,
                media_items::Column::InsertedAt,
                media_items::Column::Id,
            )
        };
        Ok(select.all(self.db.conn()).await?)
    }

    /// `MediaResolver.resolve_similar/3`: the recommended TMDB ids that are
    /// items of the same type `p` may see, in recommendation order, each
    /// once. Unlike Elixir, only items with a version file, which can play.
    pub async fn similar(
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
        let rows = scope::restrict(media_items::Entity::find(), p)
            .filter(media_items::Column::Type.eq(kind))
            .filter(media_items::Column::TmdbId.is_in(ids.clone()))
            .filter(owns_one_of(&versions()))
            .all(self.db.conn())
            .await?;
        let mut by_tmdb: HashMap<i32, media_items::Model> = rows
            .into_iter()
            .filter_map(|m| Some((m.tmdb_id?, m)))
            .collect();
        Ok(ids.iter().filter_map(|id| by_tmdb.remove(id)).collect())
    }
}

/// `filter_by_has_files/1`: a trashed file still counts.
pub(crate) fn owns_a_file() -> Condition {
    owns_one_of(&media_files::Entity::find())
}

/// `filter_by_has_files/1` on `media_items`, for one of `files`: a movie by
/// `media_files.media_item_id`, a show through an episode's
/// `media_files.episode_id`.
fn owns_one_of(files: &Select<media_files::Entity>) -> Condition {
    let owners = files
        .clone()
        .select_only()
        .column(media_files::Column::MediaItemId)
        .filter(media_files::Column::MediaItemId.is_not_null())
        .into_query();
    let file_episodes = files
        .clone()
        .select_only()
        .column(media_files::Column::EpisodeId)
        .filter(media_files::Column::EpisodeId.is_not_null())
        .into_query();
    let shows = episodes::Entity::find()
        .select_only()
        .column(episodes::Column::MediaItemId)
        .filter(episodes::Column::Id.in_subquery(file_episodes))
        .into_query();
    Condition::any()
        .add(media_items::Column::Id.in_subquery(owners))
        .add(media_items::Column::Id.in_subquery(shows))
}
