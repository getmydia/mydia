//! The Continue Watching rail (`Mydia.Playback.OnDeck`), its dismissals
//! (`dismiss_from_on_deck/3`) and the watched items behind `unwatched`.
//!
//! A progress row counts as real viewing when it is watched or at
//! [`MIN_POSITION_SECONDS`] or more, and was written in the last
//! [`MAX_AGE_DAYS`] days. A movie left partway is a `continue` card; a show
//! gets one card, naming the episode `NextEpisode.determine/3` picks
//! (`mydia_library::watch::determine`): its resume point, else the next
//! unwatched episode (`next`). A dismissal hides a card while it is at
//! least as recent as the card's latest watch, so playing the title again
//! brings it back.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use mydia_core::auth::Principal;
use mydia_db::is_foreign_key_violation;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_library::LibraryError;
use mydia_library::browse::ShowBundle;
use mydia_library::entities::{episodes, media_items};
use mydia_library::hooks::{ItemKey, ProgressData};
use mydia_library::watch::{self, NextUpState};
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveValue::Set, ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use super::progress::{WATCHED_THRESHOLD, to_data};
use super::{Playback, PlaybackError};
use crate::entities::continue_watching_dismissals as dismissals;
use crate::entities::playback_progress::{self, Model};

/// `@default_min_position_seconds`: the viewing floor.
pub const MIN_POSITION_SECONDS: i32 = watch::MIN_POSITION_SECONDS;
/// `@default_max_age_days`: the recency window.
pub const MAX_AGE_DAYS: i64 = 90;
/// `@default_limit`.
pub const DEFAULT_LIMIT: usize = 20;

/// Why a card is on the rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnDeckState {
    /// A resume point.
    Continue,
    /// The successor of a finished episode.
    Next,
}

impl OnDeckState {
    pub fn as_str(self) -> &'static str {
        match self {
            OnDeckState::Continue => "continue",
            OnDeckState::Next => "next",
        }
    }
}

/// What a card is about.
#[derive(Debug, Clone, PartialEq)]
pub enum OnDeckItem {
    Movie(media_items::Model),
    Episode {
        episode: episodes::Model,
        show: media_items::Model,
    },
}

/// One Continue Watching card (`OnDeckEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct OnDeckEntry {
    pub item: OnDeckItem,
    pub state: OnDeckState,
    /// `None` for a `next` card with no row of its own.
    pub progress: Option<Model>,
    /// The latest watch: the movie's, or the newest across the show.
    pub sort_at: DateTime<Utc>,
}

impl OnDeckEntry {
    /// `OnDeckEntry.id/1`: the movie or the episode.
    pub fn id(&self) -> Uuid {
        match &self.item {
            OnDeckItem::Movie(m) => m.id.0,
            OnDeckItem::Episode { episode, .. } => episode.id.0,
        }
    }

    /// `dismissal_key/1`: the movie, or the episode's show.
    pub fn dismissal_key(&self) -> Uuid {
        match &self.item {
            OnDeckItem::Movie(m) => m.id.0,
            OnDeckItem::Episode { show, .. } => show.id.0,
        }
    }
}

/// A ranked card before its episode row is loaded.
struct Candidate {
    kind: Lean,
    state: OnDeckState,
    progress: Option<Model>,
    sort_at: DateTime<Utc>,
}

enum Lean {
    Movie(media_items::Model),
    Episode { id: Uuid, show: media_items::Model },
}

impl Candidate {
    fn id(&self) -> Uuid {
        match &self.kind {
            Lean::Movie(m) => m.id.0,
            Lean::Episode { id, .. } => *id,
        }
    }

    fn dismissal_key(&self) -> Uuid {
        match &self.kind {
            Lean::Movie(m) => m.id.0,
            Lean::Episode { show, .. } => show.id.0,
        }
    }
}

fn counting(row: &Model, cutoff: DateTime<Utc>) -> bool {
    let Some(at) = row.last_watched_at else {
        return false;
    };
    (row.watched == Some(true) || row.position_seconds >= MIN_POSITION_SECONDS)
        && at.get() >= cutoff
}

