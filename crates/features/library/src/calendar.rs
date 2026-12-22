//! The calendar: episodes by air date and movies by release date, each with
//! a status against the viewer's today. A port of Elixir's
//! `Mydia.Media.Calendar` (`list_entries/3`, `list_missing/2`) and of the
//! range `CalendarFeedController` serves.
//!
//! Episodes are restricted through their show. A file counts when it is a
//! version (`MediaFile.versions/0`: not trashed, not an extra) naming the
//! episode in `media_files.episode_id` or linked through
//! `media_file_episodes` (the trailing episode of a multi-episode file).
//! Movies match `metadata.release_date` as text, like Elixir's
//! `json_date_between/4`. In-flight downloads come from the `downloads`
//! hook (`Downloads.Queries.in_flight/1`).

use std::collections::{HashMap, HashSet};

use chrono::{Days, NaiveDate};
use mydia_core::auth::Principal;
use mydia_db::dialect::{ScanOrder as _, json_text};
use mydia_db::types::{DbDate, DbUuid};
use sea_orm::sea_query::{Expr, ExprTrait as _, SelectStatement};
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, JoinType, QueryFilter as _, QuerySelect as _,
    QueryTrait as _, RelationDef, Select,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::detail::{Meta, effective_poster};
use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::listing::MediaKind;
use crate::{Library, LibraryError, scope};

/// The longest range `GET /calendar` serves, in days between `from` and
/// `to`.
pub const MAX_RANGE_DAYS: i64 = 62;
/// `Calendar.list_missing/2`'s `@missing_cap`.
pub const MISSING_CAP: usize = 200;
/// `Calendar.list_missing/2`'s `@missing_window_days`.
const MISSING_WINDOW_DAYS: u64 = 30;
/// `CalendarFeedController`'s `@days_back` and `@days_ahead`.
const FEED_DAYS_BACK: u64 = 30;
const FEED_DAYS_AHEAD: u64 = 180;
/// Bounded `IN` lists, under both backends' bind-parameter ceilings.
const ID_CHUNK: usize = 500;
/// `MinimumAvailability`'s theatrical fallback.
const THEATRICAL_FALLBACK_DAYS: u64 = 90;
/// TMDB statuses that mean "no release yet" (`@unreleased_statuses`).
const UNRELEASED_STATUSES: &[&str] = &["Rumored", "Planned", "In Production", "Post Production"];

/// Which kind of entry to list (`:type` option).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryCalendarKind)]
pub enum CalendarKind {
    #[default]
    All,
    Movie,
    TvShow,
}

impl CalendarKind {
    /// Parses a `type` query value; anything else is `None`.
    pub fn parse(s: &str) -> Option<CalendarKind> {
        match s {
            "all" => Some(CalendarKind::All),
            "movie" => Some(CalendarKind::Movie),
            "tv_show" => Some(CalendarKind::TvShow),
            _ => None,
        }
    }

    fn episodes(self) -> bool {
        matches!(self, CalendarKind::All | CalendarKind::TvShow)
    }

    fn movies(self) -> bool {
        matches!(self, CalendarKind::All | CalendarKind::Movie)
    }
}

/// An entry's `type`: an episode or a movie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryCalendarEntryType)]
pub enum EntryType {
    Episode,
    Movie,
}

impl EntryType {
    pub fn as_str(self) -> &'static str {
        match self {
            EntryType::Episode => "episode",
            EntryType::Movie => "movie",
        }
    }
}

/// An entry's status, against the viewer's today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryCalendarStatus)]
pub enum CalendarStatus {
    Downloaded,
    Upcoming,
    Downloading,
    Missing,
}

impl CalendarStatus {
    /// The English label (`MydiaWeb.CalendarStatus.label/1` msgids).
    pub fn label(self) -> &'static str {
        match self {
            CalendarStatus::Upcoming => "Upcoming",
            CalendarStatus::Downloading => "Downloading",
            CalendarStatus::Downloaded => "Downloaded",
            CalendarStatus::Missing => "Missing",
        }
    }
}

