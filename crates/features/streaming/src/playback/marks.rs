//! Marks over several episodes: a whole season (`mark_season_watched/4`,
//! `mark_season_unwatched/3`) and an episode with every earlier one of its
//! season (`mark_episodes_up_to_watched/3`). Episodes come from the
//! library; callers have already checked that `p` may see the show.

use mydia_core::auth::Principal;
use mydia_library::hooks::ItemKey;
use uuid::Uuid;

use super::progress::PLAYER;
use super::{Playback, PlaybackError};

impl Playback {
    /// Marks every episode of `show`'s season `season` watched (each
    /// idempotently: an already watched one is not re-stamped) or
    /// unwatched (each row deleted, a missing one skipped).
    pub async fn mark_season(
        &self,
        p: &Principal,
        show: Uuid,
        season: i32,
        watched: bool,
    ) -> Result<(), PlaybackError> {
        let mut episodes: Vec<_> = self
            .library
            .episodes_of(p, show)
            .await?
            .into_iter()
            .filter(|e| e.season_number == season)
            .collect();
        episodes.sort_by_key(|e| e.episode_number);
        for e in episodes {
            let key = ItemKey::Episode(e.id.0);
            if watched {
                self.ensure_watched(p.user_id, key, PLAYER).await?;
            } else {
                match self.mark_unwatched(p.user_id, key, PLAYER).await {
                    Ok(()) | Err(PlaybackError::NotFound) => {}
                    Err(err) => return Err(err),
                }
            }
        }
        Ok(())
    }

    /// Marks `episode` and every episode of its season numbered at or
    /// below it watched. Never crosses a season; a missing episode is a
    /// no-op.
    pub async fn mark_up_to(&self, p: &Principal, episode: Uuid) -> Result<(), PlaybackError> {
        let Some(anchor) = self
            .library
            .episodes_by_id(&[episode])
            .await?
            .remove(&episode)
        else {
            return Ok(());
        };
        let mut episodes: Vec<_> = self
            .library
            .episodes_of(p, anchor.media_item_id.0)
            .await?
            .into_iter()
            .filter(|e| {
                e.season_number == anchor.season_number && e.episode_number <= anchor.episode_number
            })
            .collect();
        episodes.sort_by_key(|e| e.episode_number);
        for e in episodes {
            self.ensure_watched(p.user_id, ItemKey::Episode(e.id.0), PLAYER)
                .await?;
        }
        Ok(())
    }
}