impl Playback {
    /// `OnDeck.list/2`: `p`'s Continue Watching cards, most recent first,
    /// at most `limit`. Only titles `p` may see appear, filtered before the
    /// limit.
    pub async fn continue_watching(
        &self,
        p: &Principal,
        limit: usize,
    ) -> Result<Vec<OnDeckEntry>, PlaybackError> {
        let cutoff = self.clock.now() - Duration::days(MAX_AGE_DAYS);
        let rows = playback_progress::Entity::find()
            .filter(playback_progress::Column::UserId.eq(DbUuid(p.user_id)))
            .all(self.db.conn())
            .await?;
        let counted: Vec<&Model> = rows.iter().filter(|r| counting(r, cutoff)).collect();
        let dismissed = self.dismissals(p.user_id).await?;

        let mut candidates = self.movie_candidates(p, &counted).await?;
        candidates.extend(self.show_candidates(p, &counted, &rows).await?);
        candidates.retain(|c| {
            dismissed
                .get(&c.dismissal_key())
                .is_none_or(|at| *at < c.sort_at)
        });
        candidates.sort_by_key(|c| std::cmp::Reverse((c.sort_at, c.id())));
        candidates.truncate(limit);
        self.hydrate(candidates).await
    }

    async fn movie_candidates(
        &self,
        p: &Principal,
        counted: &[&Model],
    ) -> Result<Vec<Candidate>, PlaybackError> {
        let rows: Vec<&Model> = counted
            .iter()
            .copied()
            .filter(|r| {
                r.media_item_id.is_some()
                    && r.episode_id.is_none()
                    // `progress.watched == false`: a NULL Elixir wrote on
                    // SQLite is not false.
                    && r.watched == Some(false)
                    && r.completion_percentage.0 < WATCHED_THRESHOLD
            })
            .collect();
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.media_item_id)
            .map(|u| u.0)
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let movies: HashMap<Uuid, media_items::Model> = self
            .library
            .visible_items(p, &ids)
            .await?
            .into_iter()
            .map(|m| (m.id.0, m))
            .collect();
        let playable = self.library.items_with_files(&ids).await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let id = r.media_item_id?.0;
                let movie = movies.get(&id).filter(|_| playable.contains(&id))?;
                Some(Candidate {
                    kind: Lean::Movie(movie.clone()),
                    state: OnDeckState::Continue,
                    progress: Some(r.clone()),
                    sort_at: r.last_watched_at?.get(),
                })
            })
            .collect())
    }

    async fn show_candidates(
        &self,
        p: &Principal,
        counted: &[&Model],
        all_rows: &[Model],
    ) -> Result<Vec<Candidate>, PlaybackError> {
        let episode_rows: Vec<&Model> = counted
            .iter()
            .copied()
            .filter(|r| r.episode_id.is_some())
            .collect();
        let episode_ids: Vec<Uuid> = episode_rows
            .iter()
            .filter_map(|r| r.episode_id)
            .map(|u| u.0)
            .collect();
        if episode_ids.is_empty() {
            return Ok(Vec::new());
        }
        let episode_shows: HashMap<Uuid, Uuid> = self
            .library
            .episodes_by_id(&episode_ids)
            .await?
            .into_iter()
            .map(|(id, e)| (id, e.media_item_id.0))
            .collect();
        let mut sort_at: HashMap<Uuid, DateTime<Utc>> = HashMap::new();
        for r in &episode_rows {
            let (Some(ep), Some(at)) = (r.episode_id, r.last_watched_at) else {
                continue;
            };
            let Some(show) = episode_shows.get(&ep.0) else {
                continue;
            };
            let entry = sort_at.entry(*show).or_insert(at.get());
            *entry = (*entry).max(at.get());
        }
        let mut show_ids: Vec<Uuid> = sort_at.keys().copied().collect();
        show_ids.sort_unstable();
        let shows: HashMap<Uuid, media_items::Model> = self
            .library
            .visible_items(p, &show_ids)
            .await?
            .into_iter()
            .map(|m| (m.id.0, m))
            .collect();
        let bundles = self.library.show_bundles(&show_ids).await?;
        let by_episode: HashMap<Uuid, &Model> = all_rows
            .iter()
            .filter_map(|r| Some((r.episode_id?.0, r)))
            .collect();

        let mut out = Vec::new();
        for show_id in show_ids {
            let (Some(show), Some(bundle)) = (shows.get(&show_id), bundles.get(&show_id)) else {
                continue;
            };
            let episodes = bundle.playable_episodes();
            let progress: HashMap<Uuid, ProgressData> = episodes
                .iter()
                .filter_map(|id| Some((*id, to_data(by_episode.get(id)?))))
                .collect();
            let Some((state, episode)) =
                watch::determine(&episodes, &progress, MIN_POSITION_SECONDS)
            else {
                continue;
            };
            // `start` means the watched episodes lost their files; the show
            // is still engaged, so it is a `next` card.
            let state = match state {
                NextUpState::Continue => OnDeckState::Continue,
                NextUpState::Next | NextUpState::Start => OnDeckState::Next,
            };
            out.push(Candidate {
                kind: Lean::Episode {
                    id: episode,
                    show: show.clone(),
                },
                state,
                progress: by_episode.get(&episode).map(|r| (*r).clone()),
                sort_at: sort_at[&show_id],
            });
        }
        Ok(out)
    }

    /// Loads the episode rows of the cards that made the rail; a card whose
    /// episode vanished meanwhile is dropped.
    async fn hydrate(&self, cards: Vec<Candidate>) -> Result<Vec<OnDeckEntry>, PlaybackError> {
        let ids: Vec<Uuid> = cards
            .iter()
            .filter_map(|c| match &c.kind {
                Lean::Episode { id, .. } => Some(*id),
                Lean::Movie(_) => None,
            })
            .collect();
        let mut episodes = self.library.episodes_by_id(&ids).await?;
        Ok(cards
            .into_iter()
            .filter_map(|c| {
                let item = match c.kind {
                    Lean::Movie(m) => OnDeckItem::Movie(m),
                    Lean::Episode { id, show } => OnDeckItem::Episode {
                        episode: episodes.remove(&id)?,
                        show,
                    },
                };
                Some(OnDeckEntry {
                    item,
                    state: c.state,
                    progress: c.progress,
                    sort_at: c.sort_at,
                })
            })
            .collect())
    }

    async fn dismissals(&self, user: Uuid) -> Result<HashMap<Uuid, DateTime<Utc>>, PlaybackError> {
        Ok(dismissals::Entity::find()
            .filter(dismissals::Column::UserId.eq(DbUuid(user)))
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|d| (d.media_item_id.0, d.dismissed_at.get()))
            .collect())
    }

    /// The episode of `show` to play next for `p` (`Playback.get_next_episode/2`,
    /// as the GraphQL `TvShow.nextUp`): its resume point, else the first
    /// unwatched episode with a file (`start` without any history). `None`
    /// when nothing has a file or everything is watched. A show `p` may not
    /// see, or an item that is not a show, is `Library(NotFound)`.
    pub async fn next_up(
        &self,
        p: &Principal,
        show: Uuid,
    ) -> Result<Option<(NextUpState, Uuid)>, PlaybackError> {
        let item = self.library.item_for(p, show).await?;
        if item.r#type != "tv_show" {
            return Err(PlaybackError::Library(LibraryError::NotFound));
        }
        let bundles = self.library.show_bundles(&[show]).await?;
        let episodes = bundles
            .get(&show)
            .map(ShowBundle::playable_episodes)
            .unwrap_or_default();
        if episodes.is_empty() {
            return Ok(None);
        }
        let keys: Vec<ItemKey> = episodes.iter().copied().map(ItemKey::Episode).collect();
        let progress: HashMap<Uuid, ProgressData> = self
            .progress_for(p.user_id, &keys)
            .await?
            .into_iter()
            .filter_map(|(key, data)| match key {
                ItemKey::Episode(id) => Some((id, data)),
                ItemKey::Movie(_) => None,
            })
            .collect();
        Ok(watch::determine(&episodes, &progress, MIN_POSITION_SECONDS))
    }

    /// `dismiss_from_on_deck/3`: hides the movie or show `media_item` from
    /// `user`'s rail until it is played again. Re-dismissing re-stamps.
    /// Leaves progress alone and publishes nothing. `NotFound` for an id
    /// that names no item.
    pub async fn dismiss(&self, user: Uuid, media_item: Uuid) -> Result<(), PlaybackError> {
        let now = UtcSeconds::new(self.clock.now());
        let row = dismissals::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(user)),
            media_item_id: Set(DbUuid(media_item)),
            dismissed_at: Set(now),
            inserted_at: Set(now),
            updated_at: Set(now),
        };
        let result = dismissals::Entity::insert(row)
            .on_conflict(
                OnConflict::columns([dismissals::Column::UserId, dismissals::Column::MediaItemId])
                    .update_columns([
                        dismissals::Column::DismissedAt,
                        dismissals::Column::UpdatedAt,
                    ])
                    .to_owned(),
            )
            .exec_without_returning(self.db.conn())
            .await;
        match result {
            Ok(_) => Ok(()),
            Err(err) if is_foreign_key_violation(&err) => Err(PlaybackError::NotFound),
            Err(err) => Err(err.into()),
        }
    }

    /// The items `user` has an item-level watched row for
    /// (`list_user_progress(user, watched: true)`'s `media_item_id`s).
    pub async fn watched_items(&self, user: Uuid) -> Result<HashSet<Uuid>, PlaybackError> {
        Ok(playback_progress::Entity::find()
            .filter(playback_progress::Column::UserId.eq(DbUuid(user)))
            .filter(playback_progress::Column::Watched.eq(true))
            .all(self.db.conn())
            .await?
            .into_iter()
            .filter_map(|r| r.media_item_id.map(|u| u.0))
            .collect())
    }
}