/// One calendar entry (Elixir `Media.Structs.CalendarEntry`, without the
/// player's `files`). Image fields are paths, not URLs.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryCalendarEntry)]
pub struct CalendarEntry {
    /// The episode's id, or the movie's.
    pub id: Uuid,
    #[serde(rename = "type")]
    pub kind: EntryType,
    pub air_date: NaiveDate,
    /// The episode's title, or the movie's.
    pub title: Option<String>,
    /// `null` for movies.
    pub season_number: Option<i32>,
    /// `null` for movies.
    pub episode_number: Option<i32>,
    pub media_item_id: Uuid,
    /// The show's or movie's title.
    pub media_item_title: String,
    pub media_item_type: MediaKind,
    /// A version file exists.
    pub has_files: bool,
    /// A download is in flight.
    pub has_downloads: bool,
    /// For an episode, both the episode and its show are monitored; for a
    /// movie, the movie is.
    pub monitored: bool,
    pub status: CalendarStatus,
    /// The show's or movie's effective poster.
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    /// The episode's still; `null` for movies.
    pub still_path: Option<String>,
}

/// `Calendar.list_missing/2`: at most 200 entries and how many
/// qualified.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryCalendarMissing)]
pub struct CalendarMissing {
    pub entries: Vec<CalendarEntry>,
    pub total: u64,
}

/// Which monitored flags an episode query requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Monitored {
    /// No filter.
    Any,
    /// The show only (the legacy `list_episodes_by_air_date/4` wrapper the
    /// home widgets use).
    Show,
    /// The episode and its show (`monitored_only: true`).
    EpisodeAndShow,
}

/// Priority: a file, then a future date, then an in-flight download;
/// anything else that has aired (today included) is missing.
fn status(
    has_files: bool,
    has_downloads: bool,
    air_date: NaiveDate,
    today: NaiveDate,
) -> CalendarStatus {
    if has_files {
        CalendarStatus::Downloaded
    } else if air_date > today {
        CalendarStatus::Upcoming
    } else if has_downloads {
        CalendarStatus::Downloading
    } else {
        CalendarStatus::Missing
    }
}

/// `{air date, title, season, episode}`, with a missing number after any
/// number (Elixir term order puts `nil` after integers).
fn sort_entries(entries: &mut [CalendarEntry]) {
    fn number(n: Option<i32>) -> (bool, Option<i32>) {
        (n.is_none(), n)
    }
    entries.sort_by(|a, b| {
        a.air_date
            .cmp(&b.air_date)
            .then_with(|| a.media_item_title.cmp(&b.media_item_title))
            .then_with(|| number(a.season_number).cmp(&number(b.season_number)))
            .then_with(|| number(a.episode_number).cmp(&number(b.episode_number)))
    });
}

fn days_before(date: NaiveDate, n: u64) -> NaiveDate {
    date.checked_sub_days(Days::new(n)).unwrap_or(date)
}

fn days_after(date: NaiveDate, n: u64) -> NaiveDate {
    date.checked_add_days(Days::new(n)).unwrap_or(date)
}

/// The item's own type.
fn kind_of(item: &media_items::Model) -> MediaKind {
    if item.r#type == "movie" {
        MediaKind::Movie
    } else {
        MediaKind::TvShow
    }
}

/// Elixir `MediaFile.versions/0`: not trashed, not an extra.
fn versions() -> Condition {
    Condition::all()
        .add(media_files::Column::TrashedAt.is_null())
        .add(media_files::Column::ExtraKind.is_null())
}

fn link_to_file() -> RelationDef {
    media_file_episodes::Entity::belongs_to(media_files::Entity)
        .from(media_file_episodes::Column::MediaFileId)
        .to(media_files::Column::Id)
        .into()
}

/// The ids `select` returns, as a subquery.
fn ids_of<E: sea_orm::EntityTrait>(select: Select<E>, id: E::Column) -> SelectStatement {
    select.select_only().column(id).into_query()
}

/// A movie the calendar lists, before it becomes an entry.
struct MovieRow {
    item: media_items::Model,
    meta: Meta,
    release_date: NaiveDate,
    has_files: bool,
    has_downloads: bool,
}

impl MovieRow {
    fn entry(self, today: NaiveDate) -> CalendarEntry {
        let item = self.item;
        CalendarEntry {
            id: item.id.0,
            kind: EntryType::Movie,
            air_date: self.release_date,
            title: Some(item.title.clone()),
            season_number: None,
            episode_number: None,
            media_item_id: item.id.0,
            media_item_type: MediaKind::Movie,
            has_files: self.has_files,
            has_downloads: self.has_downloads,
            monitored: item.monitored == Some(true),
            status: status(self.has_files, self.has_downloads, self.release_date, today),
            poster_path: effective_poster(&item, &self.meta),
            backdrop_path: self.meta.str("backdrop_path"),
            still_path: None,
            media_item_title: item.title,
        }
    }

