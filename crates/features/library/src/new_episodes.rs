//! Whether an episode the provider lists for the first time arrives monitored
//! (Elixir `Monitoring.should_monitor_new_episode?/2`), and what counts as a
//! future episode. `media_items.monitor_new_seasons` holds the show's
//! [`NewSeasons`] mode; `future` and `first_episode` are not in Elixir.

use chrono::NaiveDate;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter, QuerySelect};

use mydia_db::types::{DbDate, DbUuid, UtcSeconds};

use crate::edits::NewSeasons;
use crate::entities::{episodes, media_items};
use crate::hooks::ProviderEpisode;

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

    pub(crate) fn of_provider<'a>(
        episodes: impl IntoIterator<Item = &'a ProviderEpisode>,
        today: NaiveDate,
    ) -> Aired {
        Aired::of(
            episodes
                .into_iter()
                .map(|ep| (ep.season_number, ep.episode_number, ep.air_date)),
            today,
        )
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

/// A stored episode's id, season, number, air date and monitored flag.
type Listed = (DbUuid, i32, i32, Option<DbDate>, Option<bool>);

/// The episode `first_episode` is about.
const PREMIERE: (i32, i32) = (1, 1);

/// The rule for one show's new episodes. Load it before writing a batch, so
/// the batch's own back catalogue does not move the bar.
pub(crate) struct NewEpisodes<'a> {
    show: &'a media_items::Model,
    mode: NewSeasons,
    aired: Aired,
    /// Whether an episode listed before the batch that aired on `aired.date` is
    /// monitored: what aired with it and is listed only now is new too.
    follows_last: bool,
    /// The first season listed before the batch.
    first_season: Option<i32>,
    /// The batch's first regular episode.
    first_new: Option<(i32, i32)>,
    /// The episode `first_episode` monitors because S01E01 was not listed.
    stand_in: Option<DbUuid>,
    today: NaiveDate,
}

impl<'a> NewEpisodes<'a> {
    pub(crate) async fn load(
        conn: &impl ConnectionTrait,
        show: &'a media_items::Model,
        batch: &[ProviderEpisode],
        today: NaiveDate,
    ) -> Result<NewEpisodes<'a>, DbErr> {
        let mode = NewSeasons::stored(show.monitor_new_seasons.as_deref());
        let mut rule = NewEpisodes {
            show,
            mode,
            aired: Aired::default(),
            follows_last: false,
            first_season: None,
            first_new: None,
            stand_in: None,
            today,
        };
        if !matches!(mode, NewSeasons::Future | NewSeasons::FirstEpisode) {
            return Ok(rule);
        }
        let listed: Vec<Listed> = episodes::Entity::find()
            .select_only()
            .column(episodes::Column::Id)
            .column(episodes::Column::SeasonNumber)
            .column(episodes::Column::EpisodeNumber)
            .column(episodes::Column::AirDate)
            .column(episodes::Column::Monitored)
            .filter(episodes::Column::MediaItemId.eq(show.id))
            .into_tuple()
            .all(conn)
            .await?;
        let regular = || listed.iter().filter(|e| e.1 > 0);
        let first = regular().min_by_key(|e| (e.1, e.2));
        rule.first_season = first.map(|e| e.1);
        rule.stand_in = first
            .filter(|e| (e.1, e.2) != PREMIERE)
            .filter(|e| regular().all(|other| (other.4 == Some(true)) == (other.0 == e.0)))
            .map(|e| e.0);
        rule.first_new = batch
            .iter()
            .filter(|ep| ep.season_number > 0)
            .map(|ep| (ep.season_number, ep.episode_number))
            .min();
        rule.aired = Aired::of(
            listed
                .iter()
                .map(|(_, s, e, date, _)| (*s, *e, date.map(|d| d.0))),
            today,
        );
        rule.follows_last = regular()
            .any(|e| e.4 == Some(true) && e.3.is_some_and(|d| Some(d.0) == rule.aired.date));
        // The dates stay those listed before, but an undated episode is a gap
        // when an aired one of the same batch comes after it.
        rule.aired.position = rule
            .aired
            .position
            .max(Aired::of_provider(batch, today).position);
        Ok(rule)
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
            return Ok(self.aired.is_new(season, episode, date, self.today)
                || (self.follows_last && date.is_some() && date == self.aired.date));
        }
        if self.mode == NewSeasons::FirstEpisode && season > 0 {
            if (season, episode) == PREMIERE {
                return Ok(true);
            }
            match self.first_season {
                // Nothing was announced yet when the show was added. An episode
                // made for a file, without a batch, is no stand-in.
                None => return Ok(self.first_new == Some((season, episode))),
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

    /// Once S01E01 is listed, `first_episode` drops the episode it monitored in
    /// its place. Call it after writing a new episode.
    pub(crate) async fn retire_stand_in(
        &self,
        conn: &impl ConnectionTrait,
        season: i32,
        episode: i32,
        now: UtcSeconds,
    ) -> Result<(), DbErr> {
        let Some(id) = self.stand_in else {
            return Ok(());
        };
        if self.mode != NewSeasons::FirstEpisode
            || self.show.monitored == Some(false)
            || (season, episode) != PREMIERE
        {
            return Ok(());
        }
        episodes::Entity::update_many()
            .col_expr(episodes::Column::Monitored, Expr::value(false))
            .col_expr(episodes::Column::UpdatedAt, Expr::value(now))
            .filter(episodes::Column::Id.eq(id))
            .exec(conn)
            .await?;
        Ok(())
    }
}
