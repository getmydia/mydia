//! The library-backed home page widgets (Elixir `DashboardLive.Index`):
//! the recently added rails (`RecentlyAdded.list_recent/2`), the library
//! stats tiles (`Media.Stats` counts) and the recently aired / coming soon
//! episode lists. Everything goes through the principal's restrictions.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Days, Duration, Utc};
use mydia_core::auth::Principal;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, JoinType, PaginatorTrait as _, QueryFilter as _,
    QuerySelect as _, QueryTrait as _, RelationDef,
};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::calendar::{CalendarEntry, Monitored};
use crate::detail::{Meta, effective_poster};
use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::listing::MediaKind;
use crate::listing::query::{self, slots};
use crate::{Library, LibraryError, scope};

/// Entries per recently added rail.
const RAIL_LIMIT: usize = 20;
/// The recently added window.
const RECENT_DAYS: i64 = 30;
/// The "added this week" window of the stats tiles.
const WEEK_DAYS: i64 = 7;
/// Days before and after today the episode widgets cover.
const EPISODE_DAYS: u64 = 7;
/// Entries per episode widget.
const EPISODE_LIMIT: usize = 10;
/// Bounded `IN` lists, under both backends' bind-parameter ceilings.
const ID_CHUNK: usize = 500;

/// The home page's library widgets.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryHome)]
pub struct Home {
    /// Movies and shows whose content arrived in the last 30 days, newest
    /// first, at most 20.
    pub recently_added: Vec<RecentlyAdded>,
    /// The same, movies only.
    pub recently_added_movies: Vec<RecentlyAdded>,
    /// The same, TV shows only.
    pub recently_added_tv: Vec<RecentlyAdded>,
    pub stats: HomeStats,
    /// Episodes of monitored shows that aired from 7 days ago through
    /// today, earliest first, at most 10.
    pub episodes_recent: Vec<CalendarEntry>,
    /// Episodes of monitored shows airing from today through 7 days ahead,
    /// earliest first, at most 10.
    pub episodes_upcoming: Vec<CalendarEntry>,
}

/// One recently added movie or show (`RecentlyAdded.Entry`).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryRecentlyAdded)]
pub struct RecentlyAdded {
    pub id: Uuid,
    #[serde(rename = "type")]
    pub kind: MediaKind,
    pub title: String,
    pub year: Option<i32>,
    /// The effective poster.
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    /// When its newest content arrived: the newest slot, each slot (an
    /// episode, or the movie) dated by its earliest file.
    pub content_added_at: DateTime<Utc>,
    /// Shows: slots that arrived within the window. `null` for movies.
    pub new_episode_count: Option<i64>,
    /// Shows: the episode of the newest slot, when it is matched to one.
    pub latest_episode: Option<LatestEpisode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryLatestEpisode)]
pub struct LatestEpisode {
    pub id: Uuid,
    pub season_number: i32,
    pub episode_number: i32,
    pub title: Option<String>,
}

/// The stats tiles' counts (`Media.Stats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryHomeStats)]
pub struct HomeStats {
    pub movies: u64,
    pub tv_shows: u64,
    /// Movies whose record was created in the last 7 days.
    pub movies_added_7d: u64,
    pub tv_shows_added_7d: u64,
    /// Episodes with a version file linked through `media_file_episodes`.
    pub downloaded_episodes: u64,
}

/// A recently added item before its latest episode is resolved.
struct Recent {
    item: media_items::Model,
    added: DateTime<Utc>,
    new_slots: i64,
    newest_episode: Option<Uuid>,
}

/// An item of the player's recently added rail (`RecentlyAdded.Entry`).
#[derive(Debug, Clone)]
pub(crate) struct RecentItem {
    pub(crate) item: media_items::Model,
    pub(crate) added: DateTime<Utc>,
    /// Shows only.
    pub(crate) new_episode_count: Option<i64>,
    /// Season and episode number of the newest slot's episode, shows only.
    pub(crate) latest_episode: Option<(i32, i32)>,
}