    /// `MinimumAvailability.status/3`'s `available?`: whether automatic
    /// search may look for the movie on `today` under `global` (or the
    /// movie's own level).
    fn available(&self, global: &str, today: NaiveDate) -> bool {
        let level = self.item.minimum_availability.as_deref().unwrap_or(global);
        let release = self.meta.date("release_date");
        let eligible_on = match level {
            _ if self.item.metadata.is_none() => None,
            "in_cinemas" => release,
            "released" => [
                self.meta.date("digital_release_date"),
                self.meta.date("physical_release_date"),
                release.map(|d| days_after(d, THEATRICAL_FALLBACK_DAYS)),
            ]
            .into_iter()
            .flatten()
            .min(),
            _ => None,
        };
        match eligible_on {
            Some(d) => d <= today,
            None => {
                level == "announced"
                    || !self
                        .meta
                        .str("status")
                        .is_some_and(|s| UNRELEASED_STATUSES.contains(&s.as_str()))
            }
        }
    }
}

impl Library {
    /// Episodes airing and movies released from `from` through `to`
    /// (inclusive) that `p` may see, sorted by date, title, season and
    /// episode. `monitored_only` drops episodes unless both they and their
    /// show are monitored, and unmonitored movies.
    pub async fn calendar(
        &self,
        p: &Principal,
        from: NaiveDate,
        to: NaiveDate,
        kind: CalendarKind,
        monitored_only: bool,
    ) -> Result<Vec<CalendarEntry>, LibraryError> {
        let today = p.today(self.clock.now());
        self.entries(p, from, to, kind, monitored_only, today).await
    }

    /// The player calendar's entries (`CalendarResolver.calendar/3`): every
    /// episode and movie from `from` through `to`, monitored or not, by date,
    /// then those with files first, then by title. Ties keep the stored
    /// order, episodes before movies.
    pub(crate) async fn player_calendar(
        &self,
        p: &Principal,
        from: NaiveDate,
        to: NaiveDate,
    ) -> Result<Vec<CalendarEntry>, LibraryError> {
        let today = p.today(self.clock.now());
        let mut entries = self
            .stored_episode_entries(p, from, to, Monitored::Any, today)
            .await?;
        entries.extend(
            self.movie_rows(p, from, to, false)
                .await?
                .into_iter()
                .map(|m| m.entry(today)),
        );
        entries.sort_by(|a, b| {
            a.air_date
                .cmp(&b.air_date)
                .then(b.has_files.cmp(&a.has_files))
                .then_with(|| a.media_item_title.cmp(&b.media_item_title))
        });
        Ok(entries)
    }

    /// Monitored entries dated `today - 30` through `today - 1` that are
    /// still missing, oldest first, capped at [`MISSING_CAP`]. A movie that
    /// has not reached its minimum availability (`global`, the
    /// `media.minimum_availability` setting, or its own level) is left out.
    /// Only principals who can edit media get entries.
    pub async fn calendar_missing(
        &self,
        p: &Principal,
        global: &str,
    ) -> Result<CalendarMissing, LibraryError> {
        if !p.can_edit_media() {
            return Ok(CalendarMissing {
                entries: Vec::new(),
                total: 0,
            });
        }
        let today = p.today(self.clock.now());
        let from = days_before(today, MISSING_WINDOW_DAYS);
        let to = days_before(today, 1);
        let mut entries = self
            .episode_entries(p, from, to, Monitored::EpisodeAndShow, today)
            .await?;
        entries.extend(
            self.movie_rows(p, from, to, true)
                .await?
                .into_iter()
                .filter(|m| m.available(global, today))
                .map(|m| m.entry(today)),
        );
        sort_entries(&mut entries);
        let mut entries: Vec<CalendarEntry> = entries
            .into_iter()
            .filter(|e| e.monitored && e.status == CalendarStatus::Missing)
            .collect();
        let total = u64::try_from(entries.len()).unwrap_or(u64::MAX);
        entries.truncate(MISSING_CAP);
        Ok(CalendarMissing { entries, total })
    }

