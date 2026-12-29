//! Items as the Library API (`library_api` slice) reads them: Elixir's
//! `MediaItemView.item_map/2` inputs, i.e. a media item with
//! `MediaItemView.preloads/0` and `Media.get_media_status/1`. Unrestricted:
//! the Library API only admits admins (`Scope.system/0`).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use mydia_db::dialect::json_text;
use mydia_db::types::{DbDate, DbUuid};
use sea_orm::sea_query::{Expr, ExprTrait as _};
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, JoinType, QueryFilter as _, QueryOrder as _,
    QuerySelect as _,
};
use serde_json::Value;
use uuid::Uuid;

use crate::browse::episodes_as_stored;
use crate::edits::NewSeasons;
use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::files::versions;
use crate::hooks::ActiveDownloads;
use crate::listing::Status;
use crate::listing::status::{self, EpisodeCounts};
use crate::{Library, LibraryError};

/// Ids per `IN (...)` list.
const CHUNK: usize = 500;

/// One media item with its availability and episodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiItem {
    pub id: Uuid,
    /// `movie` or `tv_show`.
    pub kind: String,
    pub title: String,
    /// `media_items.original_title`.
    pub original_title: Option<String>,
    /// Strings from `metadata.alternative_titles`, in stored order.
    pub alternative_titles: Vec<String>,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub monitored: bool,
    /// A show on the `first_episode` mode ([`NewSeasons`]).
    pub first_episode_only: bool,
    pub quality_profile_id: Option<Uuid>,
    pub inserted_at: DateTime<Utc>,
    pub status: ApiStatus,
    /// Ordered by season, then episode number. Empty for a movie.
    pub episodes: Vec<ApiEpisode>,
}

/// `Mydia.Media.AvailabilityStatus` as `get_media_status/1` fills it:
/// `file_count` for a movie, `downloaded`/`total` (the classified scope's
/// downloaded and expected counts) for a show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiStatus {
    pub state: Status,
    pub monitored: bool,
    pub file_count: Option<i64>,
    pub downloaded: Option<i64>,
    pub total: Option<i64>,
}

/// One episode (`MediaItemView.episode_map/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiEpisode {
    pub id: Uuid,
    pub media_item_id: Uuid,
    pub season_number: i32,
    pub episode_number: i32,
    pub title: Option<String>,
    pub air_date: Option<NaiveDate>,
    pub monitored: bool,
    /// A version file (not trashed, not an extra) is linked to it through
    /// `media_file_episodes`.
    pub has_file: bool,
}

/// An external id `find_by_external_id` matches on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalId {
    Tmdb(i32),
    Tvdb(i32),
    Imdb(String),
}

/// A show's status from its episodes (`AvailabilityStatus.for_series`).
fn series_status(
    eps: &[ApiEpisode],
    active: &ActiveDownloads,
    monitored: bool,
    today: NaiveDate,
) -> ApiStatus {
    let counts = |only_monitored: bool| {
        let mut c = EpisodeCounts::default();
        for e in eps.iter().filter(|e| !only_monitored || e.monitored) {
            c.total += 1;
            if e.has_file || e.air_date.is_some_and(|d| d <= today) {
                c.expected += 1;
            }
            if e.has_file {
                c.downloaded += 1;
            }
            if active.episodes.contains(&e.id) {
                c.downloading += 1;
            }
        }
        c
    };
    let (availability, scope) = status::for_series(counts(false), counts(true), monitored);
    ApiStatus {
        state: availability.state,
        monitored: availability.monitored,
        file_count: None,
        downloaded: Some(scope.downloaded),
        total: Some(scope.expected),
    }
}

impl Library {
    /// The items of `ids` that exist, in no particular order, with their
    /// status as of today's UTC date (Elixir's `Date.utc_today/0`) and the
    /// download activity hook.
    /// Episodes come by season, number and id.
    pub async fn api_items(&self, ids: &[Uuid]) -> Result<Vec<ApiItem>, LibraryError> {
        self.load_api_items(ids, false).await
    }

    /// [`Library::api_items`] with the episodes as stored: the Library API
    /// lists them as Elixir preloads them, without an order.
    pub async fn api_items_as_stored(&self, ids: &[Uuid]) -> Result<Vec<ApiItem>, LibraryError> {
        self.load_api_items(ids, true).await
    }

