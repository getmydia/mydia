//! Whether an episode the provider lists for the first time arrives monitored
//! (Elixir `Monitoring.should_monitor_new_episode?/2`), and what counts as a
//! future episode. `media_items.monitor_new_seasons` holds the show's
//! [`NewSeasons`] mode; `future` and `first_episode` are not in Elixir.

use chrono::NaiveDate;
use sea_orm::{ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter, QuerySelect};

use mydia_db::types::DbDate;

use crate::edits::NewSeasons;
use crate::entities::{episodes, media_items};

/// What of a show has aired: the bar an episode must clear to be a future one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Aired {
    /// The newest air date up to today.
    date: Option<NaiveDate>,
    /// The last `(season, episode)` that aired.
    position: Option<(i32, i32)>,
}

impl Aired {
    /// Specials do not count: their dates say nothing about the seasons.
    pub(crate) fn of(
        episodes: impl IntoIterator<Item = (i32, i32, Option<NaiveDate>)>,
        today: NaiveDate,
    ) -> Aired {
        let mut aired = Aired::default();
        for (season, episode, date) in episodes {
            if season > 0
                && let Some(date) = date
                && date <= today
            {
                aired.date = aired.date.max(Some(date));
                aired.position = aired.position.max(Some((season, episode)));
            }
        }
        aired
    }

    /// Whether an episode has yet to air: dated after today, or undated and
    /// after everything that aired. An undated episode among aired ones is a
    /// gap in the provider's data, not an announcement.
    pub(crate) fn is_future(
        &self,
        season: i32,
        episode: i32,
        date: Option<NaiveDate>,
        today: NaiveDate,
    ) -> bool {
        season > 0
            && match date {
                Some(date) => date > today,
                None => self.position.is_none_or(|last| (season, episode) > last),
            }
    }

    /// [`Aired::is_future`] for an episode only listed now, which may already
    /// have aired when a provider or a refresh was late: it is also new when
    /// it aired after everything listed before.
    fn is_new(&self, season: i32, episode: i32, date: Option<NaiveDate>, today: NaiveDate) -> bool {
        self.is_future(season, episode, date, today)
            || (season > 0 && date.zip(self.date).is_some_and(|(date, last)| date > last))
    }
}

/// The rule for one show's new episodes. Load it before writing a batch, so
/// the batch's own back catalogue does not move the bar.
pub(crate) struct NewEpisodes<'a> {
    show: &'a media_items::Model,
    mode: NewSeasons,
    aired: Aired,
    today: NaiveDate,
}

impl<'a> NewEpisodes<'a> {
    pub(crate) async fn load(
        conn: &impl ConnectionTrait,
        show: &'a media_items::Model,
        today: NaiveDate,
    ) -> Result<NewEpisodes<'a>, DbErr> {
        let mode = NewSeasons::stored(show.monitor_new_seasons.as_deref());
        let aired = if mode == NewSeasons::Future {
            let rows: Vec<(i32, i32, Option<DbDate>)> = episodes::Entity::find()
                .select_only()
                .column(episodes::Column::SeasonNumber)
                .column(episodes::Column::EpisodeNumber)
                .column(episodes::Column::AirDate)
                .filter(episodes::Column::MediaItemId.eq(show.id))
                .into_tuple()
                .all(conn)
                .await?;
            Aired::of(
                rows.into_iter().map(|(s, e, d)| (s, e, d.map(|d| d.0))),
                today,
            )
        } else {
            Aired::default()
        };
        Ok(NewEpisodes {
            show,
            mode,
            aired,
            today,
        })
    }

    /// Whether a new episode arrives monitored. It follows its season when the
    /// season has episodes, else the show's mode; `future` looks at the air
    /// date alone, and `first_episode` takes nothing more of the season its
    /// one episode is in.
    pub(crate) async fn monitored(
        &self,
        conn: &impl ConnectionTrait,
        season: i32,
        episode: i32,
        date: Option<NaiveDate>,
    ) -> Result<bool, DbErr> {
        if self.show.monitored == Some(false) {
            return Ok(false);
        }
        if self.mode == NewSeasons::Future && season > 0 {
            return Ok(self.aired.is_new(season, episode, date, self.today));
        }
        if self.mode == NewSeasons::FirstEpisode && season > 0 {
            let first: Option<i32> = episodes::Entity::find()
                .select_only()
                .column_as(episodes::Column::SeasonNumber.min(), "first")
                .filter(episodes::Column::MediaItemId.eq(self.show.id))
                .filter(episodes::Column::SeasonNumber.gt(0))
                .into_tuple::<Option<i32>>()
                .one(conn)
                .await?
                .flatten();
            match first {
                // The first episode was not announced yet when the show was added.
                None => return Ok(true),
                Some(first) if first == season => return Ok(false),
                Some(_) => {}
            }
        }
        let flags: Vec<Option<bool>> = episodes::Entity::find()
            .select_only()
            .column(episodes::Column::Monitored)
            .filter(episodes::Column::MediaItemId.eq(self.show.id))
            .filter(episodes::Column::SeasonNumber.eq(season))
            .into_tuple()
            .all(conn)
            .await?;
        if flags.is_empty() {
            Ok(season > 0 && self.mode == NewSeasons::All)
        } else {
            Ok(flags.into_iter().any(|flag| flag == Some(true)))
        }
    }
}