    /// The iCal feed's entries: `today - 30` through `today + 180` in `p`'s
    /// time zone, every kind, monitored only.
    pub async fn calendar_feed(&self, p: &Principal) -> Result<Vec<CalendarEntry>, LibraryError> {
        let today = p.today(self.clock.now());
        let from = days_before(today, FEED_DAYS_BACK);
        let to = days_after(today, FEED_DAYS_AHEAD);
        self.entries(p, from, to, CalendarKind::All, true, today)
            .await
    }

    async fn entries(
        &self,
        p: &Principal,
        from: NaiveDate,
        to: NaiveDate,
        kind: CalendarKind,
        monitored_only: bool,
        today: NaiveDate,
    ) -> Result<Vec<CalendarEntry>, LibraryError> {
        let mut entries = Vec::new();
        if kind.episodes() {
            let monitored = if monitored_only {
                Monitored::EpisodeAndShow
            } else {
                Monitored::Any
            };
            entries.extend(self.episode_entries(p, from, to, monitored, today).await?);
        }
        if kind.movies() {
            entries.extend(
                self.movie_rows(p, from, to, monitored_only)
                    .await?
                    .into_iter()
                    .map(|m| m.entry(today)),
            );
        }
        sort_entries(&mut entries);
        Ok(entries)
    }

    /// Episodes `p` may see airing from `from` through `to`, sorted.
    pub(crate) async fn episode_entries(
        &self,
        p: &Principal,
        from: NaiveDate,
        to: NaiveDate,
        monitored: Monitored,
        today: NaiveDate,
    ) -> Result<Vec<CalendarEntry>, LibraryError> {
        let mut entries = self
            .stored_episode_entries(p, from, to, monitored, today)
            .await?;
        sort_entries(&mut entries);
        Ok(entries)
    }

    /// [`Library::episode_entries`] in stored order.
    #[allow(clippy::too_many_lines, reason = "one query per column group")]
    async fn stored_episode_entries(
        &self,
        p: &Principal,
        from: NaiveDate,
        to: NaiveDate,
        monitored: Monitored,
        today: NaiveDate,
    ) -> Result<Vec<CalendarEntry>, LibraryError> {
        let conn = self.db.conn();
        let mut select = episodes::Entity::find()
            .filter(episodes::Column::AirDate.is_not_null())
            .filter(episodes::Column::AirDate.gte(DbDate(from)))
            .filter(episodes::Column::AirDate.lte(DbDate(to)));
        if monitored == Monitored::EpisodeAndShow {
            select = select.filter(episodes::Column::Monitored.eq(true));
        }
        if monitored != Monitored::Any {
            let shows = ids_of(
                media_items::Entity::find().filter(media_items::Column::Monitored.eq(true)),
                media_items::Column::Id,
            );
            select = select.filter(episodes::Column::MediaItemId.in_subquery(shows));
        }
        let select = scope::restrict_episodes(select, p);
        let ids = || ids_of(select.clone(), episodes::Column::Id);

        let rows = select
            .clone()
            .order_by_stored(
                self.db.backend(),
                episodes::Entity,
                episodes::Column::InsertedAt,
                episodes::Column::Id,
            )
            .all(conn)
            .await?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let primary: Vec<Option<DbUuid>> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::EpisodeId)
            .filter(versions())
            .filter(media_files::Column::EpisodeId.in_subquery(ids()))
            .into_tuple()
            .all(conn)
            .await?;
        let linked: Vec<DbUuid> = media_file_episodes::Entity::find()
            .select_only()
            .column(media_file_episodes::Column::EpisodeId)
            .join(JoinType::InnerJoin, link_to_file())
            .filter(versions())
            .filter(media_file_episodes::Column::EpisodeId.in_subquery(ids()))
            .into_tuple()
            .all(conn)
            .await?;
        let with_files: HashSet<Uuid> = primary
            .into_iter()
            .flatten()
            .chain(linked)
            .map(|u| u.0)
            .collect();
        let episode_ids: Vec<Uuid> = rows.iter().map(|e| e.id.0).collect();
        let in_flight = self.in_flight(&episode_ids, true).await?;

        let show_ids: Vec<DbUuid> = rows
            .iter()
            .map(|e| e.media_item_id)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let mut shows: HashMap<Uuid, (media_items::Model, Meta)> = HashMap::new();
        for chunk in show_ids.chunks(ID_CHUNK) {
            for show in media_items::Entity::find()
                .filter(media_items::Column::Id.is_in(chunk.iter().copied()))
                .all(conn)
                .await?
            {
                let meta = Meta::parse(show.metadata.as_deref());
                shows.insert(show.id.0, (show, meta));
            }
        }