impl Library {
    /// The newest `limit` items `p` may see whose content arrived in the
    /// last 30 days, newest first (`RecentlyAdded.list_recent/2`). `types`
    /// holds `media_items.type` values; `None` means any.
    pub(crate) async fn recent_items(
        &self,
        p: &Principal,
        types: Option<&[&str]>,
        limit: usize,
    ) -> Result<Vec<RecentItem>, LibraryError> {
        let since = self.clock.now() - Duration::days(RECENT_DAYS);
        let recent: Vec<Recent> = self
            .recently_added(p, since)
            .await?
            .into_iter()
            .filter(|r| types.is_none_or(|t| t.contains(&r.item.r#type.as_str())))
            .take(limit)
            .collect();
        let latest = self
            .latest_episodes(recent.iter().filter_map(|r| r.newest_episode))
            .await?;
        Ok(recent
            .into_iter()
            .map(|r| {
                let show = r.item.r#type == "tv_show";
                RecentItem {
                    added: r.added,
                    new_episode_count: show.then_some(r.new_slots),
                    latest_episode: if show {
                        r.newest_episode
                            .and_then(|e| latest.get(&e))
                            .map(|e| (e.season_number, e.episode_number))
                    } else {
                        None
                    },
                    item: r.item,
                }
            })
            .collect())
    }

    /// `Media.count_unrated_items/1` for the system scope: titles without an
    /// age rating.
    pub async fn count_unrated_items(&self) -> Result<u64, LibraryError> {
        Ok(media_items::Entity::find()
            .filter(media_items::Column::ContentRatingAge.is_null())
            .count(self.db.conn())
            .await?)
    }

    /// The home page's library widgets for `p`.
    pub async fn home(&self, p: &Principal) -> Result<Home, LibraryError> {
        let now = self.clock.now();
        let today = p.today(now);
        let recent = self
            .recently_added(p, now - Duration::days(RECENT_DAYS))
            .await?;
        let rail = |keep: &dyn Fn(&Recent) -> bool| -> Vec<&Recent> {
            recent.iter().filter(|r| keep(r)).take(RAIL_LIMIT).collect()
        };
        let all = rail(&|_| true);
        let movies = rail(&|r| r.item.r#type == "movie");
        let shows = rail(&|r| r.item.r#type == "tv_show");
        let latest = self
            .latest_episodes(all.iter().chain(&shows).filter_map(|r| r.newest_episode))
            .await?;
        let view = |rows: Vec<&Recent>| rows.into_iter().map(|r| r.view(&latest)).collect();

        let week_ago = today
            .checked_sub_days(Days::new(EPISODE_DAYS))
            .unwrap_or(today);
        let week_ahead = today
            .checked_add_days(Days::new(EPISODE_DAYS))
            .unwrap_or(today);
        let mut episodes_recent = self
            .episode_entries(p, week_ago, today, Monitored::Show, today)
            .await?;
        episodes_recent.truncate(EPISODE_LIMIT);
        let mut episodes_upcoming = self
            .episode_entries(p, today, week_ahead, Monitored::Show, today)
            .await?;
        episodes_upcoming.truncate(EPISODE_LIMIT);

        Ok(Home {
            recently_added: view(all),
            recently_added_movies: view(movies),
            recently_added_tv: view(shows),
            stats: self.stats(p, now).await?,
            episodes_recent,
            episodes_upcoming,
        })
    }

    /// Items `p` may see whose newest slot arrived at or after `since`,
    /// newest first (`RecentlyAdded.list_recent/2` without its limit).
    async fn recently_added(
        &self,
        p: &Principal,
        since: DateTime<Utc>,
    ) -> Result<Vec<Recent>, LibraryError> {
        let conn = self.db.conn();
        // Only an item with a file inserted since then can have a slot
        // that new.
        let file_episode: RelationDef = media_files::Entity::belongs_to(episodes::Entity)
            .from(media_files::Column::EpisodeId)
            .to(episodes::Column::Id)
            .into();
        let owners: Vec<(Option<DbUuid>, Option<DbUuid>)> = media_files::Entity::find()
            .select_only()
            .column(episodes::Column::MediaItemId)
            .column(media_files::Column::MediaItemId)
            .join(JoinType::LeftJoin, file_episode)
            .filter(media_files::Column::InsertedAt.gte(UtcSeconds::new(since)))
            .into_tuple()
            .all(conn)
            .await?;
        let candidates: Vec<DbUuid> = owners
            .into_iter()
            .filter_map(|(show, item)| show.or(item))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let mut items: HashMap<Uuid, media_items::Model> = HashMap::new();
        for chunk in candidates.chunks(ID_CHUNK) {
            let select = media_items::Entity::find()
                .filter(media_items::Column::Id.is_in(chunk.iter().copied()));
            for item in scope::restrict(select, p).all(conn).await? {
                items.insert(item.id.0, item);
            }
        }
        let ids: Vec<Uuid> = items.keys().copied().collect();
        let mut recent: Vec<Recent> = slots(&self.db, &ids)
            .await?
            .into_iter()
            .filter_map(|(owner, slots)| {
                let newest = slots
                    .iter()
                    // On a tie, a slot matched to an episode wins over an
                    // unmatched file, then the smaller episode id.
                    .max_by_key(|(episode, first)| {
                        (*first, episode.is_some(), std::cmp::Reverse(*episode))
                    })?;
                if newest.1 < since {
                    return None;
                }
                let new_slots = slots.iter().filter(|s| s.1 >= since).count();
                Some(Recent {
                    item: items.remove(&owner)?,
                    added: newest.1,
                    new_slots: i64::try_from(new_slots).unwrap_or(i64::MAX),
                    newest_episode: newest.0,
                })
            })
            .collect();
        recent.sort_by(|a, b| b.added.cmp(&a.added).then(a.item.id.cmp(&b.item.id)));
        Ok(recent)
    }

    async fn latest_episodes(
        &self,
        ids: impl Iterator<Item = Uuid>,
    ) -> Result<HashMap<Uuid, LatestEpisode>, LibraryError> {
        let ids: Vec<DbUuid> = ids
            .collect::<HashSet<_>>()
            .into_iter()
            .map(DbUuid)
            .collect();
        let mut out = HashMap::new();
        for chunk in ids.chunks(ID_CHUNK) {
            for e in episodes::Entity::find()
                .filter(episodes::Column::Id.is_in(chunk.iter().copied()))
                .all(self.db.conn())
                .await?
            {
                out.insert(
                    e.id.0,
                    LatestEpisode {
                        id: e.id.0,
                        season_number: e.season_number,
                        episode_number: e.episode_number,
                        title: e.title,
                    },
                );
            }
        }
        Ok(out)
    }

    /// `count_movies`, `count_tv_shows`, `count_added_since` (record
    /// `inserted_at` within 7 days) and `count_downloaded_episodes`, under
    /// the viewer's restrictions and exclusive-section claims (`exclude_opts/1`).
    async fn stats(&self, p: &Principal, now: DateTime<Utc>) -> Result<HomeStats, LibraryError> {
        let conn = self.db.conn();
        let claims = self.section_claims(p).await?;
        let backend = self.db.backend();
        let filter = |kind: &str| {
            let mut section_filter = query::claimed(backend, &claims);
            section_filter = section_filter.add(media_items::Column::Type.eq(kind));
            if let Some(r) = scope::condition(p) {
                section_filter = section_filter.add(r);
            }
            section_filter
        };
        let movies_filter = filter("movie");
        let shows_filter = filter("tv_show");
        let week_ago = UtcSeconds::new(now - Duration::days(WEEK_DAYS));
        let shows = media_items::Entity::find()
            .select_only()
            .column(media_items::Column::Id)
            .filter(shows_filter.clone())
            .into_query();
        let to_file: RelationDef = media_file_episodes::Entity::belongs_to(media_files::Entity)
            .from(media_file_episodes::Column::MediaFileId)
            .to(media_files::Column::Id)
            .into();
        let to_episode: RelationDef = media_file_episodes::Entity::belongs_to(episodes::Entity)
            .from(media_file_episodes::Column::EpisodeId)
            .to(episodes::Column::Id)
            .into();
        let downloaded_episodes = media_file_episodes::Entity::find()
            .select_only()
            .column(media_file_episodes::Column::EpisodeId)
            .distinct()
            .join(JoinType::InnerJoin, to_file)
            .join(JoinType::InnerJoin, to_episode)
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(media_files::Column::ExtraKind.is_null())
            .filter(episodes::Column::MediaItemId.in_subquery(shows))
            .count(conn)
            .await?;
        Ok(HomeStats {
            movies: media_items::Entity::find()
                .filter(movies_filter.clone())
                .count(conn)
                .await?,
            tv_shows: media_items::Entity::find()
                .filter(shows_filter.clone())
                .count(conn)
                .await?,
            movies_added_7d: media_items::Entity::find()
                .filter(movies_filter)
                .filter(media_items::Column::InsertedAt.gte(week_ago))
                .count(conn)
                .await?,
            tv_shows_added_7d: media_items::Entity::find()
                .filter(shows_filter)
                .filter(media_items::Column::InsertedAt.gte(week_ago))
                .count(conn)
                .await?,
            downloaded_episodes,
        })
    }
}

impl Recent {
    fn view(&self, latest: &HashMap<Uuid, LatestEpisode>) -> RecentlyAdded {
        let item = &self.item;
        let meta = Meta::parse(item.metadata.as_deref());
        let show = item.r#type == "tv_show";
        RecentlyAdded {
            id: item.id.0,
            kind: if show {
                MediaKind::TvShow
            } else {
                MediaKind::Movie
            },
            title: item.title.clone(),
            year: item.year,
            poster_path: effective_poster(item, &meta),
            backdrop_path: meta.str("backdrop_path"),
            content_added_at: self.added,
            new_episode_count: show.then_some(self.new_slots),
            latest_episode: if show {
                self.newest_episode.and_then(|e| latest.get(&e).cloned())
            } else {
                None
            },
        }
    }
}