    async fn load_api_items(
        &self,
        ids: &[Uuid],
        as_stored: bool,
    ) -> Result<Vec<ApiItem>, LibraryError> {
        let conn = self.db.conn();
        let mut rows = Vec::new();
        for chunk in ids.chunks(CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            rows.extend(
                media_items::Entity::find()
                    .filter(media_items::Column::Id.is_in(keys))
                    .all(conn)
                    .await?,
            );
        }
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let item_ids: Vec<Uuid> = rows.iter().map(|r| r.id.0).collect();
        let shows: Vec<Uuid> = rows
            .iter()
            .filter(|r| r.r#type == "tv_show")
            .map(|r| r.id.0)
            .collect();
        let movies: Vec<Uuid> = rows
            .iter()
            .filter(|r| r.r#type != "tv_show")
            .map(|r| r.id.0)
            .collect();

        let file_counts = self.version_file_counts(&movies).await?;
        let mut episodes_by_show = self.episodes_by_show(&shows, as_stored).await?;
        let episode_ids: Vec<Uuid> = episodes_by_show
            .values()
            .flatten()
            .map(|e| e.id.0)
            .collect();
        let with_file = self.episodes_with_version_file(&episode_ids).await?;
        let active = self.active_downloads(&item_ids).await?;
        let today = self.clock.now().date_naive();

        Ok(rows
            .into_iter()
            .map(|m| {
                let id = m.id.0;
                let monitored = m.monitored.unwrap_or(false);
                let eps: Vec<ApiEpisode> = episodes_by_show
                    .remove(&id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|e| ApiEpisode {
                        id: e.id.0,
                        media_item_id: id,
                        season_number: e.season_number,
                        episode_number: e.episode_number,
                        title: e.title,
                        air_date: e.air_date.map(|d| d.0),
                        monitored: e.monitored.unwrap_or(false),
                        has_file: with_file.contains(&e.id.0),
                    })
                    .collect();
                let status = if m.r#type == "tv_show" {
                    series_status(&eps, &active, monitored, today)
                } else {
                    let files = file_counts.get(&id).copied().unwrap_or(0);
                    let availability = status::for_movie(
                        files,
                        active.items.contains(&id),
                        release_date(m.metadata.as_deref()),
                        monitored,
                        today,
                    );
                    ApiStatus {
                        state: availability.state,
                        monitored: availability.monitored,
                        file_count: Some(files),
                        downloaded: None,
                        total: None,
                    }
                };
                ApiItem {
                    id,
                    kind: m.r#type,
                    title: m.title,
                    original_title: m.original_title,
                    alternative_titles: metadata_alternative_titles(m.metadata.as_deref()),
                    year: m.year,
                    tmdb_id: m.tmdb_id,
                    tvdb_id: m.tvdb_id,
                    imdb_id: m.imdb_id,
                    monitored,
                    first_episode_only: NewSeasons::stored(m.monitor_new_seasons.as_deref())
                        == NewSeasons::FirstEpisode,
                    quality_profile_id: m.quality_profile_id.map(|q| q.0),
                    inserted_at: m.inserted_at.get(),
                    status,
                    episodes: eps,
                }
            })
            .collect())
    }

    /// Version-file counts per movie of `movies`.
    async fn version_file_counts(
        &self,
        movies: &[Uuid],
    ) -> Result<HashMap<Uuid, i64>, LibraryError> {
        let mut file_counts = HashMap::new();
        for chunk in movies.chunks(CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let counts: Vec<(Option<DbUuid>, i64)> = versions()
                .select_only()
                .column(media_files::Column::MediaItemId)
                .column_as(media_files::Column::Id.count(), "n")
                .filter(media_files::Column::MediaItemId.is_in(keys))
                .group_by(media_files::Column::MediaItemId)
                .into_tuple()
                .all(self.db.conn())
                .await?;
            for (id, n) in counts {
                if let Some(id) = id {
                    file_counts.insert(id.0, n);
                }
            }
        }
        Ok(file_counts)
    }

    /// The episodes of each show of `shows`: as stored, or by season, number
    /// and id.
    async fn episodes_by_show(
        &self,
        shows: &[Uuid],
        as_stored: bool,
    ) -> Result<HashMap<Uuid, Vec<episodes::Model>>, LibraryError> {
        let mut episodes_by_show: HashMap<Uuid, Vec<episodes::Model>> = HashMap::new();
        for chunk in shows.chunks(CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let select = episodes::Entity::find().filter(episodes::Column::MediaItemId.is_in(keys));
            let select = if as_stored {
                episodes_as_stored(select, self.db.backend())
            } else {
                select
                    .order_by_asc(episodes::Column::SeasonNumber)
                    .order_by_asc(episodes::Column::EpisodeNumber)
                    .order_by_asc(episodes::Column::Id)
            };
            for e in select.all(self.db.conn()).await? {
                episodes_by_show
                    .entry(e.media_item_id.0)
                    .or_default()
                    .push(e);
            }
        }
        Ok(episodes_by_show)
    }

    /// The item an external id names (Elixir `Media.find_by_external_ids/3`
    /// with one id): of type `kind` when given, the oldest by
    /// `(inserted_at, id)` among duplicates. Unrestricted.
    pub async fn find_by_external_id(
        &self,
        external: &ExternalId,
        kind: Option<&str>,
    ) -> Result<Option<Uuid>, LibraryError> {
        let mut select = media_items::Entity::find();
        select = match external {
            ExternalId::Tmdb(id) => select.filter(media_items::Column::TmdbId.eq(*id)),
            ExternalId::Tvdb(id) => select.filter(media_items::Column::TvdbId.eq(*id)),
            ExternalId::Imdb(id) => select.filter(media_items::Column::ImdbId.eq(id.as_str())),
        };
        if let Some(kind) = kind {
            select = select.filter(media_items::Column::Type.eq(kind));
        }
        Ok(select
            .order_by_asc(media_items::Column::InsertedAt)
            .order_by_asc(media_items::Column::Id)
            .one(self.db.conn())
            .await?
            .map(|m| m.id.0))
    }

    /// The show episode `id` belongs to, unrestricted; `None` when there is
    /// no such episode.
    pub async fn episode_show(&self, id: Uuid) -> Result<Option<Uuid>, LibraryError> {
        Ok(episodes::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .map(|e| e.media_item_id.0))
    }

    /// Items whose availability may have changed with the UTC date moving
    /// from `after` to `through` (the Library API's revision clock,
    /// `RevisionClock.crossed_item_ids/2`): shows with an episode whose air
    /// date is after `after` and no later than `through`, and movies whose
    /// `metadata.release_date` text falls in the same window. Distinct, in
    /// no particular order.
    pub async fn items_crossing(
        &self,
        after: NaiveDate,
        through: NaiveDate,
    ) -> Result<Vec<Uuid>, LibraryError> {
        let conn = self.db.conn();
        let shows: Vec<DbUuid> = episodes::Entity::find()
            .select_only()
            .column(episodes::Column::MediaItemId)
            .distinct()
            .filter(episodes::Column::AirDate.gt(DbDate(after)))
            .filter(episodes::Column::AirDate.lte(DbDate(through)))
            .into_tuple()
            .all(conn)
            .await?;
        let release = || {
            json_text(
                self.db.backend(),
                Expr::col((media_items::Entity, media_items::Column::Metadata)),
                &["release_date"],
            )
        };
        let first = after.succ_opt().unwrap_or(after);
        let movies: Vec<DbUuid> = media_items::Entity::find()
            .select_only()
            .column(media_items::Column::Id)
            .filter(media_items::Column::Type.eq("movie"))
            .filter(release().gte(first.format("%Y-%m-%d").to_string()))
            .filter(release().lte(through.format("%Y-%m-%d").to_string()))
            .into_tuple()
            .all(conn)
            .await?;
        let mut seen = HashSet::new();
        Ok(shows
            .into_iter()
            .chain(movies)
            .map(|id| id.0)
            .filter(|id| seen.insert(*id))
            .collect())
    }

    /// Of `ids`, the episodes a version file is linked to.
    pub(crate) async fn episodes_with_version_file(
        &self,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, LibraryError> {
        let mut out = HashSet::new();
        for chunk in ids.chunks(CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let rows: Vec<DbUuid> = media_file_episodes::Entity::find()
                .select_only()
                .column(media_file_episodes::Column::EpisodeId)
                .distinct()
                .join(
                    JoinType::InnerJoin,
                    media_file_episodes::Entity::belongs_to(media_files::Entity)
                        .from(media_file_episodes::Column::MediaFileId)
                        .to(media_files::Column::Id)
                        .into(),
                )
                .filter(media_files::Column::TrashedAt.is_null())
                .filter(media_files::Column::ExtraKind.is_null())
                .filter(media_file_episodes::Column::EpisodeId.is_in(keys))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            out.extend(rows.into_iter().map(|id| id.0));
        }
        Ok(out)
    }
}

/// `metadata.alternative_titles`: the stored strings, non-string entries
/// dropped (`MediaMetadata.alternative_titles`).
fn metadata_alternative_titles(metadata: Option<&str>) -> Vec<String> {
    let Some(metadata) = metadata else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(metadata) else {
        return Vec::new();
    };
    value
        .get("alternative_titles")
        .and_then(Value::as_array)
        .map(|titles| {
            titles
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// `metadata.release_date` (`AvailabilityStatus.release_date/1`).
fn release_date(metadata: Option<&str>) -> Option<NaiveDate> {
    let Value::Object(map) = serde_json::from_str(metadata?).ok()? else {
        return None;
    };
    map.get("release_date")
        .and_then(Value::as_str)
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
}