        Ok(rows
            .into_iter()
            .filter_map(|e| {
                let (show, show_meta) = shows.get(&e.media_item_id.0)?;
                let air_date = e.air_date?.0;
                let has_files = with_files.contains(&e.id.0);
                let has_downloads = in_flight.contains(&e.id.0);
                let meta = Meta::parse(e.metadata.as_deref());
                Some(CalendarEntry {
                    id: e.id.0,
                    kind: EntryType::Episode,
                    air_date,
                    title: e.title,
                    season_number: Some(e.season_number),
                    episode_number: Some(e.episode_number),
                    media_item_id: show.id.0,
                    media_item_title: show.title.clone(),
                    media_item_type: kind_of(show),
                    has_files,
                    has_downloads,
                    monitored: e.monitored == Some(true) && show.monitored == Some(true),
                    status: status(has_files, has_downloads, air_date, today),
                    poster_path: effective_poster(show, show_meta),
                    backdrop_path: show_meta.str("backdrop_path"),
                    still_path: meta.str("still_path"),
                })
            })
            .collect())
    }

    /// Movies `p` may see whose `metadata.release_date` text falls from
    /// `from` through `to`.
    async fn movie_rows(
        &self,
        p: &Principal,
        from: NaiveDate,
        to: NaiveDate,
        monitored_only: bool,
    ) -> Result<Vec<MovieRow>, LibraryError> {
        let conn = self.db.conn();
        let release = || {
            json_text(
                self.db.backend(),
                Expr::col((media_items::Entity, media_items::Column::Metadata)),
                &["release_date"],
            )
        };
        let mut select = media_items::Entity::find()
            .filter(media_items::Column::Type.eq("movie"))
            .filter(release().gte(from.format("%Y-%m-%d").to_string()))
            .filter(release().lte(to.format("%Y-%m-%d").to_string()));
        if monitored_only {
            select = select.filter(media_items::Column::Monitored.eq(true));
        }
        let select = scope::restrict(select, p);
        let items = select
            .clone()
            .order_by_stored(
                self.db.backend(),
                media_items::Entity,
                media_items::Column::InsertedAt,
                media_items::Column::Id,
            )
            .all(conn)
            .await?;
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let with_files: HashSet<Uuid> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::MediaItemId)
            .filter(versions())
            .filter(
                media_files::Column::MediaItemId
                    .in_subquery(ids_of(select, media_items::Column::Id)),
            )
            .into_tuple::<Option<DbUuid>>()
            .all(conn)
            .await?
            .into_iter()
            .flatten()
            .map(|u| u.0)
            .collect();
        let ids: Vec<Uuid> = items.iter().map(|i| i.id.0).collect();
        let in_flight = self.in_flight(&ids, false).await?;
        Ok(items
            .into_iter()
            .filter_map(|item| {
                let meta = Meta::parse(item.metadata.as_deref());
                let release_date = meta.date("release_date")?;
                Some(MovieRow {
                    has_files: with_files.contains(&item.id.0),
                    has_downloads: in_flight.contains(&item.id.0),
                    item,
                    meta,
                    release_date,
                })
            })
            .collect())
    }

    /// Of `ids` (episodes, or media items), those with a download in
    /// flight; none without the hook.
    async fn in_flight(&self, ids: &[Uuid], episodes: bool) -> Result<HashSet<Uuid>, LibraryError> {
        let Some(hook) = &self.activity else {
            return Ok(HashSet::new());
        };
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let found = if episodes {
            hook.in_flight_episodes(ids).await
        } else {
            hook.in_flight_items(ids).await
        };
        found.map_err(LibraryError::DownloadActivity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap_or_default()
    }

    #[test]
    fn status_priority() {
        let today = d("2026-06-15");
        let tomorrow = d("2026-06-16");
        assert_eq!(
            status(true, true, tomorrow, today),
            CalendarStatus::Downloaded
        );
        assert_eq!(
            status(false, true, tomorrow, today),
            CalendarStatus::Upcoming
        );
        assert_eq!(
            status(false, true, today, today),
            CalendarStatus::Downloading
        );
        assert_eq!(status(false, false, today, today), CalendarStatus::Missing);
    }
}
